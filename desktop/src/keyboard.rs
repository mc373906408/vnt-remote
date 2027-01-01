//! Capture physical keyboard input before Windows handles Alt+Tab/Win shortcuts.
//! Each guard belongs to one hovered control surface and one connection.

use crate::commands::KeyboardCaptureArea;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use tokio::sync::mpsc;
use vnt_proto::{control::ControlMessage, pb};
use windows::core::w;
use windows::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RIDEV_INPUTSINK, RIDEV_REMOVE, RID_INPUT, RIM_TYPEMOUSE,
};
use windows::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM},
    Graphics::Gdi::ScreenToClient,
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::Input::KeyboardAndMouse::{MapVirtualKeyW, MAPVK_VK_TO_VSC_EX},
    UI::WindowsAndMessaging::*,
};

pub(crate) struct KeyboardRoute {
    pub screens: crate::client::screens::State,
    pub target: crate::client::ScreenInputTarget,
    pub enabled: Arc<AtomicBool>,
}

impl KeyboardRoute {
    fn id(&self) -> (u32, u32, u64) {
        (
            self.target.stream_id,
            self.target.generation,
            self.target.revision,
        )
    }

    fn input(&self, event: ControlMessage) -> Option<ControlMessage> {
        if !self.enabled.load(Ordering::Acquire) {
            return None;
        }
        crate::client::screens::input(&self.screens, event, Some(self.id()))
    }
}

#[derive(Default)]
struct KeyCounts {
    received: u64,
    route_rejected: u64,
    queued: u64,
    queue_failed: u64,
}

struct Capture {
    route: Option<KeyboardRoute>,
    counts: KeyCounts,
    hwnd: usize,
    area: Arc<Mutex<KeyboardCaptureArea>>,
    active: Arc<AtomicBool>,
    tx: mpsc::Sender<ControlMessage>,
    connected: Arc<AtomicBool>,
    #[cfg(test)]
    pointer_override: Option<usize>,
    pressed: BTreeSet<(u32, bool)>,
    failed: bool,
}

// Raw mouse registration is process-wide. Only the active relative view owns
// it; a background capture may neither steal nor remove another view's target.
static RAW_OWNER: Mutex<usize> = Mutex::new(0);
unsafe fn own_raw_mouse(window: HWND, enabled: bool) -> windows::core::Result<()> {
    let mut owner = RAW_OWNER.lock().unwrap();
    if enabled && *owner != window.0 as usize {
        RegisterRawInputDevices(
            &[RAWINPUTDEVICE {
                usUsagePage: 1,
                usUsage: 2,
                dwFlags: RIDEV_INPUTSINK,
                hwndTarget: window,
            }],
            std::mem::size_of::<RAWINPUTDEVICE>() as u32,
        )?;
        *owner = window.0 as usize;
    } else if !enabled && *owner == window.0 as usize {
        RegisterRawInputDevices(
            &[RAWINPUTDEVICE {
                usUsagePage: 1,
                usUsage: 2,
                dwFlags: RIDEV_REMOVE,
                hwndTarget: HWND::default(),
            }],
            std::mem::size_of::<RAWINPUTDEVICE>() as u32,
        )?;
        *owner = 0;
    }
    Ok(())
}

pub(crate) fn pointer_inside(window: usize, area: KeyboardCaptureArea) -> bool {
    unsafe {
        let hwnd = HWND(window as *mut _);
        if window == 0 || GetForegroundWindow() != hwnd {
            return false;
        }
        if area.relative {
            return true;
        }
        let mut point = POINT::default();
        GetCursorPos(&mut point).is_ok()
            && GetAncestor(WindowFromPoint(point), GA_ROOT) == hwnd
            && ScreenToClient(hwnd, &mut point).as_bool()
            && (area.left..area.right).contains(&point.x)
            && (area.top..area.bottom).contains(&point.y)
    }
}

