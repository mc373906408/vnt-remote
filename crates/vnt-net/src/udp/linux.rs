use super::{UdpSocket, MAX_PACKET, VIDEO_SOCKET_BUFFER};
use std::{future::poll_fn, io, net::SocketAddr, sync::Arc, task::Poll};
use tokio::{io::ReadBuf, sync::mpsc};
use tokio_util::task::AbortOnDropHandle;

struct Packet {
    bytes: Box<[u8]>,
    received_us: u64,
}

/// Linux silently caps SO_RCVBUF at the system limit. Drain small sockets
/// independently so a busy frame consumer can still receive a complete IDR.
pub(super) struct BufferedUdp {
    packets: mpsc::Receiver<io::Result<Packet>>,
    _reader: AbortOnDropHandle<()>,
}

impl BufferedUdp {
    pub(super) fn if_capped(socket: &Arc<UdpSocket>, peer: SocketAddr) -> io::Result<Option<Self>> {
        let UdpSocket::Udp(udp) = socket.as_ref() else {
            return Ok(None);
        };
        // Linux reports twice the requested size to include kernel overhead.
        if socket2::SockRef::from(udp).recv_buffer_size()? / 2 >= VIDEO_SOCKET_BUFFER {
            return Ok(None);
        }
        let (tx, packets) = mpsc::channel(VIDEO_SOCKET_BUFFER / MAX_PACKET);
        // A pending read must not keep the port bound until the next runtime tick.
        let weak = Arc::downgrade(socket);
        let reader = tokio::spawn(async move {
            let mut bytes = [0; MAX_PACKET];
            loop {
                let mut buf = ReadBuf::new(&mut bytes);
                let from = poll_fn(|cx| {
                    let Some(socket) = weak.upgrade() else {
                        return Poll::Ready(None);
                    };
                    let UdpSocket::Udp(udp) = socket.as_ref() else {
                        unreachable!()
                    };
                    udp.poll_recv_from(cx, &mut buf).map(Some)
                })
                .await;
                let packet = match from {
                    None => break,
                    Some(Ok(addr)) if addr != peer => continue,
                    Some(Ok(_)) => Ok(Packet {
                        received_us: vnt_proto::transport::now_us(),
                        bytes: buf.filled().into(),
                    }),
                    Some(Err(error)) => Err(error),
                };
                if tx.send(packet).await.is_err() {
                    break;
                }
            }
        });
        Ok(Some(Self {
            packets,
            _reader: AbortOnDropHandle::new(reader),
        }))
    }

    pub(super) async fn recv(&mut self, buf: &mut [u8]) -> io::Result<(usize, u64)> {
        let packet = self
            .packets
            .recv()
            .await
            .ok_or(io::ErrorKind::BrokenPipe)??;
        let len = packet.bytes.len();
        buf[..len].copy_from_slice(&packet.bytes);
        Ok((len, packet.received_us))
    }
}
