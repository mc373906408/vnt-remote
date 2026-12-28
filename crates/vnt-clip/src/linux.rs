//! A single long-lived owner keeps the X11 Selection available after set_text returns.
use crate::{ClipboardContent, ClipboardError, ClipboardResult};
use std::sync::Mutex;
pub enum LocalSnapshot {
    Image(RawImage),
    Text(String),
    Files(Vec<std::path::PathBuf>),
    Other,
    Ours,
}
pub enum RawImage {
    Png(Vec<u8>),
    Dib(Vec<u8>),
}
impl RawImage {
    pub fn decode(self) -> ClipboardResult<crate::image::ClipboardImage> {
        match self {
            Self::Png(b) => crate::image::from_png(b),
            Self::Dib(b) => crate::image::from_dib(&b),
        }
    }
}

#[derive(Default)]
struct State {
    clipboard: Option<vnt_linux::Clipboard>,
    sequence: u32,
    value: Option<String>,
    ours: bool,
}
static STATE: std::sync::LazyLock<Mutex<State>> = std::sync::LazyLock::new(Mutex::default);
impl State {
    fn refresh(&mut self) -> ClipboardResult<()> {
        let value = if let Some(portal) = vnt_linux::portal::clipboard_read() {
            portal.map_err(|e| ClipboardError::Read(e.to_string()))?
        } else {
            if self.clipboard.is_none() {
                self.clipboard =
                    Some(vnt_linux::Clipboard::new().map_err(|_| ClipboardError::Open)?);
            }
            match self.clipboard.as_mut().unwrap().get_text() {
                Ok(text) if text.len() <= vnt_proto::control::MAX_CLIPBOARD_TEXT => Some(text),
                Ok(_) | Err(vnt_linux::ClipboardError::ContentNotAvailable) => None,
                Err(e) => return Err(ClipboardError::Read(e.to_string())),
            }
        };
        if value != self.value {
            self.sequence = self.sequence.wrapping_add(1);
            self.value = value;
            self.ours = false;
        }
        Ok(())
    }
}
pub fn sequence_number() -> u32 {
    let mut state = STATE.lock().unwrap();
    let _ = state.refresh();
    state.sequence
}
pub fn snapshot() -> ClipboardResult<LocalSnapshot> {
    let mut state = STATE.lock().unwrap();
    state.refresh()?;
    if state.ours {
        return Ok(LocalSnapshot::Ours);
    }
    Ok(state
        .value
        .clone()
        .map_or(LocalSnapshot::Other, LocalSnapshot::Text))
}
pub fn read() -> ClipboardResult<Option<ClipboardContent>> {
    let mut state = STATE.lock().unwrap();
    state.refresh()?;
    Ok(state.value.clone().map(ClipboardContent::Text))
}
pub fn set_text(text: &str) -> ClipboardResult<()> {
    write(text, None)
}
pub(crate) fn write(text: &str, expected: Option<u32>) -> ClipboardResult<()> {
    if text.len() > vnt_proto::control::MAX_CLIPBOARD_TEXT {
        return Err(ClipboardError::TooLarge("文本超过上限".into()));
    }
    let mut state = STATE.lock().unwrap();
    state.refresh()?;
    if expected.is_some_and(|s| s != state.sequence) {
        return Err(ClipboardError::Write("本机剪贴板已更新".into()));
    }
    if let Some(portal) = vnt_linux::portal::clipboard_write(text) {
        portal.map_err(|e| ClipboardError::Write(e.to_string()))?;
    } else {
        state
            .clipboard
            .as_mut()
            .ok_or(ClipboardError::Open)?
            .set_text(text.to_owned())
            .map_err(|e| ClipboardError::Write(e.to_string()))?;
    }
    state.value = Some(text.to_owned());
    state.ours = true;
    state.sequence = state.sequence.wrapping_add(1);
    Ok(())
}
