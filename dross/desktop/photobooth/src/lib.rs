//! Photobooth: the camera's picture, a big button, a 3-2-1 countdown and a flash, then four pictures a couple of seconds
//! apart, made into a classic photo strip and kept as a JPEG in the user's Photobooth folder.
//!
//! This is the part with no system under it: the window's controls (`Booth`), the timing (`Schedule`), the pictures
//! from NV12 frames (`preview`, `capture`), the strip and its JPEG (`Strip`), and the file names. The program
//! (`bin/oscar-photobooth.rs`) talks to the camera and the file services and tells `Booth` what happened.
//!
//! Memory: made for the Sony VAIO C1MSX, with 112 MB in all and about 21 MiB free with the desktop up. The strip is
//! the only large thing it keeps, and only while one is being taken: 352 x 1056 pixels (1.5 MiB). The preview is
//! 432 x 324 (0.5 MiB, and as much again in the toolkit's copy at the size it shows), the strip beside it is shown from
//! a 108 x 324 copy, and nothing else holds a frame.
//!
//! Measured on vaio-vm (112 MB, the test camera at 640 x 480, desktop/photobooth/test-vm.py): opening it takes 9.3 MiB
//! of free memory, 6.1 MiB of that its own (the 2.6 MB program and a heap of 2.2 MiB), the rest the camera service's
//! frames and the window's surfaces. Taking a strip takes at most 2 MiB more (the heap peaks at 4.0 MiB while one with
//! its four pictures is saved), and the strip's memory goes back once it is saved. Closing it gives everything back.
#![cfg_attr(not(test), no_std)]
extern crate alloc;

use alloc::{format, string::String, sync::Arc, vec, vec::Vec};
use jpeg_encoder::{Encoder, ImageBuffer, JpegColorType, rgb_to_ycbcr};
use oscar_camera_view::rgb;
use oscar_ui::{
    Backend, Event, Id, Key, Msg, Ui,
    widgets::{Button, Checkbox, Column, Image, Label, Picture, Row, Select},
};

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub const WIDTH: u32 = 576;
pub const HEIGHT: u32 = 420;
/// The camera's picture in the window: the shape of a photo in the strip.
pub const PREVIEW: (u32, u32) = (432, 324);
/// The last strip beside it, its own shape (1:3) at the preview's height.
pub const THUMBNAIL: (u32, u32) = (108, 324);
/// The pictures in a strip.
pub const SHOTS: usize = 4;
/// One picture in the strip: 4:3, as photo booths' are.
pub const CELL: (u32, u32) = (320, 240);
/// The paper around the pictures and between them, and below the last, where the strip has its three dots.
pub const BORDER: u32 = 16;
pub const GAP: u32 = 12;
pub const STRIP: (u32, u32) = (CELL.0 + 2 * BORDER, 3 * (CELL.0 + 2 * BORDER));
/// The countdown: 3, 2, 1, a second each; then a picture every two seconds.
pub const COUNT_FROM: u32 = 3;
pub const COUNT_NS: u64 = 1_000_000_000;
pub const BETWEEN_NS: u64 = 2_000_000_000;
/// How long the preview flashes white as a picture is taken.
pub const FLASH_NS: u64 = 150_000_000;
/// JPEG quality. With the test camera's smooth pattern a strip came to 29 KB at this and a picture on its own to 7 KB;
/// a camera's pictures, with more in them, make larger files.
pub const QUALITY: u8 = 85;
/// The most of a strip file read back.
pub const MAX_STRIP_FILE: usize = 4 << 20;

const PAPER: u32 = 0xfbf8f1;
const UNTAKEN: u32 = 0xe4e0d8;
/// The footer's three dots: coral, sunflower and teal.
const DOTS: [u32; 3] = [0xf25f5c, 0xffd23f, 0x247ba0];
const WHITE: u32 = 0xffffff;
const SHADOW: u32 = 0x202020;

/// A look for the pictures, in the preview and in the strip alike.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Effect {
    #[default]
    Color,
    BlackAndWhite,
    Sepia,
}
impl Effect {
    pub const ALL: [Effect; 3] = [Effect::Color, Effect::BlackAndWhite, Effect::Sepia];
    pub fn message(self) -> Msg {
        match self {
            Effect::Color => m::color(),
            Effect::BlackAndWhite => m::black_and_white(),
            Effect::Sepia => m::sepia(),
        }
    }
    /// One pixel, 0x00RRGGBB, with the effect.
    pub fn apply(self, pixel: u32) -> u32 {
        let (r, g, b) = (pixel >> 16 & 255, pixel >> 8 & 255, pixel & 255);
        match self {
            Effect::Color => pixel,
            Effect::BlackAndWhite => {
                let y = (77 * r + 150 * g + 29 * b) >> 8;
                y << 16 | y << 8 | y
            }
            // The usual sepia matrix, in 256ths.
            Effect::Sepia => {
                let tone = |kr: u32, kg: u32, kb: u32| ((kr * r + kg * g + kb * b) >> 8).min(255);
                tone(101, 197, 48) << 16 | tone(89, 176, 43) << 8 | tone(70, 137, 34)
            }
        }
    }
}

