//! Pixel formats and the loops that move pixels between them: 32-bit XRGB8888, which every drawing API here makes,
//! and 16-bit RGB565, which a display that shows no more (the Sony VAIO C1MSX's 18-bit panel, vaio/HARDWARE.md) takes
//! at half the bytes over its bus and in memory.
//!
//! A 32-bit colour becomes 565 through a 4x4 ordered dither keyed on the pixel's place, so that gradients don't band
//! where a plain cut to 5 and 6 bits would, and the same colour at the same place always gives the same pixel (a part
//! redrawn matches what was around it). Every colour a 565 pixel expands to (`expand`) converts back to that pixel at
//! every place, black and white included: flat colours of that set never dither.
//!
//! On 32-bit x86 the conversion and the fills use MMX where CPUID reports it (the Transmeta TM5800 has it, a plain
//! Pentium doesn't): eight-byte loads and stores, four pixels a step. `Engine::best` picks; the scalar loops give the
//! same pixels bit for bit and run everywhere else. Copies use the scalar loop on Transmeta: on the VAIO's TM5800 MMX's
//! eight-byte moves were slower than 32-bit ones both into video memory (a screen at 16 bits 15.6 ms against 13.0,
//! 98 MB/s against 118) and in memory (a text line at 32 bits 0.311 ms against 0.189), while MMX converted a screen
//! into video memory in 15.4 ms against the scalar loop's 72.6 and filled a 16-bit line in 0.027 ms against 0.171
//! (results/vaio-pixels16-20261212, pixel-cost-1).
use core::sync::atomic::{AtomicU8, Ordering};

/// How a surface keeps its pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    /// 32 bits: blue in the low byte, then green and red; the top byte is unused.
    #[default]
    Xrgb8888,
    /// 16 bits: red in the top 5, green in the middle 6, blue in the low 5.
    Rgb565,
}
impl Format {
    pub const fn bytes(self) -> usize {
        match self {
            Format::Xrgb8888 => 4,
            Format::Rgb565 => 2,
        }
    }
}

/// Bayer's 4x4 threshold matrix: every value 0-15 once, each next one as far from the last as the tile allows.
const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// The thresholds at (x, y): for a 5-bit channel 0-7 (the three bits it drops), for the 6-bit one 0-3.
const fn thresholds(x: usize, y: usize) -> (u32, u32) {
    let t = BAYER[y & 3][x & 3] as u32;
    (t >> 1, t >> 2)
}

/// `color` (XRGB8888) as an RGB565 pixel at (x, y). Each channel loses its top bits' share first (c - c/32, or c/64
/// for green), so that 255 maps to the top level and every level's own expansion maps back to it exactly; then the
/// threshold, then the cut. Never overflows: at 255 that is 248 + 7 or 252 + 3.
#[inline]
pub const fn rgb565(color: u32, x: usize, y: usize) -> u16 {
    let (t5, t6) = thresholds(x, y);
    let (r, g, b) = ((color >> 16) & 0xff, (color >> 8) & 0xff, color & 0xff);
    let r = (r - (r >> 5) + t5) >> 3;
    let g = (g - (g >> 6) + t6) >> 2;
    let b = (b - (b >> 5) + t5) >> 3;
    (r << 11 | g << 5 | b) as u16
}

/// `rgb565`'s channels by table: `FIVE[t][c]` is a 5-bit channel's level for the 8-bit value `c` with threshold `t`,
/// `SIX[t][c]` the 6-bit one's. 3 KiB, so the scalar conversion looks each channel up rather than computing it.
static FIVE: [[u8; 256]; 8] = levels(5);
static SIX: [[u8; 256]; 4] = levels(6);

const fn levels<const T: usize>(bits: u32) -> [[u8; 256]; T] {
    let mut table = [[0; 256]; T];
    let mut t = 0;
    while t < T {
        let mut c = 0;
        while c < 256 {
            table[t][c] = ((c - (c >> bits) + t) >> (8 - bits)) as u8;
            c += 1;
        }
        t += 1;
    }
    table
}

/// What an RGB565 pixel shows, as XRGB8888: each channel's bits repeated into the low ones, so 0 and the top level
/// are 0 and 255.
#[inline]
pub const fn expand(pixel: u16) -> u32 {
    let pixel = pixel as u32;
    let (r, g, b) = (pixel >> 11, (pixel >> 5) & 0x3f, pixel & 0x1f);
    (r << 3 | r >> 2) << 16 | (g << 2 | g >> 4) << 8 | (b << 3 | b >> 2)
}

