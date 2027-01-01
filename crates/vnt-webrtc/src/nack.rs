//! RFC 4588 repair using the RTX stream supplied by webrtc-rs 0.17.
//! Its default NACK responder only resends on the original SSRC.
use async_trait::async_trait;
use bytes::{BufMut, BytesMut};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};
use webrtc::{
    interceptor::{
        stream_info::StreamInfo, Attributes, Error, Interceptor, InterceptorBuilder, RTCPReader,
        RTCPWriter, RTPReader, RTPWriter,
    },
    rtcp::{
        packet::Packet as RtcpPacket, transport_feedbacks::transport_layer_nack::TransportLayerNack,
    },
    rtp::{extension::abs_send_time_extension::AbsSendTimeExtension, packet::Packet},
    sdp::extmap::ABS_SEND_TIME_URI,
    util::marshal::Marshal,
};

type Result<T> = std::result::Result<T, Error>;
type Writer = Arc<dyn RTPWriter + Send + Sync>;
type Streams = Arc<Mutex<HashMap<u32, Arc<Stream>>>>;
const CAPACITY: usize = 8192;
const MAX_AGE: Duration = Duration::from_secs(2);
const RETRY_INTERVAL: Duration = Duration::from_millis(20);

// Stamp on the outer side of the repair cache. Both original packets and
// retransmissions need their own departure time, independent of capture PTS.
struct SendTimeWriter {
    id: u8,
    writer: Writer,
}

#[async_trait]
impl RTPWriter for SendTimeWriter {
    async fn write(&self, packet: &Packet, attributes: &Attributes) -> Result<usize> {
        let mut packet = packet.clone();
        let time = AbsSendTimeExtension::new(SystemTime::now()).marshal()?;
        packet.header.set_extension(self.id, time)?;
        self.writer.write(&packet, attributes).await
    }
}

struct Cached {
    packet: Packet,
    sent: Instant,
    repaired: Option<Instant>,
}

struct Repair {
    ssrc: u32,
    payload_type: u8,
    sequence: u16,
    writer: Writer,
}

struct Stream {
    payload_type: u8,
    writer: Writer,
    cache: Mutex<Vec<Option<Cached>>>,
    repair: Mutex<Option<Repair>>,
}

impl Stream {
    fn new(payload_type: u8, writer: Writer) -> Self {
        Self {
            payload_type,
            writer,
            cache: Mutex::new((0..CAPACITY).map(|_| None).collect()),
            repair: Mutex::new(None),
        }
    }

    fn remember(&self, packet: &Packet, now: Instant) {
        self.cache.lock().unwrap()[usize::from(packet.header.sequence_number) % CAPACITY] =
            Some(Cached {
                packet: packet.clone(),
                sent: now,
                repaired: None,
            });
    }

    fn retransmit(&self, sequence: u16, now: Instant) -> Option<(Writer, Packet)> {
        let mut packet = {
            let mut cache = self.cache.lock().unwrap();
            let cached = cache[usize::from(sequence) % CAPACITY].as_mut()?;
            if cached.packet.header.sequence_number != sequence
                || now.duration_since(cached.sent) > MAX_AGE
                || cached
                    .repaired
                    .is_some_and(|last| now.duration_since(last) < RETRY_INTERVAL)
            {
                return None;
            }
            cached.repaired = Some(now);
            cached.packet.clone()
        };
        let mut repair = self.repair.lock().unwrap();
        let Some(repair) = repair.as_mut() else {
            return Some((self.writer.clone(), packet));
        };
        let mut payload = BytesMut::with_capacity(packet.payload.len() + 2);
        payload.put_u16(sequence);
        payload.extend_from_slice(&packet.payload);
        packet.payload = payload.freeze();
        packet.header.ssrc = repair.ssrc;
        packet.header.payload_type = repair.payload_type;
        packet.header.sequence_number = repair.sequence;
        repair.sequence = repair.sequence.wrapping_add(1);
        Some((repair.writer.clone(), packet))
    }
}

#[async_trait]
impl RTPWriter for Stream {
    async fn write(&self, packet: &Packet, attributes: &Attributes) -> Result<usize> {
        let written = self.writer.write(packet, attributes).await?;
        self.remember(packet, Instant::now());
        Ok(written)
    }
}

struct Reader {
    streams: Streams,
    reader: Arc<dyn RTCPReader + Send + Sync>,
}

