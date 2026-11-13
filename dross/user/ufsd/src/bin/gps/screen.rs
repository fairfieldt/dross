//! The untethered GPS image's screen and touch: large text drawn on the
//! framebuffer, and taps read from the touch controller (the same calls
//! qcom-touchd makes). Mapping the display takes the console off the screen;
//! `close` gives it back.
use dross_abi::{touch, vm};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sys};
use noto_sans_mono_bitmap::{FontWeight, RasterHeight, get_raster, get_raster_width};

const WIDTH: usize = 1080;
const HEIGHT: usize = 2280;
pub const WHITE: u32 = 0xffff_ffff;
pub const GREY: u32 = 0xffa0_a0a0;
pub const GREEN: u32 = 0xff30_e070;
const BLACK: u32 = 0xff00_0000;
const GLYPH_HEIGHT: usize = 32;
const MARGIN: usize = 40;

pub struct Line<'a> {
    pub text: &'a str,
    pub color: u32,
    /// Four times the 32 px console font, or three.
    pub big: bool,
}

pub struct Screen {
    at: u64,
    bytes: u64,
    stride: usize,
    offset: usize,
    lease: Handle,
    output: Handle,
    report_at: u64,
    epoch: u64,
    time: u64,
}

fn report(at: u64, operation: u64) -> Result<touch::Report, Error> {
    let mut bytes = [0u8; touch::SNAPSHOT_BYTES as usize];
    for (i, b) in bytes.iter_mut().enumerate() {
        // SAFETY: `at` maps the private READ touch output for this run.
        *b = unsafe { (at as *const u8).add(i).read_volatile() };
    }
    touch::Report::decode(&bytes, operation)
}

impl Screen {
    /// Admit the 1080x2280 BGR framebuffer and bring up touch, then take the display.
    pub fn open(boot: &Bootstrap) -> Result<Self, Error> {
        if boot.value_u64("width") != Some(WIDTH as u64)
            || boot.value_u64("height") != Some(HEIGHT as u64)
            || boot.value("format") != Some("bgr")
        {
            return Err(Error::InvalidArgs);
        }
        let display = boot.handle("display").ok_or(Error::BadHandle)?;
        let authority = boot.handle("resource/qcom-touch-cold-power").ok_or(Error::BadHandle)?;
        let stride = boot.value_u64("stride").ok_or(Error::InvalidArgs)? as usize;
        let offset = boot.value_u64("offset").ok_or(Error::InvalidArgs)? as usize;
        let bytes = sys::mem_size(display)?;
        let end = stride.checked_mul(HEIGHT).and_then(|n| n.checked_mul(4)).and_then(|n| n.checked_add(offset));
        if stride < WIDTH || offset % 4 != 0 || end.is_none_or(|end| end as u64 > bytes) {
            return Err(Error::InvalidArgs);
        }
        let output = sys::mem_create(touch::SNAPSHOT_BYTES, 0)?;
        let report_at = sys::vm_map(output, 0, touch::SNAPSHOT_BYTES, 0, vm::READ)?;
        let lease = sys::platform_power_acquire(authority)?;
        sys::touch_discover(lease, output)?;
        sys::touch_configure(lease, output)?;
        let seed = report(report_at, touch::CONFIGURE)?;
        let at = sys::vm_map(display, 0, bytes, 0, vm::READ | vm::WRITE)?;
        Ok(Self { at, bytes, stride, offset: offset / 4, lease, output, report_at, epoch: seed.epoch, time: seed.time_ns })
    }

    fn put(&self, x: usize, y: usize, color: u32) {
        if x < WIDTH && y < HEIGHT {
            // SAFETY: `open` checked the whole active area lies in the mapping.
            unsafe { (self.at as *mut u32).add(self.offset + y * self.stride + x).write_volatile(color) };
        }
    }

    /// Clear the screen and draw `lines` centred, top to bottom.
    pub fn show(&self, lines: &[Line<'_>]) {
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                self.put(x, y, BLACK);
            }
        }
        let width = get_raster_width(FontWeight::Regular, RasterHeight::Size32);
        let scales: alloc::vec::Vec<usize> = lines
            .iter()
            .map(|l| {
                let fit = (WIDTH - 2 * MARGIN) / (width * l.text.chars().count()).max(1);
                fit.clamp(1, if l.big { 4 } else { 3 })
            })
            .collect();
        let gap = 40;
        let total: usize = scales.iter().map(|s| s * GLYPH_HEIGHT + gap).sum();
        let mut y0 = HEIGHT.saturating_sub(total) / 2;
        for (line, scale) in lines.iter().zip(scales) {
            let x0 = WIDTH.saturating_sub(width * scale * line.text.chars().count()) / 2;
            for (i, c) in line.text.chars().enumerate() {
                let Some(r) = get_raster(c, FontWeight::Regular, RasterHeight::Size32) else { continue };
                for (dy, row) in r.rows().enumerate() {
                    for (dx, &level) in row.iter().enumerate() {
                        if level < 110 {
                            continue;
                        }
                        let (px, py) = (x0 + (i * width + dx) * scale, y0 + dy * scale);
                        for sy in 0..scale {
                            for sx in 0..scale {
                                self.put(px + sx, py + sy, line.color);
                            }
                        }
                    }
                }
            }
            y0 += scale * GLYPH_HEIGHT + gap;
        }
        dross_abi::io::device_fence();
    }

    /// One touch poll. True while any finger is on the screen.
    pub fn touched(&mut self) -> Result<bool, Error> {
        sys::touch_poll(self.lease, self.output)?;
        let r = report(self.report_at, touch::POLL)?;
        if r.epoch != self.epoch || r.time_ns < self.time || r.seed {
            return Err(Error::InvalidArgs);
        }
        self.time = r.time_ns;
        Ok(r.frame.is_some_and(|f| f.count > 0))
    }

    /// Give the screen back to the console.
    pub fn close(self) {
        let _ = sys::vm_unmap(self.at, self.bytes);
    }
}
