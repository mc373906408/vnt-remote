//! Version 3 input ordering shared by datagram and reliable control delivery.
use crate::{control::ControlMessage as Msg, pb};
use prost::Message;

pub const DATAGRAM_TYPE: u8 = 101;
pub const MAX_DATAGRAM: usize = 512;
pub const HEARTBEAT_MS: u64 = 250;
pub const LEASE_MS: u64 = 1000;
pub fn is_move(event: &pb::InputEvent) -> bool {
    matches!(
        event.ev,
        Some(pb::input_event::Ev::MouseMove(_) | pb::input_event::Ev::MouseRelative(_))
    )
}
pub fn event(message: &Msg) -> Option<pb::InputEvent> {
    match message {
        Msg::InputEvent(event) => Some(*event),
        Msg::ScreenPacket(packet) => match crate::screen::unwrap(packet)? {
            Msg::InputEvent(event) => Some(event),
            _ => None,
        },
        _ => None,
    }
}
pub fn same_moves(a: &Msg, b: &Msg) -> bool {
    let route = |m: &Msg| match m {
        Msg::ScreenPacket(p) => (p.stream_id, p.generation, p.revision),
        _ => (0, 0, 0),
    };
    route(a) == route(b)
        && event(a).is_some_and(|e| is_move(&e))
        && event(b).is_some_and(|e| is_move(&e))
}

#[derive(Default)]
pub struct Sender {
    sequence: u64,
    boundary: u64,
    route: (u32, u32, u64),
    pointer: Option<pb::MouseMove>,
    relative: Option<pb::MouseRelative>,
}
impl Sender {
    pub fn stamp(&mut self, message: &mut Msg) {
        let mut reset = match message {
            Msg::ResetInput(r) => Some(*r),
            Msg::ScreenPacket(p) => match crate::screen::unwrap(p) {
                Some(Msg::ResetInput(r)) => Some(r),
                _ => None,
            },
            _ => None,
        };
        if let Some(ref mut reset) = reset {
            self.sequence = self
                .sequence
                .checked_add(1)
                .expect("input sequence exhausted");
            self.boundary = self.sequence;
            self.pointer = None;
            self.relative = None;
            reset.sequence = self.sequence;
            match message {
                Msg::ResetInput(r) => *r = *reset,
                Msg::ScreenPacket(p) => {
                    self.route = (p.stream_id, p.generation, p.revision);
                    p.message = Msg::ResetInput(*reset).encode_frame();
                }
                _ => unreachable!(),
            }
            return;
        }
        let Some(mut input) = event(message) else {
            return;
        };
        let route = match message {
            Msg::ScreenPacket(p) => (p.stream_id, p.generation, p.revision),
            _ => (0, 0, 0),
        };
        if route != self.route {
            self.pointer = None;
            self.relative = None;
            self.boundary = 0;
            self.route = route;
        }
        self.sequence = self
            .sequence
            .checked_add(1)
            .expect("input sequence exhausted");
        if let Some(pb::input_event::Ev::MouseMove(p)) = &input.ev {
            self.pointer = Some(*p);
            self.relative = None;
        }
        if let Some(pb::input_event::Ev::MouseRelative(p)) = &input.ev {
            self.relative = Some(*p);
            self.pointer = None;
        }
        input.order = Some(pb::InputOrder {
            sent_us: crate::transport::now_us(),
            sequence: self.sequence,
            boundary: self.boundary,
            pointer: self.pointer,
            relative: self.relative,
        });
        if !is_move(&input) {
            self.boundary = self.sequence;
        }
        match message {
            Msg::InputEvent(value) => *value = input,
            Msg::ScreenPacket(p) => p.message = Msg::InputEvent(input).encode_frame(),
            _ => unreachable!(),
        }
    }
}