/// An NV12 frame: `height` rows of luma, then `height / 2` rows of interleaved Cb and Cr, every row `stride` bytes.
#[derive(Clone, Copy)]
pub struct Frame<'a> {
    pub bytes: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub stride: u32,
}
impl Frame<'_> {
    fn valid(&self) -> bool {
        let (width, height, stride) = (self.width as usize, self.height as usize, self.stride as usize);
        width >= 2 && height >= 2 && stride >= width && self.bytes.len() >= stride * height * 3 / 2
    }
    fn luma(&self, x: u32, y: u32) -> u32 {
        self.bytes[(y * self.stride + x) as usize] as u32
    }
    /// The chroma pair for the sample at `x`, `y`.
    fn chroma(&self, x: u32, y: u32) -> (u32, u32) {
        let at = (self.height * self.stride + y / 2 * self.stride + (x & !1)) as usize;
        (self.bytes[at] as u32, self.bytes[at + 1] as u32)
    }
}

/// The middle of a `width` x `height` frame with a picture's shape (4:3): x, y, width, height, on even samples so
/// that the chroma lines up.
pub fn crop(width: u32, height: u32) -> (u32, u32, u32, u32) {
    if width as u64 * CELL.1 as u64 > height as u64 * CELL.0 as u64 {
        let w = (height * CELL.0 / CELL.1).max(2) & !1;
        ((width - w) / 2 & !1, 0, w, height)
    } else {
        let h = (width * CELL.1 / CELL.0).max(2) & !1;
        (0, (height - h) / 2 & !1, width, h)
    }
}

/// The frame's middle (`crop`) as `width` x `height` window pixels, each the nearest sample, mirrored as a looking
/// glass is: people in a photo booth look at themselves. `None` if the frame is shorter than its size says.
pub fn preview(frame: &Frame, width: u32, height: u32, effect: Effect) -> Option<Vec<u32>> {
    if !frame.valid() || width == 0 || height == 0 {
        return None;
    }
    let (x0, y0, cw, ch) = crop(frame.width, frame.height);
    let columns: Vec<u32> = (0..width).map(|x| x0 + (width - 1 - x) * cw / width).collect();
    let mut pixels = vec![0; (width * height) as usize];
    for (row, line) in pixels.chunks_exact_mut(width as usize).enumerate() {
        let y = y0 + row as u32 * ch / height;
        for (pixel, &x) in line.iter_mut().zip(&columns) {
            let (cb, cr) = frame.chroma(x, y);
            *pixel = effect.apply(rgb(frame.luma(x, y) as u8, cb as u8, cr as u8));
        }
    }
    Some(pixels)
}

/// The frame's middle as a picture in the strip: `CELL` pixels at `x`, `y` of `out`, a picture `stride` pixels wide,
/// mirrored as the preview is. Each pixel is the mean of the samples it covers, so a large frame doesn't shimmer.
/// False if the frame is shorter than its size says.
pub fn capture(frame: &Frame, effect: Effect, out: &mut [u32], stride: usize, x: u32, y: u32) -> bool {
    if !frame.valid() || out.len() < (y as usize + CELL.1 as usize) * stride || stride < (x + CELL.0) as usize {
        return false;
    }
    let (x0, y0, cw, ch) = crop(frame.width, frame.height);
    // Each output column's samples, [from, to), mirrored.
    let span = |i: u32, n: u32, length: u32| {
        let from = i * length / n;
        (from, ((i + 1) * length / n).max(from + 1).min(length))
    };
    let columns: Vec<(u32, u32)> = (0..CELL.0).map(|c| span(CELL.0 - 1 - c, CELL.0, cw)).collect();
    for row in 0..CELL.1 {
        let (top, bottom) = span(row, CELL.1, ch);
        let line = &mut out[(y + row) as usize * stride + x as usize..][..CELL.0 as usize];
        for (pixel, &(left, right)) in line.iter_mut().zip(&columns) {
            let (mut luma, mut cb, mut cr, mut chroma) = (0, 0, 0, 0);
            for sy in y0 + top..y0 + bottom {
                for sx in x0 + left..x0 + right {
                    luma += frame.luma(sx, sy);
                }
            }
            // The chroma samples under the same pixels: one for each 2 x 2 of luma.
            for sy in ((y0 + top) / 2..(y0 + bottom + 1) / 2).map(|r| r * 2) {
                for sx in ((x0 + left) / 2..(x0 + right + 1) / 2).map(|c| c * 2) {
                    let (b, r) = frame.chroma(sx, sy);
                    cb += b;
                    cr += r;
                    chroma += 1;
                }
            }
            let count = (bottom - top) * (right - left);
            let chroma = chroma.max(1);
            *pixel = effect.apply(rgb((luma / count) as u8, (cb / chroma) as u8, (cr / chroma) as u8));
        }
    }
    true
}

