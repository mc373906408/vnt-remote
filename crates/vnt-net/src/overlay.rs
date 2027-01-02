//! Shared VNT application endpoint and independently framed reliable lanes.
use crate::{
    datagram::OverlayDatagrams,
    session::{BoxStream, Dialer, SessionChannel, SessionListener},
};
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, ReadBuf};
use tokio_util::sync::CancellationToken;
use vnt_core::application::{ApplicationEndpoint, PeerSession};

// Keep the peer active for the lifetime of the stream, including when the
// Windows service hands it to a local proxy. The shared endpoint outlives it.
struct SessionReader {
    inner: quinn::RecvStream,
    _session: PeerSession,
}

impl AsyncRead for SessionReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        AsyncRead::poll_read(Pin::new(&mut self.inner), cx, buf)
    }
}

fn session_stream(
    (send, inner): (quinn::SendStream, quinn::RecvStream),
    session: PeerSession,
) -> BoxStream {
    let reader = SessionReader {
        inner,
        _session: session,
    };
    Box::new(tokio::io::join(reader, send))
}

#[derive(Clone)]
pub struct Peer {
    pub endpoint: ApplicationEndpoint,
    pub ip: Ipv4Addr,
    pub datagrams: Arc<OverlayDatagrams>,
    pub cancel: CancellationToken,
    pub dialing: Arc<tokio::sync::Mutex<()>>,
}
impl Peer {
    pub async fn open_stream(&self) -> io::Result<BoxStream> {
        let _guard = self.dialing.lock().await;
        if self.cancel.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "VNT stopped"));
        }
        let session = self.endpoint.peer_session(self.ip);
        let existing = self
            .datagrams
            .outbound
            .read()
            .await
            .get(&self.ip.into())
            .filter(|c| c.close_reason().is_none())
            .cloned();
        let connection = if let Some(connection) = existing {
            connection
        } else {
            let connection = self
                .endpoint
                .connect(self.ip)
                .await
                .map_err(io::Error::other)?;
            self.datagrams
                .register(connection.clone(), self.cancel.clone())
                .await;
            self.datagrams
                .outbound
                .write()
                .await
                .insert(self.ip.into(), connection.clone());
            connection
        };
        let stream = connection.open_bi().await.map_err(io::Error::other)?;
        Ok(session_stream(stream, session))
    }
}
pub async fn connect(peer: Peer) -> io::Result<SessionChannel> {
    crate::session::connect_with(Dialer::Overlay(peer)).await
}

pub fn listen(
    endpoint: ApplicationEndpoint,
    datagrams: Arc<OverlayDatagrams>,
    cancel: CancellationToken,
    accepted: tokio::sync::mpsc::Sender<(SessionChannel, SocketAddr)>,
) {
    tokio::spawn(async move {
        let listener = SessionListener::application(cancel.clone());
        loop {
            let connection = tokio::select! { _ = cancel.cancelled() => break, result = endpoint.accept() => match result { Ok(Some(connection)) => connection, Ok(None) => break, Err(_) => continue } };
            datagrams.register(connection.clone(), cancel.clone()).await;
            let endpoint = endpoint.clone();
            let listener = listener.clone();
            let cancel = cancel.clone();
            let accepted = accepted.clone();
            tokio::spawn(async move {
                let std::net::IpAddr::V4(id) = connection.remote_address().ip().to_canonical()
                else {
                    return;
                };
                let peer = SocketAddr::from((id, 29875));
                loop {
                    let stream = tokio::select! { _ = cancel.cancelled() => break, result = connection.accept_bi() => match result { Ok(stream) => stream, Err(_) => break } };
                    let listener = listener.clone();
                    let accepted = accepted.clone();
                    let cancel = cancel.clone();
                    let stream = session_stream(stream, endpoint.peer_session(id));
                    tokio::spawn(async move {
                        tokio::select! { _ = cancel.cancelled() => {}, result = listener.accept_stream(stream, peer) => {
                            if let Ok(Some(channel)) = result { let _ = accepted.send((channel, peer)).await; }
                        } }
                    });
                }
            });
        }
    });
}

pub use crate::QuicMedia as Prepared;

pub async fn prepare(peer: Peer) -> io::Result<Prepared> {
    let address = SocketAddr::from((peer.ip, 29875));
    let media = crate::datagram::Datagram::overlay_peer(peer.datagrams.clone(), address);
    let channel = connect(peer).await?;
    Ok(Prepared {
        channel,
        media,
        peer: address,
    })
}
