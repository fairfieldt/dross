//! Opaque CPU surfaces. All drawing clips; coordinates are signed, sizes are bounded.
use crate::protocol::Fault;
use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};
use noto_sans_mono_bitmap::{FontWeight, RasterHeight, get_raster, get_raster_width};

pub const CHAR_H: i32 = 16;
pub const STIPPLE: u32 = 0x555d61;
pub fn char_w() -> i32 {
    get_raster_width(FontWeight::Regular, RasterHeight::Size16) as i32
}

/// What the bitmap font shows for a letter it doesn't have, as any other font's `.notdef` is: a box in the letter's place.
pub fn notdef_box(painter: &mut impl Painter, x: i32, y: i32, color: u32, clip: Rect) {
    let (width, height) = (char_w() as u32 - 2, 12);
    let (left, top) = (x.saturating_add(1), y.saturating_add(2));
    let (right, bottom) = (left.saturating_add(width as i32 - 1), top.saturating_add(height as i32 - 1));
    let edges = [
        Rect::new(left, top, width, 1),
        Rect::new(left, bottom, width, 1),
        Rect::new(left, top, 1, height),
        Rect::new(right, top, 1, height),
    ];
    for edge in edges {
        painter.fill(edge.intersect(clip), color);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}
impl Rect {
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x
            && y >= self.y
            && (x as i64) < self.x as i64 + self.w as i64
            && (y as i64) < self.y as i64 + self.h as i64
    }
    pub fn intersect(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let r = (self.x as i64 + self.w as i64).min(other.x as i64 + other.w as i64);
        let b = (self.y as i64 + self.h as i64).min(other.y as i64 + other.h as i64);
        Self::new(
            x,
            y,
            (r - x as i64).max(0) as u32,
            (b - y as i64).max(0) as u32,
        )
    }
}

/// Rendering mechanism used by window policy. Coordinates are display pixels.
/// Implementations must clip every operation to bounds; source pixels are opaque XRGB8888.
pub trait Painter {
    fn bounds(&self) -> Rect;
    fn fill(&mut self, rect: Rect, color: u32);
    fn text(&mut self, x: i32, y: i32, text: &str, color: u32, clip: Rect);
    fn blit(&mut self, source: &Canvas, x: i32, y: i32);
    /// Blends `color` through 8-bit coverage, `width * height` bytes, top row first, within `clip`.
    #[allow(clippy::too_many_arguments)]
    fn mask(
        &mut self,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        coverage: &[u8],
        color: u32,
        clip: Rect,
    );
    fn pixel(&mut self, x: i32, y: i32, color: u32) {
        self.fill(Rect::new(x, y, 1, 1), color);
    }
    fn desktop(&mut self, color: u32) {
        self.fill(self.bounds(), color);
        for y in (0..self.bounds().h as i32).step_by(4) {
            for x in ((y % 8 / 4 * 2)..self.bounds().w as i32).step_by(4) {
                self.pixel(x, y, STIPPLE);
            }
        }
    }
}

static NEXT_CANVAS: AtomicU64 = AtomicU64::new(0);