/// Which loops move the pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    /// Plain integer code, on every CPU.
    Scalar,
    /// MMX, on 32-bit x86 where CPUID reports it.
    Mmx,
}

/// What `Engine::best` found: 0 not yet asked, 1 scalar, 2 MMX.
static BEST: AtomicU8 = AtomicU8::new(0);

impl Engine {
    /// The fastest this CPU has: MMX on 32-bit x86 where CPUID's leaf 1 reports it (EDX bit 23), else scalar. A
    /// 64-bit x86 has SSE2, which its compiler uses on its own.
    pub fn best() -> Engine {
        match BEST.load(Ordering::Relaxed) {
            1 => Engine::Scalar,
            2 => Engine::Mmx,
            _ => {
                let best = if cfg!(target_arch = "x86") && Engine::Mmx.available() { Engine::Mmx } else { Engine::Scalar };
                BEST.store(if best == Engine::Mmx { 2 } else { 1 }, Ordering::Relaxed);
                best
            }
        }
    }
    /// The production copy loop: Transmeta's plain moves beat its MMX moves. Keep the wider
    /// stores on other MMX CPUs, including the emulated RV100 where they halve VRAM write time.
    pub fn best_copy() -> Engine {
        #[cfg(target_arch = "x86")]
        {
            static TRANSMETA: AtomicU8 = AtomicU8::new(0);
            let vendor = match TRANSMETA.load(Ordering::Relaxed) {
                0 => {
                    let id = core::arch::x86::__cpuid(0);
                    let words = (id.ebx.to_le_bytes(), id.edx.to_le_bytes(), id.ecx.to_le_bytes());
                    let transmeta = words == (*b"Genu", *b"ineT", *b"Mx86") || words == (*b"Tran", *b"smet", *b"aCPU");
                    let tag = if transmeta { 2 } else { 1 };
                    TRANSMETA.store(tag, Ordering::Relaxed);
                    tag
                }
                tag => tag,
            };
            if vendor == 2 {
                return Engine::Scalar;
            }
        }
        Engine::best()
    }
    /// Makes `best` give this engine from now on, in this whole program, where the CPU has it (and says whether it
    /// does): for measuring one against the other (desktop/native's pixel-cost).
    pub fn choose(self) -> bool {
        let available = self.available();
        if available {
            BEST.store(if self == Engine::Mmx { 2 } else { 1 }, Ordering::Relaxed);
        }
        available
    }
    /// Whether this CPU runs this engine.
    pub fn available(self) -> bool {
        match self {
            Engine::Scalar => true,
            Engine::Mmx => mmx::present(),
        }
    }
    pub const fn name(self) -> &'static str {
        match self {
            Engine::Scalar => "scalar",
            Engine::Mmx => "mmx",
        }
    }
}

/// What a row loop writes into: memory of the program's own, or a device's, where every store must happen as
/// written and in order (volatile).
pub trait Target: Copy {
    const DEVICE: bool;
}
/// Ordinary memory.
#[derive(Clone, Copy)]
pub struct Memory;
impl Target for Memory {
    const DEVICE: bool = false;
}
/// A device's memory, as a scanned-out surface in video memory: uncached on this port, and slow to write.
#[derive(Clone, Copy)]
pub struct Device;
impl Target for Device {
    const DEVICE: bool = true;
}

#[inline(always)]
unsafe fn store16<T: Target>(at: *mut u16, value: u16) {
    // SAFETY: as the caller promises.
    unsafe { if T::DEVICE { at.write_volatile(value) } else { at.write(value) } }
}
#[inline(always)]
unsafe fn store32<T: Target>(at: *mut u32, value: u32) {
    // SAFETY: as the caller promises.
    unsafe { if T::DEVICE { at.write_volatile(value) } else { at.write_unaligned(value) } }
}

/// How many pixels of 16 bits until `at` is at a multiple of 8 bytes, at most `n`.
fn head16(at: *const u16, n: usize) -> usize {
    (((8 - (at as usize & 7)) & 7) / 2).min(n)
}

