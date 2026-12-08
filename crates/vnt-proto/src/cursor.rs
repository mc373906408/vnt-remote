use crate::pb;
pub const MAX_SHAPE: usize = 256 * 256 * 8 + 256;
pub fn valid(update: &pb::CursorUpdate) -> bool {
    if update.source_width == 0
        || update.source_height == 0
        || update.source_width > 32768
        || update.source_height > 32768
        || update.x.unsigned_abs() > 131072
        || update.y.unsigned_abs() > 131072
    {
        return false;
    }
    update.shape.as_ref().is_none_or(|s| {
        let pixels = s.width as usize * s.height as usize;
        s.id != 0
            && s.id == update.shape_id
            && (1..=256).contains(&s.width)
            && (1..=256).contains(&s.height)
            && s.hotspot_x < s.width
            && s.hotspot_y < s.height
            && s.rgba.len() == pixels * 4
            && (s.invert.is_empty() || s.invert.len() == pixels * 4)
    })
}
