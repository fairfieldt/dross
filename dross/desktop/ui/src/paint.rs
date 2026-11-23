//! Drawing for controls: logical coordinates relative to the control, clipped to it.
use crate::{Rect, Theme};
use oscar_desktop::canvas::Canvas;
use oscar_text::{Bounds, Editor, Mark, RichLayout, TextLayout, TextSystem};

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
    /// When this control wants its `timer` called, in nanoseconds from now.
    pub(crate) timer: Option<u64>,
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
    /// The logical heights of this control that are being drawn, so that long content can start
    /// at the right place.
    pub fn visible_heights(&self) -> core::ops::Range<i32> {
        let scale = self.scale as i32;
        let top = (self.clip.y - self.origin.1).div_euclid(scale);
        let bottom = (self.clip.y + self.clip.h as i32 - self.origin.1 + scale - 1).div_euclid(scale);
        top..bottom
    }
    /// The same for widths.
    pub fn visible_widths(&self) -> core::ops::Range<i32> {
        let scale = self.scale as i32;
        let left = (self.clip.x - self.origin.0).div_euclid(scale);
        let right = (self.clip.x + self.clip.w as i32 - self.origin.0 + scale - 1).div_euclid(scale);
        left..right
    }
    /// Calls the control's `timer` after this many nanoseconds, for something that moves. Asking from
    /// here means only what's being drawn asks, so what's hidden or scrolled away stops by itself and
    /// starts again when it's next drawn.
    pub fn call_timer_after(&mut self, after: u64) {
        self.timer = Some(after);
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
        if self.theme.strong_focus {
            // A light inner edge keeps the dark ring visible over selections and dark surfaces.
            for (offset, color) in [(0, ink), (1, self.theme.paper)] {
                let (w, h) = (rect.w.saturating_sub(offset * 2), rect.h.saturating_sub(offset * 2));
                if w == 0 || h == 0 { break; }
                let (x, y) = (rect.x + offset as i32, rect.y + offset as i32);
                self.fill(Rect::new(x, y, w, 1), color);
                self.fill(Rect::new(x, y + h as i32 - 1, w, 1), color);
                self.fill(Rect::new(x, y, 1, h), color);
                self.fill(Rect::new(x + w as i32 - 1, y, 1, h), color);
            }
            return;
        }
        for x in (rect.x..=right).step_by(2) {
            self.fill(Rect::new(x, rect.y, 1, 1), ink);
            self.fill(Rect::new(x, bottom, 1, 1), ink);
        }
        // Only what's being drawn, since a long list's ring is far taller than its view.
        let shown = self.visible_heights();
        let first = rect.y + (shown.start - rect.y).max(0) / 2 * 2;
        for y in (first..=bottom.min(shown.end)).step_by(2) {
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
    /// Draws styled text with its corner at a logical position, in `color` where it has none of
    /// its own. `lines` limits it to the first lines, and `only` to a rectangle given as text
    /// geometry is. With `only`, all of it is in `color`, as selected text is.
    pub fn rich_text(
        &mut self,
        layout: &RichLayout,
        x: i32,
        y: i32,
        color: u32,
        lines: Option<usize>,
        only: Option<Bounds>,
    ) {
        let (px, py) = self.text_origin(x, y);
        let clip = match only {
            Some(r) => self.clip.intersect(Rect::new(
                px.saturating_add(r.x),
                py.saturating_add(r.y),
                r.width,
                r.height,
            )),
            None => self.clip,
        };
        let canvas = &mut *self.canvas;
        let forced = only.is_some();
        self.text.paint_rich(layout, px, py, lines, |mark| match mark {
            Mark::Glyph { mask, color: own } => canvas.mask(
                mask.x,
                mask.y,
                mask.width,
                mask.height,
                mask.coverage,
                own.filter(|_| !forced).unwrap_or(color),
                clip,
            ),
            Mark::Line { bounds, color: own } => canvas.fill(
                Rect::new(bounds.x, bounds.y, bounds.width, bounds.height).intersect(clip),
                own.filter(|_| !forced).unwrap_or(color),
            ),
        });
    }
    /// Draws only inside this logical rectangle until `clip_end` with what this returned.
    pub(crate) fn clip_to(&mut self, rect: Rect) -> Rect {
        let outer = self.clip;
        self.clip = outer.intersect(self.physical(rect));
        outer
    }
    pub(crate) fn clip_end(&mut self, outer: Rect) {
        self.clip = outer;
    }
    /// Like `rich_text`, showing only what falls inside this logical rectangle.
    pub fn rich_text_within(&mut self, layout: &RichLayout, x: i32, y: i32, color: u32, lines: Option<usize>, rect: Rect) {
        let outer = self.clip;
        self.clip = outer.intersect(self.physical(rect));
        self.rich_text(layout, x, y, color, lines, None);
        self.clip = outer;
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
    /// Like `editor`, showing only what falls inside one of its `selection_rects`.
    pub fn editor_within(&mut self, editor: &Editor, x: i32, y: i32, color: u32, rect: oscar_text::Bounds) {
        let (px, py) = self.text_origin(x, y);
        let target = Rect::new(
            px.saturating_add(rect.x),
            py.saturating_add(rect.y),
            rect.width,
            rect.height,
        );
        let outer = self.clip;
        self.clip = outer.intersect(target);
        self.editor(editor, x, y, color);
        self.clip = outer;
    }
    /// Draws a mask of coverage, a byte to each pixel, in `color`. `x` and `y` are in physical pixels from the control's corner,
    /// for a control that keeps glyph masks of its own and places them itself, as a code view does.
    pub fn mask(&mut self, x: i32, y: i32, width: u32, height: u32, coverage: &[u8], color: u32) {
        let (px, py) = (self.origin.0.saturating_add(x), self.origin.1.saturating_add(y));
        self.canvas.mask(px, py, width, height, coverage, color, self.clip);
    }
    /// Draws transparent pixels into a logical rectangle, clipped and scaled for this display.
    pub fn rgba_image(&mut self, image: &crate::widgets::RgbaPicture, target: Rect) {
        self.canvas.rgba_scaled(
            image.pixels(),
            image.width(),
            image.height(),
            self.physical(target),
            self.clip,
        );
    }
    /// Draws pixels at their own size, with their corner at a logical position.
    pub fn image(&mut self, image: &Canvas, x: i32, y: i32) {
        let (px, py) = self.text_origin(x, y);
        self.canvas.blit_clipped(image, px, py, self.clip);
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
