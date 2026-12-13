//! A raw capture streams 4:2:2 pixels, two bytes each, row after row and frame after frame, from the first byte
//! after the capture starts (XP copies the stream into frames of width x height x 2 bytes, a frame's first byte
//! where the last one's ended, and hands it on unchanged as YUY2: XP 0x17d2b). The camera service sends NV12: the
//! luma plane, then one plane of Cb, Cr pairs at half the resolution both ways. Each pair here is the mean of the
//! two rows it covers.
//!
//! Which byte is which isn't proven on the hardware: XP names its output YUY2 (Y0 Cb Y1 Cr), and its INF installs
//! Windows' UYVY decoder as well. `Order::Uyvy` swaps them, and `Lanes` measures each byte position's spread so a
//! kit can show which ones carry luma.
use alloc::string::String;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Order {
    /// Y0 Cb Y1 Cr.
    #[default]
    Yuyv,
    /// Cb Y0 Cr Y1.
    Uyvy,
}

impl Order {
    /// Where luma, Cb and Cr sit in a group of four bytes.
    fn lanes(self) -> ([usize; 2], usize, usize) {
        match self {
            Order::Yuyv => ([0, 2], 1, 3),
            Order::Uyvy => ([1, 3], 0, 2),
        }
    }
}

/// Builds NV12 frames from the stream as it arrives, in pieces of any length.
pub struct Assembler {
    pub width: usize,
    pub height: usize,
    order: Order,
    /// Where the next byte goes in the current frame.
    at: usize,
}

impl Assembler {
    pub fn new(width: usize, height: usize, order: Order) -> Self {
        assert!(width.is_multiple_of(2) && height.is_multiple_of(2) && width > 0 && height > 0);
        Self { width, height, order, at: 0 }
    }

    /// The bytes of one frame in the stream.
    pub fn raw_bytes(&self) -> usize {
        self.width * self.height * 2
    }

    /// The bytes of one NV12 frame (its stride is its width).
    pub fn frame_bytes(&self) -> usize {
        self.width * self.height * 3 / 2
    }

    /// Where the stream is in the current frame.
    pub fn position(&self) -> usize {
        self.at
    }

    /// Takes stream bytes into `frame` (None: they are dropped, and only counted). Returns how many it took if they
    /// finished the frame: the rest belong to the next one.
    pub fn feed(&mut self, bytes: &[u8], mut frame: Option<&mut [u8]>) -> Option<usize> {
        let row_bytes = self.width * 2;
        let mut used = 0;
        while used < bytes.len() {
            let row = self.at / row_bytes;
            let column = self.at % row_bytes;
            let take = (row_bytes - column).min(bytes.len() - used);
            if let Some(frame) = frame.as_deref_mut() {
                self.convert(&bytes[used..used + take], row, column, frame);
            }
            used += take;
            self.at += take;
            if self.at == self.raw_bytes() {
                self.at = 0;
                return Some(used);
            }
        }
        None
    }

    /// Bytes `column..` of stream row `row` into the frame: whole groups of four the quick way, the ends of a piece
    /// that splits a group one byte at a time.
    fn convert(&self, bytes: &[u8], row: usize, column: usize, frame: &mut [u8]) {
        let width = self.width;
        let (luma, chroma) = frame.split_at_mut(width * self.height);
        let luma = &mut luma[row * width..(row + 1) * width];
        let chroma = &mut chroma[(row / 2) * width..(row / 2 + 1) * width];
        let first_row = row.is_multiple_of(2);
        let ([y0, y1], cb, cr) = self.order.lanes();
        let mut at = 0;
        let mut position = column;
        // Up to the first whole group.
        while at < bytes.len() && !position.is_multiple_of(4) {
            self.put(luma, chroma, first_row, position, bytes[at]);
            at += 1;
            position += 1;
        }
        let whole = (bytes.len() - at) / 4;
        let groups = bytes[at..at + whole * 4].chunks_exact(4);
        let pixel = position / 2;
        for (index, group) in groups.enumerate() {
            let x = pixel + index * 2;
            luma[x] = group[y0];
            luma[x + 1] = group[y1];
            if first_row {
                chroma[x] = group[cb];
                chroma[x + 1] = group[cr];
            } else {
                chroma[x] = average(chroma[x], group[cb]);
                chroma[x + 1] = average(chroma[x + 1], group[cr]);
            }
        }
        at += whole * 4;
        position += whole * 4;
        while at < bytes.len() {
            self.put(luma, chroma, first_row, position, bytes[at]);
            at += 1;
            position += 1;
        }
    }

    fn put(&self, luma: &mut [u8], chroma: &mut [u8], first_row: bool, position: usize, byte: u8) {
        let ([y0, y1], cb, _) = self.order.lanes();
        let lane = position % 4;
        let pair = position / 4 * 2;
        if lane == y0 || lane == y1 {
            luma[pair + (lane == y1) as usize] = byte;
        } else {
            let at = pair + (lane != cb) as usize;
            chroma[at] = if first_row { byte } else { average(chroma[at], byte) };
        }
    }
}

fn average(a: u8, b: u8) -> u8 {
    (a as u16 + b as u16).div_ceil(2) as u8
}

/// Each of the four byte positions' range and mean over what was seen: the luma lanes spread with the picture,
/// chroma stays near 128 in an ordinary scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lanes {
    pub min: [u8; 4],
    pub max: [u8; 4],
    pub sum: [u64; 4],
    pub groups: u64,
}

