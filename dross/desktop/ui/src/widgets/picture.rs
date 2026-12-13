//! Pixels to show in a document, already decoded by whoever got them.
use alloc::{vec, vec::Vec};

/// An opaque image, XRGB8888, top row first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
}
impl Picture {
    /// `None` unless the pixels are exactly `width * height` and neither is zero.
    pub fn new(width: u32, height: u32, pixels: Vec<u32>) -> Option<Self> {
        let count = (width as usize).checked_mul(height as usize)?;
        (count != 0 && pixels.len() == count).then_some(Self { width, height, pixels })
    }
    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }
    /// The size this shows at inside a box, keeping its shape and never growing. At least 1 × 1.
    pub fn fit(&self, width: u32, height: u32) -> (u32, u32) {
        fit(self.width, self.height, width, height)
    }
    /// A picture of the given size from an image of any size, read a pixel at a time, so the
    /// image needn't be in this form. Each new pixel averages the old ones it covers.
    pub fn from_scaled(source_width: u32, source_height: u32, width: u32, height: u32, pixel: impl Fn(u32, u32) -> u32) -> Option<Self> {
        let (width, height) = (width.max(1), height.max(1));
        if source_width == 0 || source_height == 0 {
            return None;
        }
        let mut pixels = vec![0; (width as usize).checked_mul(height as usize)?];
        scale(source_width, source_height, width, height, &mut pixels, pixel);
        Some(Self { width, height, pixels })
    }
}

/// The size `width × height` shows at inside a box, keeping its shape and never growing.
pub fn fit(width: u32, height: u32, box_width: u32, box_height: u32) -> (u32, u32) {
    let (w, h) = (width.max(1) as u64, height.max(1) as u64);
    let (bw, bh) = (box_width.max(1) as u64, box_height.max(1) as u64);
    if w <= bw && h <= bh {
        return (w as u32, h as u32);
    }
    // Whichever side reaches the box first decides.
    if w * bh >= h * bw { (bw as u32, (h * bw / w).max(1) as u32) } else { ((w * bh / h).max(1) as u32, bh as u32) }
}

/// The half-open run of source pixels that a target pixel covers.
fn covered(at: u32, target: u32, source: u32) -> (u32, u32) {
    let start = at as u64 * source as u64 / target as u64;
    let end = (at as u64 + 1) * source as u64 / target as u64;
    (start as u32, (end as u32).max(start as u32 + 1).min(source))
}

/// Writes a picture at another size into `out`, `width * height` pixels.
pub(super) fn scale_into(picture: &Picture, width: u32, height: u32, out: &mut [u32]) {
    // A live preview supplies window-sized pixels on every frame. Averaging a one-pixel
    // footprint only discards X; don't run the area filter (and its divisions) to do that.
    if (width, height) == (picture.width, picture.height) {
        for (dst, &src) in out.iter_mut().zip(&picture.pixels) {
            *dst = src & 0xff_ffff;
        }
        return;
    }
    let line = picture.width as usize;
    scale(picture.width, picture.height, width, height, out, |x, y| picture.pixels[y as usize * line + x as usize]);
}

fn scale(source_width: u32, source_height: u32, width: u32, height: u32, out: &mut [u32], pixel: impl Fn(u32, u32) -> u32) {
    for y in 0..height {
        let (top, bottom) = covered(y, height, source_height);
        let row = y as usize * width as usize;
        for x in 0..width {
            let (left, right) = covered(x, width, source_width);
            let (mut red, mut green, mut blue) = (0u64, 0u64, 0u64);
            for sy in top..bottom {
                for sx in left..right {
                    let value = pixel(sx, sy);
                    red += u64::from(value >> 16 & 255);
                    green += u64::from(value >> 8 & 255);
                    blue += u64::from(value & 255);
                }
            }
            let count = u64::from(bottom - top) * u64::from(right - left);
            out[row + x as usize] = ((red / count) as u32) << 16 | ((green / count) as u32) << 8 | (blue / count) as u32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_at_display_size_has_the_same_rgb_as_the_area_filter() {
        let picture = Picture::new(3, 2, vec![0xff80ff31, 0x10000000, 0xdeadbeef, 0, 42, 0xffffffff]).unwrap();
        let mut out = [0; 6];
        scale_into(&picture, 3, 2, &mut out);
        assert_eq!(out, [0x80ff31, 0, 0xadbeef, 0, 42, 0xffffff]);
    }
}

/// Straight RGBA pixels, retaining transparency when drawn over a widget’s background.
/// Static artwork is borrowed; owned artwork is shared when cloned.
#[derive(Clone, Debug)]
pub struct RgbaPicture {
    width: u32,
    height: u32,
    pixels: alloc::sync::Arc<RgbaPixels>,
}
#[derive(Debug)]
enum RgbaPixels {
    Static(&'static [u8]),
    Owned(Vec<u8>),
}
impl RgbaPicture {
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Option<Self> {
        Self::make(width, height, RgbaPixels::Owned(pixels))
    }
    pub fn from_static(width: u32, height: u32, pixels: &'static [u8]) -> Option<Self> {
        Self::make(width, height, RgbaPixels::Static(pixels))
    }
    fn make(width: u32, height: u32, pixels: RgbaPixels) -> Option<Self> {
        let len = match &pixels {
            RgbaPixels::Static(p) => p.len(),
            RgbaPixels::Owned(p) => p.len(),
        };
        let expected = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        (width != 0 && height != 0 && expected == len).then(|| Self {
            width,
            height,
            pixels: alloc::sync::Arc::new(pixels),
        })
    }
    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn pixels(&self) -> &[u8] {
        match self.pixels.as_ref() {
            RgbaPixels::Static(p) => p,
            RgbaPixels::Owned(p) => p,
        }
    }
}
