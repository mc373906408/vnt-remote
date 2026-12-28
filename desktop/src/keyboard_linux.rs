use crate::{
    client::{screens, ClientHandle, InputArg, ScreenInputTarget},
    commands::KeyboardCaptureArea,
};
use std::{cell::Cell, rc::Rc, sync::atomic::Ordering};

pub struct KeyboardCapture {
    _guard: gpui_platform_linux::KeyGuard,
    relative: Rc<Cell<bool>>,
}
impl KeyboardCapture {
    pub fn start(
        window: usize,
        handle: &ClientHandle,
        area: KeyboardCaptureArea,
        route: Option<ScreenInputTarget>,
    ) -> Result<Self, String> {
        let route = route.ok_or("屏幕尚未就绪")?;
        let screens = handle.screens.clone();
        let tx = handle.control_tx.clone();
        let connected = handle.control_flag();
        let fail = handle.failure_callback();
        let relative = Rc::new(Cell::new(area.relative));
        let locked = relative.clone();
        let guard = gpui_platform_linux::on_physical_key(window, move |code, down| {
            // F11 and the relative pointer escape key belong to the local window.
            if code == 87 || (code == 1 && locked.get()) || !connected.load(Ordering::Acquire) {
                return false;
            }
            let Some((scancode, extended)) = vnt_input::set1(code) else {
                return false;
            };
            let event = InputArg::Key {
                scancode,
                extended,
                down,
            };
            let Ok(message) = event.into_message() else {
                return false;
            };
            if let Some(message) = screens::input(
                &screens,
                message,
                Some((route.stream_id, route.generation, route.revision)),
            ) {
                if tx.try_send(message).is_err() {
                    fail();
                }
            }
            true
        });
        Ok(Self {
            _guard: guard,
            relative,
        })
    }
    pub fn set_area(&self, area: KeyboardCaptureArea) {
        self.relative.set(area.relative);
    }
}
