//! Encoded frames remain in native memory. Only decoded GPU surfaces cross into Android UI.
use crate::queue::{Frame, PtsClock, VideoQueue, MAX_QUEUE_AGE};
use std::{
    collections::HashMap,
    sync::{Arc, Condvar, Mutex},
    thread::JoinHandle,
    time::{Duration, Instant},
};
use vnt_client::bridge::{BridgeMsg, MediaSink};
pub use vnt_mobile::platform::DecoderChoice;
use vnt_proto::EventSink;
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub codec: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub csd: Vec<u8>,
    pub generation: u32,
}
#[cfg(target_os = "android")]
pub struct Window(pub *mut ndk_sys::ANativeWindow);
#[cfg(not(target_os = "android"))]
pub struct Window(pub usize);
// ANativeWindow is reference counted and supports access from the decoder thread.
unsafe impl Send for Window {}
unsafe impl Sync for Window {}
impl Clone for Window {
    fn clone(&self) -> Self {
        #[cfg(target_os = "android")]
        unsafe {
            ndk_sys::ANativeWindow_acquire(self.0);
        }
        Self(self.0)
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        #[cfg(target_os = "android")]
        unsafe {
            ndk_sys::ANativeWindow_release(self.0);
        }
    }
}
struct State {
    epoch: u64,
    active: u32,
    configs: HashMap<u32, Config>,
    choices: Vec<DecoderChoice>,
    queue: VideoQueue,
    window: Option<Window>,
    visible: bool,
    revision: u64,
    stop: bool,
    event: Option<Arc<dyn EventSink>>,
    rendered: u32,
    frames_total: u64,
    decode_us: u64,
    queue_us: u64,
    failed: bool,
    stalls: u32,
}
impl State {
    // A new decode target has its own retry budget. Recovery also advances
    // revision, but must keep counting consecutive stalls on the same target.
    fn replace_target(&mut self) {
        self.queue.reset();
        self.failed = false;
        self.stalls = 0;
        self.revision += 1;
    }
}
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    sdk: u32,
}
pub struct Renderer {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<()>>>,
}
pub struct Sink {
    pub renderer: Arc<Renderer>,
    pub epoch: u64,
}
impl Renderer {
    pub fn new(sdk: u32) -> Arc<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                epoch: 0,
                active: 0,
                configs: HashMap::new(),
                choices: Vec::new(),
                queue: VideoQueue::default(),
                window: None,
                visible: true,
                revision: 0,
                stop: false,
                event: None,
                rendered: 0,
                frames_total: 0,
                decode_us: 0,
                queue_us: 0,
                failed: false,
                stalls: 0,
            }),
            wake: Condvar::new(),
            sdk,
        });
        let owned = shared.clone();
        let worker = std::thread::Builder::new()
            .name("vnt-video".into())
            .spawn(move || run(owned))
            .expect("decoder thread");
        Arc::new(Self {
            shared,
            worker: Mutex::new(Some(worker)),
        })
    }
    pub fn begin(&self, epoch: u64, choices: Vec<DecoderChoice>, event: Arc<dyn EventSink>) {
        let mut s = self.shared.state.lock().unwrap();
        s.epoch = epoch;
        s.rendered = 0;
        s.frames_total = 0;
        s.queue_us = 0;
        s.decode_us = 0;
        s.choices = choices;
        s.event = Some(event);
        s.configs.clear();
        s.active = 0;
        s.replace_target();
        self.shared.wake.notify_all();
    }
    #[cfg(any(target_os = "android", test))]
    pub fn surface(&self, window: Option<Window>) {
        let mut s = self.shared.state.lock().unwrap();
        // A SurfaceView layout/zoom callback can refer to the same native window.
        // Drop the newly acquired duplicate reference without resetting the decoder.
        if s.window.as_ref().map(|w| w.0) == window.as_ref().map(|w| w.0) {
            return;
        }
        s.window = window;
        s.replace_target();
        self.shared.wake.notify_all();
    }
    pub fn foreground(&self, visible: bool) {
        let mut s = self.shared.state.lock().unwrap();
        if s.visible == visible {
            return;
        }
        s.visible = visible;
        s.queue.reset();
        s.revision += 1;
        self.shared.wake.notify_all();
    }
    pub fn reset(&self) {
        let mut s = self.shared.state.lock().unwrap();
        s.queue.reset();
        s.revision += 1;
        self.shared.wake.notify_all();
    }
    pub fn keyframe_needed(&self) -> bool {
        // The actor rate-limits requests. Retry a lost request until a usable
        // keyframe actually arrives, including after a local queue discontinuity.
        let s = self.shared.state.lock().unwrap();
        s.visible
            && !s.failed
            && s.window.is_some()
            && s.configs.contains_key(&s.active)
            && s.queue.waiting_for_keyframe()
    }
    pub fn stats(&self) -> serde_json::Value {
        let mut s = self.shared.state.lock().unwrap();
        let count = s.rendered.max(1) as u64;
        let v = serde_json::json!({"renderFps":s.rendered,"framesTotal":s.frames_total,"decodeMs":s.decode_us as f64/count as f64/1000.0,"queueMs":s.queue_us as f64/count as f64/1000.0,"queueLength":s.queue.len(),"queueResets":s.queue.resets});
        s.rendered = 0;
        s.decode_us = 0;
        s.queue_us = 0;
        v
    }
    pub fn end(&self) {
        let mut s = self.shared.state.lock().unwrap();
        s.epoch = 0;
        s.active = 0;
        s.queue.reset();
        s.configs.clear();
        s.event = None;
        s.revision += 1;
        self.shared.wake.notify_all();
    }
}
impl Drop for Renderer {
    fn drop(&mut self) {
        self.shared.state.lock().unwrap().stop = true;
        self.shared.wake.notify_all();
        if let Some(w) = self.worker.get_mut().unwrap().take() {
            let _ = w.join();
        }
    }
}
impl MediaSink for Sink {
    fn send(&self, message: BridgeMsg) {
        let mut s = self.renderer.shared.state.lock().unwrap();
        if s.epoch != self.epoch {
            return;
        }
        match message {
            BridgeMsg::Video {
                stream_id,
                generation,
                keyframe,
                pts_ms,
                data,
                ..
            } => {
                if !s.visible
                    || s.window.is_none()
                    || s.active != stream_id
                    || s.failed
                    || !s
                        .configs
                        .get(&stream_id)
                        .is_some_and(|c| c.generation == generation)
                {
                    return;
                }
                s.queue.push(Frame {
                    keyframe,
                    pts_ms,
                    data,
                    received: Instant::now(),
                });
            }
            BridgeMsg::Text(text) => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                    match v["type"].as_str().unwrap_or("") {
                        "screensState" => {
                            update_screens(&mut s, &v);
                        }
                        "streamInfo" => {
                            update_config(&mut s, &v);
                        }
                        "transportState" => {
                            if v["kind"] == 2 || v["kind"] == 0 {
                                s.queue.reset();
                                s.revision += 1;
                            }
                        }
                        "desktopState" => {
                            s.queue.reset();
                            s.revision += 1;
                        }
                        _ => {}
                    }
                }
                let event = s.event.clone();
                drop(s);
                if let Some(event) = event {
                    event.emit_json("client://media", text);
                }
                self.renderer.shared.wake.notify_all();
                return;
            }
        }
        self.renderer.shared.wake.notify_all();
    }
}
fn update_screens(s: &mut State, v: &serde_json::Value) {
    let selected = v["activeStreamId"].as_u64().unwrap_or(0) as u32;
    let mut active = 0;
    if let Some(screens) = v["screens"].as_array() {
        for screen in screens {
            // Until capture opens, these are desktop dimensions, not encoded video.
            // Leave the decoder idle even if streamInfo arrives before readiness.
            if screen["available"] == false {
                continue;
            }
            if screen["streamId"] == selected {
                active = selected;
            }
            update_config(s, screen);
        }
    }
    if s.active != active {
        s.active = active;
        s.replace_target();
    }
}

