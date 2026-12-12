//! Drawing the window server's damage through a display driver's 2D engine (oscar-scanout's ENGINE; radeond on the
//! VAIO's RV100), with the CPU for what the engine can't do.
//!
//! The engine fills rectangles and copies them within the display's memory, where the CPU's writes to it are slow (on
//! the VAIO, uncached across 33 MHz PCI). So a window's pixels are kept in a heap of the engine's memory (`Accel`),
//! keyed on its canvas and updated from the canvas's changes (`Canvas::changes_since`), as a GPU compositor keeps a
//! texture; painting the window is then a copy, and moving or uncovering it costs the CPU nothing. Fills are the
//! engine's, and so is the desktop's pattern, copied from a tile kept in the heap. Text and coverage masks blend, which
//! the engine can't, so the CPU draws them into the server's screen canvas and writes those rectangles to the display.
//!
//! The screen canvas in memory then holds the truth only where the CPU drew this frame. A blend reads what is under
//! it, so before one, `Frame` brings the canvas up to date there: a fill or the pattern it draws again itself, and
//! what the engine copied it reads back from the display (after running the engine). Ops run in order: the engine's
//! first, in one batch at the end of the frame, then the CPU's rectangles, less any part a later engine op covered.
//! Whatever the server paints in a damaged rectangle starts with something opaque over all of it (the desktop, or the
//! window on top), so nothing older under it is ever read.
//!
//! A 16-bit screen (RGB565, `Server::set_format`) is drawn the same way, the heap's pixels being the screen's. The CPU
//! dithers what it converts to 16 bits by each pixel's place (crate::pixels), so the engine copies only what is
//! already 16-bit and in place: the windows' copies, dithered as their own places say, which move with their pattern;
//! and the desktop's tile, dithered as the screen's places say, copied to lines a multiple of 4 from where it was
//! drawn. It fills only with colours that need no dither (`flat`); the CPU fills with the rest.
use crate::canvas::{CHAR_H, Canvas, Clipped, Painter, Rect, Screen, char_w};
use crate::pixels::{self, Format};
use alloc::{vec, vec::Vec};

/// A display driver's 2D engine as `Frame` uses it: ops on the screen recorded, then run together.
pub trait Engine {
    /// The heap of the engine's memory that surfaces go in, and its rules.
    fn heap(&self) -> Heap;
    /// Writes `rect` of `source` (in its own coordinates) into the surface `to` at the same place, with the CPU. No
    /// recorded op reads `to` (`Accel` runs them first).
    fn upload(&mut self, to: Surface, source: &Canvas, rect: Rect);
    /// Records `rect` of the screen filled with `color` (XRGB8888), which the screen's format shows as it is: on a
    /// 16-bit screen one that needs no dither (`flat`), the same pixel everywhere.
    fn fill(&mut self, rect: Rect, color: u32);
    /// Records `to`, on the screen, copied from the surface `from`, starting at `at` in it.
    fn copy(&mut self, from: Surface, at: (u32, u32), to: Rect);
    /// Runs what was recorded, in order, and waits for it. False if the engine failed: what is on the screen is
    /// then unknown.
    fn run(&mut self) -> bool;
    /// Reads `rect` of the screen into the same place in `into`, with the CPU. Called after `run`.
    fn read(&mut self, rect: Rect, into: &mut Canvas);
    /// Writes these rectangles of `screen` to the screen, with the CPU. Called after `run`.
    fn show(&mut self, screen: &Canvas, rects: &[Rect]);
}

/// The engine's heap: bytes, the size of its pixels (the screen's: 4, or 2 for RGB565), and what a surface's offset
/// and pitch are multiples of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Heap {
    pub bytes: u32,
    pub pixel_bytes: u32,
    pub offset_align: u32,
    pub pitch_align: u32,
}

/// A surface in the heap: where, its pitch in bytes, and its size in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Surface {
    pub offset: u32,
    pub pitch: u32,
    pub width: u32,
    pub height: u32,
}
impl Surface {
    fn bytes(&self) -> u32 {
        self.pitch * self.height
    }
}

/// Lines of the desktop's pattern kept in the heap, a whole number of its 8-line period and of the dither's 4.
const TILE_LINES: u32 = 32;
/// How many rectangles a frame keeps of each kind before it runs what it has and starts again.
const MOST_RECTS: usize = 256;