/// Converts `n` pixels from `src` to RGB565 at `dst`, dithered as the pixels at (x, y), (x + 1, y) and so on. Each
/// source pixel is read once, as volatile (or by MMX's own loads): `src` may be memory another program writes meanwhile,
/// as a client's surface is.
/// # Safety
/// `src` holds `n` pixels to read and `dst` room for `n` to write; they don't overlap.
pub unsafe fn convert<T: Target>(engine: Engine, src: *const u32, dst: *mut u16, n: usize, x: usize, y: usize) {
    let mut done = 0;
    if engine == Engine::Mmx && n >= 8 {
        done = head16(dst, n);
        // SAFETY: inside both rows.
        unsafe { convert_scalar::<T>(src, dst, done, x, y) };
        let groups = (n - done) / 4;
        // SAFETY: as above, `groups * 4` pixels from `done`, the destination now at a multiple of 8 bytes.
        unsafe { mmx::convert(src.add(done), dst.add(done), groups, x + done, y) };
        done += groups * 4;
    }
    // SAFETY: the rest of both rows.
    unsafe { convert_scalar::<T>(src.add(done), dst.add(done), n - done, x + done, y) };
}

/// `rgb565` by table (`FIVE`, `SIX`), two pixels a store once the destination is at a multiple of 4 bytes.
unsafe fn convert_scalar<T: Target>(src: *const u32, dst: *mut u16, n: usize, x: usize, y: usize) {
    if n == 0 { return; }
    // The tables for the four places a row's pattern repeats over.
    let tables: [(&[u8; 256], &[u8; 256]); 4] = core::array::from_fn(|i| {
        let (t5, t6) = thresholds(x + i, y);
        (&FIVE[t5 as usize], &SIX[t6 as usize])
    });
    let pixel = |i: usize| {
        // SAFETY: `i` is inside the source row, as the caller promises.
        let color = unsafe { src.add(i).read_volatile() };
        let (five, six) = tables[i & 3];
        u16::from(five[(color >> 16) as u8 as usize]) << 11
            | u16::from(six[(color >> 8) as u8 as usize]) << 5
            | u16::from(five[color as u8 as usize])
    };
    let mut i = 0;
    if dst as usize & 2 != 0 && n > 0 {
        // SAFETY: the first pixel of the row.
        unsafe { store16::<T>(dst, pixel(0)) };
        i = 1;
    }
    while i + 2 <= n {
        // SAFETY: two pixels inside the row; the destination is at a multiple of 4 bytes.
        unsafe { store32::<T>(dst.add(i) as *mut u32, u32::from(pixel(i)) | u32::from(pixel(i + 1)) << 16) };
        i += 2;
    }
    if i < n {
        // SAFETY: the row's last pixel.
        unsafe { store16::<T>(dst.add(i), pixel(i)) };
    }
}

/// Copies `n` 16-bit pixels from `src` to `dst`.
/// # Safety
/// As `convert`.
pub unsafe fn copy16<T: Target>(engine: Engine, src: *const u16, dst: *mut u16, n: usize) {
    let mut done;
    if engine == Engine::Mmx && n >= 16 {
        done = head16(dst, n);
        // SAFETY: inside both rows.
        unsafe { copy16_scalar::<T>(src, dst, done) };
        let groups = (n - done) / 8;
        // SAFETY: `groups * 8` pixels from `done`, the destination at a multiple of 8 bytes.
        unsafe { mmx::copy(src.add(done) as *const u8, dst.add(done) as *mut u8, groups) };
        done += groups * 8;
    } else {
        // Two pixels a store once the destination is at a multiple of 4 bytes: half the stores, which on a device's
        // bus is half the transactions.
        done = ((dst as usize & 3) / 2).min(n);
        // SAFETY: inside both rows.
        unsafe { copy16_scalar::<T>(src, dst, done) };
        while done + 2 <= n {
            // SAFETY: two pixels inside both rows; the destination is at a multiple of 4 bytes.
            unsafe {
                let pair = (src.add(done) as *const u32).read_unaligned();
                store32::<T>(dst.add(done) as *mut u32, pair);
            }
            done += 2;
        }
    }
    // SAFETY: the rest of both rows.
    unsafe { copy16_scalar::<T>(src.add(done), dst.add(done), n - done) };
}

unsafe fn copy16_scalar<T: Target>(src: *const u16, dst: *mut u16, n: usize) {
    for i in 0..n {
        // SAFETY: inside both rows.
        unsafe { store16::<T>(dst.add(i), src.add(i).read()) };
    }
}

