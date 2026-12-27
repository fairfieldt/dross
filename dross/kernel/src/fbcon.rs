//! The log on the firmware's framebuffer (the Mac Pro has no serial port). At the bottom the newest half of the
//! text moves to the top, redrawn from a copy here. The framebuffer is never read, and writes are slow too (80 ns a
//! pixel on the Mac Pro, with interrupts off), so only cells whose character changes are written.

use bootinfo::{Framebuffer, PixelFormat, splash::{self, Layout, Log, Rotation}};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// Mappings and in-flight reservations. While there are any, normal
/// framebuffer log writes stop.
static CLAIMS: AtomicUsize = AtomicUsize::new(0);
/// The large letters on any screen (a PC's `font=large`), not only on one with many pixels.
static LARGE_FONT: AtomicBool = AtomicBool::new(false);

pub fn use_large_font() {
    LARGE_FONT.store(true, Ordering::Relaxed);
}
// True after a successful handoff, until the last claim/reservation is gone.
// Serialize the last release/clear with a new owner or reservation.
static OWNERSHIP: spin::Mutex<bool> = spin::Mutex::new(false);
static SPLASH_DUE: AtomicU64 = AtomicU64::new(u64::MAX);
static SPLASH_ABORTED: AtomicBool = AtomicBool::new(false);
// A prepared frame holds this only for a single row of stores. A display
// handoff takes it once to invalidate any outstanding frame snapshot.
static SPLASH_WRITER: spin::Mutex<Option<usize>> = spin::Mutex::new(None);

// 120 physical rows below the 3:1-scaled application canvas stay in kernel custody.
// The writable prefix rounds *up* to a whole page; the banner starts well after it.
#[cfg(feature="enchilada-wake-peer")] pub(crate) const APP_BYTES:u64=(1080u64*2160*4).next_multiple_of(4096);
#[cfg(feature="enchilada-wake-peer")] pub(crate) const PANEL_BASE:u64=0x9d400000;
#[cfg(feature="enchilada-wake-peer")] const _:()=assert!(APP_BYTES<=2200*1080*4);
#[cfg(feature="enchilada-wake-peer")] pub(crate) fn panel(f:&Framebuffer)->bool{f.base==PANEL_BASE && f.width==1080 && f.stride==1080 && f.height==2280 && f.size==1080*2280*4 && f.format==PixelFormat::Bgr}
#[cfg(feature="enchilada-wake-peer")] const TOP:usize=2200;
#[cfg(all(feature="enchilada-indicator-check",not(feature="enchilada-wake-peer")))] const TOP:usize=64;
pub struct Claim(());
pub struct Reservation(Claim);

impl Claim {
    pub fn reserve() -> Reservation {
        let _ownership = OWNERSHIP.lock();
        if CLAIMS.fetch_add(1, Ordering::AcqRel) == 0 {
            // Drain an already-started console character or splash scanline.
            // The count prevents any new normal write before PTE installation.
            crate::log::pause_framebuffer();
            drop(SPLASH_WRITER.lock());
        }
        Reservation(Claim(()))
    }
}

impl Reservation {
    pub fn commit(self) -> Claim {
        let mut handed_off = OWNERSHIP.lock();
        if !*handed_off {
            *handed_off = true;
            crate::log::end_splash();
            crate::println!("display: taken by a program; the log continues off screen");
        }
        self.0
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
        let mut handed_off = OWNERSHIP.lock();
        if CLAIMS.load(Ordering::Acquire) == 1 && *handed_off {
            crate::log::resume_framebuffer();
            *handed_off = false;
        }
        CLAIMS.fetch_sub(1, Ordering::AcqRel);
    }
}

pub fn claimed() -> bool {
    CLAIMS.load(Ordering::Acquire) != 0
}

/// Fatal reporting must be able to stop future rows without acquiring any
/// lock, even when another CPU stopped partway through a framebuffer store.
pub fn abort_splash() {
    SPLASH_ABORTED.store(true, Ordering::Release);
    SPLASH_DUE.store(u64::MAX, Ordering::Release);
}

