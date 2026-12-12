//! The boot display shared by firmware framebuffers and scanout drivers.
//! Coordinates are display pixels; the caller owns the active scanout memory.
//! The bitmap glyphs are drawn on its pixel grid without a raster image or resampling.

use crate::PixelFormat;

#[path = "splash_font.rs"]
mod font;

const BACKGROUND: [u8; 3] = [0x15, 0x12, 0x0e];
const AMBER: [u8; 3] = [0xea, 0xa3, 0x44];
const ARCH: [u8; 3] = [0xb3, 0x8b, 0x55];
const CONSOLE: [u8; 3] = [0x9b, 0x84, 0x64];
const WORD: [&[u8; 43]; 7] = [
    b"......#....................................",
    b"......#....................................",
    b".######..##.###....#####....######...######",
    b"#.....#..###...#..#.....#..#........#......",
    b"#.....#..#........#.....#...#####....#####.",
    b"#.....#..#........#.....#........#........#",
    b".######..#.........#####...######...######.",
];
const COLS: usize = 48;
const MAX_LOG_WIDTH: usize = COLS * 12;
const VISIBLE: usize = 4;
const QUEUED: usize = 24;
pub const FRAME_NS: u64 = 16_666_667;
const ROW_NS: u64 = 100_000_000;

#[cfg(target_arch = "x86_64")]
const ISA: &[u8] = b"x86-64";
#[cfg(target_arch = "aarch64")]
const ISA: &[u8] = b"AArch64";
#[cfg(target_arch = "riscv64")]
const ISA: &[u8] = b"RISC-V";
#[cfg(target_arch = "x86")]
const ISA: &[u8] = b"x86";
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64", target_arch = "riscv64", target_arch = "x86")))]
const ISA: &[u8] = b"";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rotation {
    Normal,
    Clockwise,
}

/// A kernel-only display property from the resolved desktop image profile.
/// Older images and unknown encodings leave the ordinary diagnostic console.
pub const MODULE: &str = "boot-display";
pub const FDT_PROPERTY: &str = "dross,boot-display";

impl Rotation {
    pub fn decode(property: &[u8]) -> Option<Self> {
        match property {
            [1, 0] => Some(Self::Normal),
            [1, 1] => Some(Self::Clockwise),
            _ => None,
        }
    }
}

/// Geometry is checked once so all rendering stays within the visible surface
/// and leaves scanline padding alone.
#[derive(Clone, Copy)]
pub struct Layout {
    width: usize,
    height: usize,
    stride: usize,
    rotation: Rotation,
    format: PixelFormat,
}

impl Layout {
    pub fn new(width: usize, height: usize, stride: usize, bytes: u64, format: PixelFormat, rotation: Rotation) -> Option<Self> {
        if !(160..=8192).contains(&width) || !(120..=8192).contains(&height) || stride < width
            || (height - 1).checked_mul(stride)?.checked_add(width)?.checked_mul(4)? as u64 > bytes
        {
            return None;
        }
        let (width, height) = match rotation {
            Rotation::Normal => (width, height),
            Rotation::Clockwise => (height, width),
        };
        Some(Self { width, height, stride, rotation, format })
    }

    fn color(self, [r, g, b]: [u8; 3]) -> u32 {
        self.format.pixel(r, g, b)
    }

    fn row_start(self, x: usize, y: usize) -> (usize, usize) {
        match self.rotation {
            Rotation::Normal => (y * self.stride + x, 1),
            Rotation::Clockwise => (x * self.stride + (self.height - 1 - y), self.stride),
        }
    }

    // A logical horizontal run is strided on a rotated panel.
    fn run(self, x: usize, y: usize, width: usize, color: u32, write: &mut impl FnMut(usize, u32)) {
        let (mut i, step) = self.row_start(x, y);
        for _ in 0..width {
            write(i, color);
            i = i.wrapping_add(step);
        }
    }

    pub fn background(self) -> u32 {
        self.color(BACKGROUND)
    }