impl Default for Lanes {
    fn default() -> Self {
        Self { min: [255; 4], max: [0; 4], sum: [0; 4], groups: 0 }
    }
}

impl Lanes {
    /// Adds whole groups (a piece starts on a group).
    pub fn add(&mut self, bytes: &[u8]) {
        for group in bytes.as_chunks::<4>().0 {
            for lane in 0..4 {
                self.min[lane] = self.min[lane].min(group[lane]);
                self.max[lane] = self.max[lane].max(group[lane]);
                self.sum[lane] += group[lane] as u64;
            }
            self.groups += 1;
        }
    }

    pub fn mean(&self, lane: usize) -> u8 {
        (self.sum[lane] / self.groups.max(1)) as u8
    }

    /// The order the spreads suggest: luma in the two lanes that vary most. None when it doesn't stand out (a
    /// flat or dark picture).
    pub fn suggests(&self) -> Option<Order> {
        let spread = |lane: usize| self.max[lane].saturating_sub(self.min[lane]) as u32;
        let (even, odd) = (spread(0) + spread(2), spread(1) + spread(3));
        if even > odd * 2 {
            Some(Order::Yuyv)
        } else if odd > even * 2 {
            Some(Order::Uyvy)
        } else {
            None
        }
    }
}

/// Luma statistics of an NV12 frame, as a log line or a kit's screen gives them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub luma_mean: u8,
    pub luma_min: u8,
    pub luma_max: u8,
    pub cb_mean: u8,
    pub cr_mean: u8,
}

pub fn stats(frame: &[u8], width: usize, height: usize) -> Stats {
    let (luma, chroma) = frame.split_at(width * height);
    let (mut sum, mut min, mut max) = (0u64, 255u8, 0u8);
    for &y in luma {
        sum += y as u64;
        min = min.min(y);
        max = max.max(y);
    }
    let (mut cb, mut cr) = (0u64, 0u64);
    for pair in chroma[..width * height / 2].as_chunks::<2>().0 {
        cb += pair[0] as u64;
        cr += pair[1] as u64;
    }
    let pairs = (width * height / 4).max(1) as u64;
    Stats {
        luma_mean: (sum / luma.len().max(1) as u64) as u8,
        luma_min: min,
        luma_max: max,
        cb_mean: (cb / pairs) as u8,
        cr_mean: (cr / pairs) as u8,
    }
}

/// The frame's luma as `columns` x `rows` characters, dark to light, for a screen read through a camera.
pub fn sketch(frame: &[u8], width: usize, height: usize, columns: usize, rows: usize) -> String {
    const RAMP: &[u8] = b" .:-=+*#%@";
    let mut out = String::with_capacity((columns + 1) * rows);
    for row in 0..rows {
        for column in 0..columns {
            let (x0, x1) = (column * width / columns, ((column + 1) * width / columns).max(column * width / columns + 1));
            let (y0, y1) = (row * height / rows, ((row + 1) * height / rows).max(row * height / rows + 1));
            let (mut sum, mut count) = (0u32, 0u32);
            for y in y0..y1 {
                for x in x0..x1 {
                    sum += frame[y * width + x] as u32;
                    count += 1;
                }
            }
            let level = (sum / count.max(1)) as usize * RAMP.len() / 256;
            out.push(RAMP[level] as char);
        }
        out.push('\n');
    }
    out
}

/// One NV12 pixel in RGB: ITU-R BT.601 with luma from 16 to 235, as a camera's 4:2:2 stream is.
pub fn rgb(y: u8, cb: u8, cr: u8) -> [u8; 3] {
    let (c, d, e) = (298 * (y as i32 - 16), cb as i32 - 128, cr as i32 - 128);
    let clamp = |value: i32| ((value + 128) >> 8).clamp(0, 255) as u8;
    [clamp(c + 409 * e), clamp(c - 100 * d - 208 * e), clamp(c + 516 * d)]
}

/// What a kit shows of a frame on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// The frame as the driver made it, in colour: what the Camera app shows.
    Colour,
    /// The chroma plane in grey, at the frame's size: the luma, had the stream's bytes been taken the other way
    /// round (each chroma byte is an other-order luma byte, the mean of two rows).
    OtherOrder,
}

/// Row `y` of a `columns` x `rows` picture of an NV12 frame, nearest pixel, as 32-bit pixels with red in bits 16-23
/// (a PC's display, `bgr`) or in bits 0-7 (`red_low`).
pub fn picture_row(frame: &[u8], width: usize, height: usize, view: View, columns: usize, rows: usize, y: usize,
                   red_low: bool, out: &mut [u32]) {
    let (luma, chroma) = frame.split_at(width * height);
    let sy = (y * height / rows).min(height - 1);
    for (x, pixel) in out[..columns].iter_mut().enumerate() {
        let sx = (x * width / columns).min(width - 1);
        let pair = (sy / 2) * width + (sx & !1);
        let [r, g, b] = match view {
            View::Colour => rgb(luma[sy * width + sx], chroma[pair], chroma[pair + 1]),
            View::OtherOrder => {
                let grey = chroma[(sy / 2) * width + sx];
                [grey; 3]
            }
        };
        let (high, low) = if red_low { (b, r) } else { (r, b) };
        *pixel = (high as u32) << 16 | (g as u32) << 8 | low as u32;
    }
}
