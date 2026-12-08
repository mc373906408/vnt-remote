//! Explicit interactive Metal/WebView regression. Synthetic video only; no audio,
//! desktop capture, input injection, network, or application configuration access.
#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("This display regression requires macOS.");
}

#[cfg(target_os = "macos")]
fn main() {
    use std::{
        ffi::c_void,
        sync::{mpsc, Arc},
        time::{Duration, Instant},
    };
    unsafe extern "C" {
        fn vnt_video_view_create(parent: *mut c_void) -> *mut c_void;
        fn vnt_video_view_layer(view: *mut c_void) -> *mut c_void;
        fn vnt_video_view_destroy(view: *mut c_void);
    }
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default().build(context).unwrap();
    let window = tauri::WebviewWindowBuilder::new(
        &app,
        "metal-display-regression",
        tauri::WebviewUrl::External("about:blank".parse().unwrap()),
    )
    .title("VNT Metal display regression — silent")
    .inner_size(1280.0, 800.0)
    .transparent(true)
    .always_on_top(true)
    .focused(false)
    .initialization_script("document.addEventListener('DOMContentLoaded',()=>{document.documentElement.style.background='transparent';document.body.style.cssText='margin:0;background:transparent';document.body.innerHTML='<div style=\"background:#222;color:white;padding:12px\">Silent Metal presentation regression</div>';});")
    .build()
    .unwrap();
    let view = unsafe { vnt_video_view_create(window.ns_view().unwrap()) };
    assert!(!view.is_null());
    let surface = unsafe { vnt_video_view_layer(view) };
    let (tx, rx) = mpsc::channel();
    let session = vnt_render::Session::new(
        vnt_render::gpu::Gpu::new().unwrap(),
        vec!["h264".into()],
        Arc::new(move |event| {
            let _ = tx.send(event);
        }),
        Arc::new(|_, _| {}),
    );
    session.text(serde_json::json!({"type":"streamInfo","streamId":1,"generation":1,"codec":"h264","width":192,"height":128,"fps":60}));
    session
        .attach(
            "probe".into(),
            vnt_render::NativeWindow {
                handle: surface as usize,
            },
            Default::default(),
        )
        .unwrap();
    let size = window.inner_size().unwrap();
    session.viewport(
        "probe",
        1,
        vnt_render::Viewport {
            width: size.width,
            height: size.height,
            window_width: size.width,
            window_height: size.height,
            visible: true,
            ..Default::default()
        },
    );
    let handle = app.handle().clone();
    let view = view as usize;
    // Run the normal AppKit event loop, with frame delivery on another thread.
    // Manually pumping the UI loop can hide delayed presentation callbacks.
    let worker = std::thread::spawn(move || {
        let packet = include_bytes!("../../crates/vnt-render/fixtures/h264.bin");
        let started = Instant::now();
        let mut due = started;
        let mut pts = 0;
        let mut stats = serde_json::Value::Null;
        let mut reports = Vec::new();
        let mut errors = Vec::new();
        // Exercise the same Retina surface size and native fullscreen transition
        // as a real remote window, without manually pumping AppKit events.
        for (phase, seconds, visible, fullscreen) in [
            ("warmup", 2, true, false),
            ("visible", 6, true, false),
            ("hidden", 1, false, false),
            ("restore-warmup", 1, true, false),
            ("restored", 6, true, false),
            ("enter-fullscreen", 3, true, true),
            ("fullscreen", 6, true, true),
            ("leave-fullscreen", 3, true, false),
            ("windowed", 6, true, false),
        ] {
            println!("starting {phase}");
            window.set_fullscreen(fullscreen).unwrap();
            if visible {
                window.show().unwrap();
            } else {
                window.hide().unwrap();
            }
            session.suspend("probe", !visible);
            let before = stats.clone();
            let deadline = Instant::now() + Duration::from_secs(seconds);
            let mut size_due = Instant::now();
            while Instant::now() < deadline {
                if Instant::now() >= size_due {
                    let size = window.inner_size().unwrap();
                    session.viewport(
                        "probe",
                        1,
                        vnt_render::Viewport {
                            width: size.width,
                            height: size.height,
                            window_width: size.width,
                            window_height: size.height,
                            visible,
                            ..Default::default()
                        },
                    );
                    size_due = Instant::now() + Duration::from_millis(100);
                }
                if Instant::now() >= due {
                    session.packet(1, 1, true, pts, packet.as_slice().to_vec().into());
                    pts += 17;
                    due += Duration::from_micros(16_667);
                    if due < Instant::now() {
                        due = Instant::now() + Duration::from_micros(16_667);
                    }
                }
                while let Ok(event) = rx.try_recv() {
                    if event["type"] == "rendererError" {
                        errors.push(event.to_string());
                    }
                    if event["type"] == "rendererStats" {
                        stats = event["stats"].clone();
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            if matches!(phase, "visible" | "restored" | "fullscreen" | "windowed") {
                let delta = |field: &str| {
                    stats[field]
                        .as_u64()
                        .unwrap_or(0)
                        .saturating_sub(before[field].as_u64().unwrap_or(0))
                };
                let report = serde_json::json!({"phase":phase,"decoded":delta("frames"),"submitted":delta("displayed"),"dropped":delta("droppedDecoded"),"lastStats":stats});
                println!("{report}");
                reports.push(report);
            }
        }
        session.detach("probe");
        let exit_handle = handle.clone();
        handle
            .run_on_main_thread(move || {
                unsafe {
                    vnt_video_view_destroy(view as *mut c_void);
                }
                window.destroy().unwrap();
                exit_handle.exit(0);
            })
            .unwrap();
        (reports, errors)
    });
    app.run_return(|_, _| {});
    let (reports, errors) = worker.join().unwrap();
    assert!(errors.is_empty(), "renderer errors: {errors:?}");
    for report in reports {
        let decoded = report["decoded"].as_u64().unwrap();
        let submitted = report["submitted"].as_u64().unwrap();
        assert!(decoded >= 150, "insufficient source throughput: {report}");
        assert!(
            submitted * 100 >= decoded * 98,
            "presentation lost more than 2% of decoded frames: {report}"
        );
    }
}
