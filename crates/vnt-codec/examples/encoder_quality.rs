//! Compare production Windows encoder presets with identical desktop pixels.
//! Arguments: source.bgra output-directory h264|hevc speed|balanced kbps
//! The input is 1920x1080 BGRA. Output includes Annex B, timings and source frames.

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;
    use std::time::Instant;
    use vnt_codec::{create_encoder_for_mode, EncodeParams, QualityTier};

    let arguments: Vec<String> = std::env::args().collect();
    if arguments.len() != 6 {
        return Err("expected source.bgra output-directory h264|hevc speed|balanced kbps".into());
    }
    let base = std::fs::read(&arguments[1])?;
    let directory = std::path::PathBuf::from(&arguments[2]);
    let codec = match arguments[3].as_str() {
        "h264" => vnt_proto::Codec::H264,
        "hevc" => vnt_proto::Codec::Hevc,
        _ => return Err("expected h264 or hevc".into()),
    };
    let quality = match arguments[4].as_str() {
        "speed" => QualityTier::Speed,
        "balanced" => QualityTier::Balanced,
        _ => return Err("expected speed or balanced".into()),
    };
    let kbps = arguments[5].parse::<u32>()?;
    let (width, height, fps, frames) = (1920usize, 1080usize, 60u32, 360usize);
    if base.len() != width * height * 4 {
        return Err("source must contain exactly 1920x1080 BGRA pixels".into());
    }
    std::fs::create_dir_all(&directory)?;
    let label = format!("{}-{}-{kbps}", codec.as_str(), arguments[4]);
    let mut params = EncodeParams::new(width as u32, height as u32, fps, kbps);
    params.gop = fps * 30;
    let mut encoder = create_encoder_for_mode(codec, vnt_proto::pb::EncoderMode::Hardware)?;
    encoder.configure(&params)?;
    encoder.reconfigure(&params, quality)?;
    if !encoder.is_hardware() || !encoder.name().starts_with("QSV / VPL") {
        return Err(format!("expected QSV hardware, selected {}", encoder.name()).into());
    }
    let extension = if codec == vnt_proto::Codec::H264 {
        "h264"
    } else {
        "hevc"
    };
    let mut stream = std::io::BufWriter::new(std::fs::File::create(
        directory.join(format!("{label}.{extension}")),
    )?);
    let mut timing = std::io::BufWriter::new(std::fs::File::create(
        directory.join(format!("{label}.csv")),
    )?);
    writeln!(
        timing,
        "frame,pts_ms,encode_us,transfer_us,transform_us,codec_us,bytes,keyframe"
    )?;
    let mut pixels = base.clone();
    let mut samples = Vec::new();
    let mut output_frames = 0usize;
    let mut output_bytes = 0usize;
    for index in 0..frames {
        pixels.copy_from_slice(&base);
        // A fixed six-second sequence: static, scrolling text, then static recovery.
        let offset = index.saturating_sub(59).min(180) * 5;
        let (left, top, right, bottom) = (40usize, 220usize, 1240usize, 900usize);
        for row in top..bottom {
            let source_row = top + (row - top + offset) % (bottom - top);
            let source = (source_row * width + left) * 4;
            let target = (row * width + left) * 4;
            pixels[target..target + (right - left) * 4]
                .copy_from_slice(&base[source..source + (right - left) * 4]);
        }
        if [120, 239].contains(&index) {
            let source = directory.join(format!("source-{index:06}.bgra"));
            if !source.exists() {
                std::fs::write(source, &pixels)?;
            }
        }
        let mut packets = Vec::new();
        let pts = index as u64 * 1000 / u64::from(fps);
        let started = Instant::now();
        encoder.encode(&pixels, pts, &mut packets)?;
        let elapsed = started.elapsed().as_micros() as u64;
        if packets.len() != 1 || packets[0].pts_ms != pts {
            return Err(format!("unexpected buffered or reordered output at frame {index}").into());
        }
        let stages = encoder.last_stages().unwrap_or_default();
        let packet = &packets[0];
        stream.write_all(&packet.data)?;
        writeln!(
            timing,
            "{index},{pts},{elapsed},{},{},{},{},{}",
            stages.transfer_us,
            stages.transform_us,
            stages.codec_us,
            packet.data.len(),
            packet.keyframe
        )?;
        output_frames += 1;
        output_bytes += packet.data.len();
        if index >= 30 {
            samples.push(elapsed);
        }
    }
    stream.flush()?;
    timing.flush()?;
    let total_encode_us: u64 = samples.iter().sum();
    samples.sort_unstable();
    let percentile_ms = |percent: usize| {
        samples[(samples.len() * percent).div_ceil(100).saturating_sub(1)] as f64 / 1000.0
    };
    let result = serde_json::json!({
        "label": label, "encoder": encoder.name(), "hardware": encoder.is_hardware(),
        "codec": codec.as_str(), "requestedPreset": arguments[4],
        "width": width, "height": height, "fps": fps, "bitrateKbps": kbps,
        "inputFrames": frames, "outputFrames": output_frames, "outputBytes": output_bytes,
        "warmupFrames": 30, "encodeSamples": samples.len(),
        "encodeP50Ms": percentile_ms(50), "encodeP95Ms": percentile_ms(95),
        "encodeP99Ms": percentile_ms(99),
        "encodeThroughputFps": samples.len() as f64 * 1e6 / total_encode_us as f64,
        "payloadMbps": output_bytes as f64 * 8.0 * f64::from(fps) / frames as f64 / 1e6,
        "inputPath": "production QSV encoder with CPU BGRA upload and GPU NV12 conversion"
    });
    std::fs::write(
        directory.join(format!("{label}.json")),
        serde_json::to_vec_pretty(&result)?,
    )?;
    println!("{result}");
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows encoder comparison only");
}