impl Capture {
    fn pointer_window(&self) -> usize {
        #[cfg(test)]
        if let Some(window) = self.pointer_override {
            return window;
        }
        let area = *self.area.lock().unwrap();
        if pointer_inside(self.hwnd, area) {
            self.hwnd
        } else {
            usize::MAX
        }
    }

    fn send(&mut self, scancode: u32, extended: bool, down: bool) -> bool {
        let event = pb::InputEvent {
            order: None,
            ev: Some(pb::input_event::Ev::Key(pb::KeyEvent {
                scancode,
                extended,
                down,
            })),
        };
        self.send_event(event)
    }

    fn send_event(&mut self, event: pb::InputEvent) -> bool {
        if !self.connected.load(Ordering::Acquire) {
            return false;
        }
        // Never block the low-level hook. A dropped edge needs a reset, but a
        // late heartbeat during teardown must not report an input failure.
        let heartbeat = matches!(event.ev, Some(pb::input_event::Ev::Heartbeat(_)));
        let key = matches!(event.ev, Some(pb::input_event::Ev::Key(_)));
        let mut message = ControlMessage::InputEvent(event);
        if let Some(route) = &self.route {
            let Some(packet) = route.input(message) else {
                if key {
                    self.counts.route_rejected += 1;
                }
                return false;
            };
            message = packet;
        }
        let queued = self.enqueue(message, heartbeat);
        if key {
            if queued {
                self.counts.queued += 1;
            } else {
                self.counts.queue_failed += 1;
            }
        }
        queued
    }

    fn enqueue(&mut self, message: ControlMessage, heartbeat: bool) -> bool {
        match self.tx.try_send(message) {
            Ok(()) => return true,
            Err(mpsc::error::TrySendError::Full(_)) if heartbeat => return false,
            Err(mpsc::error::TrySendError::Full(_)) => self.failed = true,
            Err(mpsc::error::TrySendError::Closed(_)) => {}
        }
        self.active.store(false, Ordering::Release);
        unsafe { PostQuitMessage(0) };
        false
    }

    fn release(&mut self) {
        for (scancode, extended) in std::mem::take(&mut self.pressed) {
            self.send(scancode, extended, false);
        }
    }
    fn reset(&mut self) {
        self.release();
        if let Some(route) = &self.route {
            if let Some(reset) = route.input(ControlMessage::ResetInput(Default::default())) {
                self.enqueue(reset, false);
            }
        }
        RELATIVE.with_borrow_mut(|v| *v = ((0, 0, 0), Default::default()));
    }

    fn route(&mut self, key: &KBDLLHOOKSTRUCT, down: bool, pointer_window: usize) -> bool {
        if !self.connected.load(Ordering::Acquire) {
            self.pressed.clear();
            return false;
        }
        if !self.active.load(Ordering::Acquire) || pointer_window != self.hwnd {
            self.release();
            return false;
        }
        // Ignore only our own injection. Blanket LLKHF_INJECTED filtering
        // breaks system shortcuts when the controller itself is used via RDP
        // or another input-injecting application. Consume our own tagged keys
        // here without forwarding them to prevent a webview feedback loop.
        if key.flags.contains(LLKHF_INJECTED) && key.dwExtraInfo == vnt_input::INPUT_EXTRA_INFO {
            return true;
        }
        let Some(scan) = scan_code(key) else {
            return false;
        };
        self.counts.received += 1;
        if !down && !self.pressed.remove(&scan) {
            // Pass through the release of a key pressed outside this capture.
            return false;
        }
        if !self.send(scan.0, scan.1, down) {
            self.pressed.clear();
            return false;
        }
        if down {
            self.pressed.insert(scan);
        }
        true
    }
}

thread_local! {
    static CAPTURE: RefCell<Option<Capture>> = const { RefCell::new(None) };
    static RELATIVE: RefCell<((u32,u32,u64),pb::MouseRelative)> = RefCell::new(((0,0,0),pb::MouseRelative::default()));
}

