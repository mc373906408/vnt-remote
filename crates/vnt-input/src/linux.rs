use crate::{InputError, InputInjector, InputResult, MouseButton};
use std::sync::Mutex;
use vnt_linux::{Input, Monitor};

pub struct LinuxInputInjector {
    display: Monitor,
    input: Mutex<Input>,
    scroll: Mutex<[f32; 2]>,
}
fn os(e: std::io::Error) -> InputError {
    InputError::Os(e.to_string())
}
impl LinuxInputInjector {
    pub fn for_display(name: &str) -> InputResult<Self> {
        let display = if name.is_empty() {
            Monitor::primary()
        } else {
            Monitor::named(name)
        }
        .map_err(os)?;
        Ok(Self {
            input: Mutex::new(Input::open(&display).map_err(os)?),
            display,
            scroll: Mutex::default(),
        })
    }
    fn send(&self, kind: i32, a: i32, b: i32) -> InputResult<()> {
        self.input.lock().unwrap().send(kind, a, b).map_err(os)
    }
}
impl InputInjector for LinuxInputInjector {
    fn mouse_move(&self, x: f32, y: f32) -> InputResult<()> {
        let (left, top) = self.display.origin();
        let (w, h) = self.display.size().map_err(os)?;
        let position = |v: f32, size: u32| (v.clamp(0., 1.) * (size - 1) as f32).round() as i32;
        self.send(0, left + position(x, w), top + position(y, h))
    }
    fn mouse_relative(&self, dx: i32, dy: i32) -> InputResult<()> {
        self.send(1, dx, dy)
    }
    fn mouse_button(&self, button: MouseButton, down: bool) -> InputResult<()> {
        let number = match button {
            MouseButton::Left => 1,
            MouseButton::Middle => 2,
            MouseButton::Right => 3,
            MouseButton::X1 => 8,
            MouseButton::X2 => 9,
        };
        self.send(2, number, down.into())
    }
    fn wheel(&self, dx: f32, dy: f32) -> InputResult<()> {
        let mut scroll = self.scroll.lock().unwrap();
        for (axis, delta, positive, negative) in [(0, dx, 7, 6), (1, dy, 4, 5)] {
            scroll[axis] += delta.clamp(-120., 120.);
            let ticks = scroll[axis].trunc() as i32;
            scroll[axis] -= ticks as f32;
            let button = if ticks > 0 { positive } else { negative };
            for _ in 0..ticks.unsigned_abs() {
                self.send(2, button, 1)?;
                self.send(2, button, 0)?;
            }
        }
        Ok(())
    }
    fn key(&self, scan: u16, extended: bool, down: bool) -> InputResult<()> {
        if let Some(key) = evdev(scan, extended) {
            self.send(3, key.into(), down.into())?;
        }
        Ok(())
    }
}

// E0 distinguishes the navigation cluster and right modifiers from the keypad and left modifiers.
const EXTENDED: &[(u16, u16)] = &[
    (0x1c, 96),
    (0x1d, 97),
    (0x35, 98),
    (0x37, 99),
    (0x38, 100),
    (0x47, 102),
    (0x48, 103),
    (0x49, 104),
    (0x4b, 105),
    (0x4d, 106),
    (0x4f, 107),
    (0x50, 108),
    (0x51, 109),
    (0x52, 110),
    (0x53, 111),
    (0x5b, 125),
    (0x5c, 126),
    (0x5d, 127),
    (0x20, 113),
    (0x2e, 114),
    (0x30, 115),
    (0x45, 119),
];
fn evdev(scan: u16, extended: bool) -> Option<u16> {
    if extended {
        return EXTENDED
            .iter()
            .find(|&&(s, _)| s == scan)
            .map(|&(_, key)| key);
    }
    (1..=88).contains(&scan).then_some(scan)
}
pub fn set1(key: u16) -> Option<(u16, bool)> {
    if (1..=88).contains(&key) {
        return Some((key, false));
    }
    EXTENDED
        .iter()
        .find(|&&(_, k)| k == key)
        .map(|&(scan, _)| (scan, true))
}
