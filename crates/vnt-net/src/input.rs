//! One latest pointer datagram per authenticated connection.
use std::{net::SocketAddr, sync::Arc};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use vnt_proto::{control::ControlMessage as Msg, pb};
pub type Moves = watch::Sender<Option<pb::ScreenPacket>>;
pub fn publish(moves: &Moves, packet: pb::ScreenPacket) {
    let sequence = |p: &pb::ScreenPacket| {
        vnt_proto::screen::unwrap(p)
            .and_then(|m| match m {
                Msg::InputEvent(e) => e.order.map(|o| o.sequence),
                _ => None,
            })
            .unwrap_or(0)
    };
    moves.send_if_modified(|previous| {
        if previous
            .as_ref()
            .is_some_and(|old| sequence(old) >= sequence(&packet))
        {
            return false;
        }
        *previous = Some(packet);
        true
    });
}
pub fn receive(
    socket: Arc<crate::datagram::Datagram>,
    session: u32,
    token: Vec<u8>,
    peer: SocketAddr,
    cancel: CancellationToken,
    moves: Moves,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut bytes = vec![0; vnt_proto::input::MAX_DATAGRAM + 1];
        loop {
            let packet = tokio::select! {biased;_=cancel.cancelled()=>break, _=moves.closed()=>break,packet=socket.recv_from(&mut bytes)=>packet};
            let Ok((size, from)) = packet else {
                break;
            };
            if from != peer {
                continue;
            }
            if let Some((id, key, packet)) = vnt_proto::input::decode_datagram(&bytes[..size]) {
                if id == session && key == token {
                    publish(&moves, packet);
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn datagram_lane_authenticates_and_only_publishes_the_newest_move() {
        let receiver = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = receiver.local_addr().unwrap();
        let sender = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let (tx, mut rx) = watch::channel(None);
        let cancel = CancellationToken::new();
        let task = receive(
            Arc::new(crate::datagram::Datagram::Udp(receiver)),
            7,
            vec![9; 16],
            sender.local_addr().unwrap(),
            cancel.clone(),
            tx,
        );
        let data = |sequence, token| {
            let Msg::ScreenPacket(mut packet) = vnt_proto::screen::wrap(
                1,
                2,
                Msg::InputEvent(pb::InputEvent {
                    ev: Some(pb::input_event::Ev::MouseMove(pb::MouseMove {
                        x: 0.5,
                        y: 0.5,
                    })),
                    order: Some(pb::InputOrder {
                        sent_us: 0,
                        sequence,
                        boundary: 0,
                        pointer: None,
                        relative: None,
                    }),
                }),
            ) else {
                unreachable!()
            };
            packet.revision = 3;
            vnt_proto::input::encode_datagram(7, &[token; 16], &packet).unwrap()
        };
        sender.send_to(&data(99, 8), address).await.unwrap();
        sender.send_to(&data(4, 9), address).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), rx.changed())
            .await
            .unwrap()
            .unwrap();
        let packet = rx.borrow_and_update().clone().unwrap();
        assert_eq!(
            vnt_proto::input::event(&Msg::ScreenPacket(packet))
                .unwrap()
                .order
                .unwrap()
                .sequence,
            4
        );
        sender.send_to(&data(3, 9), address).await.unwrap();
        sender.send_to(&data(5, 9), address).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), rx.changed())
            .await
            .unwrap()
            .unwrap();
        let packet = rx.borrow_and_update().clone().unwrap();
        assert_eq!(
            vnt_proto::input::event(&Msg::ScreenPacket(packet))
                .unwrap()
                .order
                .unwrap()
                .sequence,
            5
        );
        cancel.cancel();
        task.await.unwrap();
    }
}
