//! Pictures from outside, decoded under limits. What comes back is small enough to keep: only what
//! a thumbnail can show. Anything this can't read, or won't, is `None`, and its name shows instead.
use alloc::vec::Vec;
use oscar_ui::widgets::{Picture, THUMB_HEIGHT, THUMB_WIDTH, fit};
use zune_core::{bit_depth::BitDepth, bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
use zune_jpeg::JpegDecoder;
use zune_png::PngDecoder;

/// The most memory one decode may use: a 5000x5000 PNG, a 7000x7000 JPEG or a 4400x4400 progressive one.
/// One picture is decoded at a time, so this is also what all of them can use together.
pub const MAX_DECODED: usize = 192 << 20;
/// The largest encoded file fetched.
pub const MAX_FILE: usize = 16 << 20;
/// How large a picture is kept: a thumbnail at twice the density.
pub const KEPT_WIDTH: u32 = THUMB_WIDTH * 2;
pub const KEPT_HEIGHT: u32 = THUMB_HEIGHT * 2;

// Bytes the decoders hold for each pixel, at most, measured in tests/image_memory.rs: a PNG's inflated data and its
// output, a JPEG's planes and output, and a progressive one's coefficients as well.
const PNG_HELD: u64 = 8;
const PNG_16_BIT_HELD: u64 = 16;
const JPEG_HELD: u64 = 4;
const JPEG_PROGRESSIVE_HELD: u64 = 10;

/// Whether it's a format this reads, from what the server says it is.
pub fn readable(media_type: &str) -> bool {
    matches!(media_type, "image/png" | "image/jpeg")
}

/// Whether an image fits the limit, at this many bytes of memory for each pixel.
fn allowed(width: u32, height: u32, bytes_per_pixel: u64) -> bool {
    width != 0 && height != 0 && u64::from(width) * u64::from(height) * bytes_per_pixel <= MAX_DECODED as u64
}

/// A pixel over white, as the web client shows pictures with transparency.
fn over_white(red: u8, green: u8, blue: u8, alpha: u8) -> u32 {
    let (a, inverse) = (u32::from(alpha), 255 - u32::from(alpha));
    let mix = |c: u8| (u32::from(c) * a + 255 * inverse) / 255;
    mix(red) << 16 | mix(green) << 8 | mix(blue)
}

/// Keeps a decoded image at thumbnail size. `channels` is 1 gray, 2 gray and alpha, 3 RGB or 4 RGBA.
fn kept(data: &[u8], width: u32, height: u32, channels: usize) -> Option<Picture> {
    let line = width as usize * channels;
    if data.len() < line.checked_mul(height as usize)? {
        return None;
    }
    let (w, h) = fit(width, height, KEPT_WIDTH, KEPT_HEIGHT);
    Picture::from_scaled(width, height, w, h, |x, y| {
        let at = y as usize * line + x as usize * channels;
        let p = &data[at..at + channels];
        match channels {
            1 => over_white(p[0], p[0], p[0], 255),
            2 => over_white(p[0], p[0], p[0], p[1]),
            3 => over_white(p[0], p[1], p[2], 255),
            _ => over_white(p[0], p[1], p[2], p[3]),
        }
    })
}

/// Room for what a decode will use, or `None`. The decoders' own allocations can't fail politely, and a program
/// is out of memory when its budget is, so this asks first. One picture is decoded at a time.
fn room_for(bytes: u64) -> Option<()> {
    let mut room: Vec<u8> = Vec::new();
    room.try_reserve_exact(usize::try_from(bytes).ok()?).ok()
}

fn png(bytes: &[u8]) -> Option<Picture> {
    let options = DecoderOptions::new_safe().png_set_strip_to_8bit(true).png_set_decode_animated(false);
    let mut decoder = PngDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().ok()?;
    let (width, height) = decoder.dimensions()?;
    let (width, height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
    let held = if decoder.depth()? == BitDepth::Sixteen { PNG_16_BIT_HELD } else { PNG_HELD };
    if !allowed(width, height, held) {
        return None;
    }
    room_for(u64::from(width) * u64::from(height) * held)?;
    let channels = decoder.colorspace()?.num_components();
    // An animated one shows its first frame.
    let data = decoder.decode_raw().ok()?;
    kept(&data, width, height, channels)
}

fn jpeg(bytes: &[u8]) -> Option<Picture> {
    let options = DecoderOptions::new_safe().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().ok()?;
    let info = decoder.info()?;
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    // Print files, not screenshots.
    if matches!(decoder.input_colorspace()?, ColorSpace::CMYK | ColorSpace::YCCK) {
        return None;
    }
    let held = if info.sof.is_progressive() { JPEG_PROGRESSIVE_HELD } else { JPEG_HELD };
    if !allowed(width, height, held) {
        return None;
    }
    room_for(u64::from(width) * u64::from(height) * held)?;
    let data = decoder.decode().ok()?;
    kept(&data, width, height, 3)
}

/// Reads a picture by what its bytes are, not what it was called.
pub fn decode(bytes: &[u8]) -> Option<Picture> {
    if bytes.len() > MAX_FILE {
        return None;
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(bytes)
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        jpeg(bytes)
    } else {
        None
    }
}