pub fn encode_datagram(session: u32, token: &[u8], packet: &pb::ScreenPacket) -> Option<Vec<u8>> {
    if token.len() != 16 {
        return None;
    }
    let mut bytes = Vec::with_capacity(128);
    bytes.push(DATAGRAM_TYPE);
    bytes.extend_from_slice(&session.to_be_bytes());
    bytes.extend_from_slice(token);
    packet.encode(&mut bytes).ok()?;
    (bytes.len() <= MAX_DATAGRAM).then_some(bytes)
}
pub fn datagram_identity(bytes: &[u8]) -> Option<(u32, &[u8])> {
    if bytes.len() < 22 || bytes.len() > MAX_DATAGRAM || bytes[0] != DATAGRAM_TYPE {
        return None;
    }
    Some((
        u32::from_be_bytes(bytes[1..5].try_into().ok()?),
        &bytes[5..21],
    ))
}
pub fn decode_datagram(bytes: &[u8]) -> Option<(u32, &[u8], pb::ScreenPacket)> {
    let (id, token) = datagram_identity(bytes)?;
    let packet = pb::ScreenPacket::decode(&bytes[21..]).ok()?;
    let Msg::InputEvent(input) = crate::screen::unwrap(&packet)? else {
        return None;
    };
    let order = input.order.as_ref()?;
    if packet.revision == 0
        || order.sequence == 0
        || order.boundary >= order.sequence
        || !is_move(&input)
        || !crate::validation::valid_input(&input)
    {
        return None;
    }
    Some((id, token, packet))
}