    pub fn draw(self, write: impl FnMut(usize, u32)) {
        self.draw_screen(ISA, write);
    }

    /// The session's end, in the boot screen's style: the wordmark, and what is happening under it.
    pub fn draw_ending(self, ending: Ending, write: impl FnMut(usize, u32)) {
        self.draw_screen(ending.text(), write);
    }

    fn draw_screen(self, subtitle: &[u8], mut write: impl FnMut(usize, u32)) {
        // Clear in physical scanline order, also on rotated panels.
        let (width, height) = match self.rotation {
            Rotation::Normal => (self.width, self.height),
            Rotation::Clockwise => (self.height, self.width),
        };
        let background = self.background();
        for y in 0..height {
            for x in 0..width {
                write(y * self.stride + x, background);
            }
        }
        self.draw_signature(subtitle, write);
    }

    fn draw_signature(self, subtitle: &[u8], mut write: impl FnMut(usize, u32)) {
        // Fit both lines even if an EDID mode is unusually wide or the
        // rotation puts the panel's short dimension across the type.
        let unit = (self.width / 240).clamp(1, 16).min(self.height / 24);
        let arch_cols = (subtitle.len() * 7).saturating_sub(2);
        let arch_unit = (self.height / 450).clamp(1, 4).min(self.width / arch_cols.max(1));
        let gap = 3 * unit;
        let word_x = (self.width - WORD[0].len() * unit) / 2;
        let top = self.height * 47 / 100 - (WORD.len() * unit + gap + 8 * arch_unit) / 2;
        let word_color = self.color(AMBER);
        for (row, bits) in WORD.iter().enumerate() {
            for (col, &bit) in bits.iter().enumerate() {
                if bit == b'#' {
                    for y in top + row * unit..top + (row + 1) * unit {
                        self.run(word_x + col * unit, y, unit, word_color, &mut write);
                    }
                }
            }
        }
        let arch_x = (self.width - arch_cols * arch_unit) / 2;
        let arch_y = top + WORD.len() * unit + gap;
        let arch_color = self.color(ARCH);
        for (col, &b) in subtitle.iter().enumerate() {
            for row in 0..8 {
                let bits = font::row(b, row);
                for bit in 0..5 {
                    if bits & (16 >> bit) != 0 {
                        for y in arch_y + row * arch_unit..arch_y + (row + 1) * arch_unit {
                            self.run(arch_x + (col * 7 + bit) * arch_unit, y, arch_unit, arch_color, &mut write);
                        }
                    }
                }
            }
        }
    }

    /// Draw only the clipped console viewport. The first two rows fade in
    /// downwards; the last two use the full muted foreground.
    pub fn draw_log(self, log: &Log, mut write: impl FnMut(usize, u32)) {
        self.log_rows(log, |offset, step, row| {
            for (i, &pixel) in row.iter().enumerate() {
                write(offset + i * step, pixel);
            }
            true
        });
    }

    /// Emit one bounded row at a time. A caller losing its display ownership
    /// can stop before writing the next row.
    pub fn log_rows(self, log: &Log, mut write: impl FnMut(usize, usize, &[u32]) -> bool) {
        let unit = (self.width.min(self.height) / 500).clamp(1, 2);
        let column = 6 * unit;
        let row = 10 * unit;
        let x = self.width / 20;
        let y = self.height - self.height / 20 - VISIBLE * row;
        let cols = (self.width * 9 / 10 / column).min(COLS);
        let background = self.background();
        let skip = (log.offset * row as u64 / ROW_NS) as usize;
        let mut pixels = [0; MAX_LOG_WIDTH];
        let pixels = &mut pixels[..cols * column];
        for dy in 0..VISIBLE * row {
            let source_y = dy + skip;
            let strength = (dy * 256 / (2 * row)).min(256);
            let color = self.color(core::array::from_fn(|i| {
                (BACKGROUND[i] as usize + (CONSOLE[i] - BACKGROUND[i]) as usize * strength / 256) as u8
            }));
            pixels.fill(background);
            let line = log.line(source_y / row);
            let glyph_y = (source_y % row) / unit;
            if glyph_y < 8 && let Some(line) = line {
                for (col, &byte) in line[..cols].iter().enumerate() {
                    let bits = font::row(byte, glyph_y);
                    for bit in 0..5 {
                        if bits & (16 >> bit) != 0 {
                            let start = col * column + bit * unit;
                            pixels[start..start + unit].fill(color);
                        }
                    }
                }
            }
            let (offset, step) = self.row_start(x, y + dy);
            if !write(offset, step, pixels) {
                break;
            }
        }
    }
}

