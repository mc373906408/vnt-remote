//! Native decoding and GPU presentation.
mod cursor;
mod decoder;
#[cfg(not(target_os = "linux"))]
pub mod gpu;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
pub mod gpu;
#[cfg(all(test, any(windows, target_os = "macos")))]
mod hdr_test;
pub mod output;
mod presentation;
#[cfg(not(target_os = "linux"))]
mod regions;
pub mod session;
mod telemetry;
pub use gpu::Viewport;
pub use session::Session;

pub const SOFTWARE_DECODE_SUPPORTED: bool = cfg!(any(windows, target_os = "linux"));
#[cfg(all(test, target_os = "macos"))]
mod metal_test;
#[cfg(all(test, windows))]
mod window_test;

const PROBES: [(&str, &[u8]); 3] = [
    ("h264", include_bytes!("../fixtures/h264.bin")),
    ("hevc", include_bytes!("../fixtures/hevc.bin")),
    ("av1", include_bytes!("../fixtures/av1.bin")),
];

// NVDEC needs at least 144x144 for HEVC. Use the same 32-aligned height for
// all HEVC profiles so the probe tests the format rather than a size limit.
const HEVC_PROBE_HEIGHT: u32 = 160;

fn probe_height(codec: &str) -> u32 {
    match codec {
        "hevc" => HEVC_PROBE_HEIGHT,
        _ => 128,
    }
}

fn probe_codec(gpu: &gpu::Gpu, codec: &str, data: &[u8], hardware: bool) -> anyhow::Result<()> {
    let height = probe_height(codec);
    let mut decoder = decoder::Decoder::new(codec, 192, height, hardware, gpu)?;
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
        (frame.info.width, frame.info.height) == (192, height),
        "Invalid probe frame dimensions"
    );
    gpu.probe_import(std::sync::Arc::new(frame))?;
    Ok(())
}

pub fn probe_hevc444(gpu: &gpu::Gpu) -> anyhow::Result<()> {
    let mut decoder = decoder::Decoder::new("hevc", 192, HEVC_PROBE_HEIGHT, true, gpu)?;
    let mut frames = decoder.decode(include_bytes!("../fixtures/hevc444.bin"), 0)?;
    frames.extend(decoder.flush()?);
    let frame = frames
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("No HEVC 4:4:4 output"))?;
    anyhow::ensure!(
        frame.info.hardware != 0 && matches!(frame.info.format, 4 | 6),
        "HEVC 4:4:4 hardware format was not preserved"
    );
    anyhow::ensure!(
        (frame.info.width, frame.info.height) == (192, HEVC_PROBE_HEIGHT),
        "Invalid HEVC 4:4:4 dimensions"
    );
    gpu.probe_import(std::sync::Arc::new(frame))?;
    Ok(())
}

/// Verify real Main10 PQ/BT.2020 decoding and P010 GPU import.
pub fn probe_hevc_hdr(gpu: &gpu::Gpu) -> anyhow::Result<()> {
    probe_hdr(gpu, false)
}
pub fn probe_hevc_hdr444(gpu: &gpu::Gpu) -> anyhow::Result<()> {
    probe_hdr(gpu, true)
}
fn probe_hdr(gpu: &gpu::Gpu, full_chroma: bool) -> anyhow::Result<()> {
    let mut decoder = decoder::Decoder::new("hevc", 192, HEVC_PROBE_HEIGHT, true, gpu)?;
    let mut frames = decoder.decode(
        if full_chroma {
            include_bytes!("../fixtures/hevc-hdr444.bin").as_slice()
        } else {
            include_bytes!("../fixtures/hevc-hdr.bin").as_slice()
        },
        0,
    )?;
    frames.extend(decoder.flush()?);
    let frame = frames
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("No HDR output"))?;
    anyhow::ensure!(
        frame.info.matches_format(if full_chroma { 3 } else { 2 })
            && (frame.info.width, frame.info.height) == (192, HEVC_PROBE_HEIGHT),
        "HDR hardware format or color information was not preserved"
    );
    gpu.probe_import(std::sync::Arc::new(frame))
}

