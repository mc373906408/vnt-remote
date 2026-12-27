use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use windows::{
    core::w,
    Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*},
};
#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(ms: u32) -> u32;
    fn timeEndPeriod(ms: u32) -> u32;
}
pub struct Timer(bool);
impl Timer {
    pub fn new() -> Self {
        Self(unsafe { timeBeginPeriod(1) } == 0)
    }
}
impl Drop for Timer {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                timeEndPeriod(1);
            }
        }
    }
}

pub struct Stimulus {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Stimulus {
    #[allow(dead_code)]
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        Self::on_monitor(0)
    }
    pub fn on_monitor(handle: usize) -> Result<Self, Box<dyn std::error::Error>> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || unsafe {
            let mut monitor = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if handle != 0 && !GetMonitorInfoW(HMONITOR(handle as _), &mut monitor).as_bool() {
                let _ = tx.send(Err("test monitor disappeared".to_string()));
                return;
            }
            let (left, top) = (monitor.rcMonitor.left, monitor.rcMonitor.top);
            let scene = std::env::var("VNT_DIAGNOSTIC_SCENE").unwrap_or_else(|_| "drag".into());
            let class = w!("VntMotionBenchmark");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(paint),
                lpszClassName: class,
                ..Default::default()
            });
            let window = match CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class,
                w!("VNT capture motion benchmark"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                left + 100,
                top + 100,
                1280,
                800,
                None,
                None,
                None,
                None,
            ) {
                Ok(w) => w,
                Err(e) => {
                    let _ = tx.send(Err(e.to_string()));
                    return;
                }
            };
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
            if !IsWindowVisible(window).as_bool() {
                let _ = DestroyWindow(window);
                let _ = tx.send(Err("motion window is hidden".to_string()));
                return;
            }
            let _ = tx.send(Ok(()));
            let start = std::time::Instant::now();
            let rate = std::env::var("VNT_DIAGNOSTIC_MOTION_FPS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(60)
                .clamp(1, 240);
            let interval = std::time::Duration::from_nanos(1_000_000_000 / rate);
            let mut next = start;
            while !stopped.load(Ordering::Acquire) && IsWindow(Some(window)).as_bool() {
                let t = start.elapsed().as_secs_f64();
                match scene.as_str() {
                    "scroll" | "pointer" | "text" | "switch" => {
                        let offset = match scene.as_str() {
                            "scroll" => 1 + (t * 1500.0) as isize % 800,
                            "pointer" => -(1 + (t * 1500.0) as isize % 800),
                            "text" => 1001 + (t * 60.0) as isize,
                            _ => 100_001 + (t * 4.0) as isize % 2,
                        };
                        if GetWindowLongPtrW(window, GWLP_USERDATA) != offset {
                            SetWindowLongPtrW(window, GWLP_USERDATA, offset);
                            let _ = InvalidateRect(Some(window), None, false);
                        }
                    }
                    "settle" if t % 8.0 >= 4.0 => {}
                    _ => {
                        let _ = SetWindowPos(
                            window,
                            None,
                            left + 400 + ((t * 5.0).sin() * 350.0) as i32,
                            top + 250 + ((t * 3.7).cos() * 200.0) as i32,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
                        );
                    }
                }
                let mut message = MSG::default();
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                // Absolute ticks avoid accumulating Windows timer rounding
                // into a stimulus running several fps below the display.
                next += interval;
                let now = std::time::Instant::now();
                if next < now {
                    next = now;
                }
                std::thread::sleep(next - now);
            }
            let _ = DestroyWindow(window);
            let _ = UnregisterClassW(class, None);
        });
        match rx.recv()? {
            Ok(()) => Ok(Self {
                stop,
                thread: Some(thread),
            }),
            Err(e) => {
                let _ = thread.join();
                Err(e.into())
            }
        }
    }
}
impl Drop for Stimulus {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
unsafe extern "system" fn paint(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_PAINT {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(window, &mut ps);
        let mut bounds = RECT::default();
        let _ = GetClientRect(window, &mut bounds);
        let offset = GetWindowLongPtrW(window, GWLP_USERDATA);
        if offset != 0 {
            let scroll = if offset <= 800 {
                offset.abs() as i32
            } else {
                0
            };
            let page = if offset > 100_000 { offset % 2 } else { 0 };
            let brush = GetStockObject(if page == 0 { WHITE_BRUSH } else { LTGRAY_BRUSH });
            FillRect(dc, &bounds, HBRUSH(brush.0));
            for y in (-(scroll % 24)..bounds.bottom).step_by(24) {
                let line = (scroll + y) / 24;
                let tick = if line == 2 && offset > 1000 {
                    offset
                } else {
                    page
                };
                let text: Vec<u16> = format!("Row {line:04}   Remote desktop   0123456789   The quick brown fox jumps over the lazy dog   {tick:06}")
                    .encode_utf16().collect();
                let _ = TextOutW(dc, 24, y, &text);
            }
            // The stripe belongs to the captured image. The viewer can predict
            // a cursor locally, but only a remote repaint can move this stripe.
            if offset < 0 {
                let mut cursor = POINT::default();
                if GetCursorPos(&mut cursor).is_ok()
                    && ScreenToClient(window, &mut cursor).as_bool()
                {
                    let stripe = RECT {
                        left: cursor.x - 8,
                        right: cursor.x + 8,
                        ..bounds
                    };
                    FillRect(dc, &stripe, HBRUSH(GetStockObject(BLACK_BRUSH).0));
                }
            }
            let _ = EndPaint(window, &ps);
            return LRESULT(0);
        }
        for y in (0..bounds.bottom).step_by(40) {
            for x in (0..bounds.right).step_by(40) {
                let brush = GetStockObject(if (x / 40 + y / 40) % 2 == 0 {
                    LTGRAY_BRUSH
                } else {
                    DKGRAY_BRUSH
                });
                FillRect(
                    dc,
                    &RECT {
                        left: x,
                        top: y,
                        right: x + 40,
                        bottom: y + 40,
                    },
                    HBRUSH(brush.0),
                );
            }
        }
        let _ = EndPaint(window, &ps);
        return LRESULT(0);
    }
    DefWindowProcW(window, message, wparam, lparam)
}