/// Copies `n` 32-bit pixels from `src` to `dst`.
/// # Safety
/// As `convert`.
pub unsafe fn copy32<T: Target>(engine: Engine, src: *const u32, dst: *mut u32, n: usize) {
    let mut done = 0;
    if engine == Engine::Mmx && n >= 8 {
        done = ((dst as usize & 7) / 4).min(n);
        // SAFETY: inside both rows.
        unsafe { copy32_scalar::<T>(src, dst, done) };
        let groups = (n - done) / 4;
        // SAFETY: `groups * 4` pixels from `done`, the destination at a multiple of 8 bytes.
        unsafe { mmx::copy(src.add(done) as *const u8, dst.add(done) as *mut u8, groups) };
        done += groups * 4;
    }
    // SAFETY: the rest.
    unsafe { copy32_scalar::<T>(src.add(done), dst.add(done), n - done) };
}

unsafe fn copy32_scalar<T: Target>(src: *const u32, dst: *mut u32, n: usize) {
    for i in 0..n {
        // SAFETY: inside both rows.
        unsafe { store32::<T>(dst.add(i), src.add(i).read()) };
    }
}

/// Fills `row` with `color` dithered as the pixels from (x, y): four pixels' pattern, repeated.
pub fn fill16(engine: Engine, row: &mut [u16], color: u32, x: usize, y: usize) {
    let pattern: [u16; 4] = core::array::from_fn(|i| rgb565(color, x + i, y));
    let n = row.len();
    let mut done = head16(row.as_ptr(), n);
    if engine == Engine::Mmx && n >= 16 {
        row[..done].copy_from_slice(&pattern[..done]);
        let groups = (n - done) / 8;
        let quad = u64::from(pattern[done & 3]) | u64::from(pattern[(done + 1) & 3]) << 16
            | u64::from(pattern[(done + 2) & 3]) << 32 | u64::from(pattern[(done + 3) & 3]) << 48;
        // SAFETY: `groups * 8` pixels of the row from `done`, at a multiple of 8 bytes.
        unsafe { mmx::fill(row.as_mut_ptr().add(done) as *mut u8, quad, groups) };
        done += groups * 8;
    } else {
        done = 0;
    }
    for (i, pixel) in row[done..].iter_mut().enumerate() {
        *pixel = pattern[(done + i) & 3];
    }
}

/// Fills `row` with one 32-bit pixel.
pub fn fill32(engine: Engine, row: &mut [u32], color: u32) {
    let n = row.len();
    if engine == Engine::Mmx && n >= 16 {
        let done = ((row.as_ptr() as usize & 7) / 4).min(n);
        row[..done].fill(color);
        let groups = (n - done) / 4;
        // SAFETY: `groups` of 16 bytes (four pixels) of the row from `done`, at a multiple of 8 bytes.
        unsafe { mmx::fill(row.as_mut_ptr().add(done) as *mut u8, u64::from(color) * 0x1_0000_0001, groups) };
        row[done + groups * 4..].fill(color);
    } else {
        row.fill(color);
    }
}

/// Expands RGB565 pixels to XRGB8888.
pub fn expand_row(src: &[u16], dst: &mut [u32]) {
    for (out, &pixel) in dst.iter_mut().zip(src) {
        *out = expand(pixel);
    }
}

/// The MMX loops. Each is a function of its own whose only instructions beyond a Pentium's are MMX's and which runs
/// only after CPUID has reported MMX (`Engine::available`): i586/check-instructions.py passes MMX in this module's
/// functions alone, by their symbols' `mmx` path component. Every one ends with EMMS, so the x87 is free for the
/// program's floating point again; the kernel keeps both with each thread's FNSAVE image.
#[cfg(any(target_arch = "x86", all(test, target_arch = "x86_64")))]
mod mmx {
    use core::arch::asm;

    pub fn present() -> bool {
        #[cfg(target_arch = "x86")]
        use core::arch::x86::__cpuid;
        #[cfg(target_arch = "x86_64")]
        use core::arch::x86_64::__cpuid;
        // Every CPU these targets run on has CPUID (a Pentium's, at least) and its leaf 1.
        let features = __cpuid(1);
        features.edx & 1 << 23 != 0
    }