struct Cached {
    canvas: u64,
    generation: u64,
    surface: Surface,
    used: u64,
}
struct Tile {
    surface: Surface,
    color: u32,
    used: u64,
}

/// What lives in the engine's heap between frames: the windows' pixels, most recently used kept when room runs out,
/// and the desktop's tile.
pub struct Accel {
    heap: Heap,
    cached: Vec<Cached>,
    tile: Option<Tile>,
    frame: u64,
}

/// What a frame did, for the window server's numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Fills and copies the engine ran.
    pub ops: u32,
    /// Times the engine ran.
    pub runs: u32,
    /// Pixels the CPU wrote into the heap: windows' changes, new windows, the tile.
    pub uploaded: u64,
    /// Pixels the CPU wrote to the screen.
    pub shown: u64,
    /// Pixels the CPU read back from the screen to blend over.
    pub read: u64,
}

impl Accel {
    pub fn new(heap: Heap) -> Accel {
        Accel { heap, cached: Vec::new(), tile: None, frame: 0 }
    }
    /// Starts a frame on `screen`, the server's canvas, which is the screen's size.
    pub fn frame<'a, E: Engine>(&'a mut self, engine: &'a mut E, screen: &'a mut Canvas) -> Frame<'a, E> {
        self.frame += 1;
        let clip = screen.bounds();
        Frame { accel: self, engine, screen, clip, uploads: Vec::new(), written: Vec::new(), recorded: false,
                failed: false, counts: Counts::default() }
    }
    /// Bytes of the heap holding windows and the tile.
    pub fn used_bytes(&self) -> u32 {
        self.cached.iter().map(|c| c.surface.bytes()).chain(self.tile.as_ref().map(|t| t.surface.bytes())).sum()
    }
    /// Room for `width` x `height`, the first that fits; failing that, the least recently used window not used in this
    /// frame (whose ops may not have run) gives up its place, until something fits or nothing more can go.
    fn alloc(&mut self, width: u32, height: u32) -> Option<Surface> {
        let pitch = (width.checked_mul(self.heap.pixel_bytes)?).next_multiple_of(self.heap.pitch_align);
        let bytes = pitch.checked_mul(height)?;
        if bytes > self.heap.bytes {
            return None;
        }
        loop {
            let mut used: Vec<(u32, u32)> = self.cached.iter().map(|c| (c.surface.offset, c.surface.bytes()))
                .chain(self.tile.as_ref().map(|t| (t.surface.offset, t.surface.bytes()))).collect();
            used.sort_unstable();
            let mut at = 0u32;
            for &(offset, length) in used.iter().chain(core::iter::once(&(self.heap.bytes, 0))) {
                if offset >= at && offset - at >= bytes {
                    return Some(Surface { offset: at, pitch, width, height });
                }
                at = at.max((offset + length).next_multiple_of(self.heap.offset_align));
            }
            let oldest = (0..self.cached.len()).filter(|&i| self.cached[i].used < self.frame)
                .min_by_key(|&i| self.cached[i].used)?;
            self.cached.swap_remove(oldest);
        }
    }
}

/// Where the screen canvas in memory is behind the screen, and how to bring it up to date there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Behind {
    Fill(u32),
    Desktop(u32),
    /// A copy the engine made: read it back.
    Engine,
}

/// One frame's painting (`Painter`), each op clipped to `clip`, which the server sets per damaged rectangle.
pub struct Frame<'a, E: Engine> {
    accel: &'a mut Accel,
    engine: &'a mut E,
    screen: &'a mut Canvas,
    pub clip: Rect,
    /// What the CPU drew, to write to the screen after the engine's ops.
    uploads: Vec<Rect>,
    /// Where the canvas is behind the screen, from ops the engine has in hand or has run.
    written: Vec<(Rect, Behind)>,
    /// Ops recorded since the engine last ran.
    recorded: bool,
    failed: bool,
    counts: Counts,
}

/// Whether a screen of `format` shows `color` as one pixel at every place, so that the engine can fill with it: always at
/// 32 bits; at 16, a colour some RGB565 pixel expands to (crate::pixels).
pub fn flat(format: Format, color: u32) -> bool {
    let color = color & 0xff_ffff;
    format == Format::Xrgb8888 || pixels::expand(pixels::rgb565(color, 0, 0)) == color
}