/// A photo strip: four pictures on paper, one above the other, and three dots at the foot.
pub struct Strip {
    pixels: Vec<u32>,
}
impl Default for Strip {
    fn default() -> Self {
        Self::new()
    }
}
impl Strip {
    pub fn new() -> Self {
        let mut pixels = vec![PAPER; (STRIP.0 * STRIP.1) as usize];
        for index in 0..SHOTS {
            let (x, y) = Self::cell(index);
            for row in y..y + CELL.1 {
                pixels[(row * STRIP.0 + x) as usize..][..CELL.0 as usize].fill(UNTAKEN);
            }
        }
        let (_, last) = Self::cell(SHOTS - 1);
        let middle = (last + CELL.1 + STRIP.1) / 2;
        for (index, &color) in DOTS.iter().enumerate() {
            let x = STRIP.0 / 2 - 20 + 20 * index as u32;
            ring(&mut pixels, STRIP.0, STRIP.1, (x as i32, middle as i32), -1, 5, color);
        }
        Self { pixels }
    }
    /// Where picture `index` (from 0) is.
    pub fn cell(index: usize) -> (u32, u32) {
        (BORDER, BORDER + index as u32 * (CELL.1 + GAP))
    }
    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }
    /// Takes picture `index` from the frame. False if the frame is shorter than its size says.
    pub fn capture(&mut self, index: usize, frame: &Frame, effect: Effect) -> bool {
        let (x, y) = Self::cell(index.min(SHOTS - 1));
        capture(frame, effect, &mut self.pixels, STRIP.0 as usize, x, y)
    }
    /// The whole strip as a JPEG file.
    pub fn jpeg(&self) -> Option<Vec<u8>> {
        jpeg(&self.pixels, STRIP.0 as usize, 0, 0, STRIP.0, STRIP.1)
    }
    /// Picture `index` alone, as a JPEG file.
    pub fn photo_jpeg(&self, index: usize) -> Option<Vec<u8>> {
        let (x, y) = Self::cell(index.min(SHOTS - 1));
        jpeg(&self.pixels, STRIP.0 as usize, x, y, CELL.0, CELL.1)
    }
    /// The strip at the size it shows beside the preview.
    pub fn thumbnail(&self) -> Option<Picture> {
        Picture::from_scaled(STRIP.0, STRIP.1, THUMBNAIL.0, THUMBNAIL.1, |x, y| self.pixels[(y * STRIP.0 + x) as usize])
    }
}

/// A rectangle of 0x00RRGGBB pixels, as the encoder reads it: a row at a time, as YCbCr.
struct Region<'a> {
    pixels: &'a [u32],
    stride: usize,
    x: usize,
    y: usize,
    width: u16,
    height: u16,
}
impl ImageBuffer for Region<'_> {
    fn get_jpeg_color_type(&self) -> JpegColorType {
        JpegColorType::Ycbcr
    }
    fn width(&self) -> u16 {
        self.width
    }
    fn height(&self) -> u16 {
        self.height
    }
    fn fill_buffers(&self, row: u16, buffers: &mut [Vec<u8>; 4]) {
        let start = (self.y + row as usize) * self.stride + self.x;
        for &pixel in &self.pixels[start..start + self.width as usize] {
            let (y, cb, cr) = rgb_to_ycbcr((pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8);
            buffers[0].push(y);
            buffers[1].push(cb);
            buffers[2].push(cr);
        }
    }
}

