//! CPU framebuffer cue; layout follows native-turnip/src/present.rs.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    width: usize,
    height: usize,
    stride: usize,
    offset: usize,
}
impl Layout {
    pub fn new(width: u64, height: u64, stride: u64, offset: u64, bytes: u64) -> Option<Self> {
        if width == 0 || height == 0 || stride < width || offset % 4 != 0 || bytes % 4 != 0 {
            return None;
        }
        let end = stride
            .checked_mul(height)?
            .checked_mul(4)?
            .checked_add(offset)?;
        if end > bytes {
            return None;
        }
        Some(Self {
            width: width.try_into().ok()?,
            height: height.try_into().ok()?,
            stride: stride.try_into().ok()?,
            offset: (offset / 4).try_into().ok()?,
        })
    }
    pub fn width(self) -> usize {
        self.width
    }
    pub fn height(self) -> usize {
        self.height
    }
    /// Write only active pixels, preserving prefix and scanout row padding.
    pub fn paint(self, mut write: impl FnMut(usize, u32)) {
        for y in 0..self.height {
            for x in 0..self.width {
                write(self.offset + y * self.stride + x, self.pixel(x, y));
            }
        }
    }
    fn pixel(self, x: usize, y: usize) -> u32 {
        const SCALE: usize = 16;
        const LINE: usize = 176;
        let top = self.height.saturating_sub(2 * LINE + 7 * SCALE) / 2;
        for (line, text) in [b"DRAG".as_slice(), b"THEN", b"LIFT"]
            .into_iter()
            .enumerate()
        {
            let y0 = top + line * LINE;
            let x0 = self.width.saturating_sub((text.len() * 6 - 1) * SCALE) / 2;
            if y < y0 || y >= y0 + 7 * SCALE || x < x0 {
                continue;
            }
            let xx = (x - x0) / SCALE;
            let index = xx / 6;
            let col = xx % 6;
            if index < text.len()
                && col < 5
                && glyph(text[index])[(y - y0) / SCALE] & (1 << (4 - col)) != 0
            {
                return 0xff000000;
            }
        }
        0xff20d060
    }
}
fn glyph(c: u8) -> [u8; 7] {
    match c {
        b'D' => [30, 17, 17, 17, 17, 17, 30],
        b'R' => [30, 17, 17, 30, 20, 18, 17],
        b'A' => [14, 17, 17, 31, 17, 17, 17],
        b'G' => [14, 17, 16, 23, 17, 17, 14],
        b'T' => [31, 4, 4, 4, 4, 4, 4],
        b'H' => [17, 17, 17, 31, 17, 17, 17],
        b'E' => [31, 16, 16, 30, 16, 16, 31],
        b'N' => [17, 25, 25, 21, 19, 19, 17],
        b'L' => [16, 16, 16, 16, 16, 16, 31],
        b'I' => [31, 4, 4, 4, 4, 4, 31],
        b'F' => [31, 16, 16, 30, 16, 16, 16],
        _ => [0; 7],
    }
}