fn area(rect: Rect) -> u64 {
    rect.w as u64 * rect.h as u64
}
fn empty(rect: Rect) -> bool {
    rect.w == 0 || rect.h == 0
}
/// `rect` less `cut`: up to four rectangles.
fn less(rect: Rect, cut: Rect) -> impl Iterator<Item = Rect> {
    let inside = rect.intersect(cut);
    let pieces = if empty(inside) {
        [rect, Rect::default(), Rect::default(), Rect::default()]
    } else {
        let (right, bottom) = (rect.x + rect.w as i32, rect.y + rect.h as i32);
        let (in_right, in_bottom) = (inside.x + inside.w as i32, inside.y + inside.h as i32);
        [
            Rect::new(rect.x, rect.y, rect.w, (inside.y - rect.y) as u32),
            Rect::new(rect.x, in_bottom, rect.w, (bottom - in_bottom) as u32),
            Rect::new(rect.x, inside.y, (inside.x - rect.x) as u32, inside.h),
            Rect::new(in_right, inside.y, (right - in_right) as u32, inside.h),
        ]
    };
    pieces.into_iter().filter(|r| !empty(*r))
}
fn bounding(rects: impl Iterator<Item = Rect>) -> Option<Rect> {
    rects.reduce(|a, b| {
        let (x, y) = (a.x.min(b.x), a.y.min(b.y));
        let right = (a.x + a.w as i32).max(b.x + b.w as i32);
        let bottom = (a.y + a.h as i32).max(b.y + b.h as i32);
        Rect::new(x, y, (right - x) as u32, (bottom - y) as u32)
    })
}

