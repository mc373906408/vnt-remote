use crate::{decoder::Decoder, gpu::Gpu, Viewport};
use vnt_codec::{EncodeParams, QualityTier, ReconfigureResult};

#[test]
#[ignore = "requires Apple Silicon Metal / VideoToolbox hardware"]
fn native_videotoolbox_transform_reconfigure_and_decode() {
    let gpu = Gpu::new().unwrap();
    let caps = crate::probe(&gpu);
    assert!(caps.iter().all(|cap| cap["software"] == false));
    for codec in [vnt_proto::Codec::H264, vnt_proto::Codec::Hevc] {
        let mut encoder = vnt_codec::create_encoder(codec, true).unwrap();
        assert!(encoder.is_hardware());
        assert!(Decoder::new(codec.as_str(), 192, 128, false, &gpu).is_err());
        assert!(caps
            .iter()
            .any(|cap| cap["codec"] == codec.as_str() && cap["hardware"] == true));
        let mut params = EncodeParams::new(192, 128, 60, 2000);
        encoder.configure(&params).unwrap();
        assert!(encoder.runtime_capabilities().gpu_transform);
        let pixels: Vec<u8> = (0..192 * 128).flat_map(|_| [0, 255, 0, 255]).collect();
        let mut packets = Vec::new();
        for index in 0..12 {
            if index == 4 {
                params.bitrate_kbps = 1200;
                let result = encoder.reconfigure(&params, QualityTier::Speed).unwrap();
                assert_ne!(result, ReconfigureResult::Unchanged);
                eprintln!("{codec:?} bitrate reconfigure: {result:?}");
                let mut invalid = params;
                invalid.width = 191;
                assert!(encoder.configure(&invalid).is_err());
            }
            encoder.force_keyframe().unwrap();
            packets.clear();
            encoder.encode(&pixels, index * 16, &mut packets).unwrap();
            assert_eq!(packets.len(), 1, "low latency encoder buffered a frame");
            assert!(packets[0].keyframe);
            let mut decoder = Decoder::new(codec.as_str(), 192, 128, true, &gpu).unwrap();
            let mut decoded = decoder.decode(&packets[0].data, index as u32 * 16).unwrap();
            decoded.extend(decoder.flush().unwrap());
            assert_eq!(decoded.len(), 1);
            assert_ne!(decoded[0].info.hardware, 0);
            let actual = gpu
                .validation_pixels(
                    &decoded[0],
                    Viewport {
                        width: 64,
                        height: 64,
                        window_width: 64,
                        window_height: 64,
                        visible: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            for pixel in actual.as_chunks::<4>().0 {
                assert!(
                    pixel[0] < 15 && pixel[1] > 240 && pixel[2] < 15,
                    "{codec:?}: {pixel:?}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires Apple Silicon Metal / VideoToolbox hardware"]
fn metal_decode_pool_is_bounded_and_frames_outlive_decoder() {
    let gpu = Gpu::new().unwrap();
    let mut decoder = Decoder::new("h264", 192, 128, true, &gpu).unwrap();
    let mut retained = Vec::new();
    for i in 0..16 {
        retained.extend(decoder.decode(crate::PROBES[0].1, i * 16).unwrap());
        gpu.wait().unwrap();
        assert!(retained.len() <= 4);
    }
    assert_eq!(retained.len(), 4);
    retained.clear();
    for i in 16..20 {
        retained.extend(decoder.decode(crate::PROBES[0].1, i * 16).unwrap());
        gpu.wait().unwrap();
    }
    assert!(
        !retained.is_empty(),
        "pool did not recover after readers released frames"
    );
    drop(decoder);
    for frame in retained {
        gpu.probe_import(std::sync::Arc::new(frame)).unwrap();
    }
}