fn update_config(s: &mut State, v: &serde_json::Value) {
    let id = v["streamId"].as_u64().unwrap_or(0) as u32;
    let width = v["width"].as_u64().unwrap_or(0) as u32;
    let height = v["height"].as_u64().unwrap_or(0) as u32;
    if id == 0 || !vnt_proto::validation::valid_video_size(width, height) {
        return;
    }
    let codec = v["codec"].as_str().unwrap_or("h264");
    let fps = v["fps"].as_u64().unwrap_or(60) as u32;
    let choice = s.choices.iter().find(|d| {
        d.hardware
            && d.codec == codec
            && d.max_width >= width
            && d.max_height >= height
            && d.max_fps >= fps
    });
    let name = choice.map(|d| d.name.clone()).unwrap_or_default();
    let generation = v["generation"].as_u64().unwrap_or(1) as u32;
    let csd = v["decoderConfig"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|n| n.as_u64().filter(|n| *n < 256).map(|n| n as u8))
                .collect()
        })
        .unwrap_or_else(|| {
            s.configs
                .get(&id)
                .filter(|c| c.generation == generation && c.codec == codec)
                .map(|c| c.csd.clone())
                .unwrap_or_default()
        });
    let config = Config {
        codec: codec.into(),
        name,
        width,
        height,
        fps,
        csd,
        generation,
    };
    if s.configs.get(&id) != Some(&config) {
        s.configs.insert(id, config);
        if s.active == id {
            s.replace_target();
        }
    }
}
fn run(shared: Arc<Shared>) {
    let mut decoder: Option<crate::decoder::Decoder> = None;
    let mut revision = u64::MAX;
    let mut queue_resets = 0;
    let mut clock = PtsClock::default();
    let mut pending: Option<Frame> = None;
    let mut input_blocked_since = None;
    let mut submitted = HashMap::<i64, (Instant, Instant)>::new();
    loop {
        let mut s = shared.state.lock().unwrap();
        if s.stop {
            break;
        }
        if s.revision != revision {
            revision = s.revision;
            queue_resets = s.queue.resets;
            pending = None;
            input_blocked_since = None;
            submitted.clear();
            clock = PtsClock::default();
            let stream_id = s.active;
            let config = s.configs.get(&stream_id).cloned();
            let window = if s.visible && !s.failed {
                s.window.clone()
            } else {
                None
            };
            let event = s.event.clone();
            drop(s);
            decoder = None;
            if let (Some(config), Some(window)) = (config, window) {
                match crate::decoder::Decoder::new(&config, window, shared.sdk) {
                    Ok(d) => {
                        decoder = Some(d);
                        if let Some(e) = event {
                            e.emit_json("client://decoder",serde_json::json!({"name":config.name,"codec":config.codec,"width":config.width,"height":config.height,"streamId":stream_id,"generation":config.generation,"decoderRevision":revision}).to_string());
                        }
                    }
                    Err(reason) => {
                        let mut s = shared.state.lock().unwrap();
                        if s.revision == revision {
                            s.failed = true;
                            s.queue.reset();
                            drop(s);
                            if let Some(e) = event {
                                e.emit_json("client://decoderFailed",serde_json::json!({"name":config.name,"codec":config.codec,"reason":reason}).to_string());
                            }
                        }
                    }
                }
            }
            continue;
        }
        let Some(d) = decoder.as_mut() else {
            drop(shared.wake.wait(s).unwrap());
            continue;
        };
        // Queue latency is not a decoder failure. Keep the configured codec and
        // Surface, but never submit an old pending delta into the new chain.
        s.queue.discard_expired(Instant::now());
        if queue_resets != s.queue.resets {
            queue_resets = s.queue.resets;
            pending = None;
            input_blocked_since = None;
            submitted.clear();
            drop(s);
            if clock.started() {
                clock = PtsClock::default();
                if let Err(reason) = d.flush() {
                    recover(&shared, revision, false, reason);
                }
            }
            continue;
        }
        if pending.is_none() {
            pending = s.queue.pop();
        }
        drop(s);
        let mut failure = None;
        let mut fatal = false;
        if let Some(frame) = pending.as_ref() {
            match d.input(
                &frame.data,
                frame.keyframe,
                clock_value(&clock, frame.pts_ms),
            ) {
                Ok(true) => {
                    input_blocked_since = None;
                    let frame = pending.take().unwrap();
                    let pts = clock.micros(frame.pts_ms);
                    submitted.insert(pts, (frame.received, Instant::now()));
                }
                Ok(false) => {
                    let blocked = input_blocked_since.get_or_insert_with(Instant::now);
                    if blocked.elapsed() > MAX_QUEUE_AGE {
                        failure = Some("解码输入缓冲停滞".to_string());
                    }
                }
                Err(e) => {
                    failure = Some(e);
                    fatal = true;
                }
            }
        }
        match d.drain() {
            Ok(timestamps) => {
                let mut s = shared.state.lock().unwrap();
                if s.revision != revision {
                    continue;
                }
                if !timestamps.is_empty() {
                    s.stalls = 0;
                }
                for pts in timestamps {
                    if let Some((received, input)) = submitted.remove(&pts) {
                        s.queue_us += input.saturating_duration_since(received).as_micros() as u64;
                        s.decode_us += input.elapsed().as_micros() as u64;
                    }
                    s.rendered += 1;
                    s.frames_total += 1;
                }
            }
            Err(e) => {
                failure = Some(e);
                fatal = true;
            }
        }
        if submitted.len() > 120 {
            failure = Some("解码输出停滞".into());
        }
        if let Some(reason) = failure {
            recover(&shared, revision, fatal, reason);
        }
        let s = shared.state.lock().unwrap();
        if s.queue.len() == 0 || pending.is_some() {
            let _ = shared
                .wake
                .wait_timeout(s, Duration::from_millis(2))
                .unwrap();
        }
    }
}
fn recover(shared: &Shared, revision: u64, fatal: bool, reason: String) {
    let mut s = shared.state.lock().unwrap();
    // Surface destruction can invalidate the old MediaCodec while the
    // replacement revision is already queued. Do not apply that stale
    // error or its retry count to the decoder for the new Surface.
    if s.revision != revision {
        return;
    }
    s.stalls += 1;
    let fatal = fatal || s.stalls >= 3;
    s.queue.reset();
    s.revision += 1;
    let event = s.event.clone();
    let config = s.configs.get(&s.active).cloned();
    if fatal {
        s.failed = true;
    }
    drop(s);
    log::warn!("Native decoder recovery: {reason}; replace={fatal}");
    if let Some(event) = event {
        if fatal {
            if let Some(c) = config {
                event.emit_json(
                    "client://decoderFailed",
                    serde_json::json!({"name":c.name,"codec":c.codec,"reason":reason}).to_string(),
                );
            }
        } else {
            event.emit_json(
                "client://videoReset",
                serde_json::json!({"reason":reason}).to_string(),
            );
        }
    }
}
// Peek without advancing the clock when the codec has not accepted the input.
fn clock_value(clock: &PtsClock, pts: u32) -> i64 {
    let mut c = clock.clone();
    c.micros(pts)
}

