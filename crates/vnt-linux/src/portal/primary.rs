//! Keep the host authorization stable while its original display session is replaced.
use super::{request, Restore, SessionGrant, Shared};
use anyhow::{ensure, Context, Result};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::watch;

static PRIMARY: Mutex<Weak<Primary>> = Mutex::new(Weak::new());

enum Phase {
    Desktop(SessionGrant),
    Virtual(Weak<Shared>),
    Restoring,
    Closed,
}
struct State {
    epoch: u64,
    phase: Phase,
}
struct Primary {
    state: Mutex<State>,
    ended: watch::Sender<bool>,
    control: bool,
    clipboard: bool,
}

impl Primary {
    fn stop(&self) {
        let previous = {
            let mut state = self.state.lock().unwrap();
            std::mem::replace(&mut state.phase, Phase::Closed)
        };
        self.ended.send_replace(true);
        drop(previous);
    }
    fn active(&self) -> bool {
        match &self.state.lock().unwrap().phase {
            Phase::Desktop(grant) => grant.active(),
            Phase::Virtual(access) => access
                .upgrade()
                .is_some_and(|shared| shared.active.load(std::sync::atomic::Ordering::Acquire)),
            Phase::Restoring => true,
            Phase::Closed => false,
        }
    }
    fn watch(this: &Arc<Self>, epoch: u64, virtual_source: bool, mut ended: watch::Receiver<bool>) {
        let weak = Arc::downgrade(this);
        tokio::spawn(async move {
            let _ = ended.wait_for(|closed| *closed).await;
            let Some(primary) = weak.upgrade() else {
                return;
            };
            let previous = {
                let mut state = primary.state.lock().unwrap();
                if state.epoch == epoch
                    && matches!(
                        (&state.phase, virtual_source),
                        (Phase::Desktop(_), false) | (Phase::Virtual(_), true)
                    )
                {
                    Some(std::mem::replace(&mut state.phase, Phase::Closed))
                } else {
                    None
                }
            };
            if let Some(previous) = previous {
                primary.ended.send_replace(true);
                drop(previous);
            }
        });
    }
}

pub struct Grant(Arc<Primary>);
impl Grant {
    pub fn revoked(&self) -> watch::Receiver<bool> {
        self.0.ended.subscribe()
    }
    pub fn control(&self) -> bool {
        self.0.control
    }
    pub fn clipboard(&self) -> bool {
        self.0.clipboard
    }
    pub fn active(&self) -> bool {
        self.0.active()
    }
}
impl Drop for Grant {
    fn drop(&mut self) {
        self.0.stop();
    }
}

pub(super) fn authorize(grant: SessionGrant) -> Result<Grant> {
    let mut slot = PRIMARY.lock().unwrap();
    ensure!(
        !slot.upgrade().is_some_and(|primary| primary.active()),
        "当前图形会话正在共享"
    );
    let grant = attach(grant);
    *slot = Arc::downgrade(&grant.0);
    Ok(grant)
}

fn attach(grant: SessionGrant) -> Grant {
    let ended = grant.revoked();
    let primary = Arc::new(Primary {
        control: grant.control(),
        clipboard: grant.clipboard(),
        state: Mutex::new(State {
            epoch: 0,
            phase: Phase::Desktop(grant),
        }),
        ended: watch::channel(false).0,
    });
    Primary::watch(&primary, 0, false, ended);
    Grant(primary)
}

pub(super) fn permissions() -> (bool, bool) {
    let Some(primary) = PRIMARY.lock().unwrap().upgrade() else {
        return (false, false);
    };
    let state = primary.state.lock().unwrap();
    match &state.phase {
        Phase::Virtual(access) => access
            .upgrade()
            .filter(|shared| shared.active.load(std::sync::atomic::Ordering::Acquire))
            .map(|shared| (shared.input.is_some(), shared.text.is_some()))
            .unwrap_or_default(),
        _ => (false, false),
    }
}

pub(crate) struct Handoff {
    primary: Arc<Primary>,
    epoch: u64,
    restore: Option<Restore>,
    finished: bool,
}

impl Handoff {
    pub(crate) async fn begin(target: &SessionGrant) -> Result<Option<Self>> {
        let Some(primary) = PRIMARY.lock().unwrap().upgrade() else {
            return Ok(None);
        };
        Self::begin_for(primary, target).await.map(Some)
    }

    async fn begin_for(primary: Arc<Primary>, target: &SessionGrant) -> Result<Self> {
        ensure!(target.active(), "虚拟屏授权已撤销");
        let (original, epoch) = {
            let mut state = primary.state.lock().unwrap();
            ensure!(
                matches!(&state.phase, Phase::Desktop(grant) if grant.active()),
                "原屏授权不可交接"
            );
            let Phase::Desktop(original) = std::mem::replace(
                &mut state.phase,
                Phase::Virtual(Arc::downgrade(&target.shared)),
            ) else {
                unreachable!()
            };
            state.epoch += 1;
            (original, state.epoch)
        };
        let mut handoff = Self {
            primary,
            epoch,
            restore: None,
            finished: false,
        };
        Primary::watch(&handoff.primary, epoch, true, target.revoked());
        handoff.restore = Some(original.close_confirmed().await?);
        ensure!(handoff.primary.active(), "采集交接期间授权已撤销");
        Ok(handoff)
    }

