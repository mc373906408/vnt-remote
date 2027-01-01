pub mod clipboard;
mod color_depth;
pub mod config;
pub mod link;
pub mod logging;
pub mod region;
pub mod resolution;
pub mod screens;
pub mod server;
mod virtual_display;
#[cfg(windows)]
pub mod windows;
pub use vnt_proto::{EventSink, NoopEventSink};

pub mod status;
pub use vnt_webrtc as web;
#[cfg(windows)]
pub use windows::store;
#[cfg(unix)]
pub mod store;