/// `width` x `height` of a picture `stride` pixels wide, from `x`, `y`, as a baseline JPEG file. It reads the pixels
/// where they are: the encoder holds only 16 rows of its own at a time.
pub fn jpeg(pixels: &[u32], stride: usize, x: u32, y: u32, width: u32, height: u32) -> Option<Vec<u8>> {
    let (x, y) = (x as usize, y as usize);
    if width == 0 || height == 0 || x + width as usize > stride || (y + height as usize) * stride > pixels.len() {
        return None;
    }
    let region = Region { pixels, stride, x, y, width: u16::try_from(width).ok()?, height: u16::try_from(height).ok()? };
    let mut out = Vec::new();
    Encoder::new(&mut out, QUALITY).encode_image(region).ok()?;
    Some(out)
}

/// A JPEG file's width and height, from its frame header; `None` if it has none.
pub fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(..2)? != [0xff, 0xd8] {
        return None;
    }
    let mut at = 2;
    loop {
        let (marker, length) = (*bytes.get(at + 1)?, u16::from_be_bytes([*bytes.get(at + 2)?, *bytes.get(at + 3)?]) as usize);
        if *bytes.get(at)? != 0xff {
            return None;
        }
        // Start of frame: baseline, extended, progressive or lossless; not DHT (C4), JPG (C8) or DAC (CC).
        if (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            let header = bytes.get(at + 5..at + 9)?;
            return Some((u16::from_be_bytes([header[2], header[3]]) as u32, u16::from_be_bytes([header[0], header[1]]) as u32));
        }
        at += 2 + length;
    }
}

/// A filled circle of `color`, clipped to the picture.
/// The pixels within `radius` of (cx, cy) and further than `hole` from it: a disc when `hole` is negative.
fn ring(pixels: &mut [u32], width: u32, height: u32, (cx, cy): (i32, i32), hole: i32, radius: i32, color: u32) {
    for y in (cy - radius).max(0)..(cy + radius + 1).min(height as i32) {
        for x in (cx - radius).max(0)..(cx + radius + 1).min(width as i32) {
            let d = (x - cx) * (x - cx) + (y - cy) * (y - cy);
            if d <= radius * radius && (hole < 0 || d > hole * hole) {
                pixels[(y as u32 * width + x as u32) as usize] = color;
            }
        }
    }
}

fn block(pixels: &mut [u32], width: u32, height: u32, x: i32, y: i32, size: i32, color: u32) {
    for row in y.max(0)..(y + size).min(height as i32) {
        for column in x.max(0)..(x + size).min(width as i32) {
            pixels[(row as u32 * width + column as u32) as usize] = color;
        }
    }
}

/// The countdown's figures, 5 x 7 blocks each, top row first, the leftmost block the highest bit.
const FIGURES: [[u8; 7]; 3] = [
    [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
    [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
    [0b01110, 0b10001, 0b00001, 0b00110, 0b00001, 0b10001, 0b01110],
];

/// A big countdown figure (1, 2 or 3) in the middle of the picture, in white blocks with a shadow.
pub fn draw_count(pixels: &mut [u32], width: u32, height: u32, count: u32) {
    let Some(figure) = FIGURES.get((count as usize).wrapping_sub(1)) else { return };
    let size = (height / 7 * 4 / 7).max(2) as i32;
    let (left, top) = ((width as i32 - 5 * size) / 2, (height as i32 - 7 * size) / 2);
    for (offset, color) in [(size / 6, SHADOW), (0, WHITE)] {
        for (row, bits) in figure.iter().enumerate() {
            for column in 0..5 {
                if bits & (0b10000 >> column) != 0 {
                    block(pixels, width, height, left + column * size + offset, top + row as i32 * size + offset, size, color);
                }
            }
        }
    }
}

/// Four dots along the foot of the picture: a white one for each picture taken, a ring for each still to come.
pub fn draw_progress(pixels: &mut [u32], width: u32, height: u32, taken: usize) {
    let y = height as i32 - 18;
    for index in 0..SHOTS as i32 {
        let x = width as i32 / 2 + (2 * index - (SHOTS as i32 - 1)) * 14;
        // A ring has the shadow on both sides, so it shows on a white picture too.
        let (shadow, white) = if (index as usize) < taken { (-1, -1) } else { (3, 4) };
        ring(pixels, width, height, (x, y), shadow, 8, SHADOW);
        ring(pixels, width, height, (x, y), white, 6, WHITE);
    }
}

/// The flash: all white.
pub fn flash(pixels: &mut [u32]) {
    pixels.fill(WHITE);
}

/// The name of strip number `n`, from 1.
pub fn strip_name(n: u32) -> String {
    format!("Strip {n}.jpg")
}
/// The name of picture `photo` (from 1) of strip `n`, kept on its own.
pub fn photo_name(n: u32, photo: usize) -> String {
    format!("Strip {n} photo {photo}.jpg")
}
/// The number in a strip's name, if it is one.
pub fn strip_number(name: &str) -> Option<u32> {
    let digits = name.strip_prefix("Strip ")?.strip_suffix(".jpg")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}
/// The last strip of these names, if any.
pub fn last_strip<'a>(names: impl IntoIterator<Item = &'a str>) -> Option<u32> {
    names.into_iter().filter_map(strip_number).max()
}

/// What the countdown says when.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The countdown shows this figure.
    Count(u32),
    /// Picture `n` (from 0) is taken now.
    Photo(usize),
}

