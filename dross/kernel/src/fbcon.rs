//! The log on the firmware's framebuffer (the Mac Pro has no serial port). At the bottom the newest half of the
//! text moves to the top, redrawn from a copy here. The framebuffer is never read, and writes are slow too (80 ns a
//! pixel on the Mac Pro, with interrupts off), so only cells whose character changes are written.

use bootinfo::{Framebuffer, PixelFormat};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicUsize, Ordering};

/// Mappings of the framebuffer by programs (a display server). While there are any, the log stays off the
/// screen, except for a panic or a reset.
static CLAIMS: AtomicUsize = AtomicUsize::new(0);
// Serialize the last release/clear with a new display owner. Logging only reads
// CLAIMS, so it never takes this lock while holding the serial console lock.
static OWNERSHIP: spin::Mutex<()> = spin::Mutex::new(());

// 120 physical rows below the 3:1-scaled application canvas stay in kernel custody.
// The writable prefix rounds *up* to a whole page; the banner starts well after it.
#[cfg(feature="enchilada-wake-peer")] pub(crate) const APP_BYTES:u64=(1080u64*2160*4).next_multiple_of(4096);
#[cfg(feature="enchilada-wake-peer")] pub(crate) const PANEL_BASE:u64=0x9d400000;
#[cfg(feature="enchilada-wake-peer")] const _:()=assert!(APP_BYTES<=2200*1080*4);
#[cfg(feature="enchilada-wake-peer")] pub(crate) fn panel(f:&Framebuffer)->bool{f.base==PANEL_BASE && f.width==1080 && f.stride==1080 && f.height==2280 && f.size==1080*2280*4 && f.format==PixelFormat::Bgr}
#[cfg(feature="enchilada-wake-peer")] const TOP:usize=2200;
#[cfg(all(feature="enchilada-indicator-check",not(feature="enchilada-wake-peer")))] const TOP:usize=64;
pub struct Claim(());

impl Claim {
    pub fn new() -> Claim {
        let _ownership = OWNERSHIP.lock();
        if CLAIMS.fetch_add(1, Ordering::AcqRel) == 0 {
            crate::println!("display: taken by a program; the log continues off screen");
        }
        Claim(())
    }
}

impl Clone for Claim {
    fn clone(&self) -> Claim {
        let _ownership = OWNERSHIP.lock();
        CLAIMS.fetch_add(1, Ordering::AcqRel);
        Claim(())
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let _ownership = OWNERSHIP.lock();
        if CLAIMS.load(Ordering::Acquire) == 1 {
            crate::log::resume_framebuffer();
        }
        CLAIMS.fetch_sub(1, Ordering::AcqRel);
    }
}

pub fn claimed() -> bool {
    CLAIMS.load(Ordering::Acquire) != 0
}
use noto_sans_mono_bitmap::{get_raster, get_raster_width, FontWeight, RasterHeight};

// Larger displays use only this much of the screen for the log.
const MAX_COLS: usize = 512;
const MAX_ROWS: usize = 256;

/// The text on screen, one byte per cell (the font is Basic Latin), zero past the end of a line.
struct Text(UnsafeCell<[[u8; MAX_COLS]; MAX_ROWS]>);
// SAFETY: only the one Console touches it, under the log's lock.
unsafe impl Sync for Text {}
static TEXT: Text = Text(UnsafeCell::new([[0; MAX_COLS]; MAX_ROWS]));

pub struct Console {
    base: *mut u32,
    #[cfg(feature="enchilada-wake-peer")] board_panel:bool,
    width: usize,
    height: usize,
    stride: usize,
    format: PixelFormat,
    size: RasterHeight,
    char_w: usize,
    char_h: usize,
    col: usize,
    row: usize,
}

// SAFETY: the framebuffer is only touched under the log's lock.
unsafe impl Send for Console {}

impl Console {
    pub fn clear(&mut self) {
        self.col = 0;
        self.row = 0;
        // SAFETY: see Text.
        let text = unsafe { &mut *TEXT.0.get() };
        text.fill([0; MAX_COLS]);
        for y in 0..self.height {
            for x in 0..self.width {
                self.pixel(x, y, 0);
            }
        }
    }
    pub fn new(fb: &Framebuffer) -> Option<Self> {
        Self::at(fb, crate::mem::virt(fb.base))
    }
    /// With the framebuffer already mapped at `address`.
    pub fn at(fb: &Framebuffer, address: u64) -> Option<Self> {
        if fb.base == 0 || fb.width == 0 {
            return None;
        }
        // A phone's pixels are small too, however few of them there are across it.
        let size = if fb.width >= 2560 || fb.height >= 2000 { RasterHeight::Size32 } else { RasterHeight::Size16 };
        let c = Console {
            base: address as *mut u32,
            #[cfg(feature="enchilada-wake-peer")] board_panel:panel(fb),
            width: fb.width as usize,
            height: fb.height as usize,
            stride: fb.stride as usize,
            format: fb.format,
            size,
            char_w: get_raster_width(FontWeight::Regular, size),
            char_h: size.val(),
            col: 0,
            row: 0,
        };
        // The cells past the kept rows and columns are never written otherwise.
        for y in 0..c.height {
            for x in 0..c.width {
                c.pixel(x, y, 0);
            }
        }
        Some(c)
    }

