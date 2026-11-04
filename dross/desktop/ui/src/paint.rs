//! Drawing for controls: logical coordinates relative to the control, clipped to it.
use crate::{Rect, Theme};
use oscar_desktop::canvas::Canvas;
use oscar_text::{Editor, TextLayout, TextSystem};

pub struct PaintCx<'a> {
    pub(crate) canvas: &'a mut Canvas,
    pub(crate) text: &'a mut TextSystem,
    pub(crate) theme: &'a Theme,
    pub(crate) scale: u32,
    /// The control's corner in the window, in physical pixels.
    pub(crate) origin: (i32, i32),
    /// In physical pixels.
    pub(crate) clip: Rect,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) focused: bool,
    pub(crate) window_focused: bool,
    pub(crate) enabled: bool,
}
impl PaintCx<'_> {
    pub fn theme(&self) -> &Theme {
        self.theme
    }
    pub fn scale(&self) -> u32 {
        self.scale
    }
    /// The control's size.
    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn focused(&self) -> bool {
        self.focused && self.window_focused
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    /// Text color for this control's state.
    pub fn ink(&self) -> u32 {
        if self.enabled {
            self.theme.ink
        } else {
            self.theme.disabled_ink
        }
    }
    fn physical(&self, rect: Rect) -> Rect {
        let s = self.scale;
        Rect::new(
            self.origin
                .0
                .saturating_add(rect.x.saturating_mul(s as i32)),
            self.origin
                .1
                .saturating_add(rect.y.saturating_mul(s as i32)),
            rect.w.saturating_mul(s),
            rect.h.saturating_mul(s),
        )
    }
    /// Whether any of this logical rectangle shows, so that long content can skip what doesn't.
    pub fn visible(&self, rect: Rect) -> bool {
        let area = self.physical(rect).intersect(self.clip);
        area.w != 0 && area.h != 0
    }
    pub fn fill(&mut self, rect: Rect, color: u32) {
        let visible = self.physical(rect).intersect(self.clip);
        self.canvas.fill(visible, color);
    }
    /// A filled panel with a one-pixel edge, raised or pressed in.
    pub fn bevel(&mut self, rect: Rect, face: u32, pressed: bool) {
        self.fill(rect, face);
        let (top, bottom) = if pressed {
            (self.theme.shadow, self.theme.light)
        } else {
            (self.theme.light, self.theme.shadow)
        };
        if rect.w < 2 || rect.h < 2 {
            return;
        }
        self.fill(Rect::new(rect.x, rect.y, rect.w, 1), top);
        self.fill(Rect::new(rect.x, rect.y, 1, rect.h), top);
        self.fill(
            Rect::new(rect.x, rect.y + rect.h as i32 - 1, rect.w, 1),
            bottom,
        );
        self.fill(
            Rect::new(rect.x + rect.w as i32 - 1, rect.y, 1, rect.h),
            bottom,
        );
    }
    /// The dotted line around whatever has keyboard focus.
    pub fn focus_ring(&mut self, rect: Rect) {
        if rect.w < 2 || rect.h < 2 {
            return;
        }
        let ink = self.theme.ink;
        let (right, bottom) = (rect.x + rect.w as i32 - 1, rect.y + rect.h as i32 - 1);
        for x in (rect.x..=right).step_by(2) {
            self.fill(Rect::new(x, rect.y, 1, 1), ink);
            self.fill(Rect::new(x, bottom, 1, 1), ink);
        }
        for y in (rect.y..=bottom).step_by(2) {
            self.fill(Rect::new(rect.x, y, 1, 1), ink);
            self.fill(Rect::new(right, y, 1, 1), ink);
        }
    }
    /// Draws laid-out text with its corner at a logical position.
    pub fn text(&mut self, layout: &TextLayout, x: i32, y: i32, color: u32) {
        let (px, py) = self.text_origin(x, y);
        let clip = self.clip;
        let canvas = &mut *self.canvas;
        self.text.paint(layout, px, py, |mask| {
            canvas.mask(
                mask.x,
                mask.y,
                mask.width,
                mask.height,
                mask.coverage,
                color,
                clip,
            );
        });
    }
    /// Like `text`, showing only what falls inside this logical rectangle.
    pub fn text_clipped(&mut self, layout: &TextLayout, x: i32, y: i32, color: u32, rect: Rect) {
        let outer = self.clip;
        self.clip = outer.intersect(self.physical(rect));
        self.text(layout, x, y, color);
        self.clip = outer;
    }
    /// Draws an editor's text with its corner at a logical position.
    pub fn editor(&mut self, editor: &Editor, x: i32, y: i32, color: u32) {
        let (px, py) = self.text_origin(x, y);
        let clip = self.clip;
        let canvas = &mut *self.canvas;
        editor.paint(self.text, px, py, |mask| {
            canvas.mask(
                mask.x,
                mask.y,
                mask.width,
                mask.height,
                mask.coverage,
                color,
                clip,
            );
        });
    }
    /// Fills a rectangle given in physical pixels relative to a logical position, as text
    /// geometry is reported.
    pub fn fill_physical(&mut self, x: i32, y: i32, rect: oscar_text::Bounds, color: u32) {
        let (px, py) = self.text_origin(x, y);
        let target = Rect::new(
            px.saturating_add(rect.x),
            py.saturating_add(rect.y),
            rect.width,
            rect.height,
        );
        self.canvas.fill(target.intersect(self.clip), color);
    }
    fn text_origin(&self, x: i32, y: i32) -> (i32, i32) {
        let s = self.scale as i32;
        (
            self.origin.0.saturating_add(x.saturating_mul(s)),
            self.origin.1.saturating_add(y.saturating_mul(s)),
        )
    }
}
