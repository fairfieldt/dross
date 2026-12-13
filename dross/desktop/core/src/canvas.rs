//! Opaque CPU surfaces. All drawing clips; coordinates are signed, sizes are bounded.
//!
//! A canvas keeps 32-bit XRGB8888 pixels, or 16-bit RGB565 ones (`Canvas::new_in`) for a display that shows no more:
//! half the memory, and half the bytes to copy. Drawing takes 32-bit colours either way; a 16-bit canvas dithers each
//! as the pixel's place says (crate::pixels), blends through what its pixels show, and converts a 32-bit canvas's
//! pixels as it blits them.
use crate::pixels::{self, Engine, Format};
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
/// A canvas's memory: its own, which a renderer may share, or memory it was given to draw in directly; or its own
/// 16-bit pixels.
enum Pixels {
    Owned(Arc<Vec<u32>>),
    Given(&'static mut [u32]),
    Narrow(Arc<Vec<u16>>),
}
impl Pixels {
    fn wide(&self) -> &[u32] {
        match self {
            Pixels::Owned(pixels) => pixels,
            Pixels::Given(pixels) => pixels,
            Pixels::Narrow(_) => panic!("a 16-bit canvas has no 32-bit pixels"),
        }
    }
    fn wide_mut(&mut self) -> &mut [u32] {
        match self {
            Pixels::Owned(pixels) => Arc::make_mut(pixels).as_mut_slice(),
            Pixels::Given(pixels) => pixels,
            Pixels::Narrow(_) => panic!("a 16-bit canvas has no 32-bit pixels"),
        }
    }
    fn narrow(&self) -> Option<&[u16]> {
        match self {
            Pixels::Narrow(pixels) => Some(pixels),
            _ => None,
        }
    }
    /// The pixels to draw in: 32-bit ones, or 16-bit ones.
    fn rows(&mut self) -> Rows<'_> {
        match self {
            Pixels::Owned(pixels) => Rows::Wide(Arc::make_mut(pixels).as_mut_slice()),
            Pixels::Given(pixels) => Rows::Wide(pixels),
            Pixels::Narrow(pixels) => Rows::Narrow(Arc::make_mut(pixels).as_mut_slice()),
        }
    }
}
enum Rows<'a> {
    Wide(&'a mut [u32]),
    Narrow(&'a mut [u16]),
}
impl Rows<'_> {
    /// What the pixel at `at` shows, as XRGB8888.
    fn get(&self, at: usize) -> u32 {
        match self {
            Rows::Wide(pixels) => pixels[at],
            Rows::Narrow(pixels) => pixels::expand(pixels[at]),
        }
    }
    /// Sets the pixel at `at`, which is (x, y), to `color`.
    fn set(&mut self, at: usize, x: usize, y: usize, color: u32) {
        match self {
            Rows::Wide(pixels) => pixels[at] = color,
            Rows::Narrow(pixels) => pixels[at] = pixels::rgb565(color, x, y),
        }
    }
    /// Blends `color` over the pixel at `at`, which is (x, y), through 8-bit coverage.
    fn blend(&mut self, at: usize, x: usize, y: usize, color: u32, alpha: u32) {
        let blended = blend(self.get(at), color, alpha);
        self.set(at, x, y, blended);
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
        Self::new_in(Format::Xrgb8888, width, height)
    }
    /// A canvas of `format`'s pixels, black.
    pub fn new_in(format: Format, width: u32, height: u32) -> Result<Self, Fault> {
        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            return Err(Fault::Geometry);
        }
        let n = width as usize * height as usize;
        // A window's size comes from outside, so running out of memory is an answer, not an abort.
        let pixels = match format {
            Format::Xrgb8888 => {
                let mut pixels = Vec::new();
                pixels.try_reserve_exact(n).map_err(|_| Fault::Limit)?;
                pixels.resize(n, 0);
                Pixels::Owned(Arc::new(pixels))
            }
            Format::Rgb565 => {
                let mut pixels = Vec::new();
                pixels.try_reserve_exact(n).map_err(|_| Fault::Limit)?;
                pixels.resize(n, 0u16);
                Pixels::Narrow(Arc::new(pixels))
            }
        };
        Ok(Self {
            width,
            height,
            pixels,
            id: NEXT_CANVAS.fetch_add(1, Ordering::Relaxed),
            generation: 0,
            changes: Vec::new(),
            changes_from: 0,
        })
    }
    pub fn format(&self) -> Format {
        match self.pixels {
            Pixels::Narrow(_) => Format::Rgb565,
            _ => Format::Xrgb8888,
        }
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
    /// A 32-bit canvas's pixels. A 16-bit canvas has `pixels16` instead.
    pub fn pixels(&self) -> &[u32] {
        self.pixels.wide()
    }
    /// A 16-bit canvas's pixels; None for a 32-bit one.
    pub fn pixels16(&self) -> Option<&[u16]> {
        self.pixels.narrow()
    }
    pub fn pixels_mut(&mut self) -> &mut [u32] {
        self.touch_all();
        self.pixels.wide_mut()
    }
    /// For a writer that keeps to `rects`, so a renderer can update only those.
    pub fn pixels_mut_in(&mut self, rects: &[Rect]) -> &mut [u32] {
        self.touch(rects);
        self.pixels.wide_mut()
    }
    /// As `pixels_mut_in`, for a 16-bit canvas; None for a 32-bit one (which nothing then counts as changed).
    pub fn pixels16_mut_in(&mut self, rects: &[Rect]) -> Option<&mut [u16]> {
        if self.format() != Format::Rgb565 {
            return None;
        }
        self.touch(rects);
        match self.pixels.rows() {
            Rows::Narrow(pixels) => Some(pixels),
            Rows::Wide(_) => None,
        }
    }
    /// Takes `source`'s pixels, of the same size, as a whole new frame: a copy, or each converted.
    pub fn set_from(&mut self, source: &Canvas) -> Result<(), Fault> {
        if (source.width, source.height) != (self.width, self.height) {
            return Err(Fault::Geometry);
        }
        self.touch_all();
        self.blit(source, 0, 0);
        Ok(())
    }
    fn touch_all(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.changes.clear();
        self.changes_from = self.generation;
    }
    fn touch(&mut self, rects: &[Rect]) {
        let since = self.generation;
        self.generation = self.generation.wrapping_add(1);
        if since == self.changes_from.wrapping_add(self.changes.len() as u64) {
            if self.changes.len() == MAX_CHANGES {
                self.changes.remove(0);
                self.changes_from = self.changes_from.wrapping_add(1);
            }
            self.changes.push(rects.to_vec());
        } else {
            self.changes.clear();
            self.changes_from = self.generation;
        }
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
                Pixels::Narrow(pixels) => Pixels::Narrow(pixels.clone()),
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
        let engine = Engine::best();
        match self.pixels.rows() {
            Rows::Wide(pixels) => {
                for y in r.y..r.y + r.h as i32 {
                    let start = y as usize * width + r.x as usize;
                    pixels::fill32(engine, &mut pixels[start..start + r.w as usize], color & 0xffffff);
                }
            }
            Rows::Narrow(pixels) => {
                for y in r.y..r.y + r.h as i32 {
                    let start = y as usize * width + r.x as usize;
                    pixels::fill16(engine, &mut pixels[start..start + r.w as usize], color, r.x as usize, y as usize);
                }
            }
        }
    }
    pub fn pixel(&mut self, x: i32, y: i32, color: u32) {
        if self.bounds().contains(x, y) {
            let at = y as usize * self.width as usize + x as usize;
            self.pixels.rows().set(at, x as usize, y as usize, color & 0xffffff);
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
                let width = self.width as usize;
                let mut pixels = self.pixels.rows();
                for (dy, row) in raster.rows().enumerate() {
                    for (dx, &alpha) in row.iter().enumerate() {
                        let px = cx.saturating_add(dx as i32);
                        let py = y.saturating_add(dy as i32);
                        if alpha != 0 && clip.contains(px, py) {
                            let idx = py as usize * width + px as usize;
                            pixels.blend(idx, px as usize, py as usize, color, alpha as u32);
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
        let mut pixels = self.pixels.rows();
        for py in area.y..area.y + area.h as i32 {
            let row = (py - y) as usize * width as usize;
            let line = py as usize * canvas_width;
            for px in area.x..area.x + area.w as i32 {
                let alpha = coverage[row + (px - x) as usize] as u32;
                if alpha != 0 {
                    pixels.blend(line + px as usize, px as usize, py as usize, color, alpha);
                }
            }
        }
    }
    /// Resamples straight RGBA pixels into `target`, averaging premultiplied colors so
    /// transparent edges keep their color over any destination. All coordinates are physical.
    pub fn rgba_scaled(
        &mut self,
        source: &[u8],
        width: u32,
        height: u32,
        target: Rect,
        clip: Rect,
    ) {
        let Some(bytes) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
        else {
            return;
        };
        if width == 0 || height == 0 || target.w == 0 || target.h == 0 || source.len() != bytes {
            return;
        }
        let area = target.intersect(clip.intersect(self.bounds()));
        if area.w == 0 || area.h == 0 { return; }
        let canvas_width = self.width as usize;
        let mut pixels = self.pixels.rows();
        for y in area.y..area.y + area.h as i32 {
            let top = (y as i64 - target.y as i64) as u64 * height as u64 / target.h as u64;
            let bottom = (((y as i64 - target.y as i64) as u64 + 1) * height as u64
                / target.h as u64)
                .max(top + 1)
                .min(height as u64);
            for x in area.x..area.x + area.w as i32 {
                let left = (x as i64 - target.x as i64) as u64 * width as u64 / target.w as u64;
                let right = (((x as i64 - target.x as i64) as u64 + 1) * width as u64
                    / target.w as u64)
                    .max(left + 1)
                    .min(width as u64);
                let (mut alpha, mut red, mut green, mut blue) = (0u64, 0u64, 0u64, 0u64);
                for sy in top..bottom {
                    for sx in left..right {
                        let i = ((sy * width as u64 + sx) * 4) as usize;
                        let a = source[i + 3] as u64;
                        alpha += a;
                        red += source[i] as u64 * a;
                        green += source[i + 1] as u64 * a;
                        blue += source[i + 2] as u64 * a;
                    }
                }
                if alpha != 0 {
                    let color = ((red / alpha) << 16 | (green / alpha) << 8 | blue / alpha) as u32;
                    let coverage = (alpha / ((bottom - top) * (right - left))) as u32;
                    let at = y as usize * canvas_width + x as usize;
                    pixels.blend(at, x as usize, y as usize, color, coverage);
                }
            }
        }
    }
    pub fn blit(&mut self, source: &Canvas, x: i32, y: i32) {
        self.blit_clipped(source, x, y, self.bounds());
    }
    /// Copies `source`'s pixels with its top left at (x, y), inside `clip`: as they are between canvases of one
    /// format, dithered as this canvas's places say from 32 bits to 16, and expanded from 16 to 32.
    pub fn blit_clipped(&mut self, source: &Canvas, x: i32, y: i32, clip: Rect) {
        let visible =
            self.bounds()
                .intersect(clip)
                .intersect(Rect::new(x, y, source.width, source.height));
        if visible.w == 0 || visible.h == 0 {
            return;
        }
        let width = self.width as usize;
        let n = visible.w as usize;
        let engine = Engine::best();
        let mut target = self.pixels.rows();
        for dy in visible.y..visible.y + visible.h as i32 {
            let dst = dy as usize * width + visible.x as usize;
            let src = (dy - y) as usize * source.width as usize + (visible.x - x) as usize;
            match (&mut target, &source.pixels) {
                (Rows::Narrow(pixels), Pixels::Narrow(from)) => {
                    pixels[dst..dst + n].copy_from_slice(&from[src..src + n]);
                }
                (Rows::Narrow(pixels), from) => {
                    let (row, from) = (&mut pixels[dst..dst + n], &from.wide()[src..src + n]);
                    // SAFETY: both rows are `n` pixels, in different canvases.
                    unsafe {
                        pixels::convert::<pixels::Memory>(engine, from.as_ptr(), row.as_mut_ptr(), n,
                                                          visible.x as usize, dy as usize);
                    }
                }
                (Rows::Wide(pixels), Pixels::Narrow(from)) => {
                    pixels::expand_row(&from[src..src + n], &mut pixels[dst..dst + n]);
                }
                (Rows::Wide(pixels), from) => {
                    pixels[dst..dst + n].copy_from_slice(&from.wide()[src..src + n]);
                }
            }
        }
    }
}
fn blend(bg: u32, fg: u32, a: u32) -> u32 {
    let mut out = 0;
    for shift in [0, 8, 16] {
        out |= ((((bg >> shift) & 255) * (255 - a) + ((fg >> shift) & 255) * a) / 255) << shift;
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

/// A painter through a reference: what paints for the window server one damaged rectangle at a time (`Screen`)
/// can hand itself out.
impl<P: Painter + ?Sized> Painter for &mut P {
    fn bounds(&self) -> Rect {
        (**self).bounds()
    }
    fn fill(&mut self, rect: Rect, color: u32) {
        (**self).fill(rect, color);
    }
    fn text(&mut self, x: i32, y: i32, text: &str, color: u32, clip: Rect) {
        (**self).text(x, y, text, color, clip);
    }
    fn blit(&mut self, source: &Canvas, x: i32, y: i32) {
        (**self).blit(source, x, y);
    }
    fn mask(&mut self, x: i32, y: i32, width: u32, height: u32, coverage: &[u8], color: u32, clip: Rect) {
        (**self).mask(x, y, width, height, coverage, color, clip);
    }
    fn pixel(&mut self, x: i32, y: i32, color: u32) {
        (**self).pixel(x, y, color);
    }
    fn desktop(&mut self, color: u32) {
        (**self).desktop(color);
    }
}

/// What the window server paints its damage on, a rectangle at a time: a canvas (through `Clipped`), or a renderer
/// that records what it's given (accel::Frame).
pub trait Screen {
    type Painter<'a>: Painter
    where
        Self: 'a;
    fn bounds(&self) -> Rect;
    /// A painter for what's inside `clip` and nothing else.
    fn clipped(&mut self, clip: Rect) -> Self::Painter<'_>;
}
impl Screen for Canvas {
    type Painter<'a> = Clipped<'a>;
    fn bounds(&self) -> Rect {
        Canvas::bounds(self)
    }
    fn clipped(&mut self, clip: Rect) -> Clipped<'_> {
        Clipped { canvas: self, clip }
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

#[cfg(test)]
mod damage_history_tests {
    use super::*;

    fn remembered(canvas: &Canvas, generation: u64) -> Option<Vec<Rect>> {
        canvas.changes_since(generation).map(|changes| changes.copied().collect())
    }

    #[test]
    fn recent_consumers_keep_every_change_after_the_history_fills() {
        let mut canvas = Canvas::new(64, 8).unwrap();
        let mut written = Vec::new();
        for i in 0..80 {
            let rect = Rect::new(i % 64, i / 64, 1, 1);
            canvas.pixels_mut_in(&[rect]);
            written.push(rect);
            let retained = written.len().min(MAX_CHANGES);
            assert_eq!(canvas.changes.len(), retained);
            for age in 0..=retained {
                let seen = canvas.generation().wrapping_sub(age as u64);
                assert_eq!(remembered(&canvas, seen).unwrap(), written[written.len()-age..]);
            }
            assert!(remembered(&canvas, canvas.generation().wrapping_sub(retained as u64 + 1)).is_none());
            assert!(remembered(&canvas, canvas.generation().wrapping_add(1)).is_none());
        }
    }

    #[test]
    fn full_mutation_invalidates_old_consumers_without_changing_snapshots() {
        let mut canvas = Canvas::new(8, 8).unwrap();
        for i in 0..20 {
            canvas.pixels_mut_in(&[Rect::new(i % 8, 0, 1, 1)])[i as usize % 8] = i as u32;
        }
        let snapshot = canvas.share();
        let snapshot_pixels = snapshot.pixels().to_vec();
        let previous = canvas.generation();
        let previous_damage = remembered(&snapshot, previous.wrapping_sub(16));
        canvas.pixels_mut().fill(0x123456);
        assert!(remembered(&canvas, previous).is_none());
        assert!(remembered(&canvas, previous.wrapping_sub(1)).is_none());
        assert_eq!(remembered(&canvas, canvas.generation()), Some(Vec::new()));
        let after_full = canvas.generation();
        let rect = Rect::new(0, 0, 1, 1);
        canvas.pixels_mut_in(&[rect])[0] = 7;
        assert_eq!(remembered(&canvas, after_full), Some(alloc::vec![rect]));
        assert_eq!(snapshot.pixels(), snapshot_pixels);
        assert_eq!(remembered(&snapshot, previous.wrapping_sub(16)), previous_damage);
        assert_eq!(snapshot.generation(), previous);
    }

    #[test]
    fn bounded_history_remains_contiguous_across_generation_wrap() {
        let mut canvas = Canvas::new(64, 8).unwrap();
        canvas.generation = u64::MAX - 5;
        canvas.changes_from = canvas.generation;
        let start = canvas.generation();
        let mut written = Vec::new();
        for i in 0..48 {
            let rects = alloc::vec![Rect::new(i, 0, 1, 1), Rect::new(i, 1, 1, 1)];
            canvas.pixels_mut_in(&rects);
            written.extend(rects);
            let count = (i as usize + 1).min(MAX_CHANGES);
            assert_eq!(canvas.generation(), start.wrapping_add(i as u64 + 1));
            assert_eq!(canvas.changes.len(), count);
            for age in 0..=count {
                assert_eq!(remembered(&canvas, canvas.generation().wrapping_sub(age as u64)).unwrap(), written[written.len()-2*age..]);
            }
            assert!(remembered(&canvas, canvas.generation().wrapping_sub(count as u64+1)).is_none());
        }
        let previous = canvas.generation();
        canvas.pixels_mut();
        assert!(remembered(&canvas, previous).is_none());
    }

    // An independent renderer model copies only advertised rectangles, or all pixels
    // for a stale consumer. Its output must match an independently painted oracle.
    #[test]
    fn skipped_consumers_reconstruct_exact_pixels_across_full_and_partial_writes() {
        const W: usize = 64;
        const H: usize = 48;
        for cadence in [1, 2, 8, 16, 17, 31] {
            let mut canvas = Canvas::new(W as u32, H as u32).unwrap();
            let mut expected = alloc::vec![0u32; W*H];
            let mut rendered = expected.clone();
            let mut seen = canvas.generation();
            let mut snapshots = Vec::new();
            for step in 1..=192usize {
                if step % 53 == 0 {
                    let color = 0x800000 + step as u32;
                    canvas.pixels_mut().fill(color);
                    expected.fill(color);
                } else {
                    let rects = [Rect::new((step*7 % (W-4)) as i32, (step*11 % (H-3)) as i32, 4, 3), Rect::new((step*13 % W) as i32, (step*17 % H) as i32, 1, 1)];
                    let pixels = canvas.pixels_mut_in(&rects);
                    for (which, rect) in rects.iter().enumerate() {
                        let color = (step as u32 * 193 + which as u32 * 31) & 0xffffff;
                        for y in rect.y as usize..rect.y as usize + rect.h as usize {
                            for x in rect.x as usize..rect.x as usize + rect.w as usize {
                                pixels[y*W+x] = color;
                                expected[y*W+x] = color;
                            }
                        }
                    }
                }
                if step % 23 == 0 { snapshots.push((canvas.share(), expected.clone())); }
                if step % cadence == 0 || step == 192 {
                    match canvas.changes_since(seen) {
                        None => rendered.copy_from_slice(canvas.pixels()),
                        Some(rects) => for r in rects {
                            for y in r.y as usize..r.y as usize+r.h as usize {
                                for x in r.x as usize..r.x as usize+r.w as usize { rendered[y*W+x] = canvas.pixels()[y*W+x]; }
                            }
                        },
                    }
                    assert_eq!(rendered, expected, "cadence={cadence} step={step}");
                    seen = canvas.generation();
                }
                for (snapshot, oracle) in &snapshots { assert_eq!(snapshot.pixels(), oracle); }
                assert!(canvas.changes.len() <= MAX_CHANGES);
            }
        }
    }
}
