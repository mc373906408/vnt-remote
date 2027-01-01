use super::*;
use webrtc::{
    interceptor::{
        mock::{mock_builder::MockBuilder, mock_interceptor::MockInterceptor},
        Attributes, RTPReader,
    },
    peer_connection::peer_connection_state::RTCPeerConnectionState,
    rtcp::transport_feedbacks::transport_layer_nack::{NackPair, TransportLayerNack},
    rtp::{header::Header, packet::Packet},
    rtp_transceiver::{
        rtp_transceiver_direction::RTCRtpTransceiverDirection, RTCRtpTransceiverInit,
    },
    track::track_local::TrackLocalWriter,
};

struct RepairObserver {
    reader: Arc<dyn RTPReader + Send + Sync>,
    received: mpsc::UnboundedSender<Packet>,
}

#[async_trait::async_trait]
impl RTPReader for RepairObserver {
    async fn read(
        &self,
        buffer: &mut [u8],
        attributes: &Attributes,
    ) -> std::result::Result<(Packet, Attributes), webrtc::interceptor::Error> {
        let (packet, attributes) = self.reader.read(buffer, attributes).await?;
        let _ = self.received.send(packet.clone());
        Ok((packet, attributes))
    }
}

fn video_offer(hevc: bool) -> String {
    let (name, fmtp) = if hevc {
        ("H265", "profile-id=1;level-id=153")
    } else {
        ("H264", "packetization-mode=1;profile-level-id=42e01f")
    };
    format!(
        "m=video 9 UDP/TLS/RTP/SAVPF 96 97 98\r\na=rtpmap:96 {name}/90000\r\n\
             a=fmtp:96 {fmtp}\r\na=rtpmap:97 rtx/90000\r\na=fmtp:97 apt=98\r\n\
             a=rtpmap:98 RTX/90000\r\na=fmtp:98 apt = 96;rtx-time=2000\r\n"
    )
}