#[derive(Default)]
pub struct Receiver {
    boundary: u64,
    sequence: u64,
    pending: Option<pb::InputEvent>,
}
impl Receiver {
    /// Reset is a reliable boundary too. Late datagrams cannot resurrect input.
    pub fn reset(&mut self, sequence: u64) -> Option<Vec<pb::InputEvent>> {
        if sequence == 0 || sequence <= self.boundary {
            return None;
        }
        self.boundary = sequence;
        self.sequence = self.sequence.max(sequence);
        Some(
            self.pending
                .take()
                .map_or_else(Vec::new, |pending| self.accept(pending)),
        )
    }
    /// Returns executable input in order, including an edge's pointer snapshot.
    /// At most one future move is retained; compressed video is unrelated.
    pub fn accept(&mut self, input: pb::InputEvent) -> Vec<pb::InputEvent> {
        if !crate::validation::valid_input(&input) {
            return vec![];
        }
        let Some(order) = input.order.as_ref() else {
            return vec![];
        };
        if order.sequence == 0 || order.boundary >= order.sequence {
            return vec![];
        }
        if is_move(&input) {
            if order.boundary < self.boundary || order.sequence <= self.sequence {
                return vec![];
            }
            if order.boundary > self.boundary {
                if self
                    .pending
                    .as_ref()
                    .and_then(|p| p.order.as_ref())
                    .is_none_or(|p| p.sequence < order.sequence)
                {
                    self.pending = Some(input);
                }
                return vec![];
            }
            self.sequence = order.sequence;
            return vec![input];
        }
        // Reliable edges must not be discarded because a newer move arrived.
        if order.sequence <= self.boundary {
            return vec![];
        }
        self.boundary = order.sequence;
        self.sequence = self.sequence.max(order.sequence);
        let mut ready = Vec::with_capacity(3);
        if let Some(pointer) = order
            .pointer
            .filter(|_| !matches!(input.ev, Some(pb::input_event::Ev::Heartbeat(_))))
        {
            ready.push(pb::InputEvent {
                ev: Some(pb::input_event::Ev::MouseMove(pointer)),
                order: None,
            });
        }
        if let Some(relative) = order.relative {
            ready.push(pb::InputEvent {
                ev: Some(pb::input_event::Ev::MouseRelative(relative)),
                order: None,
            });
        }
        ready.push(input);
        if let Some(pending) = self.pending.take() {
            ready.extend(self.accept(pending));
        }
        ready
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cumulative_relative_motion_survives_loss_reorder_and_reliable_boundaries() {
        let mut sender = Sender::default();
        let mut receiver = Receiver::default();
        let movement = |x| {
            Msg::InputEvent(pb::InputEvent {
                order: None,
                ev: Some(pb::input_event::Ev::MouseRelative(pb::MouseRelative {
                    total_x: x,
                    total_y: 0,
                })),
            })
        };
        let mut lost = movement(7);
        sender.stamp(&mut lost);
        let mut edge = Msg::InputEvent(input(2, 0, true));
        sender.stamp(&mut edge);
        let mut future = movement(19);
        sender.stamp(&mut future);
        assert!(receiver.accept(event(&future).unwrap()).is_empty());
        let ready = receiver.accept(event(&edge).unwrap());
        assert_eq!(ready.len(), 3);
        assert_eq!(ready[0].ev, event(&lost).unwrap().ev);
        assert_eq!(ready[2].ev, event(&future).unwrap().ev);
        assert!(receiver.accept(event(&lost).unwrap()).is_empty());
        assert!(receiver.accept(event(&future).unwrap()).is_empty());
        let mut reset = Msg::ResetInput(Default::default());
        sender.stamp(&mut reset);
        let Msg::ResetInput(reset) = reset else {
            unreachable!()
        };
        receiver.reset(reset.sequence).unwrap();
        assert!(receiver.accept(event(&future).unwrap()).is_empty());
    }
    fn input(sequence: u64, boundary: u64, button: bool) -> pb::InputEvent {
        let p = pb::MouseMove {
            x: sequence as f32 / 100.,
            y: 0.5,
        };
        pb::InputEvent {
            ev: Some(if button {
                pb::input_event::Ev::MouseButton(pb::MouseButtonEvent {
                    button: 1,
                    down: sequence == 2,
                })
            } else {
                pb::input_event::Ev::MouseMove(p)
            }),
            order: Some(pb::InputOrder {
                sent_us: 0,
                sequence,
                boundary,
                pointer: Some(p),
                relative: None,
            }),
        }
    }
    #[test]
    fn reordering_preserves_press_drag_release_and_rejects_stale_moves() {
        let mut r = Receiver::default();
        assert!(r.accept(input(3, 2, false)).is_empty());
        let ready = r.accept(input(2, 0, true));
        assert_eq!(ready.len(), 3);
        assert!(is_move(&ready[0]));
        assert!(!is_move(&ready[1]));
        assert!(r.accept(input(1, 0, false)).is_empty());
        assert_eq!(r.accept(input(4, 2, true)).len(), 2);
        assert!(r.accept(input(3, 2, false)).is_empty());
        assert!(r.accept(input(4, 2, true)).is_empty());
    }
    #[test]
    fn datagrams_are_bounded_routed_and_cannot_carry_reliable_edges() {
        let Msg::ScreenPacket(mut packet) =
            crate::screen::wrap(1, 2, Msg::InputEvent(input(1, 0, false)))
        else {
            unreachable!()
        };
        packet.revision = 3;
        let data = encode_datagram(7, &[9; 16], &packet).unwrap();
        assert_eq!(decode_datagram(&data).unwrap().2, packet);
        packet.message = Msg::InputEvent(input(2, 0, true)).encode_frame();
        assert!(decode_datagram(&encode_datagram(7, &[9; 16], &packet).unwrap()).is_none());
        assert!(decode_datagram(&data[..21]).is_none());
    }
    #[test]
    fn reset_is_a_boundary_for_late_and_future_moves() {
        let mut sender = Sender::default();
        let mut move1 = Msg::InputEvent(input(0, 0, false));
        sender.stamp(&mut move1);
        let mut reset = Msg::ResetInput(pb::ResetInput::default());
        sender.stamp(&mut reset);
        let mut move2 = Msg::InputEvent(input(0, 0, false));
        sender.stamp(&mut move2);
        let mut r = Receiver::default();
        assert!(r.accept(event(&move2).unwrap()).is_empty());
        let Msg::ResetInput(reset) = reset else {
            unreachable!()
        };
        assert_eq!(r.reset(reset.sequence).unwrap().len(), 1);
        assert!(r.accept(event(&move1).unwrap()).is_empty());
        assert!(r.reset(reset.sequence).is_none());
    }
    #[test]
    fn dropped_moves_do_not_lose_the_click_position_or_modifier_boundaries() {
        let mut sender = Sender::default();
        let mut lost = Msg::InputEvent(input(20, 0, false));
        sender.stamp(&mut lost);
        let mut press = Msg::InputEvent(input(2, 0, true));
        sender.stamp(&mut press);
        let mut key = Msg::InputEvent(pb::InputEvent {
            order: None,
            ev: Some(pb::input_event::Ev::Key(pb::KeyEvent {
                scancode: 42,
                extended: false,
                down: true,
            })),
        });
        sender.stamp(&mut key);
        let mut future = Msg::InputEvent(input(40, 0, false));
        sender.stamp(&mut future);
        let mut r = Receiver::default();
        assert!(r.accept(event(&future).unwrap()).is_empty());
        let pressed = r.accept(event(&press).unwrap());
        assert_eq!(pressed[0].ev, event(&lost).unwrap().ev);
        assert_eq!(pressed.len(), 2);
        let keys = r.accept(event(&key).unwrap());
        assert_eq!(keys.len(), 3);
        assert_eq!(keys[2].ev, event(&future).unwrap().ev);
    }
}
