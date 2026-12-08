//! Explicit local capture/encode validation, with a temporary moving test window.
#[cfg(windows)]
#[allow(dead_code)]
#[path = "../../vnt-capture/tests/support/motion.rs"]
mod motion;

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{io::Write, time::Instant};
    use vnt_codec::EncodeParams;
    env_logger::init();
    // The test window uses sleep to animate; give the stimulus a 1 ms clock.
    // Production capture and encoder waits use their own high-resolution timers.
    let _stimulus_timer = motion::Timer::new();
    let _motion = motion::Stimulus::new()?;
    let source = vnt_capture::SharedCapture::monitor(0);
    let mut capture = source.subscribe(60)?;
    let args: Vec<_> = std::env::args().collect();
    let codec = if args.get(1).is_some_and(|s| s == "h264") {
        vnt_proto::Codec::H264
    } else {
        vnt_proto::Codec::Hevc
    };
    let cpu = args.get(2).is_some_and(|s| s == "cpu");
    let mut encoder = vnt_codec::create_encoder(codec, true)?;
    let mut output = Vec::new();
    let mut times = Vec::new();
    let mut capture_times = Vec::new();
    let mut params = None;
    let start = Instant::now();
    let mut steady = Instant::now();
    let mut warmup_packets = 0;
    let frame_count = 300;
    for index in 0..frame_count {
        if index == 10 {
            steady = Instant::now();
            warmup_packets = output.len();
        }
        let frame = capture.recv().ok_or("capture closed")?;
        if params != Some((frame.width, frame.height)) {
            encoder.configure(&EncodeParams::new(frame.width, frame.height, 60, 12000))?;
            params = Some((frame.width, frame.height));
        }
        let before = Instant::now();
        if cpu {
            encoder.encode(frame.pixels()?, frame.pts_ms, &mut output)?;
        } else {
            let native = frame.native.as_ref().ok_or("no native capture")?;
            if !encoder.encode_native(native, frame.pts_ms, &mut output)? {
                return Err("GPU input fell back to CPU".into());
            }
            assert!(!native.has_cpu_pixels(), "GPU path read back pixels");
        }
        times.push(before.elapsed().as_secs_f64() * 1000.);
        capture_times.push(frame.capture_ms);
    }
    let wall = start.elapsed().as_secs_f64();
    let steady_wall = steady.elapsed().as_secs_f64();
    times.drain(..10);
    capture_times.drain(..10);
    times.sort_by(f64::total_cmp);
    capture_times.sort_unstable();
    let dir = std::path::Path::new(".cache/native-video/validation");
    std::fs::create_dir_all(dir)?;
    let file = dir.join(format!(
        "native-{}-{}.packets",
        codec.as_str(),
        if cpu { "cpu" } else { "gpu" }
    ));
    let mut writer = std::fs::File::create(&file)?;
    for packet in &output {
        writer.write_all(&(packet.data.len() as u32).to_le_bytes())?;
        writer.write_all(&packet.data)?;
    }
    let (w, h) = params.unwrap();
    let steady_fps = (output.len() - warmup_packets) as f64 / steady_wall;
    let report = serde_json::json!({
        "codec":codec.as_str(), "cpuReadback":cpu, "width":w,"height":h,
        "frames":output.len(),"warmupFrames":10,"wallSeconds":wall,
        "steadySeconds":steady_wall,"steadyFps":steady_fps,
        "encodeMs":{"p50":times[times.len()/2],"p95":times[times.len()*95/100]},
        "captureP95Ms":capture_times[capture_times.len()*95/100],
        "subscriptionDrops":capture.dropped_frames(),
        "method":"moving local window; WGC capture + HEVC/H264 hardware encode; first 10 frames excluded; no network or scanout timing"
    });
    std::fs::write(
        file.with_extension("json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    println!("NATIVE {report}");
    assert_eq!(
        output.len(),
        frame_count,
        "low-delay encoder stalled or buffered frames"
    );
    Ok(())
}
#[cfg(not(windows))]
fn main() {}