fn audio_codec() -> RTCRtpCodecParameters {
    RTCRtpCodecParameters {
        payload_type: 111,
        capability: RTCRtpCodecCapability {
            mime_type: MIME_TYPE_OPUS.into(),
            clock_rate: 48000,
            channels: 2,
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn rtx_uses_only_the_selected_videos_offered_association() {
    for hevc in [false, true] {
        let offer = video_offer(hevc);
        let (video, _) = codec(&offer, hevc).unwrap();
        let repair = rtx_codec(&offer, &video).unwrap();
        assert_eq!(repair.payload_type, 98);
        assert_eq!(repair.capability.sdp_fmtp_line, "apt=96");
        for invalid in [
            offer.replace("apt = 96", "apt=95"),
            offer.replace("apt = 96", "apt=96;apt=96"),
            offer.replace("96 97 98", "96 97"),
            offer.replace("rtpmap:98 RTX/90000", "rtpmap:98 RTX/48000"),
            offer
                .replace("rtpmap:98 RTX/90000", "rtpmap:128 RTX/90000")
                .replace("fmtp:98", "fmtp:128")
                .replace("96 97 98", "96 97 128"),
            offer.replace(
                "a=rtpmap:98",
                "m=audio 9 UDP/TLS/RTP/SAVPF 98\r\na=rtpmap:98",
            ),
        ] {
            assert!(rtx_codec(&invalid, &video).is_none(), "{invalid}");
        }
        let without_rtx = offer
            .lines()
            .filter(|line| {
                !line.contains("rtx")
                    && !line.contains("RTX")
                    && !line.starts_with("a=fmtp:97")
                    && !line.starts_with("a=fmtp:98")
            })
            .collect::<Vec<_>>()
            .join("\r\n");
        assert!(codec(&without_rtx, hevc).is_ok());
        assert!(rtx_codec(&without_rtx, &video).is_none());
    }
}

async fn gathered(
    pc: &RTCPeerConnection,
    description: RTCSessionDescription,
) -> Result<RTCSessionDescription> {
    let mut gathering = pc.gathering_complete_promise().await;
    pc.set_local_description(description).await?;
    tokio::time::timeout(Duration::from_secs(5), gathering.recv()).await?;
    pc.local_description().await.context("missing gathered SDP")
}

async fn nack_roundtrip(hevc: bool, default_responder: bool) -> Result<()> {
    let (video, _) = codec(&video_offer(hevc), hevc)?;
    let mut engine = MediaEngine::default();
    engine.register_codec(video.clone(), RTPCodecType::Video)?;
    engine.register_codec(
        rtx_codec(&video_offer(hevc), &video).unwrap(),
        RTPCodecType::Video,
    )?;
    engine.register_header_extension(
        RTCRtpHeaderExtensionCapability {
            uri: webrtc::sdp::extmap::ABS_SEND_TIME_URI.into(),
        },
        RTPCodecType::Video,
        None,
    )?;
    // webrtc-rs 0.17 drains RTX without delivering it through TrackRemote.
    // Observe the decrypted repair stream itself, as a browser would consume it.
    let (received, mut repair_rx) = mpsc::unbounded_channel();
    let mut registry = Registry::new();
    registry.add(Box::new(MockBuilder::new(move |_| {
        let received = received.clone();
        Ok(Arc::new(MockInterceptor {
            bind_remote_stream_fn: Some(Box::new(move |info, reader| {
                let repair = info.mime_type.eq_ignore_ascii_case("video/rtx");
                let received = received.clone();
                Box::pin(async move {
                    if repair {
                        Arc::new(RepairObserver { reader, received })
                            as Arc<dyn RTPReader + Send + Sync>
                    } else {
                        reader
                    }
                })
            })),
            ..Default::default()
        }))
    })));
    let receiver = APIBuilder::new()
        .with_media_engine(engine)
        .with_interceptor_registry(registry)
        .build()
        .new_peer_connection(RTCConfiguration::default())
        .await?;
    let _receiver_guard = ClosePeer(Arc::new(receiver));
    let receiver = &_receiver_guard.0;
    receiver
        .add_transceiver_from_kind(
            RTPCodecType::Video,
            Some(RTCRtpTransceiverInit {
                direction: RTCRtpTransceiverDirection::Recvonly,
                send_encodings: vec![],
            }),
        )
        .await?;
    let (incoming, mut incoming_rx) = mpsc::channel(1);
    receiver.on_track(Box::new(move |track, _, _| {
        let incoming = incoming.clone();
        Box::pin(async move {
            let _ = incoming.send(track).await;
        })
    }));
    let offer = gathered(receiver, receiver.create_offer(None).await?).await?;
    let (video, _) = codec(&offer.sdp, hevc)?;
    let api = if default_responder {
        let mut engine = MediaEngine::default();
        engine.register_codec(video.clone(), RTPCodecType::Video)?;
        engine.register_codec(rtx_codec(&offer.sdp, &video).unwrap(), RTPCodecType::Video)?;
        let registry = webrtc::api::interceptor_registry::register_default_interceptors(
            Registry::new(),
            &mut engine,
        )?;
        let mut settings = SettingEngine::default();
        settings.enable_sender_rtx(true);
        APIBuilder::new()
            .with_media_engine(engine)
            .with_interceptor_registry(registry)
            .with_setting_engine(settings)
            .build()
    } else {
        media_api(&offer.sdp, &video, &audio_codec())?
    };
    let sender = Arc::new(api.new_peer_connection(RTCConfiguration::default()).await?);
    let _sender_guard = ClosePeer(sender.clone());
    let track = Arc::new(TrackLocalStaticRTP::new(
        video.capability,
        "video".into(),
        "test".into(),
    ));
    let rtp_sender = sender.add_track(track.clone()).await?;
    sender.set_remote_description(offer).await?;
    let answer = gathered(&sender, sender.create_answer(None).await?).await?;
    let parameters = rtp_sender.get_parameters().await;
    let send_time_id = parameters
        .rtp_parameters
        .header_extensions
        .iter()
        .find(|extension| extension.uri == webrtc::sdp::extmap::ABS_SEND_TIME_URI)
        .map(|extension| extension.id as u8);
    let encoding = &parameters.encodings[0];
    assert_ne!(encoding.rtx.ssrc, 0);
    assert_ne!(encoding.rtx.ssrc, encoding.ssrc);
    assert!(answer.sdp.contains(&format!(
        "a=ssrc-group:FID {} {}",
        encoding.ssrc, encoding.rtx.ssrc
    )));
    receiver.set_remote_description(answer).await?;
    let feedback = tokio::spawn(async move { while rtp_sender.read_rtcp().await.is_ok() {} });
    let result = async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while sender.connection_state() != RTCPeerConnectionState::Connected {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        let packet = Packet {
            header: Header {
                version: 2,
                marker: true,
                sequence_number: u16::MAX,
                timestamp: 90_000,
                ..Default::default()
            },
            payload: bytes::Bytes::from_static(if hevc {
                &[0x26, 1, 2, 3]
            } else {
                &[0x65, 1, 2, 3]
            }),
        };
        track.write_rtp(&packet).await?;
        let remote = tokio::time::timeout(Duration::from_secs(3), incoming_rx.recv())
            .await?
            .context("missing video track")?;
        let (original, _) =
            tokio::time::timeout(Duration::from_secs(3), remote.read_rtp()).await??;
        assert_eq!(original.header.sequence_number, u16::MAX);
        let mut last_send_time = None;
        if !default_responder {
            let stamp = original
                .header
                .get_extension(send_time_id.unwrap())
                .unwrap();
            assert_eq!(stamp.len(), 3);
            last_send_time = Some(stamp);
        }
        let mut previous_repair: Option<u16> = None;
        for _ in 0..2 {
            receiver
                .write_rtcp(&[Box::new(TransportLayerNack {
                    sender_ssrc: 1,
                    media_ssrc: original.header.ssrc,
                    nacks: vec![NackPair {
                        packet_id: original.header.sequence_number,
                        ..Default::default()
                    }],
                })])
                .await?;
            let repaired = tokio::time::timeout(Duration::from_secs(3), repair_rx.recv())
                .await
                .context("NACK did not deliver an RTX packet through the negotiated repair SSRC")?
                .context("repair stream closed")?;
            assert_eq!(repaired.header.ssrc, encoding.rtx.ssrc);
            assert_eq!(repaired.header.payload_type, 98);
            if let Some(previous) = previous_repair {
                assert_eq!(repaired.header.sequence_number, previous.wrapping_add(1));
            }
            previous_repair = Some(repaired.header.sequence_number);
            assert_eq!(repaired.header.timestamp, original.header.timestamp);
            if let Some(prior) = last_send_time.as_mut() {
                let stamp = repaired
                    .header
                    .get_extension(send_time_id.unwrap())
                    .unwrap();
                assert_eq!(stamp.len(), 3);
                assert_ne!(&stamp, prior);
                *prior = stamp;
            }
            assert_eq!(repaired.header.marker, original.header.marker);
            assert_eq!(
                repaired.payload[..2],
                original.header.sequence_number.to_be_bytes()
            );
            assert_eq!(repaired.payload[2..], original.payload[..]);
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        Ok(())
    }
    .await;
    feedback.abort();
    sender.close().await?;
    receiver.close().await?;
    result
}

#[tokio::test]
async fn nack_retransmits_h264_on_the_negotiated_rtx_stream() {
    nack_roundtrip(false, false).await.unwrap();
}

#[tokio::test]
async fn nack_retransmits_hevc_on_the_negotiated_rtx_stream() {
    nack_roundtrip(true, false).await.unwrap();
}

#[tokio::test]
async fn locked_default_responder_does_not_write_to_the_advertised_rtx_stream() {
    let error = nack_roundtrip(false, true).await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("NACK did not deliver an RTX packet"),
        "{error:#}"
    );
}
