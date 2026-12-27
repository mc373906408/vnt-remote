//! QUIC streams carry control and files, DATAGRAM carries time-sensitive media.
//! Local worker IPC reuses stream framing without joining the remote transport.

pub mod auth;
pub mod fec;
pub mod repair;
pub mod tcp;
pub mod traffic;
pub mod transport;
pub mod udp;

pub mod input;
pub mod timing;

pub mod session;

pub mod datagram;
pub mod overlay;

/// Direct QUIC, independent of the VNT overlay.
pub mod quic;

/// Both transports supply the same session lanes and a DATAGRAM endpoint.
/// The latter owns path MTU, RTT/cwnd snapshots and follows connection replacement.
pub struct QuicMedia {
    pub channel: session::SessionChannel,
    pub media: datagram::Datagram,
    pub peer: std::net::SocketAddr,
}

impl QuicMedia {
    pub async fn direct(
        addresses: Vec<std::net::SocketAddr>,
        password: &str,
    ) -> Result<Self, String> {
        let mut last_error = "地址解析失败".to_owned();
        for peer in addresses {
            let attempt = tokio::time::timeout(
                std::time::Duration::from_secs(8),
                quic::connect(peer, password.to_owned()),
            )
            .await;
            match attempt {
                Ok(Ok((channel, media))) => {
                    return Ok(Self {
                        channel,
                        media,
                        peer,
                    })
                }
                Ok(Err(error)) => last_error = format!("连接 {peer} 失败: {error}"),
                Err(_) => last_error = format!("连接 {peer} 超时"),
            }
        }
        Err(last_error)
    }
}