    fn rows(&self) -> usize {
        (self.height / self.char_h).clamp(1, MAX_ROWS)
    }

    fn cols(&self) -> usize {
        (self.width / self.char_w).clamp(1, MAX_COLS)
    }

    #[cfg(feature="enchilada-indicator-check")]
    pub fn mic_banner(&self, show:bool, verify:bool)->bool{
        if self.width!=1080 || self.height!=2280 || self.stride!=1080 || self.format!=PixelFormat::Bgr || (!cfg!(feature="enchilada-wake-peer") && claimed()){return false}
        #[cfg(feature="enchilada-bottom-meter")]const TEXT:&[u8]=b"MICROPHONE ACTIVE";
        #[cfg(not(feature="enchilada-bottom-meter"))]const TEXT:&[u8]=b"MICROPHONE GUARD TEST";
        #[cfg(feature="enchilada-wake-peer")]if !self.board_panel{return false}
        #[cfg(feature="enchilada-wake-browser")]let text=if crate::log::speak_now(){b"MIC ON - SAY: HEY OSCAR, OPEN BROWSER".as_slice()}else{TEXT};
        #[cfg(not(feature="enchilada-wake-browser"))]let text=TEXT;
        let start=(1080-text.len()*self.char_w)/2;
        for y in TOP..TOP+64 {for x in 0..1080 {
            let glyph=if x>=start && y>=TOP+16 && y<TOP+16+self.char_h {
                text.get((x-start)/self.char_w).and_then(|&b|get_raster(b as char,FontWeight::Regular,self.size)).map_or(0,|r|r.rows().nth(y-TOP-16).and_then(|row|row.get((x-start)%self.char_w)).copied().unwrap_or(0))
            }else{0};
            let color=if !show{0}else if glyph>64{0xffffff}else{0xa03000};
            let addr=unsafe{self.base.add(y*self.stride+x)};
            if !verify{unsafe{addr.write_volatile(color)}}else if unsafe{addr.read_volatile()}!=color{return false}
        }}core::sync::atomic::fence(Ordering::SeqCst);true
    }
    fn pixel(&self, x: usize, y: usize, level: u8) {
        #[cfg(feature="enchilada-indicator-check")]
        if (TOP..TOP+64).contains(&y)&&crate::log::banner_on(){return}
        let l = level as u32;
        // A light grey on black.
        let (r, g, b) = (l * 0xd0 / 255, l * 0xd0 / 255, l * 0xd0 / 255);
        let v = self.format.pixel(r as u8, g as u8, b as u8);
        // SAFETY: x < width, y < height, inside the framebuffer.
        unsafe { self.base.add(y * self.stride + x).write_volatile(v) };
    }

    /// Blacks out what `row` shows.
    fn erase_row(&self, row: usize) {
        // SAFETY: see Text.
        let text = unsafe { &mut *TEXT.0.get() };
        for col in 0..self.cols() {
            if text[row][col] != 0 {
                self.fill_cell(col, row);
                text[row][col] = 0;
            }
        }
    }

    fn fill_cell(&self, col: usize, row: usize) {
        for y in row * self.char_h..(row + 1) * self.char_h {
            for x in col * self.char_w..(col + 1) * self.char_w {
                self.pixel(x, y, 0);
            }
        }
    }

    fn newline(&mut self) {
        self.col = 0;
        if self.row + 1 == self.rows() {
            self.scroll();
        } else {
            self.row += 1;
            self.erase_row(self.row);
        }
    }

    /// Moves the newest half of the text to the top and clears the rest.
    fn scroll(&mut self) {
        let rows = self.rows();
        let keep = rows / 2;
        // SAFETY: see Text.
        let text = unsafe { &mut *TEXT.0.get() };
        for row in 0..rows {
            let new = if row < keep { text[row + rows - keep] } else { [0; MAX_COLS] };
            for col in 0..self.cols() {
                if new[col] != text[row][col] {
                    if new[col] == 0 { self.fill_cell(col, row) } else { self.draw(col, row, new[col]) }
                }
            }
            text[row] = new;
        }
        self.row = keep;
    }

    fn draw(&self, col: usize, row: usize, byte: u8) {
        if let Some(r) = get_raster(byte as char, FontWeight::Regular, self.size) {
            let (x0, y0) = (col * self.char_w, row * self.char_h);
            for (dy, line) in r.rows().enumerate() {
                for (dx, &level) in line.iter().enumerate() {
                    self.pixel(x0 + dx, y0 + dy, level);
                }
            }
        }
    }

    pub fn put(&mut self, c: char) {
        match c {
            '\n' => return self.newline(),
            '\r' => return,
            _ => {}
        }
        if self.col == self.cols() {
            self.newline();
        }
        let byte = if (' '..='~').contains(&c) { c as u8 } else { b'?' };
        // SAFETY: see Text.
        let text = unsafe { &mut *TEXT.0.get() };
        // The row is below rows() and the column below cols(), both within TEXT.
        text[self.row][self.col] = byte;
        self.draw(self.col, self.row, byte);
        self.col += 1;
    }
}