pub struct Canvas {
    width: u32,
    height: u32,
    pixels: Pixels,
    id: u64,
    generation: u64,
    /// One list of rectangles for each generation after `changes_from`.
    changes: Vec<Vec<Rect>>,
    changes_from: u64,
}
/// How many generations of changes a canvas remembers for a renderer that's behind.
const MAX_CHANGES: usize = 16;
/// A canvas's memory: its own, which a renderer may share, or memory it was given to draw in directly.
enum Pixels {
    Owned(Arc<Vec<u32>>),
    Given(&'static mut [u32]),
}
impl core::ops::Deref for Pixels {
    type Target = [u32];
    fn deref(&self) -> &[u32] {
        match self {
            Pixels::Owned(pixels) => pixels,
            Pixels::Given(pixels) => pixels,
        }
    }
}
impl core::ops::DerefMut for Pixels {
    fn deref_mut(&mut self) -> &mut [u32] {
        match self {
            Pixels::Owned(pixels) => Arc::make_mut(pixels).as_mut_slice(),
            Pixels::Given(pixels) => pixels,
        }
    }
}
impl Canvas {
    /// A canvas drawing directly in `pixels`.
    /// # Safety
    /// `pixels` holds `width * height` words, stays mapped for the life of the program, and only this canvas
    /// writes it. Reading it must be ordinary cached memory to be any faster than a copy.
    pub unsafe fn in_memory(width: u32, height: u32, pixels: *mut u32) -> Self {
        let len = width as usize * height as usize;
        // SAFETY: as the caller promises.
        let pixels = Pixels::Given(unsafe { core::slice::from_raw_parts_mut(pixels, len) });
        Self { width, height, pixels, id: NEXT_CANVAS.fetch_add(1, Ordering::Relaxed), generation: 0, changes: Vec::new(), changes_from: 0 }
    }
    pub fn new(width: u32, height: u32) -> Result<Self, Fault> {
        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            return Err(Fault::Geometry);
        }
        let n = width as usize * height as usize;
        // A window's size comes from outside, so running out of memory is an answer, not an abort.
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(n).map_err(|_| Fault::Limit)?;
        pixels.resize(n, 0);
        Ok(Self {
            width,
            height,
            pixels: Pixels::Owned(Arc::new(pixels)),
            id: NEXT_CANVAS.fetch_add(1, Ordering::Relaxed),
            generation: 0,
            changes: Vec::new(),
            changes_from: 0,
        })
    }
    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }
    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }
    pub fn pixels_mut(&mut self) -> &mut [u32] {
        self.generation = self.generation.wrapping_add(1);
        self.changes.clear();
        self.changes_from = self.generation;
        &mut self.pixels
    }
    /// For a writer that keeps to `rects`, so a renderer can update only those.
    pub fn pixels_mut_in(&mut self, rects: &[Rect]) -> &mut [u32] {
        let since = self.generation;
        self.generation = self.generation.wrapping_add(1);
        if since == self.changes_from.wrapping_add(self.changes.len() as u64) && self.changes.len() < MAX_CHANGES {
            self.changes.push(rects.to_vec());
        } else {
            self.changes.clear();
            self.changes_from = self.generation;
        }
        &mut self.pixels
    }
    /// What has changed since `generation`, if this canvas still knows.
    pub fn changes_since(&self, generation: u64) -> Option<impl Iterator<Item = &Rect>> {
        let skip = generation.wrapping_sub(self.changes_from);
        (skip <= self.changes.len() as u64).then(|| self.changes[skip as usize..].iter().flatten())
    }
    /// The same pixels for a renderer on another thread. Later writes here leave these as they are.
    pub fn share(&self) -> Self {
        Self {
            width: self.width,
            height: self.height,
            pixels: match &self.pixels {
                Pixels::Owned(pixels) => Pixels::Owned(pixels.clone()),
                Pixels::Given(pixels) => Pixels::Owned(Arc::new(pixels.to_vec())),
            },
            id: self.id,
            generation: self.generation,
            changes: self.changes.clone(),
            changes_from: self.changes_from,
        }
    }
    /// Stays with this canvas for life, so a GPU renderer can key its texture on it.
    pub fn id(&self) -> u64 {
        self.id
    }
    /// Changes whenever the pixels may have, so a GPU renderer can keep them as a
    /// texture between frames instead of uploading them each time.
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn fill(&mut self, rect: Rect, color: u32) {
        let r = self.bounds().intersect(rect);
        if r.w == 0 || r.h == 0 {
            return;
        }
        let width = self.width as usize;
        let pixels = &mut *self.pixels;
        for y in r.y..r.y + r.h as i32 {
            let start = y as usize * width + r.x as usize;
            pixels[start..start + r.w as usize].fill(color & 0xffffff);
        }
    }
    pub fn pixel(&mut self, x: i32, y: i32, color: u32) {
        if self.bounds().contains(x, y) {
            let at = y as usize * self.width as usize + x as usize;
            self.pixels[at] = color & 0xffffff;
        }
    }
    pub fn text(&mut self, x: i32, y: i32, text: &str, color: u32, clip: Rect) {
        let clip = clip.intersect(self.bounds());
        let mut cx = x;
        for ch in text.chars() {
            if cx as i64 >= clip.x as i64 + clip.w as i64 {
                break;
            }
            if let Some(raster) = get_raster(ch, FontWeight::Regular, RasterHeight::Size16) {
                for (dy, row) in raster.rows().enumerate() {
                    for (dx, &alpha) in row.iter().enumerate() {
                        let px = cx.saturating_add(dx as i32);
                        let py = y.saturating_add(dy as i32);
                        if alpha != 0 && clip.contains(px, py) {
                            let idx = py as usize * self.width as usize + px as usize;
                            let pixels = &mut *self.pixels;
                            pixels[idx] = blend(pixels[idx], color, alpha as u32);
                        }
                    }
                }
            } else {
                notdef_box(self, cx, y, color, clip);
            }
            cx = cx.saturating_add(char_w());
        }
    }
    /// Blends `color` through 8-bit coverage: `width * height` bytes, top row first.
    #[allow(clippy::too_many_arguments)]
    pub fn mask(
        &mut self,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        coverage: &[u8],
        color: u32,
        clip: Rect,
    ) {
        let area = Rect::new(x, y, width, height).intersect(clip.intersect(self.bounds()));
        if area.w == 0 || area.h == 0 || coverage.len() < width as usize * height as usize {
            return;
        }
        let canvas_width = self.width as usize;
        let pixels = &mut *self.pixels;
        for py in area.y..area.y + area.h as i32 {
            let row = (py - y) as usize * width as usize;
            let line = py as usize * canvas_width;
            for px in area.x..area.x + area.w as i32 {
                let alpha = coverage[row + (px - x) as usize] as u32;
                if alpha != 0 {
                    let pixel = &mut pixels[line + px as usize];
                    *pixel = blend(*pixel, color, alpha);
                }
            }
        }
    }
    pub fn blit(&mut self, source: &Canvas, x: i32, y: i32) {
        self.blit_clipped(source, x, y, self.bounds());
    }
    pub fn blit_clipped(&mut self, source: &Canvas, x: i32, y: i32, clip: Rect) {
        let visible =
            self.bounds()
                .intersect(clip)
                .intersect(Rect::new(x, y, source.width, source.height));
        if visible.w == 0 || visible.h == 0 {
            return;
        }
        let width = self.width as usize;
        let pixels = &mut *self.pixels;
        for dy in visible.y..visible.y + visible.h as i32 {
            let dst = dy as usize * width + visible.x as usize;
            let src = (dy - y) as usize * source.width as usize + (visible.x - x) as usize;
            pixels[dst..dst + visible.w as usize]
                .copy_from_slice(&source.pixels[src..src + visible.w as usize]);
        }
    }
}
fn blend(bg: u32, fg: u32, a: u32) -> u32 {
    let mut out = 0;
    for shift in [0, 8, 16] {
        // Rounded, as a GPU's blender does, so that both renderers give the same pixels.
        out |= ((((bg >> shift) & 255) * (255 - a) + ((fg >> shift) & 255) * a + 127) / 255) << shift;
    }
    out
}

