//! Native slippy map. Coordinates are pixels at the current zoom, with x wrapping across
//! the date line. Only tiles intersecting the laid-out viewport are eligible to fetch.
#![no_std]
extern crate alloc;

use alloc::{collections::BTreeMap, vec::Vec};
use oscar_desktop::canvas::Canvas;
use oscar_ui::{
    Cx, Event, Handled, InputEvent, Key, PaintCx, Proposal, Rect, Role, Semantics, Size, Widget,
};

include!(concat!(env!("OUT_DIR"), "/messages.rs"));
pub const TILE: i32 = 256;
pub const MAX_ZOOM: u8 = 19;
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Tile {
    pub zoom: u8,
    pub x: i32,
    pub y: i32,
}

pub struct Map {
    size: Size,
    zoom: u8,
    center: (i32, i32),
    drag: Option<(i32, i32)>,
    tiles: BTreeMap<Tile, Canvas>,
}
impl Default for Map {
    fn default() -> Self {
        Self {
            size: Size::default(),
            zoom: 1,
            center: (256, 244),
            drag: None,
            tiles: BTreeMap::new(),
        }
    }
}
impl Map {
    fn world(&self) -> i32 {
        TILE << self.zoom
    }
    pub fn level(&self) -> u8 {
        self.zoom
    }
    pub fn pan(&mut self, dx: i32, dy: i32) {
        let world = self.world();
        self.center = (
            self.center.0.saturating_add(dx).rem_euclid(world),
            self.center.1.saturating_add(dy).clamp(0, world - 1),
        );
    }
    pub fn zoom(&mut self, delta: i8, anchor: Option<(i32, i32)>) {
        let z = self.zoom.saturating_add_signed(delta).min(MAX_ZOOM);
        if z == self.zoom {
            return;
        }
        let (x, y) = anchor.unwrap_or((self.size.width as i32 / 2, self.size.height as i32 / 2));
        let dx = x - self.size.width as i32 / 2;
        let dy = y - self.size.height as i32 / 2;
        let scale = |v: i32| -> i32 {
            if z > self.zoom {
                v.saturating_mul(1 << (z - self.zoom))
            } else {
                v.div_euclid(1 << (self.zoom - z))
            }
        };
        self.center = (
            scale(self.center.0 + dx) - dx,
            scale(self.center.1 + dy) - dy,
        );
        self.zoom = z;
        self.pan(0, 0);
        self.tiles.clear();
    }
    fn visible(&self) -> Vec<(Tile, i32, i32)> {
        let (w, h) = (self.size.width as i32, self.size.height as i32);
        if w == 0 || h == 0 {
            return Vec::new();
        }
        let (left, top) = (self.center.0 - w / 2, self.center.1 - h / 2);
        let count = 1 << self.zoom;
        let mut tiles = Vec::new();
        for y in top.div_euclid(TILE).max(0)..=((top + h - 1).div_euclid(TILE)).min(count - 1) {
            for x in left.div_euclid(TILE)..=(left + w - 1).div_euclid(TILE) {
                tiles.push((
                    Tile {
                        zoom: self.zoom,
                        x: x.rem_euclid(count),
                        y,
                    },
                    x * TILE - left,
                    y * TILE - top,
                ));
            }
        }
        tiles
    }
    pub fn missing(&self) -> Vec<Tile> {
        let mut missing = Vec::new();
        if self.drag.is_none() {
            for (id, _, _) in self.visible() {
                if !self.tiles.contains_key(&id) && !missing.contains(&id) {
                    missing.push(id);
                }
            }
        }
        missing
    }
    pub fn install(&mut self, id: Tile, tile: Canvas) {
        let visible = self.visible();
        self.tiles
            .retain(|id, _| visible.iter().any(|(key, _, _)| key == id));
        if visible.iter().any(|(key, _, _)| *key == id) {
            self.tiles.insert(id, tile);
        }
    }
}
impl Widget for Map {
    fn measure(&mut self, _: &mut Cx, p: Proposal) -> Size {
        Size {
            width: p.width.unwrap_or(320),
            height: p.height.unwrap_or(256),
        }
    }
    fn arrange(&mut self, _: &mut Cx, size: Size) {
        self.size = size;
    }
    fn paint(&self, cx: &mut PaintCx) {
        cx.fill(Rect::new(0, 0, cx.width(), cx.height()), 0xe1e5e4);
        for (id, x, y) in self.visible() {
            if let Some(canvas) = self.tiles.get(&id) {
                cx.image(canvas, x, y);
            }
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::Image,
            name: "Map".into(),
            ..Semantics::default()
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        match *event {
            InputEvent::PointerDown { x, y, clicks } => {
                cx.request_focus();
                cx.capture_pointer();
                self.drag = Some((x, y));
                if clicks == 2 {
                    self.zoom(1, Some((x, y)));
                }
            }
            InputEvent::PointerMove { x, y } if self.drag.is_some() => {
                let (px, py) = self.drag.replace((x, y)).unwrap();
                self.pan(px - x, py - y);
            }
            InputEvent::PointerUp { .. } | InputEvent::PointerCancel => {
                self.drag = None;
                cx.release_pointer();
            }
            InputEvent::Wheel { delta } => self.zoom(delta.signum() as i8, cx.wheel_position()),
            InputEvent::Key { key, .. } => match key {
                Key::Left => self.pan(-96, 0),
                Key::Right => self.pan(96, 0),
                Key::Up => self.pan(0, -96),
                Key::Down => self.pan(0, 96),
                _ => return Handled::No,
            },
            _ => return Handled::No,
        }
        // Wake the tile loader when the viewport settles after a drag, key or wheel.
        if self.drag.is_none() { cx.emit(Event::Changed(cx.id())); }
        cx.repaint();
        Handled::Yes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn visible_requests_wrap_longitude_clip_latitude_and_deduplicate() {
        let mut map = Map::default();
        map.size = Size {
            width: 640,
            height: 480,
        };
        map.zoom(-1, None);
        let only = Tile {
            zoom: 0,
            x: 0,
            y: 0,
        };
        assert_eq!(map.missing(), [only]);
        map.pan(-10000, -10000);
        assert_eq!(map.missing(), [only]);
        map.install(only, Canvas::new(256, 256).unwrap());
        assert!(map.missing().is_empty());
        map.zoom(1, None);
        assert!(map.missing().iter().all(|t| t.x < 2 && t.y == 0));
    }
}
