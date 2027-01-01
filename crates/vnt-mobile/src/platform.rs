//! Native media remains outside the shared application and the UI WebView.
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use vnt_client::platform::Outputs;
use vnt_proto::EventSink;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecoderChoice {
    pub codec: String,
    pub name: String,
    pub hardware: bool,
    pub max_width: u32,
    pub max_height: u32,
    pub max_fps: u32,
}

/// Implementations own decoder, display and audio resources. Calls must not wait
/// for the UI thread: events can be emitted from network and decoder workers.
pub trait NativePlatform: Send + Sync + 'static {
    fn begin(&self, epoch: u64, choices: Vec<DecoderChoice>, events: Arc<dyn EventSink>);
    fn outputs(&self, epoch: u64) -> Outputs;
    fn end(&self);
    fn foreground(&self, visible: bool);
    fn reset(&self);
    fn keyframe_needed(&self) -> bool;
    fn stats(&self) -> serde_json::Value;
}