/// Probe a real frame through the selected decoder and GPU plane importer.
/// The result describes 8-bit 4:2:0 support, not every possible codec profile.
pub fn probe(gpu: &gpu::Gpu) -> Vec<serde_json::Value> {
    PROBES.into_iter().filter(|(codec,_)|!cfg!(target_os="linux") || *codec!="av1").map(|(codec,data)| {
        let full_chroma = !cfg!(target_os="linux") && codec=="hevc" && probe_hevc444(gpu).is_ok();
        let hdr = !cfg!(target_os="linux") && codec=="hevc" && probe_hevc_hdr(gpu).is_ok();
        let hdr444 = if !cfg!(target_os="linux") && codec=="hevc" { probe_hevc_hdr444(gpu) } else { Err(anyhow::anyhow!("HDR 4:4:4 requires HEVC")) };
        let software = if SOFTWARE_DECODE_SUPPORTED {
            probe_codec(gpu,codec,data,false)
        } else {
            Err(anyhow::anyhow!("本机仅支持硬件解码"))
        };
        let hardware = probe_codec(gpu,codec,data,true);
        serde_json::json!({"codec":codec,"software":software.is_ok(),"hardware":hardware.is_ok(),"hevc444":full_chroma,"hevcHdr":hdr,"hevcHdr444":hdr444.is_ok(),"hevcHdr444Reason":hdr444.err().map(|e| e.to_string()),
            "hardwareReason":hardware.err().map(|e|e.to_string()),"softwareReason":software.err().map(|e|e.to_string())})
    }).collect()
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires VA-API or NVDEC"]
    fn linux_deferred_readback_recycles_without_pinning_decoder_surfaces() {
        use std::sync::Arc;
        let gpu = super::gpu::Gpu::new().unwrap();
        for (codec, bitstream) in &super::PROBES[..2] {
            let height = super::probe_height(codec);
            let mut decoder = super::decoder::Decoder::new(codec, 192, height, true, &gpu).unwrap();
            let mut held = Vec::new();
            for pts in 0..10 {
                let mut frames = decoder.decode(bitstream, pts).unwrap();
                let source = Arc::new(frames.pop().expect("low delay hardware picture"));
                assert_ne!(source.info.hardware, 0);
                assert!(source.info.planes[0].is_null());
                if pts == 6 {
                    assert!(source.cpu_frame().is_err(), "the pool must be bounded");
                    held.pop();
                    continue;
                }
                let copy = source.cpu_frame().unwrap().clone();
                assert!(Arc::ptr_eq(&copy, source.cpu_frame().unwrap()));
                assert_eq!(copy.info.format, 1);
                assert_eq!(copy.info.pts, i64::from(pts));
                assert!(copy.info.strides[..2].iter().all(|&pitch| pitch >= 192));
                let weak = Arc::downgrade(&source);
                drop(source);
                assert!(weak.upgrade().is_none());
                if pts < 6 {
                    held.push(copy);
                }
            }
            drop(decoder);
            for frame in held {
                gpu.probe_import(frame).unwrap();
            }
        }
    }

    #[test]
    #[ignore = "requires VideoToolbox/D3D11 HEVC 4:4:4 hardware"]
    fn hardware_444_decode_and_import() {
        let gpu = super::gpu::Gpu::new().unwrap();
        super::probe_hevc444(&gpu).unwrap();
    }

    #[test]
    #[ignore = "requires a D3D11/Metal GPU and the native video SDK runtime"]
    fn real_decoder_and_gpu_probe() {
        let gpu = super::gpu::Gpu::new().unwrap();
        for result in super::probe(&gpu) {
            eprintln!("{result}");
            assert_eq!(
                result["software"],
                super::SOFTWARE_DECODE_SUPPORTED,
                "{result}"
            );
            if !super::SOFTWARE_DECODE_SUPPORTED && result["codec"] != "av1" {
                assert_eq!(result["hardware"], true, "{result}");
            }
        }
    }
}
