//! Loopback impairment for direct QUIC. Work on entire UDP datagrams so the
//! test counts losses independently of the receiver's FEC/RTX accounting.
use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
};
use tokio::net::UdpSocket;
use tokio_util::task::AbortOnDropHandle;

pub struct LossyLink {
    pub address: SocketAddr,
    impaired: Arc<AtomicBool>,
    dropped: Arc<AtomicUsize>,
    _relay: AbortOnDropHandle<()>,
}

impl LossyLink {
    pub async fn start(
        backend: SocketAddr,
        should_drop: impl Fn(usize, usize, std::time::Duration) -> bool + Send + 'static,
    ) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        socket2::SockRef::from(&socket)
            .set_recv_buffer_size(16 * 1024 * 1024)
            .unwrap();
        let address = socket.local_addr().unwrap();
        let impaired = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicUsize::new(0));
        let loss = impaired.clone();
        let count = dropped.clone();
        let relay = tokio::spawn(async move {
            let mut client = None;
            let mut packets = 0usize;
            let mut start = None;
            let mut bytes = vec![0; 65536];
            loop {
                let (len, from) = socket.recv_from(&mut bytes).await.unwrap();
                let target = if from == backend {
                    let Some(target) = client else { continue };
                    if loss.load(Ordering::Relaxed) {
                        let elapsed = start.get_or_insert_with(std::time::Instant::now).elapsed();
                        packets += 1;
                        if should_drop(packets, len, elapsed) {
                            count.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                    }
                    target
                } else {
                    client = Some(from);
                    backend
                };
                socket.send_to(&bytes[..len], target).await.unwrap();
            }
        });
        Self {
            address,
            impaired,
            dropped,
            _relay: AbortOnDropHandle::new(relay),
        }
    }

    pub fn set_loss(&self, enabled: bool) {
        self.impaired.store(enabled, Ordering::Relaxed);
    }

    pub fn dropped(&self) -> usize {
        self.dropped.load(Ordering::Relaxed)
    }
}