    /// Per pixel (a 32-bit lane of a quad): the low 3 bits of blue and red, the low 2 of green, the top 5 of blue
    /// and red, the top 6 of green, and pmaddwd's factors that put blue's 5 at bits 5-9 and red's at 16-20.
    const RB_LOW3: u64 = 0x0007_0007_0007_0007;
    const G_LOW2: u64 = 0x0000_0300_0000_0300;
    const RB_TOP5: u64 = 0x00f8_00f8_00f8_00f8;
    const G_TOP6: u64 = 0x0000_fc00_0000_fc00;
    const PLACE: u64 = 0x2000_0004_2000_0004;

    /// One pixel's thresholds as bytes added to its blue, green and red (crate::pixels::thresholds).
    fn dither(x: usize, y: usize) -> u64 {
        let (t5, t6) = super::thresholds(x, y);
        u64::from(t5 << 16 | t6 << 8 | t5)
    }

    /// `groups` of four pixels from `src` to RGB565 at `dst`, dithered as from (x, y): the same pixels as
    /// `super::rgb565`. `dst` is at a multiple of 8 bytes, so each group is one aligned 8-byte store.
    #[inline(never)]
    pub unsafe fn convert(src: *const u32, dst: *mut u16, groups: usize, x: usize, y: usize) {
        if groups == 0 {
            return;
        }
        // Every group starts at a multiple of four pixels from `x`, so the same two quads of thresholds serve all.
        let constants: [u64; 7] = [
            RB_LOW3,
            G_LOW2,
            RB_TOP5,
            G_TOP6,
            PLACE,
            dither(x, y) | dither(x + 1, y) << 32,
            dither(x + 2, y) | dither(x + 3, y) << 32,
        ];
        // SAFETY: the caller's rows; the constants live on this stack until the asm ends. Two quads (four pixels) a
        // step: each channel less its top bits' share (psrlw, pand, psubb), plus its threshold (paddusb), red and blue
        // cut and placed by pmaddwd, green cut by its mask, the three ORed into 565 << 5, moved to the top of each
        // dword and back down with its sign (pslld, psrad) so packssdw packs all 16 bits.
        unsafe {
            asm!(
                "movq mm6, qword ptr [{k} + 40]",
                "movq mm7, qword ptr [{k} + 48]",
                "2:",
                "movq mm0, qword ptr [{src}]",
                "movq mm3, qword ptr [{src} + 8]",
                "movq mm1, mm0",
                "movq mm4, mm3",
                "psrlw mm1, 5",
                "psrlw mm4, 5",
                "pand mm1, qword ptr [{k}]",
                "pand mm4, qword ptr [{k}]",
                "movq mm2, mm0",
                "movq mm5, mm3",
                "psrlw mm2, 6",
                "psrlw mm5, 6",
                "pand mm2, qword ptr [{k} + 8]",
                "pand mm5, qword ptr [{k} + 8]",
                "psubb mm0, mm1",
                "psubb mm3, mm4",
                "psubb mm0, mm2",
                "psubb mm3, mm5",
                "paddusb mm0, mm6",
                "paddusb mm3, mm7",
                "movq mm1, mm0",
                "movq mm4, mm3",
                "pand mm0, qword ptr [{k} + 16]",
                "pand mm3, qword ptr [{k} + 16]",
                "pmaddwd mm0, qword ptr [{k} + 32]",
                "pmaddwd mm3, qword ptr [{k} + 32]",
                "pand mm1, qword ptr [{k} + 24]",
                "pand mm4, qword ptr [{k} + 24]",
                "por mm0, mm1",
                "por mm3, mm4",
                "pslld mm0, 11",
                "pslld mm3, 11",
                "psrad mm0, 16",
                "psrad mm3, 16",
                "packssdw mm0, mm3",
                "movq qword ptr [{dst}], mm0",
                "add {src}, 16",
                "add {dst}, 8",
                "dec {n}",
                "jnz 2b",
                "emms",
                src = inout(reg) src => _,
                dst = inout(reg) dst => _,
                n = inout(reg) groups => _,
                k = in(reg) constants.as_ptr(),
                out("mm0") _, out("mm1") _, out("mm2") _, out("mm3") _,
                out("mm4") _, out("mm5") _, out("mm6") _, out("mm7") _,
                options(nostack),
            );
        }
    }