unsafe extern "system" fn raw_mouse_window(
    hwnd: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    if message == WM_INPUT {
        let mut raw = RAWINPUT::default();
        let mut size = std::mem::size_of::<RAWINPUT>() as u32;
        let count = GetRawInputData(
            HRAWINPUT(lp.0 as *mut _),
            RID_INPUT,
            Some((&mut raw as *mut RAWINPUT).cast()),
            &mut size,
            std::mem::size_of::<RAWINPUTHEADER>() as u32,
        );
        if count != u32::MAX
            && count >= std::mem::size_of::<RAWINPUTHEADER>() as u32
            && raw.header.dwType == RIM_TYPEMOUSE.0
        {
            let mouse = raw.data.mouse;
            if mouse.usFlags.0 & 1 == 0
                && mouse.ulExtraInformation as usize != vnt_input::INPUT_EXTRA_INFO
                && (mouse.lLastX != 0 || mouse.lLastY != 0)
            {
                CAPTURE.with_borrow_mut(|slot| {
                    let Some(capture) = slot else { return };
                    if !capture.active.load(Ordering::Acquire)
                        || !capture.area.lock().unwrap().relative
                        || capture.pointer_window() != capture.hwnd
                        || GetForegroundWindow().0 as usize != capture.hwnd
                    {
                        return;
                    }
                    let route = capture
                        .route
                        .as_ref()
                        .map(KeyboardRoute::id)
                        .unwrap_or_default();
                    let total = RELATIVE.with_borrow_mut(|(previous, total)| {
                        if *previous != route {
                            *previous = route;
                            *total = Default::default();
                        }
                        total.total_x = total.total_x.saturating_add(i64::from(mouse.lLastX));
                        total.total_y = total.total_y.saturating_add(i64::from(mouse.lLastY));
                        *total
                    });
                    capture.send_event(pb::InputEvent {
                        order: None,
                        ev: Some(pb::input_event::Ev::MouseRelative(total)),
                    });
                });
            }
        }
    }
    DefWindowProcW(hwnd, message, wp, lp)
}

// F11 stays in the webview as the local fullscreen shortcut. Pause uses an E1
// sequence which the wire protocol cannot represent; leave it to the DOM hint.
fn capturable(key: &KBDLLHOOKSTRUCT) -> bool {
    !matches!(key.vkCode, 0x7a | 0x13) && scan_code(key).is_some()
}

