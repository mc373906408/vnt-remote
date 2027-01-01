//! The Android WebView and iOS WKWebView load the same offline Dioxus UI.
//! Native media is behind a transparent viewport, never a DOM video element.
#[cfg(target_arch = "wasm32")]
mod app;
#[cfg(target_arch = "wasm32")]
mod controls;
#[cfg(target_arch = "wasm32")]
mod workspace;
#[cfg(target_arch = "wasm32")]
pub use app::*;