    /// `groups` of 16 bytes from `src` to `dst`, which is at a multiple of 8 bytes: two 8-byte loads and stores each.
    #[inline(never)]
    pub unsafe fn copy(src: *const u8, dst: *mut u8, groups: usize) {
        if groups == 0 {
            return;
        }
        // SAFETY: the caller's rows.
        unsafe {
            asm!(
                "2:",
                "movq mm0, qword ptr [{src}]",
                "movq mm1, qword ptr [{src} + 8]",
                "movq qword ptr [{dst}], mm0",
                "movq qword ptr [{dst} + 8], mm1",
                "add {src}, 16",
                "add {dst}, 16",
                "dec {n}",
                "jnz 2b",
                "emms",
                src = inout(reg) src => _,
                dst = inout(reg) dst => _,
                n = inout(reg) groups => _,
                out("mm0") _, out("mm1") _,
                options(nostack),
            );
        }
    }

    /// `groups` of 16 bytes at `dst`, a multiple of 8 bytes, each 8 of them `quad`.
    #[inline(never)]
    pub unsafe fn fill(dst: *mut u8, quad: u64, groups: usize) {
        if groups == 0 {
            return;
        }
        // SAFETY: the caller's row; `quad` is read from this stack.
        unsafe {
            asm!(
                "movq mm0, qword ptr [{q}]",
                "2:",
                "movq qword ptr [{dst}], mm0",
                "movq qword ptr [{dst} + 8], mm0",
                "add {dst}, 16",
                "dec {n}",
                "jnz 2b",
                "emms",
                q = in(reg) &quad as *const u64,
                dst = inout(reg) dst => _,
                n = inout(reg) groups => _,
                out("mm0") _,
                options(nostack),
            );
        }
    }
}