    pub(crate) async fn resume(mut self, target: SessionGrant) -> Result<()> {
        {
            let mut state = self.primary.state.lock().unwrap();
            ensure!(
                state.epoch == self.epoch && matches!(state.phase, Phase::Virtual(_)),
                "采集交接已结束"
            );
            state.phase = Phase::Restoring;
        }
        // Restore the native layout before this call. Close the virtual session
        // before any new permission prompt so it cannot retain the old topology.
        target.close_confirmed().await?;
        let restore = self.restore.take().context("缺少原屏恢复参数")?;
        let grant = tokio::time::timeout(
            Duration::from_secs(60),
            request(
                restore.control,
                restore.clipboard,
                None,
                restore.token.as_deref(),
            ),
        )
        .await
        .context("恢复原屏共享授权超时")??;
        ensure!(grant.active(), "原屏共享授权已撤销");
        let ended = grant.revoked();
        let epoch = {
            let mut state = self.primary.state.lock().unwrap();
            ensure!(
                state.epoch == self.epoch && matches!(state.phase, Phase::Restoring),
                "原屏恢复期间共享已结束"
            );
            state.epoch += 1;
            state.phase = Phase::Desktop(grant);
            state.epoch
        };
        Primary::watch(&self.primary, epoch, false, ended);
        self.finished = true;
        Ok(())
    }
}
impl Drop for Handoff {
    fn drop(&mut self) {
        if !self.finished {
            self.primary.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::portal::{Close, Restore};
    use std::sync::atomic::AtomicBool;
    use tokio::sync::oneshot;

    fn session() -> (SessionGrant, oneshot::Receiver<Close>, Arc<Shared>) {
        let shared = Arc::new(Shared {
            sources: Vec::new(),
            embedded: false,
            active: AtomicBool::new(true),
            ended: watch::channel(false).0,
            input: None,
            text: None,
        });
        let (close, receive) = oneshot::channel();
        (
            SessionGrant {
                shared: shared.clone(),
                close: Some(close),
                restore: Restore::default(),
            },
            receive,
            shared,
        )
    }

    async fn pending_handoff() -> (
        Grant,
        tokio::task::JoinHandle<Result<(Handoff, SessionGrant)>>,
        oneshot::Sender<Result<(), String>>,
        Arc<Shared>,
    ) {
        let (original, receive, original_access) = session();
        let host = attach(original);
        let (target, target_receive, target_access) = session();
        let primary = host.0.clone();
        let pending = tokio::spawn(async move {
            // Retain the fake Portal receiver for the entire operation.
            let _receive = target_receive;
            let handoff = Handoff::begin_for(primary, &target).await?;
            Ok((handoff, target))
        });
        let Close::Handoff(done) = receive.await.unwrap() else {
            panic!("missing explicit close")
        };
        original_access.revoke();
        (host, pending, done, target_access)
    }

    #[tokio::test]
    async fn confirmed_own_close_keeps_the_authorized_virtual_session_alive() {
        let (host, pending, done, _target_access) = pending_handoff().await;
        assert!(!pending.is_finished());
        assert!(host.active());
        done.send(Ok(())).unwrap();
        let (handoff, target) = pending.await.unwrap().unwrap();
        tokio::task::yield_now().await;
        assert!(host.active());
        assert!(!*host.revoked().borrow());
        drop(handoff);
        assert!(!host.active());
        assert!(*host.revoked().borrow());
        drop(target);
    }

    #[tokio::test]
    async fn actual_virtual_revocation_during_the_close_handshake_stops_the_host() {
        let (host, pending, done, target) = pending_handoff().await;
        target.revoke();
        host.revoked().wait_for(|ended| *ended).await.unwrap();
        done.send(Ok(())).unwrap();
        assert!(pending.await.unwrap().is_err());
        assert!(!host.active());
    }

    #[tokio::test]
    async fn missing_close_acknowledgement_cannot_be_treated_as_a_handoff() {
        let (host, pending, done, _target) = pending_handoff().await;
        drop(done);
        assert!(pending.await.unwrap().is_err());
        assert!(!host.active());
        assert!(*host.revoked().borrow());
    }

    #[tokio::test]
    async fn cancelled_handoff_fails_closed() {
        let (host, pending, _done, _target) = pending_handoff().await;
        pending.abort();
        assert!(pending.await.err().unwrap().is_cancelled());
        assert!(!host.active());
        assert!(*host.revoked().borrow());
    }

    #[tokio::test]
    async fn ordinary_source_revocation_still_stops_sharing() {
        let (original, _receive, access) = session();
        let host = attach(original);
        access.revoke();
        host.revoked().wait_for(|ended| *ended).await.unwrap();
        assert!(!host.active());
    }

    #[tokio::test]
    async fn host_shutdown_prevents_a_pending_handoff_from_reauthorizing() {
        let (host, pending, done, _target) = pending_handoff().await;
        done.send(Ok(())).unwrap();
        let (handoff, target) = pending.await.unwrap().unwrap();
        let primary = host.0.clone();
        drop(host);
        assert!(handoff.resume(target).await.is_err());
        assert!(!primary.active());
    }
}
