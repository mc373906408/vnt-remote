//! Only the authenticated desktop endpoint can open a media session.
mod media;
mod nack;
mod peer;
use anyhow::{anyhow, ensure, Context, Result};
use futures_util::{future::BoxFuture, SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use vnt_net::session::SessionChannel;
use vnt_proto::pb;

pub type Open =
    Arc<dyn Fn(pb::Hello, SessionChannel) -> BoxFuture<'static, Result<()>> + Send + Sync>;
pub type Load = Arc<dyn Fn() -> Result<(Access, String, bool)> + Send + Sync>;
fn seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn hash(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}
fn secret() -> Result<String> {
    let mut data = [0; 32];
    getrandom::fill(&mut data).map_err(|e| anyhow!("{e}"))?;
    Ok(data.iter().map(|b| format!("{b:02x}")).collect())
}
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Access {
    pub enabled: bool,
    pub url: String,
    pub key: String,
    pub invite: String,
    pub expires: u64,
    pub view_only: bool,
    pub disconnect: u64,
}
impl Access {
    pub fn code(&self) -> String {
        if self.key.is_empty() {
            String::new()
        } else {
            hash(&self.key)[..12].to_uppercase()
        }
    }
    pub fn rotate(&mut self) -> Result<()> {
        self.key = secret()?;
        self.invite.clear();
        Ok(())
    }
    pub fn create_invite(&mut self) -> Result<()> {
        self.invite = secret()?;
        self.expires = seconds() + 600;
        Ok(())
    }
    pub fn link(&self) -> Option<String> {
        if self.invite.is_empty() || self.expires <= seconds() {
            return None;
        }
        Some(format!(
            "{}/#{}:{}",
            self.url.trim_end_matches('/'),
            self.code(),
            self.invite
        ))
    }
    pub fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        if !self.url.starts_with("https://")
            && !self.url.starts_with("http://localhost:")
            && !self.url.starts_with("http://127.0.0.1:")
        {
            return Err("网页服务需要 HTTPS 地址".into());
        }
        if self.key.len() != 64
            || !self.key.bytes().all(|b| b.is_ascii_hexdigit())
            || self.url.len() > 1024
            || self.url.contains(['?', '#', '@'])
        {
            return Err("网页服务地址或设备身份无效".into());
        }
        Ok(())
    }
}
struct Pending {
    kind: String,
    nonce: String,
    created: Instant,
}
struct Auth {
    pending: HashMap<String, Pending>,
    authorized: HashMap<String, bool>,
    resumes: HashMap<String, (bool, Instant, String)>,
    used: Option<String>,
    attempts: std::collections::VecDeque<Instant>,
}
impl Auth {
    fn challenge(&mut self, sid: &str, kind: &str) -> Result<Value> {
        self.pending
            .retain(|_, p| p.created.elapsed() < Duration::from_secs(25));
        self.attempts
            .retain(|time| time.elapsed() < Duration::from_secs(60));
        ensure!(
            self.attempts.len() < 20 && self.pending.len() < 16,
            "认证请求过多"
        );
        self.attempts.push_back(Instant::now());
        let nonce = secret()?;
        self.pending.insert(
            sid.into(),
            Pending {
                kind: kind.into(),
                nonce: nonce.clone(),
                created: Instant::now(),
            },
        );
        Ok(json!({"op":"challenge","nonce":nonce}))
    }
    fn verify(
        &mut self,
        sid: &str,
        m: &Value,
        access: &Access,
        password: &str,
        control: bool,
    ) -> Result<Value> {
        let pending = self.pending.remove(sid).context("挑战无效")?;
        ensure!(
            pending.created.elapsed() < Duration::from_secs(25),
            "挑战过期"
        );
        self.resumes
            .retain(|_, (_, issued, _)| issued.elapsed() < Duration::from_secs(60));
        let mut grant = json!({"op":"grant"});
        let mut view_only = !control || m["viewOnly"] == true;
        let token = match pending.kind.as_str() {
            "password" if !password.trim().is_empty() => password,
            "invite" if access.link().is_some() && self.used.as_ref() != Some(&access.invite) => {
                view_only |= access.view_only;
                grant["invite"] = hash(&access.invite).into();
                grant["expires"] = access.expires.into();
                &access.invite
            }
            "resume" => {
                let key = m["resume"].as_str().context("重连凭据缺失")?;
                let (readonly, _, _) = self.resumes.get(key).context("重连凭据过期")?;
                view_only |= *readonly;
                key
            }
            _ => anyhow::bail!("授权失败"),
        };
        let mut mac = Hmac::<Sha256>::new_from_slice(token.as_bytes())?;
        mac.update(format!("vnt-web-1/{sid}/{}", pending.nonce).as_bytes());
        let proof: Vec<u8> = serde_json::from_value(m["proof"].clone())?;
        mac.verify_slice(&proof).map_err(|_| anyhow!("认证失败"))?;
        if pending.kind == "invite" {
            self.used = Some(access.invite.clone());
        }
        if pending.kind == "resume" {
            self.resumes.remove(token);
        }
        let resume = secret()?;
        self.resumes
            .insert(resume.clone(), (view_only, Instant::now(), sid.into()));
        self.authorized.insert(sid.into(), view_only);
        grant["resume"] = resume.into();
        grant["viewOnly"] = view_only.into();
        grant["system"] = vnt_proto::system::name(vnt_proto::system::local()).into();
        Ok(grant)
    }
}
async fn read_config(load: &Load) -> Result<(Access, String, bool)> {
    let load = load.clone();
    tokio::task::spawn_blocking(move || load()).await?
}
pub async fn listen(load: Load, open: Open) {
    loop {
        if let Ok((access, _, _)) = read_config(&load).await {
            if access.enabled
                && access.validate().is_ok()
                && connected(&access, &load, &open).await.is_err()
            {
                log::warn!("网页信令连接结束，正在重试");
            }
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}
async fn connected(access: &Access, load: &Load, open: &Open) -> Result<()> {
    let url = format!(
        "{}/ws",
        access.url.trim_end_matches('/').replacen("http", "ws", 1)
    );
    let (mut ws, _) = tokio::time::timeout(
        Duration::from_secs(10),
        tokio_tungstenite::connect_async(url),
    )
    .await??;
    ws.send(Message::Text(
        json!({"op":"register","key":access.key}).to_string().into(),
    ))
    .await?;
    let mut auth = Auth {
        pending: HashMap::new(),
        authorized: HashMap::new(),
        used: None,
        resumes: HashMap::new(),
        attempts: Default::default(),
    };
    let (out, mut output) = mpsc::channel::<Value>(64);
    let mut peers = HashMap::<String, mpsc::Sender<Value>>::new();
    let mut tasks = tokio::task::JoinSet::new();
    let mut poll = tokio::time::interval(Duration::from_secs(3));
    let mut updated = Instant::now();
    loop {
        let response = tokio::select! {
            _=poll.tick()=>{
                let (next,_,_)=read_config(load).await?;
                if !next.enabled || next.key!=access.key || next.url!=access.url {ws.send(Message::Text(json!({"op":"unbind"}).to_string().into())).await?;return Ok(())}
                if next.disconnect!=access.disconnect || updated.elapsed()>Duration::from_secs(30){return Ok(())}
                json!({"op":"ping"})
            }
            Some(result)=tasks.join_next()=>{let sid=result?;peers.remove(&sid);auth.authorized.remove(&sid);continue}
            Some(m)=output.recv()=>m,
            m=ws.next()=>{
                let Message::Text(raw)=m.context("信令已关闭")?? else{continue};
                if raw.len()>131072{continue}
                let m:Value=serde_json::from_str(&raw)?;updated=Instant::now();
                let Some(sid)=m["sid"].as_str().map(str::to_owned) else{continue};
                let result=match m["op"].as_str(){
                    Some("join")=>auth.challenge(&sid,m["kind"].as_str().unwrap_or_default()),
                    Some("proof")=>{
                        let (cfg,password,control)=read_config(load).await?;
                        ensure!(cfg.enabled && cfg.key==access.key && cfg.url==access.url,"设备已解绑");
                        auth.verify(&sid,&m,&cfg,&password,control)
                    }
                    Some("ready")=>{
                        let Some(view_only)=auth.authorized.remove(&sid) else{continue};
                        let (tx,rx)=mpsc::channel(64);peers.insert(sid.clone(),tx);
                        let open=open.clone();let output=out.clone();
                        tasks.spawn(async move {
                            if let Err(e)=peer::run(&sid,view_only,open,m["ice"].clone(),rx,&output).await{
                                let _=output.send(json!({"op":"error","sid":sid,"reason":e.to_string()})).await;
                            }
                            sid
                        });continue
                    }
                    Some("ping")=>{
                        if peers.contains_key(&sid){
                            for (_,issued,owner) in auth.resumes.values_mut(){if *owner==sid{*issued=Instant::now()}}
                        }
                        continue
                    }
                    Some("offer"|"ice"|"bye")=>{
                        if m["op"]=="bye"{auth.resumes.retain(|_,(_,_,owner)|*owner!=sid);}
                        if let Some(peer)=peers.get(&sid){if peer.try_send(m).is_err(){peers.remove(&sid);}}continue
                    }
                    Some("leave")=>{peers.remove(&sid);auth.pending.remove(&sid);auth.authorized.remove(&sid);continue}
                    _=>continue,
                };
                let mut reply=result.unwrap_or_else(|_|json!({"op":"error","reason":"认证失败或邀请已过期"}));reply["sid"]=sid.into();reply
            }
        };
        tokio::time::timeout(
            Duration::from_secs(5),
            ws.send(Message::Text(response.to_string().into())),
        )
        .await??;
    }
}