impl<E: Engine> Frame<'_, E> {
    /// Runs the engine's ops and writes the CPU's rectangles. False if the engine failed at any point of the frame.
    pub fn finish(mut self) -> Result<Counts, Counts> {
        self.settle();
        if self.failed { Err(self.counts) } else { Ok(self.counts) }
    }
    fn run(&mut self) {
        if self.recorded {
            self.recorded = false;
            self.counts.runs += 1;
            if !self.engine.run() {
                self.failed = true;
            }
        }
    }
    /// Runs what's recorded and writes what the CPU drew: the screen is then all as painted so far.
    fn settle(&mut self) {
        self.run();
        if !self.uploads.is_empty() {
            self.counts.shown += self.uploads.iter().map(|r| area(*r)).sum::<u64>();
            self.engine.show(self.screen, &self.uploads);
            self.uploads.clear();
        }
    }
    /// The CPU drew `rect` in the canvas, which is now ahead of the screen there.
    fn cpu_wrote(&mut self, rect: Rect) {
        if empty(rect) {
            return;
        }
        self.forget(rect);
        if !self.uploads.iter().any(|u| u.intersect(rect) == rect) {
            self.uploads.push(rect);
        }
        if self.uploads.len() > MOST_RECTS {
            self.settle();
        }
    }
    /// The engine will draw `rect`: the CPU's earlier drawing there doesn't go to the screen, and the canvas is behind.
    fn engine_wrote(&mut self, rect: Rect, behind: Behind) {
        self.recorded = true;
        self.counts.ops += 1;
        if self.uploads.iter().any(|u| !empty(u.intersect(rect))) {
            let uploads = core::mem::take(&mut self.uploads);
            self.uploads = uploads.into_iter().flat_map(|u| less(u, rect)).collect();
        }
        self.forget(rect);
        self.written.push((rect, behind));
        if self.uploads.len() > MOST_RECTS {
            self.settle();
        }
        if self.written.len() > MOST_RECTS {
            // With the screen all as painted, reading any of it back is right: one rectangle stands for the lot.
            self.settle();
            let all = bounding(self.written.iter().map(|w| w.0)).unwrap_or_default();
            self.written.clear();
            self.written.push((all, Behind::Engine));
        }
    }
    fn forget(&mut self, rect: Rect) {
        if self.written.iter().any(|w| !empty(w.0.intersect(rect))) {
            let written = core::mem::take(&mut self.written);
            self.written = written.into_iter().flat_map(|(w, behind)| less(w, rect).map(move |r| (r, behind))).collect();
        }
    }
    /// Brings the canvas up to date in `rect`, for a blend there.
    fn catch_up(&mut self, rect: Rect) {
        let behind: Vec<(Rect, Behind)> = self.written.iter().map(|&(w, b)| (w.intersect(rect), b))
            .filter(|(r, _)| !empty(*r)).collect();
        if behind.is_empty() {
            return;
        }
        if behind.iter().any(|(_, b)| *b == Behind::Engine) {
            self.run();
        }
        for (r, b) in behind {
            match b {
                Behind::Fill(color) => self.screen.fill(r, color),
                Behind::Desktop(color) => Clipped { canvas: self.screen, clip: r }.desktop(color),
                Behind::Engine => {
                    self.counts.read += area(r);
                    self.engine.read(r, self.screen);
                }
            }
        }
        self.forget(rect);
    }
    /// The heap's copy of `source`, brought up to date; or none, if it doesn't fit.
    fn window(&mut self, source: &Canvas) -> Option<Surface> {
        let frame = self.accel.frame;
        if let Some(i) = self.accel.cached.iter().position(|c| c.canvas == source.id()) {
            let cached = &self.accel.cached[i];
            let (surface, generation, used) = (cached.surface, cached.generation, cached.used);
            if (surface.width, surface.height) == (source.width(), source.height()) {
                if generation != source.generation() {
                    // A copy recorded from it reads it as it was.
                    if used == frame {
                        self.run();
                    }
                    let bounds = source.bounds();
                    match source.changes_since(generation) {
                        Some(changes) => {
                            for rect in changes.map(|r| r.intersect(bounds)).filter(|r| !empty(*r)) {
                                self.counts.uploaded += area(rect);
                                self.engine.upload(surface, source, rect);
                            }
                        }
                        None => {
                            self.counts.uploaded += area(bounds);
                            self.engine.upload(surface, source, bounds);
                        }
                    }
                }
                let cached = &mut self.accel.cached[i];
                cached.generation = source.generation();
                cached.used = frame;
                return Some(surface);
            }
            // A new size: its old place goes, once nothing recorded reads it.
            if used == frame {
                self.run();
            }
            self.accel.cached.swap_remove(i);
        }
        let surface = self.accel.alloc(source.width(), source.height())?;
        self.counts.uploaded += area(source.bounds());
        self.engine.upload(surface, source, source.bounds());
        self.accel.cached.push(Cached { canvas: source.id(), generation: source.generation(), surface, used: frame });
        Some(surface)
    }
    /// The desktop's tile in `color`.
    fn tile(&mut self, color: u32) -> Option<Surface> {
        let frame = self.accel.frame;
        let width = self.screen.width();
        if let Some(tile) = self.accel.tile.as_mut()
            && tile.color == color
            && tile.surface.width == width
        {
            tile.used = frame;
            return Some(tile.surface);
        }
        let surface = match &self.accel.tile {
            Some(tile) if tile.surface.width == width => {
                let (surface, used) = (tile.surface, tile.used);
                if used == frame {
                    self.run();
                }
                surface
            }
            _ => {
                if self.accel.tile.as_ref().is_some_and(|t| t.used == frame) {
                    self.run();
                }
                self.accel.tile = None;
                self.accel.alloc(width, TILE_LINES)?
            }
        };
        let mut pattern = Canvas::new_in(self.screen.format(), width, TILE_LINES).ok()?;
        let bounds = pattern.bounds();
        Clipped { canvas: &mut pattern, clip: bounds }.desktop(color);
        self.counts.uploaded += area(bounds);
        self.engine.upload(surface, &pattern, bounds);
        self.accel.tile = Some(Tile { surface, color, used: frame });
        Some(surface)
    }
}

impl<'a, E: Engine> Screen for Frame<'a, E> {
    type Painter<'p> = &'p mut Frame<'a, E> where Self: 'p;
    fn bounds(&self) -> Rect {
        self.screen.bounds()
    }
    fn clipped(&mut self, clip: Rect) -> &mut Frame<'a, E> {
        self.clip = clip;
        self
    }
}

