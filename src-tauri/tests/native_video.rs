#![cfg(windows)]
use std::sync::Arc;

#[test]
#[ignore = "opens a transparent WebView over D3D11; requires an interactive Windows desktop"]
#[allow(deprecated)] // Bounded message pumping is intentional in this desktop smoke test.
fn transparent_webview_over_native_video() {
    use std::time::{Duration, Instant};
    use windows::Win32::{
        Foundation::POINT,
        Graphics::Gdi::{ClientToScreen, GetDC, GetPixel, ReleaseDC},
    };
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let mut app = tauri::Builder::default()
        .any_thread()
        .build(context)
        .unwrap();
    let data_directory = tempfile::tempdir().unwrap();
    let window=tauri::WebviewWindowBuilder::new(&app,"native-video-validation",tauri::WebviewUrl::External("about:blank".parse().unwrap()))
        .title("VNT video composition validation").inner_size(400.0,300.0).decorations(false)
        .transparent(true).always_on_top(true).focused(false).data_directory(data_directory.path().into())
        .initialization_script("document.addEventListener('DOMContentLoaded',()=>{document.documentElement.style.background='transparent';document.body.style.cssText='margin:0;background:transparent';document.body.innerHTML='<div style=\"position:fixed;left:0;top:0;width:100px;height:100px;background:rgb(0,0,255)\">overlay</div>';});")
        .build().unwrap();
    // Runtime construction finishes on its first iteration.
    app.run_iteration(|_, _| {});
    // about:blank can finish before a document-created listener is installed.
    // Evaluate against the existing document as well, as an actual loaded page does.
    window.eval("document.documentElement.style.background='transparent';document.body.style.cssText='margin:0;background:transparent';document.body.innerHTML='<div style=\"position:fixed;left:0;top:0;width:100px;height:100px;background:rgb(0,0,255)\">overlay</div>';").unwrap();
    let hwnd = window.hwnd().unwrap();
    let handle = hwnd.0 as usize;
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowLongW, SetWindowLongW, GWL_STYLE, WS_CLIPCHILDREN,
        };
        let hwnd = windows::Win32::Foundation::HWND(hwnd.0);
        let style = GetWindowLongW(hwnd, GWL_STYLE);
        SetWindowLongW(hwnd, GWL_STYLE, style & !(WS_CLIPCHILDREN.0 as i32));
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let session = vnt_render::Session::new(
        vnt_render::gpu::Gpu::new().unwrap(),
        vec!["h264".into()],
        Arc::new(move |value| {
            let _ = tx.send(value);
        }),
        Arc::new(|_, _| {}),
    );
    session.text(serde_json::json!({"type":"streamInfo","videoFormat":0,"epoch":1,"streamId":1,"generation":1,"codec":"h264","width":192,"height":128,"fps":60}));
    session
        .attach(
            "test".into(),
            vnt_render::NativeWindow { handle },
            Default::default(),
        )
        .unwrap();
    let size = window.inner_size().unwrap();
    session.viewport(
        "test",
        1,
        vnt_render::Viewport {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
            window_width: size.width,
            window_height: size.height,
            visible: true,
        },
    );
    session.packet(
        1,
        1,
        true,
        0,
        include_bytes!("../../crates/vnt-render/fixtures/h264.bin")
            .as_slice()
            .to_vec()
            .into(),
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut ready = false;
    let mut colors = (0, 0);
    while Instant::now() < deadline {
        app.run_iteration(|_, _| {});
        while let Ok(value) = rx.try_recv() {
            assert_ne!(value["type"], "rendererError", "{value}");
            ready |= value["frameReady"] == true;
        }
        if ready {
            let mut origin = POINT::default();
            unsafe {
                assert!(ClientToScreen(
                    windows::Win32::Foundation::HWND(window.hwnd().unwrap().0),
                    &mut origin
                )
                .as_bool());
                let dc = GetDC(None);
                let scale = window.scale_factor().unwrap();
                colors = (
                    GetPixel(
                        dc,
                        origin.x + (30.0 * scale) as i32,
                        origin.y + (30.0 * scale) as i32,
                    )
                    .0,
                    GetPixel(
                        dc,
                        origin.x + (size.width / 2) as i32,
                        origin.y + (size.height / 2) as i32,
                    )
                    .0,
                );
                ReleaseDC(None, dc);
            }
            if colors.0 & 0xFF < 20
                && (colors.0 >> 16) & 0xFF > 235
                && colors.1 & 0xFF < 20
                && (colors.1 >> 8) & 0xFF > 235
            {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    session.detach("test");
    window.destroy().unwrap();
    app.run_iteration(|_, _| {});
    assert!(ready, "no native presentation");
    assert!(
        colors.0 & 0xFF < 20 && (colors.0 >> 16) & 0xFF > 235,
        "HTML overlay pixel={:#x}",
        colors.0
    );
    assert!(
        colors.1 & 0xFF < 20 && (colors.1 >> 8) & 0xFF > 235,
        "native video pixel={:#x}",
        colors.1
    );
}