/// How a session ends, as powerd tells the display owner (`session-end`: `restart` or `off`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    Restarting,
    ShuttingDown,
}

impl Ending {
    pub fn decode(message: &[u8]) -> Option<Self> {
        match message {
            b"restart" => Some(Self::Restarting),
            b"off" => Some(Self::ShuttingDown),
            _ => None,
        }
    }

    pub const fn message(self) -> &'static [u8] {
        match self {
            Self::Restarting => b"restart",
            Self::ShuttingDown => b"off",
        }
    }

    const fn text(self) -> &'static [u8] {
        match self {
            Self::Restarting => b"Restarting",
            Self::ShuttingDown => b"Shutting down",
        }
    }
}

/// Completed diagnostic lines and a time-based scroll position. If the log
/// outruns the display, coalesce the last queued line, never a visible line.
#[derive(Clone)]
pub struct Log {
    lines: [[u8; COLS]; QUEUED],
    current: [u8; COLS],
    col: usize,
    first: usize,
    len: usize,
    offset: u64,
    previous_frame: Option<u64>,
    dirty: bool,
}

impl Log {
    pub const fn new() -> Self {
        Self { lines: [[b' '; COLS]; QUEUED], current: [b' '; COLS], col: 0, first: 0, len: 0,
            offset: 0, previous_frame: None, dirty: false }
    }

