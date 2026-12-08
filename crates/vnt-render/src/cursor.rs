//! Bounded cursor state, scoped to one stream generation. Coordinates refer to
//! the captured region, independently of the current encoding resolution.
use serde::Deserialize;
use std::{collections::VecDeque, sync::Arc};
use vnt_proto::pb;

#[derive(Clone, Default)]
pub struct Overlay {
    pub rect: [f32; 4],
    pub shape: Option<Arc<pb::CursorShape>>,
}
#[derive(Default)]
pub struct Cursor {
    pub revision: u64,
    update: Option<pb::CursorUpdate>,
    shapes: VecDeque<Arc<pb::CursorShape>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Shape {
    id: String,
    width: u32,
    height: u32,
    hotspot_x: u32,
    hotspot_y: u32,
    rgba: Vec<u8>,
    invert: Vec<u8>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Update {
    x: i32,
    y: i32,
    source_width: u32,
    source_height: u32,
    visible: bool,
    shape_id: String,
    shape: Option<Shape>,
}
impl Cursor {
    pub fn apply(&mut self, value: serde_json::Value) -> Option<()> {
        let u: Update = serde_json::from_value(value).ok()?;
        let shape = match u.shape {
            Some(s) => Some(pb::CursorShape {
                id: s.id.parse().ok()?,
                width: s.width,
                height: s.height,
                hotspot_x: s.hotspot_x,
                hotspot_y: s.hotspot_y,
                rgba: s.rgba,
                invert: s.invert,
            }),
            None => None,
        };
        self.update(pb::CursorUpdate {
            x: u.x,
            y: u.y,
            source_width: u.source_width,
            source_height: u.source_height,
            visible: u.visible,
            shape_id: u.shape_id.parse().ok()?,
            shape,
        })
    }
    fn update(&mut self, mut update: pb::CursorUpdate) -> Option<()> {
        if !vnt_proto::cursor::valid(&update) {
            return None;
        }
        if let Some(shape) = update.shape.take() {
            self.shapes.retain(|old| old.id != shape.id);
            self.shapes.push_back(Arc::new(shape));
            while self.shapes.len() > 8 {
                self.shapes.pop_front();
            }
        }
        self.update = Some(update);
        self.revision = self.revision.wrapping_add(1);
        Some(())
    }
    pub fn hide(&mut self) {
        self.update = None;
        self.shapes.clear();
        self.revision = self.revision.wrapping_add(1);
    }
    pub fn overlay(&self, embedded: bool) -> Overlay {
        let Some(u) = self.update.as_ref().filter(|u| u.visible && !embedded) else {
            return Overlay::default();
        };
        let Some(shape) = self.shapes.iter().find(|s| s.id == u.shape_id) else {
            return Overlay::default();
        };
        Overlay {
            rect: [
                (u.x as f32 - shape.hotspot_x as f32) / u.source_width as f32,
                (u.y as f32 - shape.hotspot_y as f32) / u.source_height as f32,
                shape.width as f32 / u.source_width as f32,
                shape.height as f32 / u.source_height as f32,
            ],
            shape: Some(shape.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn positions_survive_scaling_but_unknown_and_embedded_shapes_are_hidden() {
        let mut c = Cursor::default();
        let mut u = pb::CursorUpdate {
            x: 100,
            y: 50,
            source_width: 200,
            source_height: 100,
            visible: true,
            shape_id: u64::MAX,
            shape: Some(pb::CursorShape {
                id: u64::MAX,
                width: 2,
                height: 2,
                hotspot_x: 1,
                hotspot_y: 1,
                rgba: vec![255; 16],
                invert: vec![0; 16],
            }),
        };
        c.update(u.clone()).unwrap();
        assert_eq!(c.overlay(false).rect, [0.495, 0.49, 0.01, 0.02]);
        assert!(c.overlay(true).shape.is_none());
        u.shape = None;
        u.shape_id = 3;
        c.update(u).unwrap();
        assert!(c.overlay(false).shape.is_none());
        c.hide();
        assert!(c.overlay(false).shape.is_none());
    }
}
