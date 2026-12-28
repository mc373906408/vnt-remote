use crate::{playback::Player, PlaybackDevice};
use std::{
    ffi::{c_char, c_void, CStr, CString},
    ptr::NonNull,
};
unsafe extern "C" {
    fn vnt_pw_devices(
        emit: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char),
        data: *mut c_void,
    ) -> bool;
    fn vnt_pw_audio_open(output: bool, target: *const c_char) -> *mut c_void;
    fn vnt_pw_audio_close(stream: *mut c_void);
    fn vnt_pw_audio_read(stream: *mut c_void, pcm: *mut f32, frames: usize) -> i32;
    fn vnt_pw_audio_write(stream: *mut c_void, pcm: *const f32, frames: usize) -> bool;
}
// Pull the native link metadata into standalone audio binaries too.
use vnt_linux as _;

pub fn list_playback_devices() -> Result<Vec<PlaybackDevice>, String> {
    unsafe extern "C" fn emit(data: *mut c_void, name: *const c_char, description: *const c_char) {
        let list = &mut *data.cast::<Vec<PlaybackDevice>>();
        list.push(PlaybackDevice {
            id: CStr::from_ptr(name).to_string_lossy().into_owned(),
            name: CStr::from_ptr(description).to_string_lossy().into_owned(),
            is_default: false,
        });
    }
    let mut list = Vec::new();
    if !unsafe { vnt_pw_devices(emit, std::ptr::from_mut(&mut list).cast()) } {
        return Err("PipeWire 未连接".into());
    }
    Ok(list)
}
struct Stream(NonNull<c_void>);
impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { vnt_pw_audio_close(self.0.as_ptr()) }
    }
}
impl Stream {
    fn new(output: bool, id: &str) -> Result<Self, String> {
        let target = CString::new(id).map_err(|e| e.to_string())?;
        NonNull::new(unsafe { vnt_pw_audio_open(output, target.as_ptr()) })
            .map(Self)
            .ok_or_else(|| "PipeWire 音频设备不可用".into())
    }
}
pub struct Capture(Stream);
impl Capture {
    pub fn open() -> Result<Self, String> {
        Stream::new(false, "").map(Self)
    }
    pub fn rate(&self) -> u32 {
        48000
    }
    pub fn read(&mut self) -> Result<Vec<[f32; 2]>, String> {
        let mut pcm = vec![[0., 0.]; 960];
        let frames =
            unsafe { vnt_pw_audio_read(self.0 .0.as_ptr(), pcm.as_mut_ptr().cast(), pcm.len()) };
        if frames < 0 {
            return Err("PipeWire 采集已中断".into());
        }
        pcm.truncate(frames as usize);
        Ok(pcm)
    }
}
pub struct Render {
    stream: Stream,
    fallback: bool,
}
impl Render {
    pub fn open_on_device(id: Option<&str>) -> Result<Self, String> {
        if let Some(name) = id.filter(|s| !s.is_empty()) {
            if let Ok(stream) = Stream::new(true, name) {
                return Ok(Self {
                    stream,
                    fallback: false,
                });
            }
        }
        Ok(Self {
            stream: Stream::new(true, "")?,
            fallback: id.is_some_and(|s| !s.is_empty()),
        })
    }
    pub fn rate(&self) -> u32 {
        48000
    }
    pub fn is_fallback(&self) -> bool {
        self.fallback
    }
    pub fn write(&mut self, player: &mut Player) -> Result<(), String> {
        let pcm = player.read(480)?;
        if unsafe { vnt_pw_audio_write(self.stream.0.as_ptr(), pcm.as_ptr().cast(), pcm.len()) } {
            Ok(())
        } else {
            Err("PipeWire 播放已中断".into())
        }
    }
}