/// Where there is no MMX to have: never `available`, so nothing reaches these.
#[cfg(not(any(target_arch = "x86", all(test, target_arch = "x86_64"))))]
mod mmx {
    pub fn present() -> bool {
        false
    }
    pub unsafe fn convert(_: *const u32, _: *mut u16, _: usize, _: usize, _: usize) {
        unreachable!("no MMX here")
    }
    pub unsafe fn copy(_: *const u8, _: *mut u8, _: usize) { unreachable!("no MMX here") }
    pub unsafe fn fill(_: *mut u8, _: u64, _: usize) {
        unreachable!("no MMX here")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    fn engines() -> Vec<Engine> {
        [Engine::Scalar, Engine::Mmx].into_iter().filter(|e| e.available()).collect()
    }

    #[test]
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn these_tests_run_the_mmx_loops_too() {
        // Every x86-64 CPU has MMX: the tests below compare it with the scalar loops, not just the scalar alone
        // (though `best` leaves a 64-bit program to its compiler's SSE2).
        assert!(Engine::Mmx.available());
    }

    #[test]
    fn every_level_converts_back_to_itself_at_every_place() {
        for pixel in 0..=u16::MAX {
            for (x, y) in [(0, 0), (1, 0), (3, 2), (2, 3), (5, 7)] {
                assert_eq!(rgb565(expand(pixel), x, y), pixel, "{pixel:#06x} at {x},{y}");
            }
        }
        assert_eq!(expand(0xffff), 0xffffff);
        assert_eq!(expand(0), 0);
    }

    #[test]
    fn a_tiles_average_is_the_colour() {
        // Over a 4x4 tile every threshold is used once: the mean of what the pixels show is within one 8-bit level
        // of each channel's value (and black and white are exact).
        for value in 0..=255u32 {
            let color = value << 16 | value << 8 | value;
            let (mut r, mut g, mut b) = (0, 0, 0);
            for y in 0..4 {
                for x in 0..4 {
                    let shown = expand(rgb565(color, x, y));
                    r += (shown >> 16) & 0xff;
                    g += (shown >> 8) & 0xff;
                    b += shown & 0xff;
                }
            }
            for (channel, sum) in [("red", r), ("green", g), ("blue", b)] {
                let mean = sum as f64 / 16.0;
                assert!((mean - value as f64).abs() <= 1.0, "{channel} {value}: {mean}");
            }
        }
    }

    #[test]
    fn engines_agree_bit_for_bit() {
        let width = 1283;
        let src: Vec<u32> = (0..width as u32).map(|i| i.wrapping_mul(2_654_435_761) ^ (i << 20)).collect();
        for engine in engines() {
            for (offset, x, y) in [(0, 0, 0), (1, 5, 1), (2, 2, 2), (3, 7, 3), (0, 1, 6)] {
                for n in [0, 1, 3, 7, 8, 9, 15, 16, 17, 100, width - offset] {
                    let mut dst = vec![0xaaaau16; width + 4];
                    // SAFETY: inside both vectors.
                    unsafe { convert::<Memory>(engine, src[offset..].as_ptr(), dst[offset..].as_mut_ptr(), n, x, y) };
                    for i in 0..dst.len() {
                        let want = if i >= offset && i < offset + n { rgb565(src[i], x + i - offset, y) } else { 0xaaaa };
                        assert_eq!(dst[i], want, "{engine:?} n {n} offset {offset} pixel {i}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_tables_give_what_rgb565_computes() {
        // Every value of every channel at every place, through the scalar loop, into memory and a device's row, from
        // either alignment.
        let src: Vec<u32> = (0..256u32 * 4).map(|i| (i & 255) * 0x010101 ^ (i >> 8) * 0x40_2010).collect();
        for (x, y) in (0..4).flat_map(|y| (0..4).map(move |x| (x, y))) {
            for offset in 0..2 {
                let mut memory = vec![0u16; src.len() + 2];
                let mut device = vec![0u16; src.len() + 2];
                // SAFETY: inside both vectors.
                unsafe {
                    convert::<Memory>(Engine::Scalar, src.as_ptr(), memory[offset..].as_mut_ptr(), src.len(), x, y);
                    convert::<Device>(Engine::Scalar, src.as_ptr(), device[offset..].as_mut_ptr(), src.len(), x, y);
                }
                for (i, &color) in src.iter().enumerate() {
                    assert_eq!(memory[offset + i], rgb565(color, x + i, y), "{color:#08x} at {x},{y}");
                    assert_eq!(device[offset + i], memory[offset + i]);
                }
            }
        }
    }

    #[test]
    fn copies_and_fills_cover_their_rows_and_nothing_more() {
        let src16: Vec<u16> = (0..300u16).map(|i| i.wrapping_mul(40503)).collect();
        let src32: Vec<u32> = (0..300u32).map(|i| i.wrapping_mul(2_654_435_761)).collect();
        for engine in engines() {
            for offset in 0..4 {
                for n in [0, 1, 2, 3, 15, 16, 17, 31, 33, 200] {
                    let mut dst = vec![7u16; 300];
                    // SAFETY: inside both vectors.
                    unsafe { copy16::<Device>(engine, src16.as_ptr(), dst[offset..].as_mut_ptr(), n) };
                    assert_eq!(&dst[offset..offset + n], &src16[..n], "copy16 {offset} {n}");
                    assert!(dst[..offset].iter().chain(&dst[offset + n..]).all(|&p| p == 7));
                    let mut dst = vec![7u32; 300];
                    // SAFETY: as above.
                    unsafe { copy32::<Device>(engine, src32.as_ptr(), dst[offset..].as_mut_ptr(), n) };
                    assert_eq!(&dst[offset..offset + n], &src32[..n], "copy32 {offset} {n}");
                    assert!(dst[..offset].iter().chain(&dst[offset + n..]).all(|&p| p == 7));
                    let mut row = vec![7u16; 300];
                    fill16(engine, &mut row[offset..offset + n], 0x123456, 3 + offset, 2);
                    for i in 0..300 {
                        let want = if i >= offset && i < offset + n { rgb565(0x123456, 3 + i, 2) } else { 7 };
                        assert_eq!(row[i], want, "{engine:?} fill16 {offset} {n} pixel {i}");
                    }
                    let mut row = vec![7u32; 300];
                    fill32(engine, &mut row[offset..offset + n], 0x00abcdef);
                    for i in 0..300 {
                        let want = if i >= offset && i < offset + n { 0x00abcdef } else { 7 };
                        assert_eq!(row[i], want, "{engine:?} fill32 {offset} {n} pixel {i}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_x87_works_after_mmx() {
        // EMMS ends every loop: floating point after one gives the right answers.
        let src = [0x00ff_8040u32; 64];
        let mut dst = [0u16; 64];
        for engine in engines() {
            // SAFETY: inside both arrays.
            unsafe { convert::<Memory>(engine, src.as_ptr(), dst.as_mut_ptr(), 64, 0, 0) };
            let x = core::hint::black_box(1.5f64);
            assert_eq!(x * 2.0 + 0.25, 3.25);
        }
    }
}