/// Paints only inside `clip`, so that a small change costs a small repaint.
pub struct Clipped<'a> {
    pub canvas: &'a mut Canvas,
    pub clip: Rect,
}
impl Painter for Clipped<'_> {
    fn bounds(&self) -> Rect {
        self.canvas.bounds()
    }
    fn fill(&mut self, rect: Rect, color: u32) {
        self.canvas.fill(rect.intersect(self.clip), color);
    }
    fn text(&mut self, x: i32, y: i32, text: &str, color: u32, clip: Rect) {
        // Text past the clip's right edge stops being drawn; text above or below draws nothing.
        let clip = clip.intersect(self.clip);
        if clip.w != 0 && clip.h != 0 {
            self.canvas.text(x, y, text, color, clip);
        }
    }
    fn blit(&mut self, source: &Canvas, x: i32, y: i32) {
        self.canvas.blit_clipped(source, x, y, self.clip);
    }
    fn mask(
        &mut self,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        coverage: &[u8],
        color: u32,
        clip: Rect,
    ) {
        self.canvas.mask(x, y, width, height, coverage, color, clip.intersect(self.clip));
    }
    fn pixel(&mut self, x: i32, y: i32, color: u32) {
        if self.clip.contains(x, y) {
            self.canvas.pixel(x, y, color);
        }
    }
    fn desktop(&mut self, color: u32) {
        let clip = self.clip.intersect(self.canvas.bounds());
        self.canvas.fill(clip, color);
        if clip.w == 0 || clip.h == 0 {
            return;
        }
        // The same stipple as a full paint: only the dots inside the clip.
        let (right, bottom) = (clip.x + clip.w as i32, clip.y + clip.h as i32);
        let mut y = (clip.y + 3) / 4 * 4;
        while y < bottom {
            let start = y % 8 / 4 * 2;
            let mut x = start + (clip.x - start + 3).max(0) / 4 * 4;
            while x < right {
                self.canvas.pixel(x, y, STIPPLE);
                x += 4;
            }
            y += 4;
        }
    }
}

impl Painter for Canvas {
    fn bounds(&self) -> Rect {
        self.bounds()
    }
    fn fill(&mut self, r: Rect, color: u32) {
        self.fill(r, color);
    }
    fn text(&mut self, x: i32, y: i32, text: &str, color: u32, clip: Rect) {
        self.text(x, y, text, color, clip);
    }
    fn blit(&mut self, source: &Canvas, x: i32, y: i32) {
        self.blit(source, x, y);
    }
    fn mask(
        &mut self,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        coverage: &[u8],
        color: u32,
        clip: Rect,
    ) {
        self.mask(x, y, width, height, coverage, color, clip);
    }
}

#[test]
fn a_renderer_behind_gets_every_change_or_a_whole_update() {
    let mut canvas = Canvas::new(8, 8).unwrap();
    let rect = |x| Rect::new(x, 0, 1, 1);
    let seen = canvas.generation();
    canvas.pixels_mut_in(&[rect(1)]);
    canvas.pixels_mut_in(&[rect(2)]);
    assert_eq!(canvas.changes_since(seen).unwrap().copied().collect::<Vec<_>>(), [rect(1), rect(2)]);
    assert_eq!(canvas.changes_since(canvas.generation()).unwrap().count(), 0);
    let shared = canvas.share();
    canvas.pixels_mut()[0] = 7;
    assert!(canvas.changes_since(seen).is_none());
    assert_eq!(shared.pixels()[0], 0);
    for _ in 0..=MAX_CHANGES {
        canvas.pixels_mut_in(&[rect(3)]);
    }
    assert!(canvas.changes_since(seen).is_none());
}
