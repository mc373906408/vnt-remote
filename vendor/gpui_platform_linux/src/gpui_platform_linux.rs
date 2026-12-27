#![cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux;

pub use linux::{current_platform, linux_platform};

use std::{cell::RefCell, collections::HashMap, rc::Rc};

type KeyHandler = Rc<dyn Fn(u16, bool) -> bool>;
thread_local! {
    static KEY_HANDLERS: RefCell<HashMap<usize, KeyHandler>> = RefCell::default();
}

/// A focused window may consume physical keys before layout, modifiers and IME processing.
pub fn on_physical_key(window: usize, handle: impl Fn(u16, bool) -> bool + 'static) -> KeyGuard {
    let handle: KeyHandler = Rc::new(handle);
    KEY_HANDLERS.with_borrow_mut(|handlers| handlers.insert(window, handle.clone()));
    KeyGuard { window, handle }
}

fn physical_key(window: usize, code: u32, down: bool) -> bool {
    let Ok(code) = u16::try_from(code) else { return false };
    let handle = KEY_HANDLERS.with_borrow(|handlers| handlers.get(&window).cloned());
    handle.is_some_and(|handle| handle(code, down))
}

pub struct KeyGuard {
    window: usize,
    handle: KeyHandler,
}

impl Drop for KeyGuard {
    fn drop(&mut self) {
        KEY_HANDLERS.with_borrow_mut(|handlers| {
            if handlers.get(&self.window).is_some_and(|current| Rc::ptr_eq(current, &self.handle)) {
                handlers.remove(&self.window);
            }
        });
    }
}