#[cfg(all(test, not(target_os = "android")))]
mod surface_tests {
    use super::*;
    #[derive(Default)]
    struct Events(Mutex<Vec<String>>);
    impl EventSink for Events {
        fn emit_json(&self, event: &str, _: String) {
            self.0.lock().unwrap().push(event.into());
        }
    }

    #[test]
    fn abandoned_surface_error_cannot_fail_the_replacement_or_spend_its_retry() {
        let renderer = Renderer::new(30);
        let events = Arc::new(Events::default());
        renderer.begin(1, Vec::new(), events.clone());
        renderer.surface(Some(Window(1)));
        let old_revision = renderer.shared.state.lock().unwrap().revision;
        renderer.surface(None);
        renderer.surface(Some(Window(2)));
        let revision = renderer.shared.state.lock().unwrap().revision;
        let resets = renderer.shared.state.lock().unwrap().queue.resets;
        renderer.shared.state.lock().unwrap().stalls = 1;

        recover(
            &renderer.shared,
            old_revision,
            true,
            "abandoned Surface".into(),
        );
        let s = renderer.shared.state.lock().unwrap();
        assert_eq!(s.revision, revision);
        assert_eq!(s.queue.resets, resets);
        assert!(!s.failed);
        assert_eq!(s.stalls, 1);
        assert!(events.0.lock().unwrap().is_empty());
        drop(s);

        // A real failure in the current revision still requests recovery and
        // preserves the existing three-failure fallback policy.
        recover(&renderer.shared, revision, false, "current stall".into());
        assert_eq!(renderer.shared.state.lock().unwrap().stalls, 2);
        assert!(!renderer.shared.state.lock().unwrap().failed);
        assert_eq!(*events.0.lock().unwrap(), vec!["client://videoReset"]);
        recover(
            &renderer.shared,
            revision + 1,
            false,
            "current stall".into(),
        );
        assert_eq!(renderer.shared.state.lock().unwrap().stalls, 3);
        assert!(renderer.shared.state.lock().unwrap().failed);
    }

