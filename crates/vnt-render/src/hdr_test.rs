//! Actual capture format transitions; no screen pixels are saved.
use crate::{decoder::Decoder, gpu::Gpu};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use vnt_capture::{CaptureEvent, CaptureSubscription};
fn frame(capture: &mut CaptureSubscription, hdr: bool) -> Arc<vnt_capture::CapturedFrame> {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        assert!(
            Instant::now() < deadline,
            "capture did not transition to HDR={hdr}"
        );
        match capture.recv_event(true, Some(Duration::from_millis(100))) {
            CaptureEvent::Frame(frame)
                if frame.native.as_ref().is_some_and(|f| f.is_hdr() == hdr) =>
            {
                return frame
            }
            CaptureEvent::Closed => panic!("capture closed during format transition"),
            _ => {}
        }
    }
}
#[test]
#[ignore = "requires an interactive desktop, HDR capture API and HEVC hardware"]
fn hdr_capture_shared_sdr_encoding_and_return_to_sdr() {
    struct CaptureLog;
    impl log::Log for CaptureLog {
        fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
            metadata.level() <= log::Level::Warn
        }
        fn log(&self, record: &log::Record<'_>) {
            if self.enabled(record.metadata()) {
                eprintln!("{}: {}", record.target(), record.args());
            }
        }
        fn flush(&self) {}
    }
    static LOG: CaptureLog = CaptureLog;
    if log::set_logger(&LOG).is_ok() {
        log::set_max_level(log::LevelFilter::Warn);
    }
    let index = vnt_capture::list_monitors()
        .unwrap()
        .into_iter()
        .find(|m| m.primary)
        .unwrap()
        .index;
    let source = vnt_capture::SharedCapture::monitor(index);
    let mut sdr = source.subscribe(30).unwrap();
    let mut hdr = source.subscribe(144).unwrap();
    hdr.set_hdr(true);
    let input = frame(&mut hdr, true);
    let native = input.native.as_ref().unwrap();
    let gpu = Gpu::new().unwrap();
    let full_supported = vnt_codec::probe_hevc_hdr444() && crate::probe_hevc_hdr444(&gpu).is_ok();
    for (dynamic, full) in [(true, false), (true, true), (false, false)] {
        if full && !full_supported {
            continue;
        }
        let mut params = vnt_codec::EncodeParams::new(192, crate::HEVC_PROBE_HEIGHT, 144, 2000);
        params.hdr = dynamic;
        params.full_chroma = full;
        let mut encoder = vnt_codec::create_encoder(vnt_proto::Codec::Hevc, true).unwrap();
        encoder.configure(&params).unwrap();
        let mut packets = Vec::new();
        assert!(encoder
            .encode_native_region(
                native,
                [0, 0, input.width & !1, input.height & !1],
                0,
                &mut packets
            )
            .unwrap());
        assert!(encoder.is_hardware());
        assert!(!native.has_cpu_pixels());
        assert_eq!(packets.len(), 1);
        assert_eq!(
            vnt_codec::dependencies::is_hevc_hdr10(&packets[0].data),
            dynamic && !full
        );
        assert_eq!(
            vnt_codec::dependencies::is_hevc_hdr444(&packets[0].data),
            dynamic && full
        );
        let mut decoder = Decoder::new("hevc", 192, crate::HEVC_PROBE_HEIGHT, true, &gpu).unwrap();
        let mut decoded = decoder.decode(&packets[0].data, 0).unwrap();
        decoded.extend(decoder.flush().unwrap());
        assert_eq!(decoded.len(), 1);
        assert_eq!(
            decoded[0].info.format,
            if full {
                if cfg!(windows) {
                    9
                } else {
                    7
                }
            } else if dynamic {
                2
            } else {
                1
            }
        );
        if dynamic {
            assert!(decoded[0].info.matches_format(if full { 3 } else { 2 }));
        }
        gpu.probe_import(Arc::new(decoded.remove(0))).unwrap();
    }
    // A software SDR subscriber also receives a tone-mapped CPU representation.
    let shared = frame(&mut sdr, true);
    let pixels = shared.native.as_ref().unwrap().cpu_pixels().unwrap();
    assert_eq!(
        pixels.len(),
        shared.width as usize * shared.height as usize * 4
    );
    assert!(pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    drop(shared);
    drop(input);
    drop(hdr);
    let returned = frame(&mut sdr, false);
    assert!(!returned.native.as_ref().unwrap().is_hdr());
}
