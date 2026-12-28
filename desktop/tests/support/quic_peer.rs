//! A single test host using the same QUIC stream and media endpoint as the application.
use std::{net::SocketAddr, sync::Arc};
use tokio::net::UdpSocket;
use tokio_util::task::AbortOnDropHandle;
use vnt_net::quic::{Accepted, Listener};

pub async fn listen(password: &'static str) -> (SocketAddr, Listener) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = socket.local_addr().unwrap();
    let listener = Listener::new(
        socket,
        password.into(),
        Arc::new(move || Ok(password.into())),
    )
    .await
    .unwrap();
    (address, listener)
}

pub async fn accept(mut listener: Listener) -> (Accepted, AbortOnDropHandle<()>) {
    let accepted = listener.accept().await.unwrap();
    // Keep the endpoint and the session's auxiliary stream handlers alive.
    let task = tokio::spawn(async move { while listener.accept().await.is_some() {} });
    (accepted, AbortOnDropHandle::new(task))
}
