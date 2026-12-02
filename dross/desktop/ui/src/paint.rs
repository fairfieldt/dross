//! Drawing for controls: logical coordinates relative to the control, clipped to it.
use crate::{Rect, Scale, Theme};
use oscar_desktop::canvas::Canvas;
use oscar_text::{Bounds, Editor, Mark, RichLayout, TextLayout, TextSystem};

pub struct PaintCx<'a> {
    pub(crate) canvas: &'a mut Canvas,
    pub(crate) text: &'a mut TextSystem,
    pub(crate) theme: &'a Theme,
    pub(crate) scale: Scale,
    /// The control's corner, in logical pixels of the window or popup being drawn.
    pub(crate) at: (i32, i32),
    /// Added to every physical position: where the surface being drawn has its corner, as a popup's own canvas
    /// starts at the popup.
    pub(crate) offset: (i32, i32),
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
    pub fn scale(&self) -> Scale {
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
    /// A logical rectangle of this control in physical pixels of the surface, each edge on the pixel it lands on.
    fn physical(&self, rect: Rect) -> Rect {
        let placed = self.scale.rect(Rect::new(
            self.at.0.saturating_add(rect.x),
            self.at.1.saturating_add(rect.y),
            rect.w,
            rect.h,
        ));
        Rect::new(
            placed.x.saturating_add(self.offset.0),
            placed.y.saturating_add(self.offset.1),
            placed.w,
            placed.h,
        )
    }
    /// The physical pixel of the surface a logical position of this control lands on.
    fn point(&self, x: i32, y: i32) -> (i32, i32) {
        (
            self.offset.0.saturating_add(self.scale.position(self.at.0.saturating_add(x))),
            self.offset.1.saturating_add(self.scale.position(self.at.1.saturating_add(y))),
        )
    }
    /// A logical rectangle of this control as text geometry is given: in physical pixels from where text with its corner
    /// at the logical position `x`, `y` starts.
    pub fn text_bounds(&self, x: i32, y: i32, area: Rect) -> Bounds {
        let origin = self.point(x, y);
        let placed = self.physical(area);
        Bounds { x: placed.x - origin.0, y: placed.y - origin.1, width: placed.w, height: placed.h }
    }
    /// This control's corner in physical pixels of the surface.
    fn corner(&self) -> (i32, i32) {
        self.point(0, 0)
    }
    /// Where a logical rectangle of this control is, in physical pixels from the control's corner, as text geometry
    /// is given: for controls that place glyph masks or text geometry of their own.
    pub fn physical_rect(&self, rect: Rect) -> Rect {
        let (x, y) = self.corner();
        let placed = self.physical(rect);
        Rect::new(placed.x - x, placed.y - y, placed.w, placed.h)
    }
    /// Whether any of this logical rectangle shows, so that long content can skip what doesn't.
    pub fn visible(&self, rect: Rect) -> bool {
        let area = self.physical(rect).intersect(self.clip);
        area.w != 0 && area.h != 0
    }
    /// The logical heights of this control that are being drawn, so that long content can start
    /// at the right place.
    pub fn visible_heights(&self) -> core::ops::Range<i32> {
        let top = self.scale.point(self.clip.y - self.offset.1) - self.at.1;
        let bottom = self.scale.point(self.clip.y + self.clip.h as i32 - 1 - self.offset.1) + 1 - self.at.1;
        top..bottom
    }
    /// The same for widths.
    pub fn visible_widths(&self) -> core::ops::Range<i32> {
        let left = self.scale.point(self.clip.x - self.offset.0) - self.at.0;
        let right = self.scale.point(self.clip.x + self.clip.w as i32 - 1 - self.offset.0) + 1 - self.at.0;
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
    /// A filled panel with a one-pixel edge, raised or pressed in. Each edge is [`Scale::line`] wide, inside the
    /// panel's own edges.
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
        self.edges(rect, top, bottom);
    }
    /// A one-pixel line around the inside of a rectangle, [`Scale::line`] wide wherever it is.
    pub fn outline(&mut self, rect: Rect, color: u32) {
        if rect.w == 0 || rect.h == 0 {
            return;
        }
        self.edges(rect, color, color);
    }
    /// The edges of a rectangle: its top and left in one color and its bottom and right in another.
    fn edges(&mut self, rect: Rect, top_left: u32, bottom_right: u32) {
        let r = self.physical(rect);
        let line = self.scale.line();
        let (wide, high) = (line.min(r.w), line.min(r.h));
        let (right, bottom) = (r.x + r.w as i32 - wide as i32, r.y + r.h as i32 - high as i32);
        let clip = self.clip;
        let canvas = &mut *self.canvas;
        canvas.fill(Rect::new(r.x, r.y, r.w, high).intersect(clip), top_left);
        canvas.fill(Rect::new(r.x, r.y, wide, r.h).intersect(clip), top_left);
        canvas.fill(Rect::new(r.x, bottom, r.w, high).intersect(clip), bottom_right);
        canvas.fill(Rect::new(right, r.y, wide, r.h).intersect(clip), bottom_right);
    }
    /// The dotted line around whatever has keyboard focus.
    pub fn focus_ring(&mut self, rect: Rect) {
        if rect.w < 2 || rect.h < 2 {
            return;
        }
        if !self.scale.is_whole() {
            return self.fine_focus_ring(rect);
        }
        let ink = self.theme.ink;
        let (right, bottom) = (rect.x + rect.w as i32 - 1, rect.y + rect.h as i32 - 1);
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
    /// The focus ring at a fractional scale: dots and gaps of [`Scale::line`] physical pixels each, along the inside of
    /// the rectangle's edges, so that they're even all the way round.
    fn fine_focus_ring(&mut self, rect: Rect) {
        let ink = self.theme.ink;
        let r = self.physical(rect);
        let line = self.scale.line() as i32;
        let (right, bottom) = (r.x + r.w as i32 - line, r.y + r.h as i32 - line);
        let clip = self.clip;
        // Only what's being drawn, since a long list's ring is far taller than its view.
        let rows = clip.y.max(r.y)..(clip.y + clip.h as i32).min(r.y + r.h as i32);
        let columns = clip.x.max(r.x)..(clip.x + clip.w as i32).min(r.x + r.w as i32);
        let canvas = &mut *self.canvas;
        let step = line * 2;
        let mut dot = |x: i32, y: i32| canvas.fill(Rect::new(x, y, line as u32, line as u32).intersect(clip), ink);
        if !columns.is_empty() {
            let first = r.x + (columns.start - r.x) / step * step;
            for x in (first..columns.end.min(right + 1)).step_by(step as usize) {
                dot(x, r.y);
                dot(x, bottom);
            }
        }
        if !rows.is_empty() {
            let first = r.y + (rows.start - r.y) / step * step;
            for y in (first..rows.end.min(bottom + 1)).step_by(step as usize) {
                dot(r.x, y);
                dot(right, y);
            }
        }
    }
    /// Pixel art made of logical pixels, `width` by `height` of them, which at a whole scale has its corner at a logical
    /// position. At a fractional scale its pixels stay square and the same size, so it's drawn at a whole scale
    /// instead, centered where it would be: the nearest whole scale if it fits in `room`, a logical rectangle, and the
    /// one below otherwise.
    pub fn art(&self, x: i32, y: i32, width: u32, height: u32, room: Rect) -> Art {
        if self.scale.is_whole() {
            return self.art_at(x, y, width, height, self.scale.whole_part());
        }
        let nearest = self.scale.text_size(1).max(1);
        match self.art_fitting(x, y, width, height, room, nearest) {
            Some(art) => art,
            None => self.art_at(x, y, width, height, self.scale.whole_part()),
        }
    }
    /// Pixel art placed as [`PaintCx::art`] places it, at `unit` physical pixels to each of its pixels, if it fits in
    /// `room` there.
    pub fn art_fitting(&self, x: i32, y: i32, width: u32, height: u32, room: Rect, unit: u32) -> Option<Art> {
        let art = self.art_at(x, y, width, height, unit);
        let room = self.physical(room);
        let fits = art.x >= room.x
            && art.y >= room.y
            && art.x + (width * unit) as i32 <= room.x + room.w as i32
            && art.y + (height * unit) as i32 <= room.y + room.h as i32;
        fits.then_some(art)
    }
    /// Pixel art at `unit` physical pixels to each of its pixels, centered where it is at a whole scale.
    fn art_at(&self, x: i32, y: i32, width: u32, height: u32, unit: u32) -> Art {
        let at = self.physical(Rect::new(x, y, width, height));
        let x = at.x + (at.w as i32 - (width * unit) as i32).div_euclid(2);
        let y = at.y + (at.h as i32 - (height * unit) as i32).div_euclid(2);
        Art { x, y, unit }
    }
    /// Fills a rectangle of pixel art's logical pixels.
    pub fn fill_art(&mut self, art: Art, rect: Rect, color: u32) {
        let unit = art.unit as i32;
        let target = Rect::new(
            art.x.saturating_add(rect.x.saturating_mul(unit)),
            art.y.saturating_add(rect.y.saturating_mul(unit)),
            rect.w.saturating_mul(art.unit),
            rect.h.saturating_mul(art.unit),
        );
        self.canvas.fill(target.intersect(self.clip), color);
    }
    /// Fills a disc in a logical rectangle, smoothing its edge, and a ring of it, `ring` physical pixels deep, in
    /// `top_left` and `bottom_right` halves, as a bevel's edges are lit. For round things at a fractional scale, where
    /// their pixel art won't do.
    pub fn disc(&mut self, rect: Rect, inside: u32, ring: u32, top_left: u32, bottom_right: u32) {
        let r = self.physical(rect);
        let size = r.w.min(r.h);
        if size == 0 {
            return;
        }
        let (x0, y0) = (r.x + (r.w - size) as i32 / 2, r.y + (r.h - size) as i32 / 2);
        let radius = size as f32 / 2.0;
        let inner = (radius - ring as f32).max(0.0);
        let mut outer_light = alloc::vec![0u8; (size * size) as usize];
        let mut outer_dark = alloc::vec![0u8; (size * size) as usize];
        let mut middle = alloc::vec![0u8; (size * size) as usize];
        const SAMPLES: i32 = 4;
        for row in 0..size as i32 {
            for column in 0..size as i32 {
                let (mut disc, mut core) = (0, 0);
                for sy in 0..SAMPLES {
                    for sx in 0..SAMPLES {
                        let dx = column as f32 + (sx as f32 + 0.5) / SAMPLES as f32 - radius;
                        let dy = row as f32 + (sy as f32 + 0.5) / SAMPLES as f32 - radius;
                        let d2 = dx * dx + dy * dy;
                        if d2 <= radius * radius {
                            disc += 1;
                            if d2 <= inner * inner {
                                core += 1;
                            }
                        }
                    }
                }
                let full = (SAMPLES * SAMPLES) as u32;
                let at = (row as u32 * size + column as u32) as usize;
                let edge = (disc - core) as u32 * 255 / full;
                // Above the diagonal from the bottom left to the top right is lit as the top and left are.
                if column + row < size as i32 {
                    outer_light[at] = edge as u8;
                } else {
                    outer_dark[at] = edge as u8;
                }
                middle[at] = (core as u32 * 255 / full) as u8;
            }
        }
        let clip = self.clip;
        self.canvas.mask(x0, y0, size, size, &middle, inside, clip);
        self.canvas.mask(x0, y0, size, size, &outer_light, top_left, clip);
        self.canvas.mask(x0, y0, size, size, &outer_dark, bottom_right, clip);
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
        let corner = self.corner();
        let (px, py) = (corner.0.saturating_add(x), corner.1.saturating_add(y));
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
        self.point(x, y)
    }
}

/// Where [`PaintCx::art`] draws pixel art, and how big its pixels are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Art {
    /// The art's corner in physical pixels of the surface.
    pub x: i32,
    pub y: i32,
    /// Physical pixels to each of its pixels, across and down.
    pub unit: u32,
}
