use super::*;
use tokio::sync::oneshot;

struct Fixture {
    client: Channel,
    task: tokio::task::JoinHandle<Result<(), String>>,
    initial: pb::ScreensState,
    started: Option<oneshot::Receiver<()>>,
    release: Option<oneshot::Sender<()>>,
    received: Arc<std::sync::Mutex<Vec<Msg>>>,
    _updates: mpsc::Sender<Msg>,
}

impl Fixture {
    async fn start() -> Self {
        let monitor = vnt_capture::synthetic_monitor(0, 100, 100);
        let mut config = AppConfig::initial(std::slice::from_ref(&monitor));
        config.allow_control = true;
        config.virtual_display = true;
        let hello = pb::Hello {
            system: vnt_proto::system::local() as i32,
            desktop_effects: Some(Default::default()),
            color_depth: 16,
            transport: 2,
            codecs: vec![pb::Codec::H264 as i32],
            fps: 15,
            bitrate_kbps: 2000,
            capabilities: vnt_proto::CAP_VIRTUAL,
            ..Default::default()
        };
        let (mut display, targets) =
            crate::virtual_display::Session::prepare(&config, &hello, &[monitor], true, false)
                .await
                .unwrap();
        let (started, wait) = oneshot::channel();
        let (release, blocked) = oneshot::channel();
        display.test_change_wait = Some((started, blocked));
        let received = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recording = received.clone();
        let open: Open = Arc::new(move |_, _| {
            let received = recording.clone();
            Box::pin(async move {
                let (channel, mut peer) = vnt_net::session::local_pair();
                let task = tokio::spawn(async move {
                    while let Ok(Some(message)) = peer.recv().await {
                        received.lock().unwrap().push(message.clone());
                        if let Msg::Ping(ping) = message {
                            let _ = peer
                                .send_owned(Msg::Pong(pb::Pong {
                                    timestamp_ms: ping.timestamp_ms,
                                }))
                                .await;
                        }
                    }
                });
                Ok(Backend {
                    channel,
                    task,
                    welcome: pb::Welcome {
                        width: 100,
                        height: 100,
                        fps: 15,
                        codec: pb::Codec::H264 as i32,
                        ..Default::default()
                    },
                })
            })
        });
        let (mut client, host) = vnt_net::session::local_pair();
        let (updates, rx) = mpsc::channel(1);
        updates
            .send(Msg::Welcome(Default::default()))
            .await
            .unwrap();
        let task = tokio::spawn(serve(
            host,
            hello,
            targets,
            open,
            Transport {
                display,
                browser: false,
                moves: None,
                session_id: 1,
                udp: None,
                peer: Arc::new(RwLock::new(None)),
                updates: rx,
                cancel: CancellationToken::new(),
                started: Arc::new(|_| {}),
            },
        ));
        let initial = loop {
            let message = tokio::time::timeout(Duration::from_secs(2), client.recv())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            if let Msg::ScreensState(state) = message {
                break state;
            }
        };
        Self {
            client,
            task,
            initial,
            started: Some(wait),
            release: Some(release),
            received,
            _updates: updates,
        }
    }

    async fn begin_change(&mut self) {
        self.client
            .send_owned(Msg::ScreenCommand(pb::ScreenCommand {
                action: pb::screen_command::Action::Virtual as i32,
                revision: self.initial.revision,
                virtual_display: Some(pb::VirtualDisplay {
                    mode: "extend".into(),
                    width: 1920,
                    height: 1080,
                    hz: 60,
                    hi_dpi: false,
                }),
                ..Default::default()
            }))
            .await
            .unwrap();
        self.started.take().unwrap().await.unwrap();
    }

    async fn recv_until(&mut self, predicate: impl Fn(&Msg) -> bool) -> Msg {
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let message = self.client.recv().await.unwrap().unwrap();
                if predicate(&message) {
                    return message;
                }
            }
        })
        .await
        .expect("control messages must remain responsive during a display change")
    }

    async fn control_state(&mut self, available: bool, synchronizing: bool) {
        self.client
            .send_owned(Msg::TransportState(pb::TransportState {
                kind: pb::ChannelKind::ChannelControl as i32,
                available,
                synchronizing,
                ..Default::default()
            }))
            .await
            .unwrap();
        self.heartbeat().await;
    }

    async fn heartbeat(&mut self) {
        self.client
            .send_owned(Msg::Ping(pb::Ping { timestamp_ms: 105 }))
            .await
            .unwrap();
        self.recv_until(|message| matches!(message, Msg::Pong(pong) if pong.timestamp_ms == 105))
            .await;
    }
}