    #[test]
    fn decoder_fallback_starts_with_a_fresh_stall_budget() {
        let renderer = Renderer::new(30);
        let events = Arc::new(Events::default());
        for epoch in [1, 3] {
            renderer.begin(epoch, Vec::new(), events.clone());
            for attempt in 1..=3 {
                let revision = renderer.shared.state.lock().unwrap().revision;
                recover(&renderer.shared, revision, false, "stall".into());
                let failed = renderer.shared.state.lock().unwrap().failed;
                assert_eq!(failed, attempt == 3, "epoch {epoch}, attempt {attempt}");
            }
        }
    }

    #[test]
    fn input_overflow_requests_a_keyframe_without_replacing_the_codec() {
        let renderer = Renderer::new(30);
        // Hold the consumer off so the real sink fills its bounded queue.
        renderer.shared.state.lock().unwrap().stop = true;
        renderer.begin(1, Vec::new(), Arc::new(Events::default()));
        renderer.surface(Some(Window(1)));
        let sink = Sink {
            renderer: renderer.clone(),
            epoch: 1,
        };
        sink.send(BridgeMsg::Text(
            serde_json::json!({
                "type":"screensState", "activeStreamId":1,
                "screens":[{"streamId":1,"generation":2,"width":1280,"height":720}]
            })
            .to_string(),
        ));
        let revision = renderer.shared.state.lock().unwrap().revision;
        let video = |keyframe, generation| {
            sink.send(BridgeMsg::Video {
                stream_id: 1,
                generation,
                keyframe,
                pts_ms: 0,
                trace: Default::default(),
                data: bytes::Bytes::from_static(&[1]),
            })
        };
        video(true, 2);
        assert!(!renderer.keyframe_needed());
        for _ in 0..crate::queue::MAX_FRAMES {
            video(false, 2);
        }
        assert!(renderer.keyframe_needed());
        video(true, 1);
        video(false, 2);
        assert!(renderer.keyframe_needed());
        video(true, 2);
        assert!(!renderer.keyframe_needed());
        let state = renderer.shared.state.lock().unwrap();
        assert_eq!(state.queue.len(), 1);
        assert_eq!(state.revision, revision);
    }