#[cfg(all(target_arch = "aarch64", feature = "audit-test"))]
pub fn audit_splash_active() -> bool {
    SPLASH_WRITER.lock().is_some()
}

#[cfg(all(target_arch = "aarch64", feature = "audit-test"))]
pub fn audit_with_splash_writer_held(f: impl FnOnce()) {
    let _writer = SPLASH_WRITER.lock();
    f();
}

#[cfg(all(target_arch = "aarch64", feature = "audit-test"))]
pub fn audit_reset_abort() {
    assert!(SPLASH_ABORTED.swap(false, Ordering::AcqRel));
}

/// Paint on an idle CPU, never from a log producer or a timer interrupt.
/// CPU 0 alone arms the deadline, and stops waking once the log catches up.
pub fn splash_idle() -> Option<u64> {
    if crate::cpu::index() != 0 || SPLASH_ABORTED.load(Ordering::Acquire) {
        return None;
    }
    let due = SPLASH_DUE.load(Ordering::Acquire);
    if due == u64::MAX {
        return None;
    }
    let now = crate::time::now_ns();
    if now >= due && SPLASH_DUE.compare_exchange(due, now + splash::FRAME_NS, Ordering::AcqRel, Ordering::Acquire).is_ok() {
        if let Some(frame) = crate::log::splash_frame(now) {
            frame.paint();
        }
    }
    match SPLASH_DUE.load(Ordering::Acquire) {
        u64::MAX => None,
        due => Some(due),
    }
}

pub struct SplashFrame {
    base: usize,
    layout: Layout,
    log: Log,
    #[cfg(target_arch = "aarch64")]
    _ram_backing: Option<alloc::sync::Arc<crate::memory::Memory>>,
}

impl SplashFrame {
    fn paint(self) {
        self.layout.log_rows(&self.log, |offset, step, row| {
            if SPLASH_ABORTED.load(Ordering::Acquire) {
                return false;
            }
            {
                let writer = SPLASH_WRITER.lock();
                if *writer != Some(self.base) || claimed() || SPLASH_ABORTED.load(Ordering::Acquire) {
                    return false;
                }
                let base = self.base as *mut u32;
                // The active layout bounds these stores. The writer lock
                // holds this row ahead of any display claim or reset.
                for (i, &pixel) in row.iter().enumerate() {
                    unsafe { base.add(offset + i * step).write_volatile(pixel) };
                }
            }
            crate::sched::preemption_window();
            true
        });
    }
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
    bytes: u64,
    splash: Option<(Layout, Log)>,
    #[cfg(target_arch = "aarch64")]
    _ram_backing: Option<alloc::sync::Arc<crate::memory::Memory>>,
}

// SAFETY: the framebuffer is only touched under the log's lock.
unsafe impl Send for Console {}

impl Console {
    pub fn clear(&mut self) {
        self.end_splash();
        self.clear_pixels();
    }