impl<E: Engine> Painter for Frame<'_, E> {
    fn bounds(&self) -> Rect {
        self.screen.bounds()
    }
    fn fill(&mut self, rect: Rect, color: u32) {
        let rect = rect.intersect(self.clip).intersect(self.screen.bounds());
        if empty(rect) {
            return;
        }
        if flat(self.screen.format(), color) {
            self.engine.fill(rect, color & 0xff_ffff);
            self.engine_wrote(rect, Behind::Fill(color & 0xff_ffff));
        } else {
            // Dithered: the CPU's.
            self.screen.fill(rect, color);
            self.cpu_wrote(rect);
        }
    }
    fn desktop(&mut self, color: u32) {
        let rect = self.clip.intersect(self.screen.bounds());
        if empty(rect) {
            return;
        }
        let Some(tile) = self.tile(color) else {
            Clipped { canvas: self.screen, clip: rect }.desktop(color);
            self.cpu_wrote(rect);
            return;
        };
        let bottom = rect.y + rect.h as i32;
        let mut y = rect.y;
        while y < bottom {
            let line = y as u32 % TILE_LINES;
            let lines = (TILE_LINES - line).min((bottom - y) as u32);
            self.engine.copy(tile, (rect.x as u32, line), Rect::new(rect.x, y, rect.w, lines));
            self.counts.ops += 1;
            y += lines as i32;
        }
        self.counts.ops -= 1;
        self.engine_wrote(rect, Behind::Desktop(color));
    }
    fn blit(&mut self, source: &Canvas, x: i32, y: i32) {
        let rect = Rect::new(x, y, source.width(), source.height()).intersect(self.clip).intersect(self.screen.bounds());
        if empty(rect) {
            return;
        }
        // A window of other pixels than the screen's is converted (and at 16 bits dithered) where it lands: the CPU's.
        let cached = if source.format() == self.screen.format() { self.window(source) } else { None };
        match cached {
            Some(surface) => {
                self.engine.copy(surface, ((rect.x - x) as u32, (rect.y - y) as u32), rect);
                self.engine_wrote(rect, Behind::Engine);
            }
            None => {
                self.screen.blit_clipped(source, x, y, self.clip);
                self.cpu_wrote(rect);
            }
        }
    }
    fn text(&mut self, x: i32, y: i32, text: &str, color: u32, clip: Rect) {
        let clip = clip.intersect(self.clip).intersect(self.screen.bounds());
        let width = (text.chars().count() as u32).saturating_mul(char_w() as u32);
        let rect = Rect::new(x, y, width, CHAR_H as u32).intersect(clip);
        if empty(rect) {
            return;
        }
        self.catch_up(rect);
        self.screen.text(x, y, text, color, clip);
        self.cpu_wrote(rect);
    }
    fn mask(&mut self, x: i32, y: i32, width: u32, height: u32, coverage: &[u8], color: u32, clip: Rect) {
        let clip = clip.intersect(self.clip).intersect(self.screen.bounds());
        let rect = Rect::new(x, y, width, height).intersect(clip);
        if empty(rect) {
            return;
        }
        self.catch_up(rect);
        self.screen.mask(x, y, width, height, coverage, color, clip);
        self.cpu_wrote(rect);
    }
    fn pixel(&mut self, x: i32, y: i32, color: u32) {
        if self.clip.contains(x, y) && self.screen.bounds().contains(x, y) {
            self.screen.pixel(x, y, color);
            self.cpu_wrote(Rect::new(x, y, 1, 1));
        }
    }
}