#[async_trait]
impl RTCPReader for Reader {
    async fn read(
        &self,
        buffer: &mut [u8],
        attributes: &Attributes,
    ) -> Result<(Vec<Box<dyn RtcpPacket + Send + Sync>>, Attributes)> {
        let (packets, attributes) = self.reader.read(buffer, attributes).await?;
        for packet in &packets {
            let Some(nack) = packet.as_any().downcast_ref::<TransportLayerNack>() else {
                continue;
            };
            let stream = self.streams.lock().unwrap().get(&nack.media_ssrc).cloned();
            let Some(stream) = stream else { continue };
            // Bound work to the cache, and do not create a task per feedback packet.
            for sequence in nack
                .nacks
                .iter()
                .flat_map(|pair| pair.into_iter())
                .take(CAPACITY)
            {
                if let Some((writer, repaired)) = stream.retransmit(sequence, Instant::now()) {
                    if let Err(error) = writer.write(&repaired, &Attributes::new()).await {
                        log::debug!("RTP repair failed: {error}");
                    }
                }
            }
        }
        Ok((packets, attributes))
    }
}

pub(super) struct ResponderBuilder;

impl InterceptorBuilder for ResponderBuilder {
    fn build(&self, _: &str) -> Result<Arc<dyn Interceptor + Send + Sync>> {
        Ok(Arc::new(Responder {
            streams: Arc::default(),
        }))
    }
}

struct Responder {
    streams: Streams,
}

#[async_trait]
impl Interceptor for Responder {
    async fn bind_rtcp_reader(
        &self,
        reader: Arc<dyn RTCPReader + Send + Sync>,
    ) -> Arc<dyn RTCPReader + Send + Sync> {
        Arc::new(Reader {
            streams: self.streams.clone(),
            reader,
        })
    }

    async fn bind_rtcp_writer(
        &self,
        writer: Arc<dyn RTCPWriter + Send + Sync>,
    ) -> Arc<dyn RTCPWriter + Send + Sync> {
        writer
    }

    async fn bind_local_stream(&self, info: &StreamInfo, writer: Writer) -> Writer {
        let send_time = info
            .rtp_header_extensions
            .iter()
            .find(|extension| extension.uri == ABS_SEND_TIME_URI)
            .and_then(|extension| u8::try_from(extension.id).ok())
            .filter(|id| (1..=14).contains(id));
        let writer: Writer = match send_time {
            Some(id) => Arc::new(SendTimeWriter { id, writer }),
            None => writer,
        };
        if let Some(associated) = &info.associated_stream {
            if info.mime_type.eq_ignore_ascii_case("video/rtx") {
                if let Some(stream) = self.streams.lock().unwrap().get(&associated.ssrc) {
                    if stream.payload_type == associated.payload_type {
                        *stream.repair.lock().unwrap() = Some(Repair {
                            ssrc: info.ssrc,
                            payload_type: info.payload_type,
                            sequence: getrandom::u32().unwrap_or_default() as u16,
                            writer: writer.clone(),
                        });
                    }
                }
            }
            return writer;
        }
        if !info.mime_type.starts_with("video/")
            || !info
                .rtcp_feedback
                .iter()
                .any(|f| f.typ == "nack" && f.parameter.is_empty())
        {
            return writer;
        }
        let stream = Arc::new(Stream::new(info.payload_type, writer));
        self.streams
            .lock()
            .unwrap()
            .insert(info.ssrc, stream.clone());
        stream
    }

    async fn unbind_local_stream(&self, info: &StreamInfo) {
        let mut streams = self.streams.lock().unwrap();
        if let Some(associated) = &info.associated_stream {
            if let Some(stream) = streams.get(&associated.ssrc) {
                let mut repair = stream.repair.lock().unwrap();
                if repair.as_ref().is_some_and(|r| r.ssrc == info.ssrc) {
                    *repair = None;
                }
            }
        } else {
            streams.remove(&info.ssrc);
        }
    }

    async fn bind_remote_stream(
        &self,
        _: &StreamInfo,
        reader: Arc<dyn RTPReader + Send + Sync>,
    ) -> Arc<dyn RTPReader + Send + Sync> {
        reader
    }
    async fn unbind_remote_stream(&self, _: &StreamInfo) {}
    async fn close(&self) -> Result<()> {
        self.streams.lock().unwrap().clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use webrtc::interceptor::RTPWriterFn;

    fn stream() -> Stream {
        Stream::new(
            96,
            Arc::new(RTPWriterFn(Box::new(|_, _| Box::pin(async { Ok(0) })))),
        )
    }

    #[test]
    fn repair_cache_expires_and_does_not_alias_a_wrapped_slot() {
        let stream = stream();
        let now = Instant::now();
        let mut packet = Packet::default();
        packet.header.sequence_number = 65535;
        stream.remember(&packet, now);
        assert!(stream.retransmit(65535, now).is_some());
        assert!(stream
            .retransmit(65535, now + Duration::from_millis(1))
            .is_none());
        assert!(stream.retransmit(65535, now + RETRY_INTERVAL).is_some());
        assert!(stream
            .retransmit(65535, now + MAX_AGE + Duration::from_millis(1))
            .is_none());
        packet.header.sequence_number = 8191;
        stream.remember(&packet, now);
        assert!(stream.retransmit(65535, now).is_none());
        assert!(stream.retransmit(8191, now).is_some());
    }
}