fn scan_code(key: &KBDLLHOOKSTRUCT) -> Option<(u32, bool)> {
    let scan = if key.scanCode == 0 {
        // Some input-injecting applications supply only a virtual key.
        unsafe { MapVirtualKeyW(key.vkCode, MAPVK_VK_TO_VSC_EX) }
    } else if key.scanCode <= 255 {
        key.scanCode
    } else {
        return None;
    };
    let code = scan & 0xff;
    (code != 0).then_some((
        code,
        key.flags.contains(LLKHF_EXTENDED) || scan & 0xff00 == 0xe000,
    ))
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let key = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let swallowed = CAPTURE.with_borrow_mut(|capture| {
            let Some(capture) = capture else { return false };
            if !capturable(key) {
                return false;
            }
            // Escape must reach WebView's pointer-lock release path.
            if key.vkCode == 0x1b && capture.area.lock().unwrap().relative {
                return false;
            }
            let down = match wparam.0 as u32 {
                WM_KEYDOWN | WM_SYSKEYDOWN => true,
                WM_KEYUP | WM_SYSKEYUP => false,
                _ => return false,
            };
            capture.route(key, down, capture.pointer_window())
        });
        if swallowed {
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

pub struct KeyboardCapture {
    thread_id: u32,
    active: Arc<AtomicBool>,
    area: Arc<Mutex<KeyboardCaptureArea>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl KeyboardCapture {
    pub fn start(
        hwnd: HWND,
        area: KeyboardCaptureArea,
        tx: mpsc::Sender<ControlMessage>,
        connected: Arc<AtomicBool>,
        route: KeyboardRoute,
        on_failure: impl FnOnce() + Send + 'static,
    ) -> Result<Self, String> {
        let hwnd = unsafe { GetAncestor(hwnd, GA_ROOT) }.0 as usize;
        let area = Arc::new(Mutex::new(area));
        let bounds = area.clone();
        let active = Arc::new(AtomicBool::new(true));
        let enabled = active.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("remote-keyboard".into())
            .spawn(move || unsafe {
                // Create the message queue before publishing the thread ID.
                let mut msg = MSG::default();
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                CAPTURE.with_borrow_mut(|slot| {
                    *slot = Some(Capture {
                        route: Some(route),
                        counts: KeyCounts::default(),
                        hwnd,
                        area: bounds,
                        active: enabled,
                        tx,
                        connected,
                        #[cfg(test)]
                        pointer_override: None,
                        pressed: BTreeSet::new(),
                        failed: false,
                    })
                });
                let hook = match GetModuleHandleW(None).and_then(|module| {
                    SetWindowsHookExW(
                        WH_KEYBOARD_LL,
                        Some(keyboard_hook),
                        Some(HINSTANCE(module.0)),
                        0,
                    )
                }) {
                    Ok(hook) => hook,
                    Err(error) => {
                        tracing::error!(%error, "键盘钩子安装失败");
                        let _ = ready_tx.send(Err(error.to_string()));
                        CAPTURE.with_borrow_mut(|slot| slot.take());
                        return;
                    }
                };
                // Release remote modifiers even if the webview is suspended
                // and no further keyboard event arrives after the cursor exits.
                let timer = SetTimer(None, 0, 20, None);
                let mut heartbeat = std::time::Instant::now();
                let module = GetModuleHandleW(None).unwrap();
                let class = w!("VntRawMouseInput");
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(raw_mouse_window),
                    hInstance: HINSTANCE(module.0),
                    lpszClassName: class,
                    ..Default::default()
                };
                RegisterClassW(&wc);
                let raw_window = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    w!(""),
                    WINDOW_STYLE::default(),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    Some(HINSTANCE(module.0)),
                    None,
                );
                let raw_window = match raw_window {
                    Ok(window) => window,
                    Err(error) => {
                        let _ = ready_tx.send(Err(format!("Raw Input 初始化失败: {error}")));
                        let _ = UnhookWindowsHookEx(hook);
                        let _ = KillTimer(None, timer);
                        CAPTURE.with_borrow_mut(|slot| slot.take());
                        return;
                    }
                };
                let mut was_active = false;
                let _ = ready_tx.send(Ok(GetCurrentThreadId()));
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    if msg.message == WM_TIMER {
                        CAPTURE.with_borrow_mut(|slot| {
                            if let Some(capture) = slot {
                                if !capture.connected.load(Ordering::Acquire) {
                                    capture.pressed.clear();
                                }
                                let active = capture.pointer_window() == capture.hwnd
                                    && capture.active.load(Ordering::Acquire);
                                let relative = active && capture.area.lock().unwrap().relative;
                                if let Err(error) = own_raw_mouse(raw_window, relative) {
                                    tracing::error!(%error,"Raw Input 注册失败");
                                    capture.release();
                                    capture.failed = true;
                                    capture.active.store(false, Ordering::Release);
                                    PostQuitMessage(0);
                                }
                                if !active {
                                    capture.release();
                                    if was_active {
                                        capture.reset();
                                    }
                                } else if capture.active.load(Ordering::Acquire)
                                    && heartbeat.elapsed().as_millis()
                                        >= u128::from(vnt_proto::input::HEARTBEAT_MS)
                                {
                                    heartbeat = std::time::Instant::now();
                                    capture.send_event(pb::InputEvent {
                                        order: None,
                                        ev: Some(pb::input_event::Ev::Heartbeat(
                                            pb::InputHeartbeat {},
                                        )),
                                    });
                                }
                                was_active = active;
                            }
                        });
                        continue;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if timer != 0 {
                    let _ = KillTimer(None, timer);
                }
                let _ = UnhookWindowsHookEx(hook);
                let _ = own_raw_mouse(raw_window, false);
                let _ = DestroyWindow(raw_window);

                let failed = CAPTURE.with_borrow_mut(|slot| {
                    let mut capture = slot.take().unwrap();
                    capture.reset();
                    let counts = capture.counts;
                    if counts.received != 0 {
                        tracing::info!(
                            target_screen = ?capture.route.as_ref().map(KeyboardRoute::id),
                            received = counts.received,
                            route_rejected = counts.route_rejected,
                            queued = counts.queued,
                            queue_failed = counts.queue_failed,
                            "键盘捕获统计"
                        );
                    }
                    capture.failed
                });
                if failed {
                    tracing::warn!("远程键盘捕获已暂停，请求复位输入");
                    on_failure();
                }
            })
            .map_err(|error| error.to_string())?;
        let thread_id = ready_rx.recv().map_err(|error| error.to_string())??;
        Ok(Self {
            thread_id,
            active,
            area,
            thread: Some(thread),
        })
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn set_area(&self, area: KeyboardCaptureArea) {
        *self.area.lock().unwrap() = area;
    }
}

impl Drop for KeyboardCapture {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_area() -> KeyboardCaptureArea {
        KeyboardCaptureArea {
            relative: false,
            left: i32::MIN,
            top: i32::MIN,
            right: i32::MAX,
            bottom: i32::MAX,
        }
    }

    #[test]
    fn child_capture_rejects_other_screens_and_changed_generations_without_misrouting_releases() {
        let (tx, mut rx) = mpsc::channel(16);
        let screens = Arc::new(Mutex::new(pb::ScreensState {
            display_error: String::new(),
            revision: 7,
            active_stream_id: 2,
            screens: vec![pb::ScreenInfo {
                stream_id: 2,
                generation: 3,
                available: true,
                ..Default::default()
            }],
        }));
        let mut capture = Capture {
            route: Some(KeyboardRoute {
                screens: screens.clone(),
                enabled: Arc::new(AtomicBool::new(true)),
                target: crate::client::ScreenInputTarget {
                    stream_id: 2,
                    generation: 3,
                    revision: 7,
                },
            }),
            counts: Default::default(),
            hwnd: 42,
            area: Arc::new(Mutex::new(test_area())),
            active: Arc::new(AtomicBool::new(true)),
            tx,
            connected: Arc::new(AtomicBool::new(true)),
            pointer_override: None,
            pressed: BTreeSet::new(),
            failed: false,
        };
        let key = KBDLLHOOKSTRUCT {
            vkCode: 0xa4,
            scanCode: 0x38,
            ..Default::default()
        };
        assert!(capture.route(&key, true, 42));
        let ControlMessage::ScreenPacket(packet) = rx.try_recv().unwrap() else {
            panic!("expected screen route");
        };
        assert_eq!(
            (packet.stream_id, packet.generation, packet.revision),
            (2, 3, 7)
        );
        {
            let mut state = screens.lock().unwrap();
            state.active_stream_id = 1;
            state.revision = 8;
        }
        assert!(!capture.route(&key, false, 42));
        assert!(capture.pressed.is_empty());
        assert!(
            rx.try_recv().is_err(),
            "old keyup must not be stamped with the new screen route"
        );
        {
            let mut state = screens.lock().unwrap();
            state.active_stream_id = 2;
            state.screens[0].generation = 4;
        }
        assert!(!capture.route(&key, true, 42));
        assert!(
            rx.try_recv().is_err(),
            "a replacement capture generation must not inherit a stale hook"
        );
        screens.lock().unwrap().screens[0].generation = 3;
        assert!(!capture.route(&key, true, 42), "stale revision");
        let route = capture.route.as_mut().unwrap();
        route.target.revision = 8;
        let enabled = route.enabled.clone();
        enabled.store(false, Ordering::Release);
        assert!(!capture.route(&key, true, 42), "switch pending");
        assert!(rx.try_recv().is_err());
        enabled.store(true, Ordering::Release);
        for down in [true, false] {
            assert!(capture.route(&key, down, 42));
            let ControlMessage::ScreenPacket(packet) = rx.try_recv().unwrap() else {
                panic!("expected refreshed screen route");
            };
            assert_eq!(
                (packet.stream_id, packet.generation, packet.revision),
                (2, 3, 8)
            );
        }
        assert_eq!(capture.counts.route_rejected, 4);
        assert_eq!(capture.counts.queued, 3);
    }

    #[test]
    fn disconnected_control_does_not_swallow_or_replay_keys() {
        let (tx, mut rx) = mpsc::channel(8);
        let connected = Arc::new(AtomicBool::new(true));
        let mut capture = Capture {
            route: None,
            counts: Default::default(),
            hwnd: 42,
            area: Arc::new(Mutex::new(test_area())),
            active: Arc::new(AtomicBool::new(true)),
            tx,
            connected: connected.clone(),
            pointer_override: None,
            pressed: BTreeSet::new(),
            failed: false,
        };
        let key = KBDLLHOOKSTRUCT {
            vkCode: 0x41,
            scanCode: 0x1e,
            ..Default::default()
        };
        assert!(capture.route(&key, true, 42));
        assert!(rx.try_recv().is_ok());
        connected.store(false, Ordering::Release);
        assert!(!capture.route(&key, false, 42));
        assert!(capture.pressed.is_empty());
        connected.store(true, Ordering::Release);
        assert!(!capture.route(&key, false, 42));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn virtual_key_only_injection_maps_win_alt_and_tab_to_wire_scancodes() {
        for (vk, expected) in [
            (0x5b, (0x5b, true)),
            (0xa4, (0x38, false)),
            (0x09, (0x0f, false)),
        ] {
            let key = KBDLLHOOKSTRUCT {
                vkCode: vk,
                flags: LLKHF_INJECTED,
                ..Default::default()
            };
            assert!(capturable(&key));
            assert_eq!(scan_code(&key), Some(expected));
        }
    }

    #[test]
    fn forwards_other_software_injection_but_consumes_our_own_tag_without_feedback() {
        let (tx, mut rx) = mpsc::channel(16);
        let mut capture = Capture {
            route: None,
            counts: Default::default(),
            hwnd: 42,
            area: Arc::new(Mutex::new(test_area())),
            active: Arc::new(AtomicBool::new(true)),
            tx,
            connected: Arc::new(AtomicBool::new(true)),
            pointer_override: None,
            pressed: BTreeSet::new(),
            failed: false,
        };
        // Nested remote-control software commonly injects the controller's
        // keyboard. These Win and Alt+Tab events are still remote input.
        for (vk, scan, flags) in [
            (0x5b, 0x5b, LLKHF_EXTENDED),
            (0xa4, 0x38, KBDLLHOOKSTRUCT_FLAGS(0)),
            (0x09, 0x0f, LLKHF_ALTDOWN),
        ] {
            let key = KBDLLHOOKSTRUCT {
                vkCode: vk,
                scanCode: scan,
                flags: flags | LLKHF_INJECTED,
                ..Default::default()
            };
            assert!(capturable(&key));
            for down in [true, false] {
                assert!(capture.route(&key, down, 42));
                let ControlMessage::InputEvent(pb::InputEvent {
                    order: None,
                    ev: Some(pb::input_event::Ev::Key(received)),
                }) = rx.try_recv().unwrap()
                else {
                    panic!("expected key")
                };
                assert_eq!((received.scancode, received.down), (scan, down));
            }
            let own = KBDLLHOOKSTRUCT {
                dwExtraInfo: vnt_input::INPUT_EXTRA_INFO,
                ..key
            };
            assert!(capture.route(&own, true, 42));
            assert!(capture.route(&own, false, 42));
            assert!(rx.try_recv().is_err());
        }
        assert!(capture.pressed.is_empty());
    }

    #[test]
    fn installs_and_stops_a_real_windows_hook() {
        let (tx, _rx) = mpsc::channel(8);
        // No real window can match this handle: install the actual hook and
        // exercise its message pump without intercepting desktop input.
        let capture = KeyboardCapture::start(
            HWND::default(),
            test_area(),
            tx,
            Arc::new(AtomicBool::new(true)),
            KeyboardRoute {
                screens: Default::default(),
                target: crate::client::ScreenInputTarget {
                    stream_id: 1,
                    generation: 1,
                    revision: 1,
                },
                enabled: Arc::new(AtomicBool::new(true)),
            },
            || {},
        )
        .expect("Windows keyboard hook must install successfully");
        assert!(!capture.thread.as_ref().unwrap().is_finished());
        drop(capture);
    }

    #[test]
    fn keyup_without_a_native_keydown_passes_through_to_the_dom() {
        let (tx, mut rx) = mpsc::channel(8);
        let mut capture = Capture {
            route: None,
            counts: Default::default(),
            hwnd: 42,
            area: Arc::new(Mutex::new(test_area())),
            active: Arc::new(AtomicBool::new(true)),
            tx,
            connected: Arc::new(AtomicBool::new(true)),
            pointer_override: None,
            pressed: BTreeSet::new(),
            failed: false,
        };
        let alt = KBDLLHOOKSTRUCT {
            scanCode: 0x38,
            ..Default::default()
        };
        assert!(!capture.route(&alt, false, 42));
        assert!(rx.try_recv().is_err());
        // Once native capture owns a down, it consumes exactly one matching
        // up. Another up belongs to the DOM fallback and must pass through.
        assert!(capture.route(&alt, true, 42));
        assert!(capture.route(&alt, false, 42));
        assert!(!capture.route(&alt, false, 42));
        for down in [true, false] {
            let ControlMessage::InputEvent(pb::InputEvent {
                order: None,
                ev: Some(pb::input_event::Ev::Key(key)),
            }) = rx.try_recv().unwrap()
            else {
                panic!("expected a key event")
            };
            assert_eq!((key.scancode, key.down), (0x38, down));
        }
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn native_callback_swallows_and_forwards_a_physical_key_exactly_once() {
        let (tx, mut rx) = mpsc::channel(8);
        // Exercise the actual callback boundary without installing a global
        // hook, injecting input, or depending on the active desktop being accessible.
        // Inject only the pointer hit-test; all callback routing remains real.
        CAPTURE.with_borrow_mut(|slot| {
            *slot = Some(Capture {
                route: None,
                counts: Default::default(),
                hwnd: 42,
                area: Arc::new(Mutex::new(test_area())),
                active: Arc::new(AtomicBool::new(true)),
                tx,
                connected: Arc::new(AtomicBool::new(true)),
                pointer_override: Some(42),
                pressed: BTreeSet::new(),
                failed: false,
            });
        });
        let key = KBDLLHOOKSTRUCT {
            vkCode: 0x41,
            scanCode: 0x1e,
            ..Default::default()
        };
        for (message, down) in [(WM_KEYDOWN, true), (WM_KEYUP, false)] {
            let result = unsafe {
                keyboard_hook(
                    0,
                    WPARAM(message as usize),
                    LPARAM(&key as *const _ as isize),
                )
            };
            // Nonzero prevents this same key from producing a DOM event.
            assert_eq!(result.0, 1);
            let ControlMessage::InputEvent(pb::InputEvent {
                order: None,
                ev: Some(pb::input_event::Ev::Key(key)),
            }) = rx.try_recv().unwrap()
            else {
                panic!("expected a key event")
            };
            assert_eq!((key.scancode, key.down), (0x1e, down));
            assert!(rx.try_recv().is_err());
        }
        CAPTURE.with_borrow_mut(|slot| {
            slot.take();
        });
    }

    #[test]
    fn alt_tab_repeats_in_order_and_focus_loss_releases_the_modifier() {
        let (tx, mut rx) = mpsc::channel(16);
        let mut capture = Capture {
            route: None,
            counts: Default::default(),
            hwnd: 42,
            area: Arc::new(Mutex::new(test_area())),
            active: Arc::new(AtomicBool::new(true)),
            tx,
            connected: Arc::new(AtomicBool::new(true)),
            pointer_override: None,
            pressed: BTreeSet::new(),
            failed: false,
        };
        let alt = KBDLLHOOKSTRUCT {
            scanCode: 0x38,
            ..Default::default()
        };
        let tab = KBDLLHOOKSTRUCT {
            scanCode: 0x0f,
            ..Default::default()
        };
        for (key, down) in [(&alt, true), (&tab, true), (&tab, true), (&tab, false)] {
            assert!(capture.route(key, down, 42));
        }
        // A switch to another local window must pass the next key through and
        // release remote Alt even when its physical keyup has not arrived.
        assert!(!capture.route(&tab, true, 99));
        let mut received = Vec::new();
        while let Ok(ControlMessage::InputEvent(pb::InputEvent {
            order: None,
            ev: Some(pb::input_event::Ev::Key(key)),
        })) = rx.try_recv()
        {
            received.push((key.scancode, key.down));
        }
        assert_eq!(
            received,
            [
                (0x38, true),
                (0x0f, true),
                (0x0f, true),
                (0x0f, false),
                (0x38, false)
            ]
        );
        assert!(capture.pressed.is_empty());
    }

    #[test]
    fn captures_system_shortcuts_but_leaves_fullscreen_and_pause_local() {
        for (vk, scan) in [
            (0xa4, 0x38),
            (0x09, 0x0f),
            (0xa0, 0x2a),
            (0x5b, 0x5b),
            (0x1b, 1),
        ] {
            assert!(capturable(&KBDLLHOOKSTRUCT {
                vkCode: vk,
                scanCode: scan,
                ..Default::default()
            }));
        }
        for key in [
            KBDLLHOOKSTRUCT {
                vkCode: 0x7a,
                scanCode: 0x57,
                ..Default::default()
            },
            KBDLLHOOKSTRUCT {
                vkCode: 0x13,
                scanCode: 0x45,
                ..Default::default()
            },
            KBDLLHOOKSTRUCT::default(),
        ] {
            assert!(!capturable(&key));
        }
    }

    #[test]
    fn releases_each_held_key_and_treats_congestion_as_failure() {
        let (tx, mut rx) = mpsc::channel(8);
        let mut capture = Capture {
            route: None,
            counts: Default::default(),
            hwnd: 0,
            area: Arc::new(Mutex::new(test_area())),
            active: Arc::new(AtomicBool::new(true)),
            tx,
            connected: Arc::new(AtomicBool::new(true)),
            pointer_override: None,
            pressed: BTreeSet::from([(0x38, false), (0x0f, false), (0x1d, true)]),
            failed: false,
        };
        capture.release();
        for _ in 0..3 {
            assert!(matches!(
                rx.try_recv().unwrap(),
                ControlMessage::InputEvent(pb::InputEvent {
                    order: None,
                    ev: Some(pb::input_event::Ev::Key(pb::KeyEvent { down: false, .. }))
                })
            ));
        }
        capture.release();
        assert!(rx.try_recv().is_err());
        for _ in 0..8 {
            capture.send(0x0f, false, true);
        }
        capture.send_event(pb::InputEvent {
            order: None,
            ev: Some(pb::input_event::Ev::Heartbeat(pb::InputHeartbeat {})),
        });
        assert!(!capture.failed);
        capture.send(0x0f, false, false);
        assert!(capture.failed);
        capture.failed = false;
        drop(rx);
        capture.send(0x0f, false, true);
        assert!(!capture.failed);
        assert!(!capture.active.load(Ordering::Acquire));
    }
}