/// An engine in memory, for tests: the screen and the heap as plain pixels of the screen's format, ops done in order
/// when it runs, as a driver does them, and its rules checked as a driver checks them.
pub struct Software {
    pub screen: Canvas,
    /// The heap, a pixel to an entry, 32 or 16 bits in each.
    pub heap: Vec<u32>,
    recorded: Vec<Op>,
    pub runs: u32,
}
enum Op {
    Fill(Rect, u32),
    Copy(Surface, (u32, u32), Rect),
}
impl Software {
    pub fn new(width: u32, height: u32, bytes: u32) -> Software {
        Software::new_in(Format::Xrgb8888, width, height, bytes)
    }
    pub fn new_in(format: Format, width: u32, height: u32, bytes: u32) -> Software {
        let mut screen = Canvas::new_in(format, width, height).unwrap();
        screen.fill(screen.bounds(), 0x0b0b0b);
        Software { screen, heap: vec![0xdead; bytes as usize / format.bytes()], recorded: Vec::new(), runs: 0 }
    }
    fn pixel_bytes(&self) -> u32 {
        self.screen.format().bytes() as u32
    }
}
impl Engine for Software {
    fn heap(&self) -> Heap {
        let pixel_bytes = self.pixel_bytes();
        Heap { bytes: self.heap.len() as u32 * pixel_bytes, pixel_bytes, offset_align: 1024, pitch_align: 64 }
    }
    fn upload(&mut self, to: Surface, source: &Canvas, rect: Rect) {
        let overlaps = |a: Surface| a.offset < to.offset + to.bytes() && to.offset < a.offset + a.bytes();
        assert!(self.recorded.iter().all(|op| !matches!(op, Op::Copy(from, ..) if overlaps(*from))),
                "an upload to memory a recorded op reads");
        let bytes = self.pixel_bytes();
        assert!(to.offset.is_multiple_of(1024) && to.pitch.is_multiple_of(64)
                && to.offset + to.bytes() <= self.heap.len() as u32 * bytes);
        assert_eq!(source.format(), self.screen.format(), "an upload of the screen's pixels");
        for y in rect.y..rect.y + rect.h as i32 {
            for x in rect.x..rect.x + rect.w as i32 {
                let at = ((to.offset + y as u32 * to.pitch) / bytes) as usize + x as usize;
                let from = y as usize * source.width() as usize + x as usize;
                self.heap[at] = match source.pixels16() {
                    Some(pixels) => pixels[from] as u32,
                    None => source.pixels()[from],
                };
            }
        }
    }
    fn fill(&mut self, rect: Rect, color: u32) {
        assert!(self.screen.bounds().intersect(rect) == rect, "a fill within the screen");
        assert!(flat(self.screen.format(), color), "a fill in a colour the screen shows as it is");
        self.recorded.push(Op::Fill(rect, color));
    }
    fn copy(&mut self, from: Surface, at: (u32, u32), to: Rect) {
        assert!(at.0 + to.w <= from.width && at.1 + to.h <= from.height, "a copy within its surface");
        assert!(self.screen.bounds().intersect(to) == to, "a copy within the screen");
        self.recorded.push(Op::Copy(from, at, to));
    }
    fn run(&mut self) -> bool {
        self.runs += 1;
        for op in core::mem::take(&mut self.recorded) {
            match op {
                Op::Fill(rect, color) => self.screen.fill(rect, color),
                Op::Copy(from, at, to) => {
                    let (bytes, width) = (self.pixel_bytes(), self.screen.width() as usize);
                    for y in 0..to.h {
                        for x in 0..to.w {
                            let source = ((from.offset + (at.1 + y) * from.pitch) / bytes + at.0 + x) as usize;
                            let pixel = self.heap[source];
                            let at = (to.y as usize + y as usize) * width + to.x as usize + x as usize;
                            match self.screen.pixels16_mut_in(&[to]) {
                                Some(pixels) => pixels[at] = pixel as u16,
                                None => self.screen.pixels_mut_in(&[to])[at] = pixel,
                            }
                        }
                    }
                }
            }
        }
        true
    }
    fn read(&mut self, rect: Rect, into: &mut Canvas) {
        assert!(self.recorded.is_empty(), "a read after the run");
        into.blit_clipped(&self.screen, 0, 0, rect);
    }
    fn show(&mut self, screen: &Canvas, rects: &[Rect]) {
        assert!(self.recorded.is_empty(), "the CPU's rectangles after the run");
        for rect in rects {
            self.screen.blit_clipped(screen, 0, 0, *rect);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Paints the same ops through `Frame` and on a canvas, clipped alike, and compares the screens.
    fn same(engine: &mut Software, accel: &mut Accel, screen: &mut Canvas, reference: &mut Canvas, clips: &[Rect],
            paint: &mut dyn FnMut(&mut dyn Painter)) {
        let mut frame = accel.frame(engine, screen);
        for clip in clips {
            frame.clip = *clip;
            paint(&mut frame);
        }
        frame.finish().unwrap();
        for clip in clips {
            paint(&mut Clipped { canvas: reference, clip: *clip });
        }
        let differ = match (engine.screen.pixels16(), reference.pixels16()) {
            (Some(a), Some(b)) => a.iter().zip(b).filter(|(a, b)| a != b).count(),
            _ => engine.screen.pixels().iter().zip(reference.pixels()).filter(|(a, b)| a != b).count(),
        };
        assert_eq!(differ, 0, "pixels differing from the CPU's");
    }

    #[test]
    fn at_16_bits_the_engine_fills_flat_colours_copies_16_bit_windows_and_leaves_the_rest_to_the_cpu() {
        let (width, height) = (320, 200);
        let mut engine = Software::new_in(Format::Rgb565, width, height, 160 << 10);
        let mut accel = Accel::new(engine.heap());
        let mut screen = Canvas::new_in(Format::Rgb565, width, height).unwrap();
        let mut reference = Canvas::new_in(Format::Rgb565, width, height).unwrap();
        reference.fill(reference.bounds(), 0x0b0b0b);
        // A window's 16-bit copy, dithered as its own places say, and a 32-bit canvas, which the CPU converts where it
        // lands.
        let mut window = Canvas::new_in(Format::Rgb565, 90, 60).unwrap();
        let mut wide = Canvas::new(40, 30).unwrap();
        for (i, pixel) in wide.pixels_mut().iter_mut().enumerate() {
            *pixel = (i as u32).wrapping_mul(0x9e3779b9) & 0xff_ffff;
        }
        window.blit(&wide, 0, 0);
        window.blit(&wide, 45, 25);
        let flat_grey = pixels::expand(pixels::rgb565(0x202020, 0, 0));
        assert!(flat(Format::Rgb565, flat_grey) && !flat(Format::Rgb565, 0x202020));
        let scene = |at: (i32, i32)| {
            let (window, wide) = (window.share(), wide.share());
            move |p: &mut dyn Painter| {
                p.desktop(0x405060);
                p.fill(Rect::new(at.0 - 2, at.1 - 20, 94, 82), flat_grey);
                p.fill(Rect::new(at.0 + 100, at.1, 30, 20), 0x202020);
                p.blit(&window, at.0, at.1);
                p.blit(&wide, at.0 + 100, at.1 + 30);
                p.text(at.0 + 4, at.1 - 18, "Title", 0xffffff, Rect::new(at.0, at.1 - 20, 60, 18));
            }
        };
        let everything = [Rect::new(0, 0, width, height)];
        same(&mut engine, &mut accel, &mut screen, &mut reference, &everything, &mut scene((40, 50)));
        // Moved by an odd number of pixels: the window's copy moves with its pattern; the 32-bit one is dithered anew.
        let moved = [Rect::new(30, 25, 240, 110), Rect::new(70, 60, 240, 110)];
        same(&mut engine, &mut accel, &mut screen, &mut reference, &moved, &mut scene((77, 83)));
        assert_eq!(accel.cached.len(), 1, "only the 16-bit window goes into the heap");
    }

    #[test]
    fn a_frame_paints_what_the_cpu_would_and_reuses_the_heap() {
        let (width, height) = (320, 200);
        let mut engine = Software::new(width, height, 160 << 10);
        let mut accel = Accel::new(engine.heap());
        let mut screen = Canvas::new(width, height).unwrap();
        let mut reference = Canvas::new(width, height).unwrap();
        reference.fill(reference.bounds(), 0x0b0b0b);
        let mut window = Canvas::new(90, 60).unwrap();
        for (i, pixel) in window.pixels_mut().iter_mut().enumerate() {
            *pixel = (i as u32).wrapping_mul(0x9e3779b9) & 0xff_ffff;
        }
        let coverage: Vec<u8> = (0..40 * 12).map(|i| (i * 7 % 256) as u8).collect();
        let coverage = coverage.as_slice();
        let scene = |window: &Canvas, at: (i32, i32)| {
            let window = window.share();
            move |p: &mut dyn Painter| {
                p.desktop(0x405060);
                p.fill(Rect::new(at.0 - 2, at.1 - 20, 94, 82), 0x202020);
                p.text(at.0 + 4, at.1 - 18, "Title", 0xffffff, Rect::new(at.0, at.1 - 20, 60, 18));
                p.blit(&window, at.0, at.1);
                // Over the window's pixels, a blend that needs them read back.
                p.mask(at.0 + 10, at.1 + 10, 40, 12, coverage, 0xff0000, Rect::new(0, 0, 320, 200));
                p.pixel(at.0, at.1, 0x00ff00);
                // Over the desktop's pattern, which it draws again under the text.
                p.text(at.0 + 95, at.1 + 40, "Label", 0xffffff, Rect::new(0, 0, 320, 200));
            }
        };
        let everything = [Rect::new(0, 0, width, height)];
        same(&mut engine, &mut accel, &mut screen, &mut reference, &everything, &mut scene(&window, (40, 50)));
        let uploads = engine.runs;
        // Moved: the window's pixels come from the heap; only its changes go up again.
        let moved = [Rect::new(30, 25, 120, 100), Rect::new(100, 60, 140, 100)];
        same(&mut engine, &mut accel, &mut screen, &mut reference, &moved, &mut scene(&window, (130, 90)));
        window.pixels_mut_in(&[Rect::new(5, 5, 10, 10)])[5 * 90 + 5] = 0x123456;
        let mut frame = accel.frame(&mut engine, &mut screen);
        frame.blit(&window, 130, 90);
        let counts = frame.finish().unwrap();
        assert_eq!(counts.uploaded, 100, "only the window's change goes into the heap");
        reference.blit(&window, 130, 90);
        assert!(engine.screen.pixels() == reference.pixels());
        assert!(engine.runs > uploads);
    }

    #[test]
    fn a_full_heap_gives_up_the_least_recently_used_window() {
        let mut engine = Software::new(64, 64, 16 << 10);
        let mut accel = Accel::new(engine.heap());
        let mut screen = Canvas::new(64, 64).unwrap();
        let windows: Vec<Canvas> = (0..3).map(|i| {
            let mut c = Canvas::new(32, 40).unwrap();
            c.fill(c.bounds(), 0x111111 * (i + 1));
            c
        }).collect();
        // Each is 5 KiB of heap: three don't fit in 16 KiB beside nothing else, two do.
        for (i, window) in windows.iter().enumerate() {
            let mut frame = accel.frame(&mut engine, &mut screen);
            frame.blit(window, 0, 0);
            frame.finish().unwrap();
            assert_eq!(engine.screen.pixels()[0], 0x111111 * (i as u32 + 1));
        }
        assert_eq!(accel.cached.len(), 3);
        // A window too large for what's left, used now with another: the oldest unused gives way.
        let big = Canvas::new(64, 40).unwrap();
        let mut frame = accel.frame(&mut engine, &mut screen);
        frame.blit(&windows[2], 0, 0);
        frame.blit(&big, 0, 0);
        frame.finish().unwrap();
        assert!(accel.cached.iter().any(|c| c.canvas == windows[2].id()));
        assert!(!accel.cached.iter().any(|c| c.canvas == windows[0].id()));
        assert!(accel.used_bytes() <= 16 << 10);
    }

    #[test]
    fn many_small_ops_still_come_out_right() {
        let (width, height) = (200, 120);
        let mut engine = Software::new(width, height, 128 << 10);
        let mut accel = Accel::new(engine.heap());
        let mut screen = Canvas::new(width, height).unwrap();
        let mut reference = Canvas::new(width, height).unwrap();
        reference.fill(reference.bounds(), 0x0b0b0b);
        let mut window = Canvas::new(50, 40).unwrap();
        window.fill(window.bounds(), 0x336699);
        let clips = [Rect::new(0, 0, width, height)];
        // More fills, pixels and text than a frame keeps rectangles for, overlapping, between copies.
        same(&mut engine, &mut accel, &mut screen, &mut reference, &clips, &mut |p: &mut dyn Painter| {
            p.desktop(0x405060);
            for i in 0..700 {
                let (x, y) = (i * 37 % 190, i * 53 % 110);
                match i % 5 {
                    0 => p.fill(Rect::new(x, y, 9, 7), 0x010101 * (i as u32 % 200)),
                    1 => p.pixel(x, y, 0xffffff),
                    2 => p.blit(&window, x - 20, y - 10),
                    3 => p.text(x, y, "ab", 0xff00ff, Rect::new(0, 0, 200, 120)),
                    _ => p.desktop(0x405060),
                }
            }
        });
    }
}
