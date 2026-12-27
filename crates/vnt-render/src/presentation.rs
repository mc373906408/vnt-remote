use crate::gpu::Gpu;
use anyhow::Result;
use std::sync::{Arc, Mutex};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Viewport {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub window_width: u32,
    pub window_height: u32,
    pub visible: bool,
}

pub struct Devices(Mutex<Arc<Gpu>>);
impl Devices {
    pub fn new(gpu: Arc<Gpu>) -> Self {
        Self(Mutex::new(gpu))
    }
    pub fn current(&self) -> Arc<Gpu> {
        self.0.lock().unwrap().clone()
    }
    pub fn recover(&self) -> Result<Arc<Gpu>> {
        let mut gpu = self.0.lock().unwrap();
        if gpu.is_lost() {
            *gpu = Gpu::new()?;
        }
        Ok(gpu.clone())
    }
}
