//! Pictures from outside, decoded under limits. What comes back is small enough to keep: only what
//! a thumbnail can show. Anything this can't read, or won't, is `None`, and its name shows instead.
use oscar_ui::widgets::{Picture, THUMB_HEIGHT, THUMB_WIDTH, fit};

/// The most memory one decode may use: a 6K screenshot with alpha, a 5K JPEG or a progressive 4K one.
/// One picture is decoded at a time, so this is also what all of them can use together.
pub const MAX_DECODED: usize = 96 << 20;
/// The largest encoded file fetched.
pub const MAX_FILE: usize = 16 << 20;
/// How large a picture is kept: a thumbnail at twice the density.
pub const KEPT_WIDTH: u32 = THUMB_WIDTH * 2;
pub const KEPT_HEIGHT: u32 = THUMB_HEIGHT * 2;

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

fn png(bytes: &[u8]) -> Option<Picture> {
    let mut decoder = png::Decoder::new_with_limits(bytes, png::Limits { bytes: MAX_DECODED });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = reader.info().size();
    if !allowed(width, height, 4) {
        return None;
    }
    let size = reader.output_buffer_size();
    if size > MAX_DECODED {
        return None;
    }
    let mut data = vec![0; size];
    // An animated one shows its first frame.
    let frame = reader.next_frame(&mut data).ok()?;
    let channels = frame.color_type.samples();
    kept(&data[..frame.buffer_size().min(size)], frame.width, frame.height, channels)
}

fn jpeg(bytes: &[u8]) -> Option<Picture> {
    let mut decoder = jpeg_decoder::Decoder::new(bytes);
    decoder.set_max_decoding_buffer_size(MAX_DECODED);
    decoder.read_info().ok()?;
    let info = decoder.info()?;
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    // Measured in tests/image_memory.rs: the decoder holds each plane and then the result, and for a
    // progressive file each plane's coefficients as well, in two bytes each.
    let planes = info.pixel_format.pixel_bytes() as u64;
    let held = if info.coding_process == jpeg_decoder::CodingProcess::DctProgressive { planes * 4 } else { planes * 2 };
    if !allowed(width, height, held) {
        return None;
    }
    let data = decoder.decode().ok()?;
    match info.pixel_format {
        jpeg_decoder::PixelFormat::L8 => kept(&data, width, height, 1),
        jpeg_decoder::PixelFormat::RGB24 => kept(&data, width, height, 3),
        // Big-endian: the high bytes are every other one.
        jpeg_decoder::PixelFormat::L16 => {
            let high: Vec<u8> = data.iter().step_by(2).copied().collect();
            kept(&high, width, height, 1)
        }
        // Print files, not screenshots.
        jpeg_decoder::PixelFormat::CMYK32 => None,
    }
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
