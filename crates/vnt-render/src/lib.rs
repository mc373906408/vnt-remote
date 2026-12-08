//! Native decoding and GPU presentation. No Tauri or browser objects cross this API.
mod cursor;
mod decoder;
pub mod gpu;
pub mod session;
mod telemetry;
pub use gpu::Viewport;
pub use session::{NativeWindow, Session};
#[cfg(all(test, target_os = "macos"))]
mod metal_test;
#[cfg(all(test, windows))]
mod window_test;

const PROBES: [(&str, &[u8]); 3] = [
    ("h264", include_bytes!("../fixtures/h264.bin")),
    ("hevc", include_bytes!("../fixtures/hevc.bin")),
    ("av1", include_bytes!("../fixtures/av1.bin")),
];

fn probe_codec(gpu: &gpu::Gpu, codec: &str, data: &[u8], hardware: bool) -> anyhow::Result<()> {
    let mut decoder = decoder::Decoder::new(codec, 192, 128, hardware, gpu)?;
    let mut frames = decoder.decode(data, 0)?;
    frames.extend(decoder.flush()?);
    let frame = frames
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("Decoder returned no frame"))?;
    anyhow::ensure!(
        (frame.info.hardware != 0) == hardware,
        "Unexpected decoder fallback"
    );
    anyhow::ensure!(
        (frame.info.width, frame.info.height) == (192, 128),
        "Invalid probe frame dimensions"
    );
    gpu.probe_import(std::sync::Arc::new(frame))?;
    Ok(())
}

/// Probe a real frame through the selected decoder and GPU plane importer.
/// The result describes 8-bit 4:2:0 support, not every possible codec profile.
pub fn probe(gpu: &gpu::Gpu) -> Vec<serde_json::Value> {
    PROBES.into_iter().map(|(codec,data)| {
        let software = probe_codec(gpu,codec,data,false);
        let hardware = probe_codec(gpu,codec,data,true);
        serde_json::json!({"codec":codec,"software":software.is_ok(),"hardware":hardware.is_ok(),
            "hardwareReason":hardware.err().map(|e|e.to_string()),"softwareReason":software.err().map(|e|e.to_string())})
    }).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires a D3D11/Metal GPU and the native video SDK runtime"]
    fn real_decoder_and_gpu_probe() {
        let gpu = super::gpu::Gpu::new().unwrap();
        for result in super::probe(&gpu) {
            eprintln!("{result}");
            assert_eq!(result["software"], true, "{result}");
        }
    }
}
