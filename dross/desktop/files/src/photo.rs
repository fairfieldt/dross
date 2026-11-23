//! Pan and zoom a decoded photograph without allocating a magnified bitmap.
use alloc::{string::String, vec::Vec};
use oscar_ui::widgets::{Picture, RgbaPicture, fit};
use oscar_ui::{
    Cx, Handled, InputEvent, Key, PaintCx, Proposal, Rect, Role, Semantics, Size, Widget,
};

#[derive(Default)]
pub struct Photo {
    picture: Option<RgbaPicture>,
    name: String,
    viewport: Size,
    zoom: u8,
    origin: (i32, i32),
    drag: Option<(i32, i32)>,
}

impl Photo {
    pub fn clear(&mut self) {
        self.picture = None;
        self.zoom = 0;
        self.drag = None;
    }
    pub fn load(&mut self, picture: Picture) -> Option<()> {
        self.clear();
        let mut rgba = Vec::new();
        rgba.try_reserve_exact(picture.pixels().len().checked_mul(4)?)
            .ok()?;
        for color in picture.pixels() {
            let [b, g, r, _] = color.to_le_bytes();
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
        self.picture = Some(RgbaPicture::new(picture.width(), picture.height(), rgba)?);
        self.constrain();
        Some(())
    }
    fn extent(&self) -> (i32, i32) {
        let Some(p) = &self.picture else {
            return (1, 1);
        };
        let (w, h) = fit(
            p.width(),
            p.height(),
            self.viewport.width,
            self.viewport.height,
        );
        ((w << self.zoom) as i32, (h << self.zoom) as i32)
    }
    fn constrain(&mut self) {
        let (w, h) = self.extent();
        let axis = |origin: i32, space: u32, content: i32| {
            let room = space as i32 - content;
            if room >= 0 {
                room / 2
            } else {
                origin.clamp(room, 0)
            }
        };
        self.origin = (
            axis(self.origin.0, self.viewport.width, w),
            axis(self.origin.1, self.viewport.height, h),
        );
    }
    pub fn magnify(&mut self, steps: i8, anchor: Option<(i32, i32)>) {
        let next = self.zoom.saturating_add_signed(steps).min(4);
        if next == self.zoom {
            return;
        }
        let (x, y) = anchor.unwrap_or((
            self.viewport.width as i32 / 2,
            self.viewport.height as i32 / 2,
        ));
        let (w, h) = self.extent();
        self.zoom = next;
        let (nw, nh) = self.extent();
        let adjust = |at, origin, old, new| {
            at - ((i64::from(at - origin) * i64::from(new)) / i64::from(old)) as i32
        };
        self.origin = (
            adjust(x, self.origin.0, w, nw),
            adjust(y, self.origin.1, h, nh),
        );
        self.constrain();
    }
}
impl Widget for Photo {
    fn measure(&mut self, cx: &mut Cx, p: Proposal) -> Size {
        if self.name.is_empty() {
            self.name = cx.format(&crate::m::picture());
        }
        Size {
            width: p.width.unwrap_or(320),
            height: p.height.unwrap_or(240),
        }
    }
    fn arrange(&mut self, _: &mut Cx, size: Size) {
        self.viewport = size;
        self.constrain();
    }
    fn paint(&self, cx: &mut PaintCx) {
        if let Some(pic) = &self.picture {
            let (w, h) = self.extent();
            cx.rgba_image(
                pic,
                Rect::new(self.origin.0, self.origin.1, w as u32, h as u32),
            );
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::Image,
            name: self.name.clone(),
            ..Semantics::default()
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        match *event {
            InputEvent::Wheel { delta } => self.magnify(delta.signum() as i8, cx.wheel_position()),
            InputEvent::PointerDown { x, y, clicks } => {
                cx.request_focus();
                cx.capture_pointer();
                self.drag = Some((x, y));
                if clicks == 2 {
                    self.magnify(
                        if self.zoom == 0 {
                            1
                        } else {
                            -(self.zoom as i8)
                        },
                        Some((x, y)),
                    );
                }
            }
            InputEvent::PointerMove { x, y } if self.drag.is_some() => {
                let (px, py) = self.drag.replace((x, y)).unwrap();
                self.origin.0 += x - px;
                self.origin.1 += y - py;
                self.constrain();
            }
            InputEvent::PointerUp { .. } | InputEvent::PointerCancel => {
                self.drag = None;
                cx.release_pointer();
            }
            InputEvent::Key { key, .. } => {
                let (dx, dy) = match key {
                    Key::Left => (48, 0),
                    Key::Right => (-48, 0),
                    Key::Up => (0, 48),
                    Key::Down => (0, -48),
                    _ => return Handled::No,
                };
                self.origin.0 += dx;
                self.origin.1 += dy;
                self.constrain();
            }
            _ => return Handled::No,
        }
        cx.repaint();
        Handled::Yes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zoom_keeps_the_touched_pixel_under_the_finger_and_fit_recenters() {
        let mut photo = Photo {
            viewport: Size {
                width: 60,
                height: 40,
            },
            ..Photo::default()
        };
        photo
            .load(Picture::new(120, 80, alloc::vec![0; 120*80]).unwrap())
            .unwrap();
        photo.magnify(1, Some((18, 12)));
        assert_eq!(photo.extent(), (120, 80));
        assert_eq!(photo.origin, (-18, -12));
        photo.magnify(-1, Some((18, 12)));
        assert_eq!(photo.origin, (0, 0));
        assert_eq!(photo.extent(), (60, 40));
    }
}
