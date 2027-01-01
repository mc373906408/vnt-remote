//! Shared Android/iOS session control. Each connection has an epoch; native
//! adapters own media and the platform UI never receives video bytes.

use crate::clipboard;
use crate::model::AppState;
use crate::platform::{DecoderChoice, NativePlatform};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use vnt_client::{ClientHandle, ClientSessionInfo, ConnectParams, InputArg, ScreenInputTarget};
use vnt_link::{LinkConfig, LinkTarget, ServerLinks};
use vnt_proto::{control::ControlMessage, pb, EventSink};

struct ScopedEvents {
    callback: Arc<dyn EventSink>,
    epoch: Arc<AtomicU64>,
    expected: u64,
    internal: mpsc::UnboundedSender<Internal>,
}
impl EventSink for ScopedEvents {
    fn emit_json(&self, event: &str, payload: String) {
        if self.epoch.load(Ordering::Acquire) != self.expected {
            return;
        }
        let mut value =
            serde_json::from_str::<Value>(&payload).unwrap_or_else(|_| json!({"message":payload}));
        value["epoch"] = self.expected.into();
        if event == "client://decoderFailed" {
            let _ = self.internal.send(Internal::DecoderFailed(
                self.expected,
                value["name"].as_str().unwrap_or("").into(),
                value["reason"].as_str().unwrap_or("解码失败").into(),
            ));
        }
        if event == "client://closed" {
            let _ = self.internal.send(Internal::Closed(self.expected));
        }
        self.callback.emit_json(event, value.to_string());
    }
}
/// Call close when the platform owner is destroyed, then optionally await
/// closed before releasing externally owned callback resources.
pub struct Controller {
    tx: mpsc::Sender<Command>,
    cancel: CancellationToken,
    stopped: CancellationToken,
    epoch: Arc<AtomicU64>,
    callback: Arc<dyn EventSink>,
    state: Arc<Mutex<AppState>>,
    platform: Arc<dyn NativePlatform>,
}
struct ApplicationEvents {
    state: Arc<Mutex<AppState>>,
    output: Arc<dyn EventSink>,
}
impl EventSink for ApplicationEvents {
    fn emit_json(&self, event: &str, payload: String) {
        let _ = self.state.lock().unwrap().apply_event(event, &payload);
        self.output.emit_json(event, payload);
    }
}
#[derive(Clone, Deserialize)]
struct Request {
    #[serde(default)]
    keymap_scope: String,
    params: ConnectParams,
    decoders: Vec<DecoderChoice>,
}
#[derive(Deserialize)]
struct DeviceRequest {
    connection: Value,
    #[serde(default)]
    settings: Value,
    decoders: Vec<DecoderChoice>,
    #[serde(default)]
    keymap: vnt_client::keymap::Config,
}
fn device_request(device: DeviceRequest) -> Result<Request, String> {
    let connection = device.connection;
    if !connection.is_object() {
        return Err("设备配置无效".into());
    }
    let mut quality = device.settings.as_object().cloned().unwrap_or_default();
    if let Some(overrides) = connection["quality"].as_object() {
        quality.extend(overrides.clone());
    }
    let q = Value::Object(quality);
    let width = q["width"].as_u64().unwrap_or(1920);
    let height = match width {
        1280 => 720,
        1920 => 1080,
        2560 => 1440,
        3840 => 2160,
        _ => q["height"].as_u64().unwrap_or(1080),
    };
    let codec = q["codec"].as_str().unwrap_or("auto");
    let pixels = serde_json::from_value(connection["controllerPixels"].clone()).unwrap_or_default();
    let [display_width, display_height] = crate::model::controller_size(pixels);
    let decoders = device
        .decoders
        .into_iter()
        .filter(|d| codec == "auto" || d.codec == codec)
        .collect();
    let params = serde_json::from_value(json!({
        "host":connection["host"].as_str().unwrap_or("vnt"),"port":connection["port"].as_u64().unwrap_or(29875),
        "password":connection["password"].as_str().unwrap_or(""),
        "serverConfigId":connection["serverConfigId"],"serverNodeId":connection["serverNodeId"],"serverNetworkCode":connection["serverNetworkCode"],
        "encoderMode":q["encoderMode"].as_str().unwrap_or("auto"),"chromaSampling":"420","hdr":false,"mouseMode":"absolute",
        "colorDepth":q["colorDepth"].as_u64().unwrap_or(24),"showWallpaper":q["showWallpaper"].as_bool().unwrap_or(true),"dragFullWindows":q["dragFullWindows"].as_bool().unwrap_or(false),
        "resolutionMode":q["resolutionMode"].as_str().unwrap_or("scale"),"targetWidth":width,"targetHeight":height,"fps":q["fps"].as_u64().unwrap_or(30),
        "keymap":device.keymap,"virtualDisplay":{"mode":"auto","width":display_width,"height":display_height,"hz":60},
        "bitrateKbps":q["bitrate"].as_u64().unwrap_or(16000),"codecs":["h264"],"hardwareCodecs":[],
        "clipboardEnabled":q["clipboard"].as_bool().unwrap_or(true),"audioEnabled":q["audio"].as_bool().unwrap_or(true),"audioDeviceId":null
    })).map_err(|e| format!("连接参数无效: {e}"))?;
    Ok(Request {
        params,
        decoders,
        keymap_scope: crate::workspace::device_scope(&connection),
    })
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum Command {
    Connect {
        request: Box<Request>,
    },
    Disconnect,
    Configure {
        profiles: Vec<LinkConfig>,
    },
    Foreground {
        visible: bool,
    },
    SelectScreen {
        epoch: u64,
        #[serde(rename = "streamId")]
        stream_id: u32,
    },
    Clipboard {
        epoch: u64,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        paste: bool,
    },
    ResetInput {
        epoch: u64,
    },
    VirtualDisplay {
        epoch: u64,
        options: pb::VirtualDisplay,
    },
    Keymap {
        epoch: u64,
        options: vnt_client::keymap::Config,
        #[serde(default, rename = "validateOnly")]
        validate_only: bool,
    },
    Keyframe {
        epoch: u64,
    },
    Sas {
        epoch: u64,
    },
    #[serde(skip)]
    Input {
        epoch: u64,
        target: ScreenInputTarget,
        events: Vec<InputArg>,
    },
}
enum Internal {
    Connected(u64, Box<Result<(ClientHandle, ClientSessionInfo), String>>),
    Closed(u64),
    DecoderFailed(u64, String, String),
}
impl Controller {
    /// Must be called from a Tokio runtime. The caller controls runtime lifetime.
    pub fn new(
        links: Arc<ServerLinks>,
        platform: Arc<dyn NativePlatform>,
        callback: Arc<dyn EventSink>,
    ) -> Arc<Self> {
        let (tx, rx) = mpsc::channel(128);
        let state = Arc::new(Mutex::new(AppState::default()));
        let callback = Arc::new(ApplicationEvents {
            state: state.clone(),
            output: callback,
        });
        let owner = Arc::new(Self {
            tx,
            cancel: CancellationToken::new(),
            stopped: CancellationToken::new(),
            epoch: Arc::new(AtomicU64::new(0)),
            callback,
            state,
            platform,
        });
        tokio::spawn(actor(owner.clone(), links, rx));
        owner
    }
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }
    pub fn snapshot_json(&self) -> String {
        serde_json::to_string(&*self.state.lock().unwrap()).expect("serializable mobile state")
    }
    pub fn close(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
        self.cancel.cancel();
    }
    pub async fn closed(&self) {
        self.stopped.cancelled().await;
    }
    pub fn command_json(&self, text: &str) -> Result<(), String> {
        if text.len() > 5 * 1024 * 1024 {
            return Err("命令过大".into());
        }
        let value: Value = serde_json::from_str(text).map_err(|e| format!("命令参数无效: {e}"))?;
        if value["op"].as_str() == Some("validateWorkspace") {
            let workspace = crate::workspace::Workspace::from_value(value["config"].clone())?;
            let profiles: Vec<LinkConfig> =
                serde_json::from_value(Value::Array(workspace.profiles))
                    .map_err(|e| format!("网络配置无效: {e}"))?;
            vnt_link::validate_profiles(&profiles)?;
            return Ok(());
        }
        let mut command: Command = if value["op"].as_str() == Some("connectDevice") {
            Command::Connect {
                request: Box::new(device_request(
                    serde_json::from_value(value).map_err(|e| format!("设备参数无效: {e}"))?,
                )?),
            }
        } else {
            serde_json::from_value(value).map_err(|e| format!("命令参数无效: {e}"))?
        };
        // Reject unsupported video before retiring a session or advancing its epoch.
        if let Command::Connect { request } = &mut command {
            choices(request)?;
        }
        if let Command::Configure { profiles } = &command {
            vnt_link::validate_profiles(profiles)?;
        }
        if let Command::Keymap {
            options,
            validate_only,
            ..
        } = &command
        {
            options.compile("", "")?;
            if *validate_only {
                return Ok(());
            }
        }
        self.send(command)
    }
    pub fn input(&self, epoch: u64, target: ScreenInputTarget, bytes: &[u8]) -> Result<(), String> {
        self.send(Command::Input {
            epoch,
            target,
            events: decode_input(bytes)?,
        })
    }
    fn send(&self, command: Command) -> Result<(), String> {
        if self.cancel.is_cancelled() {
            return Err("控制器已关闭".into());
        }
        if self.tx.try_send(command).is_err() {
            self.cancel.cancel();
            return Err("命令队列已满，会话已结束以释放远端按键".into());
        }
        Ok(())
    }
}
fn choices(request: &mut Request) -> Result<(), String> {
    if request.decoders.len() > 64 {
        return Err("解码器数量超过上限".into());
    }
    request.decoders.retain(|d| {
        d.hardware
            && matches!(d.codec.as_str(), "h264" | "hevc" | "av1")
            && !d.name.is_empty()
            && d.name.len() < 256
            && d.max_width > 0
            && d.max_height > 0
            && d.max_fps > 0
    });
    if request.decoders.is_empty() {
        return Err("没有支持所选视频格式的硬件解码器".into());
    }
    request.params.codecs = ["av1", "hevc", "h264"]
        .iter()
        .filter(|c| request.decoders.iter().any(|d| &d.codec == *c))
        .map(|c| c.to_string())
        .collect();
    let rate = request
        .params
        .codecs
        .iter()
        .filter_map(|codec| {
            request
                .decoders
                .iter()
                .filter(|d| &d.codec == codec)
                .map(|d| d.max_fps)
                .max()
        })
        .min()
        .unwrap_or(30);
    request.params.fps = request.params.fps.min(rate.max(1));
    request
        .params
        .hardware_codecs
        .clone_from(&request.params.codecs);
    request.params.validate()
}
fn start_connect(
    owner: &Arc<Controller>,
    links: Arc<ServerLinks>,
    clipboard: Arc<clipboard::TextClipboard>,
    request: Request,
    internal: mpsc::UnboundedSender<Internal>,
    pending: CancellationToken,
) -> Request {
    let epoch = owner.epoch.fetch_add(1, Ordering::AcqRel) + 1;
    let events: Arc<dyn EventSink> = Arc::new(ScopedEvents {
        callback: owner.callback.clone(),
        epoch: owner.epoch.clone(),
        expected: epoch,
        internal: internal.clone(),
    });
    events.emit_json(
        "client://connecting",
        json!({"keymapScope":request.keymap_scope}).to_string(),
    );
    owner
        .platform
        .begin(epoch, request.decoders.clone(), events.clone());
    let platform = owner.platform.clone();
    let work = request.clone();
    tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let prepare = async {
            let mut params = work.params;
            let prepared = if params.server_node_id.is_some() {
                let target = LinkTarget {
                    config_id: params.server_config_id.clone().ok_or("请选择 VNT 网络")?,
                    network_code: params.server_network_code.clone(),
                    node: params.server_node_id.clone().ok_or("请选择在线节点")?,
                };
                let link = links.select(&target).await.map_err(|e| format!("{e:#}"))?;
                let prepared = vnt_net::overlay::prepare(
                    link.peer(&target.node)
                        .await
                        .map_err(|e| format!("{e:#}"))?,
                )
                .await
                .map_err(|e| e.to_string())?;
                params.host = prepared.peer.ip().to_string();
                params.port = prepared.peer.port();
                Some(prepared)
            } else {
                None
            };
            Ok::<_, String>((params, prepared))
        };
        let prepared = tokio::select! {
            biased;
            _ = pending.cancelled() => return,
            result = tokio::time::timeout_at(deadline, prepare) => result.unwrap_or_else(|_| Err("连接或握手超时".into())),
        };
        let result = match prepared {
            Ok((params, prepared)) => {
                let outputs = platform.outputs(epoch);
                let cancelled = pending.child_token();
                let connecting = vnt_client::connect_with_cancel(
                    events,
                    params,
                    clipboard,
                    outputs,
                    prepared,
                    cancelled.clone(),
                );
                tokio::pin!(connecting);
                match tokio::time::timeout_at(deadline, &mut connecting).await {
                    Ok(result) => result,
                    Err(_) => {
                        cancelled.cancel();
                        let _ = connecting.await;
                        Err("连接或握手超时".into())
                    }
                }
            }
            Err(error) => Err(error),
        };
        if pending.is_cancelled() {
            return;
        }
        let _ = internal.send(Internal::Connected(epoch, Box::new(result)));
    });
    request
}
async fn actor(
    owner: Arc<Controller>,
    links: Arc<ServerLinks>,
    mut commands: mpsc::Receiver<Command>,
) {
    let clipboard = clipboard::TextClipboard::new();
    let (internal, mut replies) = mpsc::unbounded_channel();
    let mut session: Option<(ClientHandle, ClientSessionInfo)> = None;
    let mut pending = CancellationToken::new();
    let mut request: Option<Request> = None;
    let mut visible = true;
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_report = Instant::now();
    let mut last_key = Instant::now() - Duration::from_secs(1);
    let mut throttles = HashMap::<u32, (u32, bool)>::new();
    loop {
        tokio::select! {biased;
            _ = owner.cancel.cancelled()=>break,
            Some(reply)=replies.recv()=>match reply{
                Internal::Connected(epoch,result)=>{
                    if owner.epoch.load(Ordering::Acquire)!=epoch{drop(result);continue;}
                    match *result {Ok((handle,info))=>{let mut v=serde_json::to_value(&info).unwrap();v["epoch"]=epoch.into();v["clipboardEnabled"]=(info.clipboard_enabled && info.capabilities & vnt_proto::CAP_TEXT != 0).into();session=Some((handle,info));owner.callback.emit_json("client://connected",v.to_string());},Err(reason)=>{owner.platform.end();owner.callback.emit_json("client://closed",json!({"epoch":epoch,"reason":reason}).to_string());}}
                }
                Internal::Closed(epoch)=>{if owner.epoch.load(Ordering::Acquire)==epoch{session.take();owner.platform.end();}}
                Internal::DecoderFailed(epoch, name, reason) => {
                    if owner.epoch() != epoch {
                        continue;
                    }
                    let Some(mut retry) = request.take() else { continue };
                    let before = retry.decoders.len();
                    retry.decoders.retain(|d| d.name != name);
                    if retry.decoders.len() == before {
                        retry.decoders.retain(|d| d.codec == "h264");
                    }
                    // Invalidate callbacks before dropping the old handle. Until a new
                    // connecting event is emitted, the UI still owns the failed epoch.
                    owner.epoch.fetch_add(1, Ordering::AcqRel);
                    pending.cancel();
                    session.take();
                    throttles.clear();
                    let result = if retry.decoders.is_empty() || retry.decoders.len() == before {
                        Err(reason)
                    } else {
                        choices(&mut retry).map(|()| {
                            pending = CancellationToken::new();
                            owner.callback.emit_json("client://fallback", json!({"epoch":epoch,"reason":reason}).to_string());
                            start_connect(&owner, links.clone(), clipboard.clone(), retry, internal.clone(), pending.clone())
                        })
                    };
                    match result {
                        Ok(next) => request = Some(next),
                        Err(reason) => {
                            owner.platform.end();
                            clipboard.clear();
                            owner.callback.emit_json("client://closed", json!({"epoch":epoch,"reason":reason}).to_string());
                        }
                    }
                }
            },
            Some(command)=commands.recv()=>{
                let result:Result<(),String>=async {match command {
                    Command::Connect { request: next } => {
                        pending.cancel();
                        owner.epoch.fetch_add(1, Ordering::AcqRel);
                        session.take();
                        owner.platform.end();
                        owner.platform.foreground(visible);
                        pending = CancellationToken::new();
                        throttles.clear();
                        request = Some(start_connect(&owner, links.clone(), clipboard.clone(), *next, internal.clone(), pending.clone()));
                    }
                    Command::Disconnect=>{pending.cancel();let epoch=owner.epoch.fetch_add(1,Ordering::AcqRel);session.take();request=None;owner.platform.end();clipboard.clear();owner.callback.emit_json("client://closed",json!({"epoch":epoch,"reason":"已断开"}).to_string());}
                    Command::Configure{profiles}=>{links.configure(profiles).await?;}
                    Command::Foreground{visible:next}=>{
                        visible=next;owner.state.lock().unwrap().foreground=visible;owner.platform.foreground(visible);clipboard.foreground(visible);throttles.clear();
                        if let Some((handle,_))=&session{handle.reset_screen_input()?;}
                    }
                    Command::Input{epoch,target,events}=>{let (handle,info)=current(&owner,&session,epoch)?;
                        if !visible||info.view_only||!handle.control_available()||!handle.screen_input_enabled.load(Ordering::Acquire){return Ok(());}
                        if let Err(e)=vnt_client::send_screen_input_events(&handle.control_tx,events,&handle.screens,Some(target)).await{handle.end(&e);return Err(e);}
                    }
                    Command::ResetInput{epoch}=>{current(&owner,&session,epoch)?.0.reset_screen_input()?;}
                    Command::VirtualDisplay{epoch,options}=>{current(&owner,&session,epoch)?.0.set_virtual_display(options)?;}
                    Command::Keymap{epoch,options,..}=>{current(&owner,&session,epoch)?.0.set_keymap(options)?;}
                    Command::Keyframe{epoch}=>{let (handle,_)=current(&owner,&session,epoch)?;request_keyframe(handle)?;}
                    Command::SelectScreen{epoch,stream_id}=>{
                        let (handle,_)=current(&owner,&session,epoch)?;let state=handle.screens.lock().unwrap().clone();if !state.screens.iter().any(|s|s.stream_id==stream_id&&s.available){return Err("屏幕不可用".into());}
                        handle.reset_screen_input()?;handle.screen_input_enabled.store(false,Ordering::Release);
                        handle.control_tx.try_send(ControlMessage::ScreenCommand(pb::ScreenCommand{virtual_display: None,action:0,stream_id,revision:state.revision})).map_err(|_|"切屏通道拥塞")?;
                        owner.platform.reset();throttles.clear();
                    }
                    Command::Clipboard{epoch,text,paste}=>{
                        let (handle,info)=current(&owner,&session,epoch)?;if !visible||!info.clipboard_enabled||info.capabilities&vnt_proto::CAP_TEXT==0||info.view_only||!handle.control_available(){return Err("当前会话不能同步剪贴板".into());}
                        if let Some(text)=text {if text.len()>vnt_proto::control::MAX_CLIPBOARD_TEXT{return Err("文本超过协议上限".into());}
                            if paste {handle.paste_text(text)?;} else {handle.control_tx.try_send(ControlMessage::ClipboardText(pb::ClipboardText{text})).map_err(|_|"剪贴板通道拥塞")?;}
                        }else if let Some(text)=clipboard.latest(){owner.callback.emit_json("client://clipboard",json!({"epoch":epoch,"text":text}).to_string());}else{return Err("远端尚未发布文本，请先在远端复制".into());}
                    }
                    Command::Sas{epoch}=>{let (handle,info)=current(&owner,&session,epoch)?;if visible&&!info.view_only{handle.send_sas()?;}}
                }Ok(())}.await;
                if let Err(reason)=result{owner.callback.emit_json("client://error",json!({"reason":reason,"epoch":owner.epoch.load(Ordering::Acquire)}).to_string());}
            },
            incoming=links.next_incoming()=>{drop(incoming);},
            _ = tick.tick()=>{
                if let Some((handle,_))=&session {
                    if visible&&last_key.elapsed()>=Duration::from_millis(500)&&owner.platform.keyframe_needed(){let _=request_keyframe(handle);last_key=Instant::now();}
                    let state=handle.screens.lock().unwrap().clone();
                    if handle.control_available(){for screen in &state.screens{let background=!visible||screen.stream_id!=state.active_stream_id;let value=(screen.generation,background);if throttles.get(&screen.stream_id)!=Some(&value)&&handle.control_tx.try_send(vnt_proto::screen::wrap(screen.stream_id,screen.generation,ControlMessage::ScreenThrottle(pb::ScreenThrottle{background}))).is_ok(){throttles.insert(screen.stream_id,value);}}}else{throttles.clear();}
                }
                if last_report.elapsed()>=Duration::from_secs(1){last_report=Instant::now();let mut stats=owner.platform.stats();stats["epoch"]=owner.epoch.load(Ordering::Acquire).into();owner.callback.emit_json("client://renderStats",stats.to_string());owner.callback.emit_json("client://networks",serde_json::to_string(&links.snapshot().await).unwrap());}
            }
        }
    }
    pending.cancel();
    session.take();
    owner.platform.end();

    links.stop().await;
    owner.stopped.cancel();
}
fn current<'a>(
    owner: &Controller,
    session: &'a Option<(ClientHandle, ClientSessionInfo)>,
    epoch: u64,
) -> Result<(&'a ClientHandle, &'a ClientSessionInfo), String> {
    if owner.epoch.load(Ordering::Acquire) != epoch {
        return Err("会话已变化".into());
    }
    session
        .as_ref()
        .map(|(h, i)| (h, i))
        .ok_or_else(|| "尚未连接".into())
}
fn request_keyframe(handle: &ClientHandle) -> Result<(), String> {
    let state = handle.screens.lock().unwrap();
    let s = state
        .screens
        .iter()
        .find(|s| s.stream_id == state.active_stream_id)
        .ok_or("未选择屏幕")?;
    handle
        .control_tx
        .try_send(vnt_proto::screen::wrap(
            s.stream_id,
            s.generation,
            ControlMessage::RequestKeyframe,
        ))
        .map_err(|_| "控制通道拥塞".into())
}
pub fn decode_input(bytes: &[u8]) -> Result<Vec<InputArg>, String> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(24) || bytes.len() > 64 * 24 {
        return Err("输入缓冲格式无效".into());
    }
    let mut events = Vec::with_capacity(bytes.len() / 24);
    for r in bytes.as_chunks::<24>().0 {
        let i = |n: usize| i32::from_le_bytes(r[n..n + 4].try_into().unwrap());
        let f = |n: usize| f32::from_le_bytes(r[n..n + 4].try_into().unwrap());
        let event = match i(0) {
            0 if f(16).is_finite()
                && f(20).is_finite()
                && (0.0..=1.0).contains(&f(16))
                && (0.0..=1.0).contains(&f(20)) =>
            {
                InputArg::MouseMove { x: f(16), y: f(20) }
            }
            1 if (1..=5).contains(&i(4)) && (0..=1).contains(&i(8)) => InputArg::MouseButton {
                button: i(4) as u8,
                down: i(8) != 0,
            },
            2 if f(16).is_finite()
                && f(20).is_finite()
                && f(16).abs() <= 100.0
                && f(20).abs() <= 100.0 =>
            {
                InputArg::Wheel {
                    dx: f(16),
                    dy: f(20),
                }
            }
            3 if (1..=255).contains(&i(4))
                && (0..=1).contains(&i(8))
                && (0..=1).contains(&i(12)) =>
            {
                InputArg::Key {
                    scancode: i(4) as u16,
                    extended: i(8) != 0,
                    down: i(12) != 0,
                }
            }
            _ => return Err("无效的键鼠输入".into()),
        };
        events.push(event);
    }
    Ok(events)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{atomic::AtomicUsize, Mutex};

    #[test]
    fn device_overrides_and_decoder_policy_are_shared_by_mobile_adapters() {
        let device: DeviceRequest = serde_json::from_value(json!({
            "connection":{"host":"127.0.0.1","port":29875,"controllerPixels":[2400,1080],"quality":{"width":640,"height":360,"fps":60}},
            "settings":{"width":2560,"fps":120,"hardwareDecode":false},
            "decoders":[
                {"codec":"hevc","name":"hardware-hevc","hardware":true,"maxWidth":3840,"maxHeight":2160,"maxFps":120},
                {"codec":"h264","name":"software-h264","hardware":false,"maxWidth":1920,"maxHeight":1080,"maxFps":60}
            ]
        })).unwrap();
        let mut request = device_request(device).unwrap();
        assert_eq!(request.params.bitrate_kbps, 16000);
        choices(&mut request).unwrap();
        let display = request.params.virtual_display.as_ref().unwrap();
        assert_eq!(display.mode, "auto");
        assert_eq!(
            (display.width, display.height, display.hz),
            (2400, 1080, 60)
        );
        assert_eq!(request.params.codecs, vec!["hevc"]);
        assert_eq!(request.params.hardware_codecs, request.params.codecs);
        assert_eq!(request.decoders.len(), 1);
        assert_eq!(
            (
                request.params.target_width,
                request.params.target_height,
                request.params.fps
            ),
            (640, 360, 60)
        );
    }

    #[derive(Default)]
    struct Events(Mutex<Vec<String>>);
    impl EventSink for Events {
        fn emit_json(&self, event: &str, _: String) {
            self.0.lock().unwrap().push(event.into());
        }
    }
    #[derive(Default)]
    struct Platform {
        ends: AtomicUsize,
        fail_decoder: bool,
    }
    impl NativePlatform for Platform {
        fn begin(&self, _: u64, choices: Vec<DecoderChoice>, events: Arc<dyn EventSink>) {
            if self.fail_decoder {
                events.emit_json("client://connected", json!({"screens":[]}).to_string());
                events.emit_json(
                    "client://decoderFailed",
                    json!({"name":choices[0].name, "reason":"解码输入缓冲停滞"}).to_string(),
                );
            }
        }
        fn outputs(&self, _: u64) -> vnt_client::platform::Outputs {
            panic!("no connection requested")
        }
        fn end(&self) {
            self.ends.fetch_add(1, Ordering::SeqCst);
        }
        fn foreground(&self, _: bool) {}
        fn reset(&self) {}
        fn keyframe_needed(&self) -> bool {
            false
        }
        fn stats(&self) -> Value {
            json!({})
        }
    }
    #[test]
    fn obsolete_decoder_and_close_callbacks_cannot_affect_replacement() {
        let callback = Arc::new(Events::default());
        let (internal, mut replies) = mpsc::unbounded_channel();
        let epoch = Arc::new(AtomicU64::new(2));
        let events = ScopedEvents {
            callback: callback.clone(),
            epoch: epoch.clone(),
            expected: 1,
            internal,
        };
        events.emit_json("client://decoderFailed", json!({"name":"old"}).to_string());
        events.emit_json("client://closed", json!({}).to_string());
        assert!(callback.0.lock().unwrap().is_empty());
        assert!(replies.try_recv().is_err());
        epoch.store(1, Ordering::Release);
        events.emit_json("client://closed", json!({}).to_string());
        assert_eq!(*callback.0.lock().unwrap(), vec!["client://closed"]);
        assert!(matches!(replies.try_recv(), Ok(Internal::Closed(1))));
    }
    #[tokio::test]
    async fn exhausted_decoders_close_the_last_connected_epoch() {
        let directory = tempfile::tempdir().unwrap();
        let links = Arc::new(ServerLinks::new(&directory.path().join("identity")).unwrap());
        let platform = Arc::new(Platform {
            fail_decoder: true,
            ..Default::default()
        });
        let events = Arc::new(Events::default());
        let owner = Controller::new(links, platform, events.clone());
        let connect = json!({
            "op":"connectDevice", "connection":{"host":"127.0.0.1","port":29875},
            "decoders":[
                {"codec":"hevc","name":"hw-hevc","hardware":true,"maxWidth":1920,"maxHeight":1080,"maxFps":60},
                {"codec":"h264","name":"hw-avc","hardware":true,"maxWidth":1920,"maxHeight":1080,"maxFps":60},
                {"codec":"h264","name":"sw","hardware":false,"maxWidth":1920,"maxHeight":1080,"maxFps":30}
            ]
        });
        owner.command_json(&connect.to_string()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !events
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|e| e == "client://closed")
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let state = owner.state.lock().unwrap().clone();
        owner.close();
        owner.closed().await;
        assert_eq!(state.phase, crate::model::Phase::Closed);
        assert!(state.info.is_none());
        assert_eq!(state.status, "解码输入缓冲停滞");
        let recorded = events.0.lock().unwrap();
        assert_eq!(
            recorded
                .iter()
                .filter(|e| *e == "client://fallback")
                .count(),
            1
        );
        assert_eq!(
            recorded
                .iter()
                .filter(|e| *e == "client://connecting")
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn workspace_validation_is_synchronous_and_does_not_reconfigure_networks() {
        let directory = tempfile::tempdir().unwrap();
        let links = Arc::new(ServerLinks::new(&directory.path().join("identity")).unwrap());
        let owner = Controller::new(
            links,
            Arc::new(Platform::default()),
            Arc::new(Events::default()),
        );
        assert!(owner.command_json(r#"{"op":"validateWorkspace","config":{"profiles":[{"id":"bad","servers":[],"enabled":false}]}}"#).is_err());
        for _ in 0..256 {
            owner
                .command_json(r#"{"op":"validateWorkspace","config":{}}"#)
                .unwrap();
        }
        assert!(!owner.cancel.is_cancelled());
        owner.close();
        tokio::time::timeout(Duration::from_secs(2), owner.closed())
            .await
            .unwrap();
    }
    #[tokio::test]
    async fn shutdown_waits_for_platform_end_and_rejects_further_commands() {
        let directory = tempfile::tempdir().unwrap();
        let links = Arc::new(ServerLinks::new(&directory.path().join("identity")).unwrap());
        let platform = Arc::new(Platform::default());
        let owner = Controller::new(links, platform.clone(), Arc::new(Events::default()));
        owner.close();
        tokio::time::timeout(Duration::from_secs(2), owner.closed())
            .await
            .unwrap();
        assert_eq!(platform.ends.load(Ordering::SeqCst), 1);
        assert!(owner
            .command_json(r#"{"op":"foreground","visible":true}"#)
            .is_err());
    }
    #[tokio::test]
    async fn command_queue_overflow_cancels_actor_instead_of_losing_key_releases() {
        let directory = tempfile::tempdir().unwrap();
        let links = Arc::new(ServerLinks::new(&directory.path().join("identity")).unwrap());
        let platform = Arc::new(Platform::default());
        let owner = Controller::new(links, platform.clone(), Arc::new(Events::default()));
        for _ in 0..128 {
            owner
                .command_json(r#"{"op":"foreground","visible":true}"#)
                .unwrap();
        }
        assert!(owner
            .command_json(r#"{"op":"foreground","visible":true}"#)
            .is_err());
        tokio::time::timeout(Duration::from_secs(2), owner.closed())
            .await
            .unwrap();
        assert_eq!(platform.ends.load(Ordering::SeqCst), 1);
    }
    #[test]
    fn validates_whole_input_batch_before_enqueuing() {
        let mut b = vec![0; 24];
        b[16..20].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(decode_input(&b).is_err());
        b[16..20].copy_from_slice(&0.5f32.to_le_bytes());
        assert!(decode_input(&b).is_ok());
        b.extend([0; 23]);
        assert!(decode_input(&b).is_err());
    }
    #[test]
    fn software_only_request_fails_before_negotiation() {
        let mut request: Request = serde_json::from_value(json!({
            "params":{"host":"127.0.0.1","port":29875,"password":"","transport":"quic",
              "colorDepth":24,"showWallpaper":true,"dragFullWindows":false,"fecEnabled":true,
              "resolutionMode":"scale","targetWidth":1920,"targetHeight":1080,"fps":60,
              "bitrateKbps":8000,"codecs":["h264"],"hardwareCodecs":[],"clipboardEnabled":true,"audioEnabled":true},
            "decoders":[
              {"codec":"av1","name":"software-av1","hardware":false,"maxWidth":1920,"maxHeight":1080,"maxFps":60},
              {"codec":"h264","name":"software-avc","hardware":false,"maxWidth":1920,"maxHeight":1080,"maxFps":60}]
        })).unwrap();
        assert!(choices(&mut request).unwrap_err().contains("硬件解码器"));
        assert!(request.decoders.is_empty());
    }
}
