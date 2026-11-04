//! Reading pictures that come from outside. Every image here is made by the test.
use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
use oscar_webb3::image::{KEPT_HEIGHT, KEPT_WIDTH, MAX_FILE, decode, readable};

fn png_of(width: u32, height: u32, color: png::ColorType, depth: png::BitDepth, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(color);
    encoder.set_depth(depth);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(data).unwrap();
    writer.finish().unwrap();
    out
}
fn rgb(width: u32, height: u32, value: [u8; 3]) -> Vec<u8> {
    value.iter().copied().cycle().take((width * height * 3) as usize).collect()
}
fn jpeg_of(width: u16, height: u16, value: [u8; 3], progressive: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = Encoder::new(&mut out, 95);
    encoder.set_progressive(progressive);
    encoder.set_sampling_factor(SamplingFactor::F_2_2);
    encoder.encode(&rgb(width.into(), height.into(), value), width, height, ColorType::Rgb).unwrap();
    out
}
fn close(a: u32, b: u32) -> bool {
    [0, 8, 16].iter().all(|s| ((a >> s & 255) as i32 - (b >> s & 255) as i32).abs() <= 6)
}

#[test]
fn every_kind_of_png_reads_to_the_same_colors() {
    let cases: Vec<Vec<u8>> = vec![
        png_of(2, 1, png::ColorType::Rgb, png::BitDepth::Eight, &[255, 0, 0, 0, 0, 255]),
        png_of(2, 1, png::ColorType::Rgba, png::BitDepth::Eight, &[255, 0, 0, 255, 0, 0, 255, 255]),
        png_of(2, 1, png::ColorType::Rgb, png::BitDepth::Sixteen, &[255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255]),
    ];
    for bytes in &cases {
        let picture = decode(bytes).unwrap();
        assert_eq!((picture.width(), picture.height()), (2, 1));
        assert_eq!(picture.pixels(), [0xff0000, 0x0000ff]);
    }
    let gray = decode(&png_of(1, 1, png::ColorType::Grayscale, png::BitDepth::Eight, &[128])).unwrap();
    assert_eq!(gray.pixels(), [0x808080]);
    let low = decode(&png_of(8, 1, png::ColorType::Grayscale, png::BitDepth::One, &[0b1000_0000])).unwrap();
    assert_eq!(low.pixels()[0], 0xffffff);
    assert_eq!(low.pixels()[1], 0);
}

#[test]
fn a_palette_expands() {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, 2, 1);
    encoder.set_color(png::ColorType::Indexed);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_palette(vec![10, 20, 30, 40, 50, 60]);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[1, 0]).unwrap();
    writer.finish().unwrap();
    assert_eq!(decode(&out).unwrap().pixels(), [0x28323c, 0x0a141e]);
}

#[test]
fn transparency_shows_over_white() {
    let clear = decode(&png_of(1, 1, png::ColorType::Rgba, png::BitDepth::Eight, &[255, 0, 0, 0])).unwrap();
    assert_eq!(clear.pixels(), [0xffffff]);
    let half = decode(&png_of(1, 1, png::ColorType::GrayscaleAlpha, png::BitDepth::Eight, &[0, 128])).unwrap();
    assert!(close(half.pixels()[0], 0x7f7f7f));
}

#[test]
fn jpegs_read_baseline_and_progressive() {
    for progressive in [false, true] {
        let picture = decode(&jpeg_of(32, 16, [200, 40, 20], progressive)).unwrap();
        assert_eq!((picture.width(), picture.height()), (32, 16));
        assert!(picture.pixels().iter().all(|p| close(*p, 0xc82814)), "{:x}", picture.pixels()[0]);
    }
    let mut gray = Vec::new();
    Encoder::new(&mut gray, 95).encode(&[90; 64], 8, 8, ColorType::Luma).unwrap();
    assert!(close(decode(&gray).unwrap().pixels()[0], 0x5a5a5a));
}

#[test]
fn a_print_jpeg_shows_by_name() {
    let mut cmyk = Vec::new();
    Encoder::new(&mut cmyk, 90).encode(&[10; 256], 8, 8, ColorType::Cmyk).unwrap();
    assert!(decode(&cmyk).is_none());
}

#[test]
fn only_a_thumbnails_worth_is_kept() {
    let wide = decode(&png_of(4000, 100, png::ColorType::Rgb, png::BitDepth::Eight, &rgb(4000, 100, [1, 2, 3]))).unwrap();
    assert_eq!((wide.width(), wide.height()), (KEPT_WIDTH, 16));
    let tall = decode(&jpeg_of(600, 3000, [50, 50, 50], false)).unwrap();
    assert_eq!((tall.width(), tall.height()), (96, KEPT_HEIGHT));
}

#[test]
fn only_what_it_says_it_reads_is_fetched() {
    assert!(readable("image/png") && readable("image/jpeg"));
    assert!(!readable("image/webp") && !readable("image/gif") && !readable("text/html"));
}

#[test]
fn it_goes_by_the_bytes_not_the_name() {
    assert!(decode(b"").is_none());
    assert!(decode(b"GIF89a").is_none());
    assert!(decode(b"RIFF....WEBP").is_none());
    assert!(decode(b"\x89PNG\r\n\x1a\n").is_none());
    assert!(decode(&[0xff, 0xd8]).is_none());
    assert!(decode(&vec![0; MAX_FILE + 1]).is_none());
}

/// Changes a seed's bytes at random. A seed is small, so this reaches its headers and tables, and
/// nothing may panic or come back bigger than promised.
#[test]
fn nothing_in_a_file_can_break_it() {
    let seeds = [
        png_of(16, 16, png::ColorType::Rgb, png::BitDepth::Eight, &rgb(16, 16, [9, 8, 7])),
        png_of(9, 9, png::ColorType::Grayscale, png::BitDepth::Two, &[0x1b; 27]),
        jpeg_of(16, 16, [9, 8, 7], false),
        jpeg_of(16, 16, [9, 8, 7], true),
    ];
    let mut state = 0x853c_49e6_748f_ea9bu64;
    let mut next = move |limit: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % limit.max(1) as u64) as usize
    };
    let rounds: usize = std::env::var("IMAGE_FUZZ_ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(20_000);
    let mut read = 0;
    for _ in 0..rounds {
        let mut bytes = seeds[next(seeds.len())].clone();
        match next(4) {
            0 => bytes.truncate(next(bytes.len())),
            1 => {
                let at = next(bytes.len());
                bytes.insert(at, next(256) as u8);
            }
            _ => {
                for _ in 0..=next(6) {
                    let at = next(bytes.len());
                    bytes[at] = next(256) as u8;
                }
            }
        }
        if let Some(picture) = decode(&bytes) {
            assert!(picture.width() <= KEPT_WIDTH && picture.height() <= KEPT_HEIGHT);
            read += 1;
        }
    }
    assert!(read > 0, "some still read");
}