/// A strip's timing from the press of the button: 3, 2, 1, a second each, then a picture every two seconds.
pub struct Schedule {
    start: u64,
    next: usize,
}
impl Schedule {
    const STEPS: usize = COUNT_FROM as usize + SHOTS;
    pub fn new(now: u64) -> Self {
        Self { start: now, next: 0 }
    }
    fn at(&self, index: usize) -> (u64, Step) {
        let counts = COUNT_FROM as usize;
        if index < counts {
            (self.start + index as u64 * COUNT_NS, Step::Count(COUNT_FROM - index as u32))
        } else {
            let photo = index - counts;
            (self.start + counts as u64 * COUNT_NS + photo as u64 * BETWEEN_NS, Step::Photo(photo))
        }
    }
    /// The next step, once its time has come.
    pub fn due(&mut self, now: u64) -> Option<Step> {
        if self.next >= Self::STEPS {
            return None;
        }
        let (at, step) = self.at(self.next);
        (now >= at).then(|| {
            self.next += 1;
            step
        })
    }
    /// When the next step comes, if one does.
    pub fn next_at(&self) -> Option<u64> {
        (self.next < Self::STEPS).then(|| self.at(self.next).0)
    }
}

/// What the camera is doing, as the window says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Camera {
    Starting,
    Streaming,
    /// This machine has none, or the program wasn't given it.
    None,
    Busy,
    Stopped,
}

/// What the window asks of the program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Start a strip: the button, Space or Enter.
    Start,
    /// Stop the strip under way: Escape.
    Cancel,
}

/// Why a strip wasn't saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    DiskFull,
    NotAllowed,
    /// Anything else, by its code name.
    Other(String),
}
impl Why {
    pub fn message(&self) -> Msg {
        match self {
            Why::DiskFull => m::disk_full(),
            Why::NotAllowed => m::not_allowed(),
            Why::Other(code) => m::failed(code.as_str()),
        }
    }
}