    #[test]
    fn pending_virtual_screen_waits_for_video_before_selecting_a_decoder() {
        let renderer = Renderer::new(30);
        renderer.shared.state.lock().unwrap().stop = true;
        let choice = DecoderChoice {
            codec: "h264".into(),
            name: "avc".into(),
            hardware: true,
            max_width: 4096,
            max_height: 2160,
            max_fps: 60,
        };
        renderer.begin(1, vec![choice], Arc::new(Events::default()));
        renderer.surface(Some(Window(1)));
        let sink = Sink {
            renderer: renderer.clone(),
            epoch: 1,
        };
        let screens = |generation: u32, available: bool, width: u32, height: u32, fps: u32| {
            sink.send(BridgeMsg::Text(
                serde_json::json!({
                    "type":"screensState", "activeStreamId":1,
                    "screens":[{"streamId":1, "generation":generation, "available":available,
                        "width":width, "height":height, "fps":fps, "codec":"h264"}]
                })
                .to_string(),
            ));
        };
        screens(32, true, 1280, 720, 15);
        assert!(renderer.keyframe_needed());
        let revision = renderer.shared.state.lock().unwrap().revision;
        screens(32, false, 1280, 720, 15);
        screens(33, false, 5120, 1440, 0);
        assert!(!renderer.keyframe_needed());
        {
            let state = renderer.shared.state.lock().unwrap();
            assert_eq!(state.revision, revision + 1);
            assert!(!state.configs.contains_key(&state.active));
        }

        // A stream reset can precede the ready screen snapshot.
        sink.send(BridgeMsg::Text(
            serde_json::json!({
                "type":"streamInfo", "streamId":1, "generation":34, "codec":"h264",
                "width":1280, "height":360, "fps":15, "decoderConfig":[1,2,3]
            })
            .to_string(),
        ));
        assert!(!renderer.keyframe_needed());
        screens(34, true, 1280, 360, 15);
        assert!(renderer.keyframe_needed());
        {
            let state = renderer.shared.state.lock().unwrap();
            let config = &state.configs[&state.active];
            assert_eq!(config.name, "avc");
            assert_eq!(config.csd, [1, 2, 3]);
            assert_eq!(state.revision, revision + 2);
        }

        // A genuinely unsupported ready stream must still enter normal fallback.
        screens(35, true, 5120, 1440, 15);
        let state = renderer.shared.state.lock().unwrap();
        assert!(state.configs[&state.active].name.is_empty());
    }

    #[test]
    fn resizing_the_same_window_does_not_reset_the_decoder_revision() {
        let renderer = Renderer::new(30);
        renderer.surface(Some(Window(1)));
        let revision = renderer.shared.state.lock().unwrap().revision;
        renderer.surface(Some(Window(1)));
        assert_eq!(renderer.shared.state.lock().unwrap().revision, revision);
        renderer.surface(Some(Window(2)));
        assert_eq!(renderer.shared.state.lock().unwrap().revision, revision + 1);
        renderer.surface(None);
        assert_eq!(renderer.shared.state.lock().unwrap().revision, revision + 2);
    }
}