#[tokio::test(start_paused = true)]
async fn slow_virtual_display_change_keeps_heartbeats_and_rejects_stale_input() {
    let mut fixture = Fixture::start().await;
    fixture.begin_change().await;
    let initial = &fixture.initial;
    let mut input = screen::wrap(
        initial.active_stream_id,
        initial.screens[0].generation,
        Msg::InputEvent(pb::InputEvent {
            ev: Some(pb::input_event::Ev::Key(pb::KeyEvent {
                scancode: 30,
                down: true,
                extended: false,
            })),
            order: Some(pb::InputOrder {
                sequence: 1,
                ..Default::default()
            }),
        }),
    );
    if let Msg::ScreenPacket(packet) = &mut input {
        packet.revision = initial.revision;
    }
    fixture.client.send_owned(input).await.unwrap();
    fixture
        .client
        .send_owned(Msg::Ping(pb::Ping { timestamp_ms: 73 }))
        .await
        .unwrap();
    fixture
        .recv_until(|message| matches!(message, Msg::Pong(pong) if pong.timestamp_ms == 73))
        .await;
    fixture
        .client
        .send_owned(Msg::ScreenCommand(pb::ScreenCommand {
            action: pb::screen_command::Action::Virtual as i32,
            revision: fixture.initial.revision,
            virtual_display: Some(pb::VirtualDisplay {
                mode: "off".into(),
                ..Default::default()
            }),
            ..Default::default()
        }))
        .await
        .unwrap();
    fixture.recv_until(|message| matches!(message, Msg::ScreensState(state) if state.display_error.contains("正在切换虚拟屏"))).await;
    fixture.release.take().unwrap().send(()).unwrap();
    fixture.recv_until(|message| matches!(message, Msg::ScreensState(state) if state.display_error.contains("测试显示器尚未发布"))).await;
    let Msg::ScreensState(current)=fixture.recv_until(|message| matches!(message, Msg::ScreensState(state) if state.revision > 1 && state.screens.iter().any(|screen| screen.available))).await else {unreachable!()};
    assert!(
        !fixture
            .received
            .lock()
            .unwrap()
            .iter()
            .any(|message| matches!(message, Msg::InputEvent(_))),
        "input from the old display revision must never be replayed"
    );
    let mut input = screen::wrap(
        current.active_stream_id,
        current.screens[0].generation,
        Msg::InputEvent(pb::InputEvent {
            ev: Some(pb::input_event::Ev::Key(pb::KeyEvent {
                scancode: 31,
                down: true,
                extended: false,
            })),
            order: Some(pb::InputOrder {
                sequence: 1,
                ..Default::default()
            }),
        }),
    );
    if let Msg::ScreenPacket(packet) = &mut input {
        packet.revision = current.revision;
    }
    fixture.client.send_owned(input).await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if fixture
                .received
                .lock()
                .unwrap()
                .iter()
                .any(|message| matches!(message, Msg::InputEvent(_)))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the recovered current screen must accept fresh input");
    fixture
        .client
        .send_owned(Msg::SessionEnd(Default::default()))
        .await
        .unwrap();
    fixture.task.await.unwrap().unwrap();
}

#[tokio::test(start_paused = true)]
async fn slow_virtual_display_change_allows_explicit_disconnect() {
    let mut fixture = Fixture::start().await;
    fixture.begin_change().await;
    fixture
        .client
        .send_owned(Msg::SessionEnd(Default::default()))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), fixture.task)
        .await
        .expect("disconnect must not wait for the display backend")
        .unwrap()
        .unwrap();
    assert!(
        fixture.release.take().unwrap().send(()).is_err(),
        "the pending operation must have been cancelled"
    );
}

#[tokio::test(start_paused = true)]
async fn control_loss_expires_display_change_despite_repeated_status_and_heartbeats() {
    let mut fixture = Fixture::start().await;
    fixture.begin_change().await;
    fixture.control_state(false, false).await;
    tokio::time::advance(Duration::from_secs(8)).await;
    fixture.control_state(false, false).await;
    tokio::time::advance(Duration::from_secs(6)).await;
    fixture.heartbeat().await;
    assert!(!fixture.task.is_finished());
    tokio::time::timeout(Duration::from_millis(1100), fixture.task)
        .await
        .expect("display recovery must expire 15 seconds after the first control loss")
        .unwrap()
        .unwrap();
    assert!(fixture.release.take().unwrap().send(()).is_err());
}

#[tokio::test(start_paused = true)]
async fn synchronized_control_recovery_cancels_and_restarts_display_grace() {
    let mut fixture = Fixture::start().await;
    fixture.begin_change().await;
    fixture.control_state(false, false).await;
    tokio::time::advance(Duration::from_secs(14)).await;
    fixture.control_state(true, false).await;
    tokio::time::advance(Duration::from_secs(2)).await;
    fixture.heartbeat().await;
    assert!(!fixture.task.is_finished());
    fixture.control_state(false, false).await;
    tokio::time::advance(Duration::from_secs(14)).await;
    fixture.heartbeat().await;
    assert!(!fixture.task.is_finished());
    tokio::time::timeout(Duration::from_millis(1100), fixture.task)
        .await
        .expect("a second loss must receive its own 15-second grace")
        .unwrap()
        .unwrap();
    assert!(fixture.release.take().unwrap().send(()).is_err());
}

#[tokio::test(start_paused = true)]
async fn control_synchronization_does_not_complete_display_recovery() {
    let mut fixture = Fixture::start().await;
    fixture.begin_change().await;
    fixture.control_state(false, false).await;
    tokio::time::advance(Duration::from_secs(14)).await;
    fixture.control_state(true, true).await;
    tokio::time::timeout(Duration::from_millis(1100), fixture.task)
        .await
        .expect("an attached control socket must synchronize before cancelling the deadline")
        .unwrap()
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn control_loss_without_display_topology_keeps_normal_session_recovery() {
    let mut fixture = Fixture::start().await;
    fixture.control_state(false, false).await;
    for _ in 0..4 {
        tokio::time::advance(Duration::from_secs(5)).await;
        fixture.heartbeat().await;
    }
    assert!(!fixture.task.is_finished());
    fixture
        .client
        .send_owned(Msg::SessionEnd(Default::default()))
        .await
        .unwrap();
    fixture.task.await.unwrap().unwrap();
}
