//! Opt-in macOS regression using the production connection, native-view adapter
//! and close handlers. Silent synthetic loopback only; no user configuration,
//! screen capture, input injection, system clipboard, or audio access.
#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("This session regression requires macOS.");
}

#[cfg(target_os = "macos")]
fn main() {
    use std::{
        sync::atomic::{AtomicBool, Ordering},
        sync::{mpsc, Arc},
        time::{Duration, Instant},
    };
    use tauri::Manager;
    use vnt_remote_lib::{commands, video, AppState};

    fn ping(app: &tauri::AppHandle) {
        let (tx, rx) = mpsc::channel();
        app.run_on_main_thread(move || {
            let _ = tx.send(());
        })
        .unwrap();
        rx.recv_timeout(Duration::from_secs(1))
            .expect("AppKit main thread stopped responding");
    }
    let directory = tempfile::tempdir().unwrap();
    let trace_directory = std::env::var_os("VNT_VIDEO_TRACE_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| directory.path().join("trace"));
    // Set before starting the application/runtime threads. Frame tracing remains
    // opt-in in production; this executable always verifies its raw samples.
    std::env::set_var("VNT_VIDEO_TRACE_DIR", &trace_directory);
    let clipboard =
        || vnt_remote_lib::clipboard::ClipboardService::with_writer(Arc::new(|_, _| {}));
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default()
        .manage(video::Views::default())
        .manage(AppState {
            link: Arc::new(vnt_host::link::ServerLinks::default()),
            store: vnt_remote_lib::config::ConfigStore::new(directory.path()),
            host: Default::default(),
            host_clipboard: clipboard(),
            clipboard: clipboard(),
            config: Default::default(),
            config_update: Default::default(),
            next_window: 1.into(),
            resolution_notices: Default::default(),
            window_params: Default::default(),
            child_windows: Default::default(),
            client: Default::default(),
        })
        .on_window_event(|window, event| match event {
            tauri::WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                video::request_close(window);
            }
            tauri::WindowEvent::Destroyed => video::destroyed(window.app_handle(), window.label()),
            _ => {}
        })
        .build(context)
        .unwrap();
    // Keep the normal event loop alive between remote windows.
    let _keeper = tauri::WebviewWindowBuilder::new(
        &app,
        "main",
        tauri::WebviewUrl::External("about:blank".parse().unwrap()),
    )
    .visible(false)
    .build()
    .unwrap();
    let app_handle = app.handle().clone();
    let input_only = std::env::args().any(|arg| arg == "--input-only");
    let worker = std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let host_clipboard = vnt_host::clipboard::ClipboardService::with_text_paster(
                Arc::new(|_, _| {}),
                Arc::new(|_, _| Ok(())),
            );
            let server = tauri::async_runtime::block_on(vnt_host::server::start(
                Arc::new(vnt_host::NoopEventSink),
                vnt_host::server::ServerConfig {
                    port: 0,
                    password: "macos-probe".into(),
                    monitor_index: 0,
                    region: None,
                    fps: 60,
                    bitrate_kbps: 16000,
                    hardware_encode: true,
                    audio: false,
                    view_only: true,
                    clipboard: host_clipboard,
                    synthetic: true,
                },
            ))
            .unwrap();
            let mut measurements = Vec::new();
            for iteration in if input_only { 2..4 } else { 0..12 } {
                let label = format!("remote-probe-{iteration}");
                let app = app_handle.clone();
                let name = label.clone();
                let (tx, rx) = mpsc::channel();
                app_handle.run_on_main_thread(move || {
                    let window = tauri::WebviewWindowBuilder::new(
                        &app,
                        &name,
                        tauri::WebviewUrl::External("about:blank".parse().unwrap()),
                    )
                    .title("VNT silent session regression")
                    .inner_size(1280.0, 800.0)
                    .decorations(false)
                    .transparent(true)
                    .always_on_top(true)
                    .focused(false)
                    .initialization_script("document.addEventListener('DOMContentLoaded',()=>{document.documentElement.style.background='transparent';document.body.style.cssText='margin:0;background:transparent;color:white';document.body.innerHTML='<div style=\"background:#222;padding:12px\">Silent native session regression</div><div style=\"height:300vh\"></div>';let n=0;function frame(){document.title=String(n++);requestAnimationFrame(frame)}frame();});")
                    .build().unwrap();
                    app.state::<AppState>().client.lock().unwrap().insert(name, Default::default());
                    tx.send(window).unwrap();
                }).unwrap();
                let window = rx.recv_timeout(Duration::from_secs(10)).unwrap();
                let transport = if iteration % 2 == 0 { "tcp" } else { "hybrid" };
                let params = serde_json::from_value(serde_json::json!({
                    "host":"127.0.0.1", "port":server.port, "password":"macos-probe",
                    "transport":transport, "codecs":["h264"], "hardwareCodecs":["h264"],
                    "fps":60, "bitrateKbps":16000, "clipboardEnabled":false,
                    "audioEnabled":false, "audioDeviceId":null, "colorDepth":32,
                    "showWallpaper":true, "dragFullWindows":false, "fecEnabled":false,
                    "resolutionMode":"none", "targetWidth":0, "targetHeight":0
                }))
                .unwrap();
                let info = tauri::async_runtime::block_on(commands::client_connect(
                    app_handle.clone(),
                    app_handle.state(),
                    window.clone(),
                    params,
                ))
                .unwrap();
                // Also race a pending native attachment against repeated close.
                let pending = if iteration >= 8 {
                    let window = window.clone();
                    let app = app_handle.clone();
                    Some(tauri::async_runtime::spawn(async move {
                        video::video_attach(window, app.state(), info.session_id).await
                    }))
                } else {
                    tauri::async_runtime::block_on(video::video_attach(
                        window.clone(),
                        app_handle.state(),
                        info.session_id,
                    ))
                    .unwrap();
                    let screens = app_handle.state::<AppState>().client.lock().unwrap()[&label]
                        .handle
                        .as_ref()
                        .unwrap()
                        .screens
                        .clone();
                    // Exercise the production input claim and synchronous viewport
                    // command together. Calling renderer.viewport directly misses
                    // the AppState/AppKit lock cycle from the full Vue client.
                    let input_running = Arc::new(AtomicBool::new(true));
                    let input = (iteration >= 2).then(|| {
                        let running = input_running.clone();
                        let app = app_handle.clone();
                        let window = window.clone();
                        let screens = screens.clone();
                        tauri::async_runtime::spawn(async move {
                            let mut claims = 0;
                            while running.load(Ordering::Acquire) {
                                let target = {
                                    let screens = screens.lock().unwrap();
                                    let screen = &screens.screens[0];
                                    vnt_remote_lib::client::ScreenInputTarget {
                                        stream_id: screen.stream_id,
                                        generation: screen.generation,
                                        revision: screens.revision,
                                    }
                                };
                                commands::client_send_input_batch(
                                    window.clone(),
                                    app.state(),
                                    vec![vnt_remote_lib::client::InputArg::Heartbeat],
                                    info.session_id,
                                    Some(target),
                                )
                                .await
                                .unwrap();
                                claims += 1;
                                tokio::time::sleep(Duration::from_millis(1)).await;
                            }
                            claims
                        })
                    });
                    let seconds = if iteration < 2 { 66 } else { 2 };
                    let start = Instant::now();
                    let mut fullscreen = false;
                    let mut viewports = 0;
                    let window_start_us = vnt_proto::transport::now_us() + 5_000_000;
                    if iteration < 2 {
                        measurements.push((transport, window_start_us));
                    }
                    println!(
                        "{}",
                        serde_json::json!({"phase":"connected","iteration":iteration,"transport":transport,"startUs":window_start_us,"endUs":window_start_us+60_000_000,"hardwareEncode":info.hardware})
                    );
                    while start.elapsed() < Duration::from_secs(seconds) {
                        if iteration >= 2 {
                            let next = start.elapsed() < Duration::from_secs(1);
                            if fullscreen != next {
                                window.set_fullscreen(next).unwrap();
                                fullscreen = next;
                            }
                        }
                        let size = window.inner_size().unwrap();
                        let target = {
                            let screens = screens.lock().unwrap();
                            let screen = &screens.screens[0];
                            vnt_remote_lib::client::ScreenInputTarget {
                                stream_id: screen.stream_id,
                                generation: screen.generation,
                                revision: screens.revision,
                            }
                        };
                        let viewport = vnt_render::Viewport {
                            width: size.width,
                            height: size.height,
                            window_width: size.width,
                            window_height: size.height,
                            visible: true,
                            ..Default::default()
                        };
                        let app = app_handle.clone();
                        let view = window.clone();
                        let (tx, rx) = mpsc::channel();
                        app_handle
                            .run_on_main_thread(move || {
                                let result = video::video_viewport(
                                    view,
                                    app.state(),
                                    info.session_id,
                                    target,
                                    viewport,
                                );
                                let _ = tx.send(result);
                            })
                            .unwrap();
                        match rx
                            .recv_timeout(Duration::from_secs(1))
                            .expect("viewport/input claim deadlocked AppKit")
                        {
                            Ok(()) => viewports += 1,
                            // Initial configuration can change generation while
                            // this command is waiting for the main thread.
                            Err(error) if error == "画面代次已变化" => {}
                            Err(error) => panic!("viewport failed: {error}"),
                        }
                        ping(&app_handle);
                        std::thread::sleep(Duration::from_millis(if iteration >= 2 {
                            2
                        } else {
                            100
                        }));
                    }
                    input_running.store(false, Ordering::Release);
                    if let Some(input) = input {
                        let claims = tauri::async_runtime::block_on(input).unwrap();
                        assert!(
                            claims >= 100,
                            "insufficient concurrent input claims: {claims}"
                        );
                        assert!(
                            viewports >= 20,
                            "insufficient successful viewport commands: {viewports}"
                        );
                        println!(
                            "{}",
                            serde_json::json!({"phase":"input-verified","iteration":iteration,"claims":claims,"viewports":viewports})
                        );
                    }
                    None
                };
                let closing = Instant::now();
                window.close().unwrap();
                let _ = window.close();
                while app_handle.get_webview_window(&label).is_some() {
                    assert!(
                        closing.elapsed() < Duration::from_secs(10),
                        "window close timed out"
                    );
                    ping(&app_handle);
                    std::thread::sleep(Duration::from_millis(20));
                }
                if let Some(pending) = pending {
                    let _ = tauri::async_runtime::block_on(pending).unwrap();
                }
                assert!(!app_handle
                    .state::<AppState>()
                    .client
                    .lock()
                    .unwrap()
                    .contains_key(&label));
                println!(
                    "{}",
                    serde_json::json!({"phase":"closed","iteration":iteration,"transport":transport,"closeMs":closing.elapsed().as_secs_f64()*1000.0})
                );
                std::thread::sleep(Duration::from_millis(200));
            }
            let trace = std::fs::read_to_string(
                trace_directory.join(format!("frames-{}.jsonl", std::process::id())),
            )
            .unwrap_or_default();
            let frames: Vec<serde_json::Value> = trace
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            for (transport, start_us) in measurements {
                let frames: Vec<_> = frames
                    .iter()
                    .filter(|frame| {
                        (start_us..start_us + 60_000_000)
                            .contains(&frame["submittedUs"].as_u64().unwrap())
                    })
                    .collect();
                let fps = frames.len() as f64 / 60.;
                assert!(fps >= 58., "{transport} only submitted {fps:.2} fps");
                let mut latency: Vec<_> = frames
                    .iter()
                    .map(|frame| {
                        (frame["submittedUs"].as_u64().unwrap()
                            - frame["firstReceivedUs"].as_u64().unwrap())
                            as f64
                            / 1000.
                    })
                    .collect();
                latency.sort_by(f64::total_cmp);
                let p95 = latency[(latency.len() * 95).div_ceil(100) - 1];
                let p99 = latency[(latency.len() * 99).div_ceil(100) - 1];
                assert!(
                    p95 <= 50. && p99 <= 80.,
                    "{transport}: P95={p95}, P99={p99}"
                );
                println!(
                    "{}",
                    serde_json::json!({"phase":"verified","transport":transport,"seconds":60,"submittedFrames":frames.len(),"submittedFps":fps,"receiveToSubmitP95Ms":p95,"receiveToSubmitP99Ms":p99,"physicalDisplayMeasured":false})
                );
            }
            tauri::async_runtime::block_on(server.stop());
        }));
        // A failing main-thread deadline can mean AppKit is deadlocked and
        // cannot service the queued exit event. Fail this opt-in probe directly.
        if result.is_err() {
            std::process::exit(1);
        }
        app_handle.exit(0);
        result
    });
    app.run_return(|_, _| {});
    worker.join().unwrap().unwrap();
}
