use vnt_client::bridge::BridgeMsg;
use vnt_codec::dependencies::{is_hevc_444_8, is_hevc_hdr10, is_hevc_hdr444};
use vnt_proto::pb::VideoFormat;

/// A single-screen probe must catch fallback after the welcome message,
/// including a transient downgrade followed by a successful reconfiguration.
#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveFormat {
    configurations: usize,
    last_format: Option<i32>,
    first_mismatch: Option<String>,
    checked_keyframes: usize,
    mismatched_keyframes: usize,
}

impl LiveFormat {
    pub fn observe(&mut self, message: &BridgeMsg, requested: i32) {
        match message {
            BridgeMsg::Text(text) if text.contains("\"streamInfo\"") => {
                let Ok(info) = serde_json::from_str::<serde_json::Value>(text) else {
                    return;
                };
                if info["type"] != "streamInfo" {
                    return;
                }
                self.configurations += 1;
                self.last_format = info["videoFormat"].as_i64().and_then(|n| n.try_into().ok());
                if self.last_format != Some(requested) && self.first_mismatch.is_none() {
                    self.first_mismatch = Some(format!(
                        "epoch {} format {}: {}",
                        info["epoch"], info["videoFormat"], info["videoFormatReason"]
                    ));
                }
            }
            BridgeMsg::Video {
                keyframe: true,
                data,
                trace,
                ..
            } if trace.region_base.is_none() => {
                let valid = match VideoFormat::try_from(requested) {
                    Ok(VideoFormat::VideoYuv4448) => is_hevc_444_8(data),
                    Ok(VideoFormat::VideoHdr42010) => is_hevc_hdr10(data),
                    Ok(VideoFormat::VideoHdr44410) => is_hevc_hdr444(data),
                    _ => return,
                };
                self.checked_keyframes += 1;
                self.mismatched_keyframes += usize::from(!valid);
            }
            _ => {}
        }
    }

    pub fn verified(&self, requested: i32) -> bool {
        self.last_format == Some(requested)
            && self.first_mismatch.is_none()
            && self.mismatched_keyframes == 0
            && (requested == 0 || self.checked_keyframes > 0)
    }
}

#[test]
fn hdr_requires_both_runtime_configuration_and_matching_bitstream() {
    let config = |format| {
        BridgeMsg::Text(serde_json::json!({"type":"streamInfo", "videoFormat":format}).to_string())
    };
    let keyframe = |data: &'static [u8]| BridgeMsg::Video {
        stream_id: 1,
        generation: 2,
        keyframe: true,
        pts_ms: 0,
        trace: Default::default(),
        data: data.into(),
    };
    let mut check = LiveFormat::default();
    check.observe(&config(3), 3);
    assert!(!check.verified(3));
    check.observe(
        &keyframe(include_bytes!(
            "../../../crates/vnt-render/fixtures/hevc-hdr444.bin"
        )),
        3,
    );
    assert!(check.verified(3));
    let mut fallback = check.clone();
    fallback.observe(&config(0), 3);
    fallback.observe(&config(3), 3);
    assert!(!fallback.verified(3));
    check.observe(
        &keyframe(include_bytes!(
            "../../../crates/vnt-render/fixtures/hevc.bin"
        )),
        3,
    );
    assert!(!check.verified(3));
}
