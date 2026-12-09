//! Manual stage probe; keep continuous desktop motion and run without other benchmarks.
#![cfg(target_os = "macos")]

use std::time::{Duration, Instant};
use vnt_macos::{Encoder, Stream};

#[test]
#[ignore = "real desktop capture and hardware encoding; no network or display"]
fn capture_encode_stages() {
    let quality = std::env::var("NATIVE_PROBE_QUALITY")
        .unwrap_or_else(|_| "1".into())
        .parse::<u32>()
        .unwrap();
    let seconds = std::env::var("NATIVE_PROBE_SECONDS")
        .unwrap_or_else(|_| "20".into())
        .parse::<u64>()
        .unwrap();
    assert!(quality <= 1 && (1..=120).contains(&seconds));
    let mut capture = Stream::open(0, false).unwrap();
    capture.configure(false, false, 144).unwrap();
    let first_deadline = Instant::now() + Duration::from_secs(5);
    let first = loop {
        assert!(Instant::now() < first_deadline, "capture produced no frame");
        if let Some(frame) = capture.native_frame().unwrap() {
            break frame;
        }
    };
    let (width, height) = (first.width, first.height);
    drop(first);
    let mut encoder =
        Encoder::configured(true, width, height, 144, 30_000, 60_000, quality).unwrap();
    let thread = std::thread::current();
    encoder.set_waker(std::sync::Arc::new(move || thread.unpark()));
    let start = Instant::now();
    let warmup = Duration::from_secs(3);
    let until = warmup + Duration::from_secs(seconds);
    let mut output = vec![0; 8 * 1024 * 1024];
    let mut last_capture = start - Duration::from_secs(10);
    let mut pending = 0;
    let mut submitted = 0;
    let mut buckets = vec![0u32; seconds as usize];
    let mut submit_us = Vec::new();
    let mut codec_us = Vec::new();
    let mut transfer_us = Vec::new();
    let mut transform_us = Vec::new();
    loop {
        while let Some((_, _, _, stages)) = encoder.receive(&mut output).unwrap() {
            pending -= 1;
            let elapsed = start.elapsed();
            if elapsed >= warmup && elapsed < until {
                buckets[(elapsed - warmup).as_secs() as usize] += 1;
                codec_us.push(stages.codec_us);
                transfer_us.push(stages.transfer_us);
                transform_us.push(stages.transform_us);
            }
        }
        if start.elapsed() >= until {
            if pending == 0 {
                break;
            }
            assert!(start.elapsed() < until + Duration::from_secs(5));
            std::thread::park_timeout(Duration::from_millis(1));
            continue;
        }
        let delay = encoder.submission_delay();
        if delay != Some(Duration::ZERO) {
            std::thread::park_timeout(
                delay
                    .unwrap_or(Duration::from_millis(5))
                    .min(Duration::from_millis(5)),
            );
            continue;
        }
        let Some(frame) = capture.native_frame().unwrap() else {
            continue;
        };
        // The old polling API can return the same image repeatedly. Its age is
        // converted to Instant with microsecond jitter; do not count it twice.
        if frame.captured_at.saturating_duration_since(last_capture) < Duration::from_millis(1) {
            std::thread::park_timeout(Duration::from_millis(1));
            continue;
        }
        last_capture = frame.captured_at;
        let before = Instant::now();
        encoder
            .submit(
                Some(&frame),
                &[],
                [0, 0, width, height],
                start.elapsed().as_millis() as u64,
                submitted == 0,
            )
            .unwrap();
        assert!(!frame.has_cpu_pixels());
        pending += 1;
        submitted += 1;
        assert!(pending <= 2);
        if start.elapsed() >= warmup {
            submit_us.push(before.elapsed().as_micros() as u64);
        }
    }
    let summary = |mut values: Vec<u64>| {
        values.sort_unstable();
        let count = values.len();
        assert!(count > 0);
        format!(
            "mean={:.2}ms p95={:.2}ms",
            values.iter().sum::<u64>() as f64 / count as f64 / 1000.0,
            values[count * 95 / 100] as f64 / 1000.0
        )
    };
    println!("NATIVE_PROBE {width}x{height} quality={quality} fps={:.2} buckets={buckets:?} submit[{}] codec[{}] transfer[{}] transform[{}]", buckets.iter().sum::<u32>() as f64 / seconds as f64, summary(submit_us), summary(codec_us), summary(transfer_us), summary(transform_us));
}