/// The window: the preview and the last strip side by side, the button, the effect and whether each picture is kept
/// too, and a line saying what is happening.
pub struct Booth {
    preview: Id<Image>,
    strip: Id<Image>,
    button: Id<Button>,
    effect: Id<Select>,
    keep: Id<Checkbox>,
    status: Id<Label>,
    camera: Camera,
    shooting: bool,
    requests: Vec<Request>,
    pub closed: bool,
}
impl Booth {
    pub fn build<B: Backend>(ui: &mut Ui<B>) -> Self {
        let root = ui.root();
        let page = ui.add(root, Column::new().padding(12).gap(10));
        let pictures = ui.add(page, Row::new().gap(12));
        let preview = ui.add(pictures, Image::new(m::preview()).fixed_size(PREVIEW.0, PREVIEW.1));
        let strip = ui.add(pictures, Image::new(m::no_strip()).fixed_size(THUMBNAIL.0, THUMBNAIL.1));
        let controls = ui.add(page, Row::new().gap(12));
        let button = ui.add(controls, Button::new(m::take()).default());
        ui.set_min_size(button, 160, 36);
        let names = Effect::ALL.iter().map(|effect| ui.intl().format(&effect.message())).collect();
        let effect = ui.add(controls, Select::new(m::effect(), names));
        ui.update(effect, |select, _| select.set_chosen(Some(0)));
        let keep = ui.add(controls, Checkbox::new(m::keep_photos()));
        let status = ui.add(page, Label::new(m::starting()));
        ui.set_enabled(button, false);
        ui.focus(button);
        Self { preview, strip, button, effect, keep, status, camera: Camera::Starting, shooting: false, requests: Vec::new(), closed: false }
    }
    pub fn take_requests(&mut self) -> Vec<Request> {
        core::mem::take(&mut self.requests)
    }
    pub fn is_shooting(&self) -> bool {
        self.shooting
    }
    fn ready(&self) -> bool {
        self.camera == Camera::Streaming && !self.shooting
    }
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) {
        match event {
            // A select shows what the program says is chosen.
            Event::RowChosen(id, index) if id == self.effect && index < Effect::ALL.len() => {
                ui.update(self.effect, |select, _| select.set_chosen(Some(index)));
            }
            Event::Activated(id) if id == self.button && self.ready() => self.requests.push(Request::Start),
            Event::UnhandledKey { key: Key::Character(' ') | Key::Enter, .. } if self.ready() => self.requests.push(Request::Start),
            Event::UnhandledKey { key: Key::Escape, .. } if self.shooting => self.requests.push(Request::Cancel),
            Event::CloseRequested => self.closed = true,
            _ => {}
        }
    }
    /// The effect chosen.
    pub fn effect<B: Backend>(&self, ui: &Ui<B>) -> Effect {
        let chosen = ui.get(self.effect).and_then(|select| select.chosen()).unwrap_or(0);
        Effect::ALL.get(chosen).copied().unwrap_or_default()
    }
    /// Whether each picture is kept as a file of its own as well.
    pub fn keep_photos<B: Backend>(&self, ui: &Ui<B>) -> bool {
        ui.get(self.keep).is_some_and(|check| check.is_checked())
    }
    fn say<B: Backend>(&mut self, ui: &mut Ui<B>, message: Msg) {
        ui.update(self.status, |label, _| label.set_message(message));
    }
    fn enable<B: Backend>(&mut self, ui: &mut Ui<B>) {
        ui.set_enabled(self.button, self.ready());
    }
    /// What the camera is doing now.
    pub fn camera<B: Backend>(&mut self, ui: &mut Ui<B>, camera: Camera) {
        self.camera = camera;
        if camera != Camera::Streaming {
            self.shooting = false;
            ui.update(self.preview, |image, _| image.set_picture(None));
        }
        let message = match camera {
            Camera::Starting => m::starting(),
            Camera::Streaming => m::ready(),
            Camera::None => m::none(),
            Camera::Busy => m::busy(),
            Camera::Stopped => m::stopped(),
        };
        self.say(ui, message);
        self.enable(ui);
        if camera == Camera::Streaming {
            ui.focus(self.button);
        }
    }
    pub fn show_preview<B: Backend>(&mut self, ui: &mut Ui<B>, picture: Picture) {
        ui.update(self.preview, |image, _| image.set_picture(Some(Arc::new(picture))));
    }
    /// The last strip, at `THUMBNAIL`'s size.
    pub fn show_strip<B: Backend>(&mut self, ui: &mut Ui<B>, picture: Picture) {
        ui.update(self.strip, |image, _| image.set_picture(Some(Arc::new(picture))));
        ui.update(self.button, |button, _| button.set_message(m::take_another()));
    }
    /// A strip has begun: the countdown is on.
    pub fn started<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.shooting = true;
        self.enable(ui);
    }
    pub fn counting<B: Backend>(&mut self, ui: &mut Ui<B>, count: u32) {
        self.say(ui, m::get_ready(count as i64));
    }
    /// Picture `number` (from 1) is being taken.
    pub fn photo<B: Backend>(&mut self, ui: &mut Ui<B>, number: usize) {
        self.say(ui, m::photo(number as i64, SHOTS as i64));
    }
    pub fn cancelled<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.shooting = false;
        self.say(ui, m::cancelled());
        self.enable(ui);
    }
    pub fn saving<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.say(ui, m::saving());
    }
    /// The strip is done; `saved` is its name in the folder, `Err` why it isn't, or `Ok(None)` with no folder to keep
    /// it in.
    pub fn finished<B: Backend>(&mut self, ui: &mut Ui<B>, saved: Result<Option<&str>, &Why>) {
        self.shooting = false;
        let message = match saved {
            Ok(Some(name)) => m::saved(name),
            Ok(None) => m::not_saved(),
            Err(why) => m::cant_save(ui.intl().format(&why.message())),
        };
        self.say(ui, message);
        self.enable(ui);
        ui.focus(self.button);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame of one colour, `height` rows of `stride` bytes.
    fn plain(height: u32, stride: u32, y: u8, cb: u8, cr: u8) -> Vec<u8> {
        let mut bytes = vec![y; (stride * height * 3 / 2) as usize];
        for pair in bytes[(stride * height) as usize..].chunks_exact_mut(2) {
            pair.copy_from_slice(&[cb, cr]);
        }
        bytes
    }

    #[test]
    fn crops_to_four_by_three_in_the_middle() {
        assert_eq!(crop(640, 480), (0, 0, 640, 480));
        assert_eq!(crop(1920, 1080), (240, 0, 1440, 1080));
        assert_eq!(crop(1280, 720), (160, 0, 960, 720));
        assert_eq!(crop(480, 640), (0, 140, 480, 360));
        let (x, y, w, h) = crop(642, 480);
        assert!(x % 2 == 0 && y % 2 == 0 && w % 2 == 0 && h % 2 == 0 && x + w <= 642);
    }

    #[test]
    fn effects() {
        assert_eq!(Effect::Color.apply(0x123456), 0x123456);
        assert_eq!(Effect::BlackAndWhite.apply(0xffffff), 0xffffff);
        let grey = Effect::BlackAndWhite.apply(0xff0000);
        assert!(grey >> 16 == grey & 255 && grey & 255 == grey >> 8 & 255);
        // Sepia: white stays bright, and every colour is warm (red over green over blue).
        let warm = Effect::Sepia.apply(0x4080c0);
        assert!(warm >> 16 > warm >> 8 & 255 && warm >> 8 & 255 > warm & 255, "{warm:06x}");
        assert_eq!(Effect::Sepia.apply(0xffffff) >> 16, 255);
    }

    #[test]
    fn preview_is_mirrored_and_cropped() {
        // 8 x 6 (4:3) with rows of 10 bytes: the left half black, the right white.
        let (width, height, stride) = (8, 6, 10);
        let mut bytes = plain(height, stride, 16, 128, 128);
        for row in 0..height {
            bytes[(row * stride + 4) as usize..(row * stride + 8) as usize].fill(235);
        }
        let frame = Frame { bytes: &bytes, width, height, stride };
        let pixels = preview(&frame, 4, 3, Effect::Color).unwrap();
        // Mirrored: white on the left.
        assert_eq!(&pixels[..4], &[0xffffff, 0xffffff, 0, 0]);
        assert!(preview(&Frame { bytes: &bytes[..20], width, height, stride }, 4, 3, Effect::Color).is_none());
    }

    #[test]
    fn capture_averages_what_each_pixel_covers() {
        // 1280 x 960: four times the cell each way. Every other luma column 16, the rest 235: each pixel's mean is the
        // middle, 125 or 126, a grey; nearest sampling would give black or white.
        let (width, height) = (1280, 960);
        let mut bytes = plain(height, width, 16, 128, 128);
        for row in 0..height {
            for column in (1..width).step_by(2) {
                bytes[(row * width + column) as usize] = 235;
            }
        }
        let mut strip = Strip::new();
        assert!(strip.capture(0, &Frame { bytes: &bytes, width, height, stride: width }, Effect::Color));
        let (x, y) = Strip::cell(0);
        let pixel = strip.pixels()[(y * STRIP.0 + x + 7) as usize];
        assert!((0x7c..=0x82).contains(&(pixel & 255)) && pixel >> 16 == pixel & 255, "{pixel:06x}");
        // A small frame fills the cell too.
        let small = plain(120, 160, 235, 128, 128);
        assert!(strip.capture(3, &Frame { bytes: &small, width: 160, height: 120, stride: 160 }, Effect::Color));
        let (x, y) = Strip::cell(3);
        assert!(strip.pixels()[((y + CELL.1 - 1) * STRIP.0 + x + CELL.0 - 1) as usize] == 0xffffff);
        // The paper is still paper.
        assert_eq!(strip.pixels()[0], PAPER);
    }

    #[test]
    fn strip_geometry() {
        assert_eq!(STRIP, (352, 1056));
        let (_, last) = Strip::cell(SHOTS - 1);
        assert!(last + CELL.1 + 24 <= STRIP.1, "room for the dots");
        assert_eq!(THUMBNAIL.1, PREVIEW.1);
        assert_eq!(THUMBNAIL.0 * STRIP.1, THUMBNAIL.1 * STRIP.0);
    }

    #[test]
    fn jpeg_of_the_strip_and_a_photo() {
        let mut strip = Strip::new();
        let frame = plain(480, 640, 81, 90, 240);
        for index in 0..SHOTS {
            strip.capture(index, &Frame { bytes: &frame, width: 640, height: 480, stride: 640 }, Effect::Color);
        }
        let file = strip.jpeg().unwrap();
        assert_eq!(jpeg_size(&file), Some(STRIP));
        assert!(file.len() < 200_000, "{}", file.len());
        let photo = strip.photo_jpeg(2).unwrap();
        assert_eq!(jpeg_size(&photo), Some(CELL));
        // The toolkit's decoder reads it back, the size asked for.
        let back = oscar_image::decode(&file, THUMBNAIL.0, THUMBNAIL.1).unwrap();
        assert_eq!((back.width(), back.height()), THUMBNAIL);
        // A picture's middle is near the colour it was given (BT.709 red-ish), the paper near the paper.
        let full = oscar_image::decode(&file, STRIP.0, STRIP.1).unwrap();
        let (x, y) = Strip::cell(1);
        let red = full.pixels()[((y + 100) * STRIP.0 + x + 100) as usize];
        assert!(red >> 16 & 255 > 200 && red >> 8 & 255 < 60, "{red:06x}");
        let paper = full.pixels()[5];
        assert!((paper >> 16 & 255).abs_diff(PAPER >> 16 & 255) < 6, "{paper:06x}");
        assert!(jpeg(strip.pixels(), STRIP.0 as usize, 100, 0, 300, 10).is_none());
        assert_eq!(jpeg_size(b"not a jpeg"), None);
    }

    #[test]
    fn names_and_numbers() {
        assert_eq!(strip_name(3), "Strip 3.jpg");
        assert_eq!(photo_name(3, 2), "Strip 3 photo 2.jpg");
        assert_eq!(strip_number("Strip 12.jpg"), Some(12));
        for not in ["Strip .jpg", "Strip 1 photo 2.jpg", "strip 1.jpg", "Strip -1.jpg", "Strip 1.jpg.saving", ".Strip 1.jpg.saving"] {
            assert_eq!(strip_number(not), None, "{not}");
        }
        assert_eq!(last_strip(["Strip 2.jpg", "Strip 10.jpg", "Strip 10 photo 1.jpg", "notes.txt"]), Some(10));
        assert_eq!(last_strip([]), None);
    }

    #[test]
    fn schedule_counts_then_takes_four_two_seconds_apart() {
        let mut s = Schedule::new(1_000);
        assert_eq!(s.due(1_000), Some(Step::Count(3)));
        assert_eq!(s.due(1_000), None);
        assert_eq!(s.next_at(), Some(1_000 + COUNT_NS));
        let mut steps = Vec::new();
        let mut now = 1_000;
        while let Some(at) = s.next_at() {
            now = at;
            while let Some(step) = s.due(now) {
                steps.push((now - 1_000, step));
            }
        }
        assert_eq!(steps, [
            (COUNT_NS, Step::Count(2)),
            (2 * COUNT_NS, Step::Count(1)),
            (3 * COUNT_NS, Step::Photo(0)),
            (3 * COUNT_NS + BETWEEN_NS, Step::Photo(1)),
            (3 * COUNT_NS + 2 * BETWEEN_NS, Step::Photo(2)),
            (3 * COUNT_NS + 3 * BETWEEN_NS, Step::Photo(3)),
        ]);
        assert_eq!(s.due(now + 100 * COUNT_NS), None);
        // A late look takes the steps one at a time, in order.
        let mut late = Schedule::new(0);
        assert_eq!(late.due(10 * COUNT_NS), Some(Step::Count(3)));
        assert_eq!(late.due(10 * COUNT_NS), Some(Step::Count(2)));
    }

    #[test]
    fn overlays_stay_inside() {
        let (w, h) = PREVIEW;
        let mut pixels = vec![0x123456; (w * h) as usize];
        for count in 0..5 {
            draw_count(&mut pixels, w, h, count);
        }
        draw_progress(&mut pixels, w, h, 2);
        assert!(pixels.contains(&WHITE));
        // The middles of the dots: white for the two taken, the picture through the rings of the two to come.
        let mut plain = vec![0x123456; (w * h) as usize];
        draw_progress(&mut plain, w, h, 2);
        let middles: Vec<u32> = (0..SHOTS as i32)
            .map(|i| plain[((h as i32 - 18) * w as i32 + w as i32 / 2 + (2 * i - (SHOTS as i32 - 1)) * 14) as usize])
            .collect();
        assert_eq!(middles, [WHITE, WHITE, 0x123456, 0x123456]);
        assert_eq!(pixels[0], 0x123456);
        // A tiny picture takes them without a fault.
        let mut tiny = vec![0; 4];
        draw_count(&mut tiny, 2, 2, 3);
        draw_progress(&mut tiny, 2, 2, 4);
        flash(&mut tiny);
        assert_eq!(tiny, [WHITE; 4]);
    }
}
