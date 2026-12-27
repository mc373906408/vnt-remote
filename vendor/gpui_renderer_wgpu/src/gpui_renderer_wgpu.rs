mod cosmic_text_system;
mod wgpu_atlas;
mod wgpu_context;
mod wgpu_renderer;

pub use cosmic_text_system::*;
pub use wgpu;
pub use wgpu_atlas::*;
pub use wgpu_context::*;
#[cfg(all(
    not(target_family = "wasm"),
    any(test, feature = "bench-support", feature = "test-support")
))]
pub use wgpu_renderer::WgpuHeadlessRenderer;
pub use wgpu_renderer::{GpuContext, WgpuRenderer, WgpuSurfaceConfig};

use std::{cell::RefCell, collections::HashMap, rc::Rc};
use raw_window_handle::RawWindowHandle;

pub fn window_id(handle: RawWindowHandle) -> Option<usize> {
    match handle {
        RawWindowHandle::Xcb(h) => Some(h.window.get() as usize),
        RawWindowHandle::Xlib(h) => Some(h.window as usize),
        RawWindowHandle::Wayland(h) => Some(h.surface.as_ptr() as usize),
        _ => None,
    }
}

/// Valid only while encoding this window's current surface texture.
pub struct BackgroundTarget<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub encoder: &'a mut wgpu::CommandEncoder,
    pub view: &'a wgpu::TextureView,
    pub format: wgpu::TextureFormat,
    pub width: u32,
    pub height: u32,
}

type Painter = Rc<RefCell<dyn FnMut(BackgroundTarget<'_>) -> bool>>;
thread_local! {
    static PAINTERS: RefCell<HashMap<usize, Painter>> = RefCell::default();
}
pub fn paint_window_background(window: usize, paint: impl FnMut(BackgroundTarget<'_>) -> bool + 'static) -> BackgroundPaintGuard {
    let painter: Painter = Rc::new(RefCell::new(paint));
    PAINTERS.with_borrow_mut(|painters| painters.insert(window, painter.clone()));
    BackgroundPaintGuard {window, painter}
}

pub struct BackgroundPaintGuard {
    window: usize,
    painter: Painter,
}
impl Drop for BackgroundPaintGuard {
    fn drop(&mut self) {
        PAINTERS.with_borrow_mut(|painters| {
            if painters.get(&self.window).is_some_and(|p| Rc::ptr_eq(p, &self.painter)) {
                painters.remove(&self.window);
            }
        });
    }
}
