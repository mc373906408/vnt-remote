use super::*;

fn packed(format: Format, width: u32, height: u32) -> Pixels {
    let mut picture = Pixels {
        _source: None,
        storage: Vec::new(),
        width,
        height,
        pts_us: 0,
        format,
        matrix: 0,
        full_range: 0,
        primaries: 1,
        transfer: 1,
        planes: [std::ptr::null(); 3],
        strides: [0; 3],
    };
    picture.packed();
    picture
}

#[test]
fn tight_copy_respects_odd_chroma_dimensions_and_negative_stride() {
    let mut picture = packed(Format::I420, 3, 3);
    assert_eq!(picture.byte_len(), 17);
    let y = [7, 8, 9, 255, 4, 5, 6, 255, 1, 2, 3, 255u8];
    let uv = [10, 11, 255, 12, 13, 255, 14, 15, 255, 16, 17, 255u8];
    picture.planes = [y[8..].as_ptr(), uv.as_ptr(), uv[6..].as_ptr()];
    picture.strides = [-4, 3, 3];
    let mut copied = [0u8; 17];
    assert!(picture.copy_to(&mut copied[..16]).is_err());
    picture.copy_to(&mut copied).unwrap();
    assert_eq!(copied, std::array::from_fn(|i| i as u8 + 1));
    assert_eq!(packed(Format::Nv12, 3, 3).strides(), [3, 4, 0]);
    assert_eq!(packed(Format::P010, 3, 3).strides(), [6, 8, 0]);
}

#[test]
fn packed_444_and_semiplanar_sources_preserve_channel_order_and_crop() {
    let ayuv = [0, 0, 0, 0, 180, 64, 127, 255u8];
    let nv24_y = [0, 127u8];
    let nv24_uv = [0, 0, 64, 180u8];
    let mut source = FrameInfo {
        width: 1,
        height: 1,
        crop_x: 1,
        format: 6,
        ..Default::default()
    };
    source.planes[0] = ayuv.as_ptr();
    source.strides[0] = 8;
    let mut out = packed(Format::I444, 1, 1);
    unpack(&source, &mut out).unwrap();
    assert_eq!(out.storage, [127, 64, 180]);
    source.format = 4;
    source.planes = [nv24_y.as_ptr(), nv24_uv.as_ptr(), std::ptr::null()];
    source.strides = [2, 4, 0];
    out.storage.fill(0);
    unpack(&source, &mut out).unwrap();
    assert_eq!(out.storage, [127, 64, 180]);
    source.strides[1] = 3;
    assert!(unpack(&source, &mut out).is_err());
}

#[test]
fn p410_and_y410_normalize_to_little_endian_low_ten_bits() {
    let mut out = packed(Format::I44410, 1, 1);
    let mut source = FrameInfo {
        width: 1,
        height: 1,
        format: 9,
        ..Default::default()
    };
    let y410 = (33u32 | (700 << 10) | (1023 << 20) | (3 << 30)).to_le_bytes();
    source.planes[0] = y410.as_ptr();
    source.strides[0] = 4;
    unpack(&source, &mut out).unwrap();
    let expected = [700u16, 33, 1023].map(u16::to_le_bytes).concat();
    assert_eq!(out.storage, expected);
    let y = (700u16 << 6).to_le_bytes();
    let uv = [33u16 << 6, 1023 << 6].map(u16::to_le_bytes).concat();
    source.format = 7;
    source.planes = [y.as_ptr(), uv.as_ptr(), std::ptr::null()];
    source.strides = [2, 4, 0];
    out.storage.fill(0);
    unpack(&source, &mut out).unwrap();
    assert_eq!(out.storage, expected);
}

#[test]
fn planar_ten_bit_420_becomes_high_bit_interleaved_p010() {
    let y = [0u16, 1, 512, 1023].map(u16::to_le_bytes).concat();
    let u = 61u16.to_le_bytes();
    let v = 997u16.to_le_bytes();
    let source = FrameInfo {
        width: 2,
        height: 2,
        format: 3,
        planes: [y.as_ptr(), u.as_ptr(), v.as_ptr()],
        strides: [4, 2, 2],
        ..Default::default()
    };
    let mut out = packed(Format::P010, 2, 2);
    unpack(&source, &mut out).unwrap();
    let expected = [0u16, 1, 512, 1023, 61, 997]
        .map(|word| (word << 6).to_le_bytes())
        .concat();
    assert_eq!(out.storage, expected);
}