    fn clear_pixels(&mut self) {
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
    #[cfg(target_arch = "x86_64")]
    pub fn new(fb: &Framebuffer, rotation: Option<Rotation>) -> Option<Self> {
        Self::create(fb, crate::mem::virt(fb.base), rotation)
    }
    /// With the framebuffer already mapped at `address`.
    #[cfg(any(target_arch = "aarch64", target_arch = "m68k"))]
    pub fn at(fb: &Framebuffer, address: u64) -> Option<Self> {
        Self::create(fb, address, None)
    }

    pub(crate) fn create(fb: &Framebuffer, address: u64, rotation: Option<Rotation>) -> Option<Self> {
        let (width, height, stride) = (fb.width as usize, fb.height as usize, fb.stride as usize);
        if fb.base == 0 || width == 0 || height == 0 || stride < width
            || (height - 1).checked_mul(stride)?.checked_add(width)?.checked_mul(4)? as u64 > fb.size
        {
            return None;
        }
        // A phone's pixels are small too, however few of them there are across it.
        let large = LARGE_FONT.load(Ordering::Relaxed) || fb.width >= 2560 || fb.height >= 2000;
        let size = if large { RasterHeight::Size32 } else { RasterHeight::Size16 };
        let char_w = get_raster_width(FontWeight::Regular, size);
        if width < char_w || height < size.val() {
            return None;
        }
        let mut c = Console {
            base: address as *mut u32,
            #[cfg(feature="enchilada-wake-peer")] board_panel:panel(fb),
            width: fb.width as usize,
            height: fb.height as usize,
            stride: fb.stride as usize,
            format: fb.format,
            size,
            char_w,
            char_h: size.val(),
            col: 0,
            row: 0,
            bytes: fb.size,
            splash: None,
            #[cfg(target_arch = "aarch64")]
            _ram_backing: None,
        };
        if !rotation.is_some_and(|rotation| c.start_splash(rotation)) {
            c.clear();
        }
        Some(c)
    }

    #[cfg(target_arch = "aarch64")]
    pub fn in_ram(fb: &Framebuffer, memory: alloc::sync::Arc<crate::memory::Memory>, rotation: Rotation) -> Option<Self> {
        let mut console = Self::create(fb, crate::mem::virt(fb.base), Some(rotation))?;
        console._ram_backing = Some(memory);
        Some(console)
    }

    #[cfg(target_arch = "aarch64")]
    pub fn is_ram_backed(&self) -> bool {
        self._ram_backing.is_some()
    }

    pub fn start_splash(&mut self, rotation: Rotation) -> bool {
        if cfg!(feature = "enchilada-indicator-check") || SPLASH_ABORTED.load(Ordering::Acquire) {
            return false;
        }
        let Some(layout) = Layout::new(self.width, self.height, self.stride, self.bytes, self.format, rotation) else {
            return false;
        };
        #[cfg(target_arch = "x86")]
        let layout = layout.centred_boot(800);
        self.col = 0;
        self.row = 0;
        // The console lock (or boot-time construction) gives this writer exclusive access.
        layout.draw(|i, color| unsafe { self.base.add(i).write_volatile(color) });
        self.splash = Some((layout, Log::new()));
        *SPLASH_WRITER.lock() = Some(self.base as usize);
        true
    }

    #[cfg(target_arch = "x86")]
    pub fn showing_splash(&self) -> bool {
        self.splash.is_some()
    }

    pub fn end_splash(&mut self) -> bool {
        if self.splash.take().is_none() {
            return false;
        }
        *SPLASH_WRITER.lock() = None;
        SPLASH_DUE.store(u64::MAX, Ordering::Release);
        true
    }

    /// Called under the console's try-lock after abort_splash. A missed
    /// writer lock means serial only. Retained reporting never clears pixels.
    pub fn emergency_output(&mut self, clear: bool, first: bool) -> bool {
        let was_splash = self.splash.is_some();
        if was_splash {
            let Some(mut writer) = SPLASH_WRITER.try_lock() else { return false };
            *writer = None;
            self.splash = None;
        }
        if clear && (was_splash || (first && claimed())) {
            self.clear_pixels();
        }
        true
    }

    pub fn splash_frame(&mut self, now: u64) -> Option<SplashFrame> {
        let (layout, log) = self.splash.as_mut()?;
        let repaint = !claimed() && log.advance(now);
        if !log.pending() {
            SPLASH_DUE.store(u64::MAX, Ordering::Release);
        }
        repaint.then(|| SplashFrame {
            base: self.base as usize,
            layout: *layout,
            log: log.clone(),
            #[cfg(target_arch = "aarch64")]
            _ram_backing: self._ram_backing.clone(),
        })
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
        if let Some((_, log)) = self.splash.as_mut() {
            let byte = u8::try_from(c).unwrap_or(b'?');
            if log.put(byte)
                && !SPLASH_ABORTED.load(Ordering::Acquire)
                && SPLASH_DUE.compare_exchange(u64::MAX, crate::time::now_ns(), Ordering::AcqRel, Ordering::Relaxed).is_ok()
                && crate::smp::online() > 1
                && crate::cpu::index() != 0
            {
                crate::platform::ipi::reschedule(0);
            }
            return;
        }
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
