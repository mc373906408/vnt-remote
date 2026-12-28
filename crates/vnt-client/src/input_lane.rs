//! Stamp once, then separate latest pointer motion from reliable boundaries.
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use vnt_proto::control::ControlMessage as Msg;

pub(crate) async fn route(
    mut incoming: mpsc::Receiver<Msg>,
    reliable: mpsc::Sender<Msg>,
    moves: Option<watch::Sender<Vec<u8>>>,
    session: u32,
    token: Vec<u8>,
    cancel: CancellationToken,
) -> Result<(), &'static str> {
    let mut order = vnt_proto::input::Sender::default();
    let mut pending = None;
    loop {
        let message = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(()),
            message = async { if pending.is_some() { pending.take() } else { incoming.recv().await } } => message,
        };
        let Some(mut message) = message else {
            return Ok(());
        };
        if vnt_proto::input::event(&message).is_some_and(|e| vnt_proto::input::is_move(&e)) {
            while let Ok(next) = incoming.try_recv() {
                if vnt_proto::input::same_moves(&message, &next) {
                    message = next;
                } else {
                    pending = Some(next);
                    break;
                }
            }
        }
        order.stamp(&mut message);
        if let (Some(moves), Msg::ScreenPacket(packet)) = (&moves, &message) {
            if vnt_proto::input::event(&message).is_some_and(|e| vnt_proto::input::is_move(&e)) {
                let bytes = vnt_proto::input::encode_datagram(session, &token, packet)
                    .ok_or("鼠标数据报参数无效")?;
                moves.send_replace(bytes);
                continue;
            }
        }
        // Retain the ordered edge until the bounded writer drains. Its own
        // write deadline and session cancellation bound this wait.
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(()),
            result = reliable.send(message) => result.map_err(|_| "控制通道已关闭")?,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vnt_proto::pb;
    fn message(x: f32) -> Msg {
        let Msg::ScreenPacket(mut p) = vnt_proto::screen::wrap(
            1,
            1,
            Msg::InputEvent(pb::InputEvent {
                ev: Some(pb::input_event::Ev::MouseMove(pb::MouseMove { x, y: 0.5 })),
                order: None,
            }),
        ) else {
            unreachable!()
        };
        p.revision = 1;
        Msg::ScreenPacket(p)
    }
    #[tokio::test]
    async fn blocked_reliable_writer_keeps_latest_pointer_and_delivers_reset_after_pressure() {
        let (tx, rx) = mpsc::channel(128);
        let (reliable, mut edges) = mpsc::channel(1);
        let (moves, mut latest) = watch::channel(Vec::new());
        let cancel = CancellationToken::new();
        let task = tokio::spawn(route(rx, reliable, Some(moves), 7, vec![1; 16], cancel));
        tx.send(Msg::Ping(pb::Ping { timestamp_ms: 1 }))
            .await
            .unwrap();
        for i in 1..100 {
            tx.send(message(i as f32 / 100.)).await.unwrap();
        }
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                latest.changed().await.unwrap();
                let bytes = latest.borrow_and_update().clone();
                let (_, _, p) = vnt_proto::input::decode_datagram(&bytes).unwrap();
                if vnt_proto::input::event(&Msg::ScreenPacket(p)).unwrap().ev
                    == Some(pb::input_event::Ev::MouseMove(pb::MouseMove {
                        x: 0.99,
                        y: 0.5,
                    }))
                {
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(edges.len(), 1, "writer remains blocked");
        tx.send(Msg::ResetInput(Default::default())).await.unwrap();
        assert!(matches!(edges.recv().await, Some(Msg::Ping(_))));
        assert!(matches!(edges.recv().await, Some(Msg::ResetInput(_))));
        tx.send(Msg::RequestKeyframe).await.unwrap();
        assert!(matches!(edges.recv().await, Some(Msg::RequestKeyframe)));
        drop(tx);
        task.await.unwrap().unwrap();
    }
}
