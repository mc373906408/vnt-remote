use crate::{EncodeError, NativeFrame};
use std::{ffi::c_void, ptr, sync::Arc};
use vnt_proto::pb;

#[repr(C)]
struct Input {
    texture: *mut c_void,
    bgra: *const u8,
    width: u32,
    height: u32,
    crop: [u32; 4],
    depth: u32,
    cursor_x: i32,
    cursor_y: i32,
    cursor_width: u32,
    cursor_height: u32,
    rgba: *const u8,
    invert: *const u8,
}

unsafe extern "C" {
    fn vnt_desktop_draw(filter: *mut *mut c_void, output: *mut c_void, input: &Input) -> i32;
    fn vnt_desktop_release(filter: *mut c_void);
}

/// Session-local resources for GDI uploads, RGB555/565 and embedded pointers.
/// Native 24/32-bit captures with an independent cursor bypass this stage.
#[derive(Default)]
pub struct DesktopInput {
    pool: screencap::FrameWriter,
    filter: *mut c_void,
}

// All access is through &mut on the encoder worker. D3D11 multithread
// protection is enabled when the writer creates the first shared texture.
unsafe impl Send for DesktopInput {}

impl Drop for DesktopInput {
    fn drop(&mut self) {
        unsafe { vnt_desktop_release(self.filter) }
    }
}

pub struct DesktopSource<'a> {
    pub native: Option<&'a Arc<NativeFrame>>,
    pub bgra: &'a [u8],
    pub size: [u32; 2],
    pub crop: [u32; 4],
    pub depth: u32,
    pub cursor: Option<&'a pb::CursorUpdate>,
}

impl DesktopInput {
    pub fn prepare(
        &mut self,
        source: DesktopSource<'_>,
        output: [u32; 2],
    ) -> Result<(Arc<NativeFrame>, [u32; 4]), EncodeError> {
        if let Some(native) = source.native {
            if source.depth >= 24 && source.cursor.is_none() {
                return Ok((Arc::clone(native), source.crop));
            }
        }
        let [width, height] = source.size;
        if !vnt_proto::validation::valid_video_size(width, height)
            || !vnt_proto::validation::valid_video_size(output[0], output[1])
            || source
                .native
                .is_some_and(|f| [f.width, f.height] != source.size)
            || (source.native.is_none()
                && source.bgra.len() != width as usize * height as usize * 4)
        {
            return Err(EncodeError::Unsupported);
        }
        let native = source.native.map(Arc::as_ref);
        let mut input = Input {
            texture: native.map_or(ptr::null_mut(), NativeFrame::texture_ptr),
            bgra: source.bgra.as_ptr(),
            width,
            height,
            crop: source.crop,
            depth: source.depth,
            cursor_x: 0,
            cursor_y: 0,
            cursor_width: 0,
            cursor_height: 0,
            rgba: ptr::null(),
            invert: ptr::null(),
        };
        if let Some(cursor) = source.cursor {
            let shape = cursor.shape.as_ref().ok_or(EncodeError::Unsupported)?;
            if !(1..=256).contains(&shape.width)
                || !(1..=256).contains(&shape.height)
                || shape.rgba.len() != (shape.width * shape.height * 4) as usize
                || (!shape.invert.is_empty() && shape.invert.len() != shape.rgba.len())
            {
                return Err(EncodeError::Encode("无效的光标形状".into()));
            }
            input.cursor_x = cursor.x.saturating_sub(shape.hotspot_x as i32);
            input.cursor_y = cursor.y.saturating_sub(shape.hotspot_y as i32);
            input.cursor_width = shape.width;
            input.cursor_height = shape.height;
            input.rgba = shape.rgba.as_ptr();
            if !shape.invert.is_empty() {
                input.invert = shape.invert.as_ptr();
            }
        }
        let io_error = |e: std::io::Error| EncodeError::Encode(e.to_string());
        let _lock = native
            .map(NativeFrame::lock_texture)
            .transpose()
            .map_err(io_error)?;
        let frame = self
            .pool
            .draw(native, output[0], output[1], |target| {
                if unsafe { vnt_desktop_draw(&mut self.filter, target, &input) } != 0 {
                    return Err(std::io::Error::other(super::error().to_string()));
                }
                Ok(())
            })
            .map_err(io_error)?;
        Ok((frame, [0, 0, output[0], output[1]]))
    }
}