    /// Returns true when a complete line is ready.
    pub fn put(&mut self, byte: u8) -> bool {
        match byte {
            b'\n' => {
                let at = self.len.min(QUEUED - 1);
                self.lines[(self.first + at) % QUEUED] = self.current;
                self.len = (self.len + 1).min(QUEUED);
                self.current.fill(b' ');
                self.col = 0;
                self.dirty = true;
                true
            }
            b'\r' => false,
            _ => {
                if let Some(col) = self.current.get_mut(self.col) {
                    *col = if byte.is_ascii_graphic() || byte == b' ' { byte } else { b'?' };
                    self.col += 1;
                }
                false
            }
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        for &byte in bytes.split(|&byte| byte == b'\n').next().unwrap_or_default().iter().take(COLS) {
            self.put(byte);
        }
        self.put(b'\n');
    }

    fn line(&self, row: usize) -> Option<&[u8; COLS]> {
        (row < self.len).then(|| &self.lines[(self.first + row) % QUEUED])
    }

    pub fn pending(&self) -> bool {
        self.dirty || self.len > VISIBLE
    }

    pub fn advance(&mut self, now: u64) -> bool {
        let dirty = core::mem::take(&mut self.dirty);
        if self.len <= VISIBLE {
            self.previous_frame = None;
            return dirty;
        }
        let Some(previous) = self.previous_frame.replace(now) else { return true; };
        // A missed refresh can cover two frames, never an entire text row.
        let elapsed = now.saturating_sub(previous).min(FRAME_NS * 2);
        self.offset += elapsed;
        if self.offset >= ROW_NS {
            self.first = (self.first + 1) % QUEUED;
            self.len -= 1;
            self.offset = if self.len > VISIBLE { self.offset - ROW_NS } else { 0 };
            if self.len == VISIBLE {
                self.previous_frame = None;
            }
        }
        dirty || elapsed != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_typed_display_property_enables_the_splash() {
        assert_eq!(Rotation::decode(&[1, 0]), Some(Rotation::Normal));
        assert_eq!(Rotation::decode(&[1, 1]), Some(Rotation::Clockwise));
        for invalid in [&[][..], &[1], &[1, 2], &[2, 0], &[1, 0, 0], b"native oscar-session %rotation=90"] {
            assert_eq!(Rotation::decode(invalid), None);
        }
    }

    #[test]
    fn rotation_and_stride_preserve_every_visible_pixel() {
        extern crate std;
        let width = 400;
        let height = 240;
        let normal = Layout::new(width, height, width, (width * height * 4) as u64, PixelFormat::Bgr10, Rotation::Normal).unwrap();
        let pitch = height + 16;
        let rotated = Layout::new(height, width, pitch, (pitch * width * 4) as u64, PixelFormat::Bgr10, Rotation::Clockwise).unwrap();
        let mut expected = std::vec![0; width * height];
        let mut observed = std::vec![u32::MAX; pitch * width];
        let mut log = Log::new();
        log.push(b"init: started");
        normal.draw(|i, color| expected[i] = color);
        normal.draw_log(&log, |i, color| expected[i] = color);
        rotated.draw(|i, color| observed[i] = color);
        rotated.draw_log(&log, |i, color| observed[i] = color);
        assert!(expected.contains(&normal.color(AMBER)));
        for x in 0..width {
            for y in 0..height {
                assert_eq!(observed[x * pitch + height - 1 - y], expected[y * width + x]);
            }
            assert!(observed[x * pitch + height..(x + 1) * pitch].iter().all(|&p| p == u32::MAX));
        }
        assert!(Layout::new(400, 240, 400, 100_000, PixelFormat::Rgb, Rotation::Normal).is_none());
    }

    #[test]
    fn desktop_and_phone_modes_draw_only_native_scanout_pixels() {
        let modes = [
            (1080, 2280, PixelFormat::Bgr, Rotation::Normal),
            (1080, 2340, PixelFormat::Bgr, Rotation::Normal),
            (1600, 1200, PixelFormat::Rgb, Rotation::Normal),
            (2560, 1600, PixelFormat::Bgr10, Rotation::Normal),
            (1024, 768, PixelFormat::Bgr, Rotation::Normal),
            (800, 1280, PixelFormat::Bgr, Rotation::Clockwise),
            (8192, 120, PixelFormat::Bgr, Rotation::Normal),
            (8192, 120, PixelFormat::Bgr, Rotation::Clockwise),
            (160, 8192, PixelFormat::Bgr, Rotation::Normal),
            (160, 8192, PixelFormat::Bgr, Rotation::Clockwise),
        ];
        let mut log = Log::new();
        log.push(b"display: ready");
        for (width, height, format, rotation) in modes {
            let pitch = (width as usize).next_multiple_of(64);
            let layout = Layout::new(width, height, pitch, (pitch * height * 4) as u64, format, rotation).unwrap();
            let mut background_pixels = 0;
            layout.draw(|i, pixel| {
                assert!(i / pitch < height && i % pitch < width);
                background_pixels += usize::from(pixel == layout.background());
            });
            assert_eq!(background_pixels, width * height);
            layout.draw_log(&log, |i, _| assert!(i / pitch < height && i % pitch < width));
        }
    }

    #[test]
    fn burst_scrolls_without_replacing_visible_lines_and_then_stops() {
        let mut log = Log::new();
        for _ in 0..QUEUED {
            log.push(b"old");
        }
        log.push(b"latest");
        assert_eq!(&log.line(0).unwrap()[..3], b"old");
        assert!(log.advance(0));
        assert!(log.advance(FRAME_NS));
        assert!(log.offset > 0 && log.offset < ROW_NS);
        assert_eq!(log.first, 0);
        assert!(log.advance(10 * FRAME_NS));
        assert!(log.offset < ROW_NS);
        for frame in 11..250 {
            log.advance(frame * FRAME_NS);
        }
        assert!(!log.pending());
        assert_eq!(log.len, VISIBLE);
        assert_eq!(&log.line(VISIBLE - 1).unwrap()[..6], b"latest");
        assert_eq!(log.offset, 0);
    }
}
