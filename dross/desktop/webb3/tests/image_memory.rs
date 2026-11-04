//! What reading a hostile picture costs in memory, measured. It's a test binary of its own so that
//! nothing else allocates while it counts.
use oscar_webb3::image::{MAX_DECODED, decode};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
        PEAK.fetch_max(live, Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(at, layout) }
    }
}
#[global_allocator]
static COUNTING: Counting = Counting;

/// What a decoder holds besides the pixels, such as its tables.
const SLACK: usize = 2 << 20;

fn crc(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { crc >> 1 ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}
fn chunk(out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut body = name.to_vec();
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc(&body).to_be_bytes());
}
/// A PNG that only claims to be this big.
fn png_claiming(width: u32, height: u32) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"IDAT", &[0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]);
    chunk(&mut out, b"IEND", &[]);
    out
}
/// A baseline JPEG header that only claims to be this big.
fn jpeg_claiming(width: u16, height: u16) -> Vec<u8> {
    let mut out = vec![0xff, 0xd8, 0xff, 0xc0, 0, 17, 8];
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&[3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0, 0xff, 0xda, 0, 12, 3, 1, 0, 2, 0, 3, 0, 0, 63, 0, 0, 0xff, 0xd9]);
    out
}
/// A real PNG of this many pixels, of nothing, which compresses to almost nothing.
fn bomb(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&vec![0; width as usize * height as usize * 4]).unwrap();
    writer.finish().unwrap();
    out
}
fn peak_of(bytes: &[u8]) -> (bool, usize) {
    let before = LIVE.load(Relaxed);
    PEAK.store(before, Relaxed);
    let shown = decode(bytes).is_some();
    (shown, PEAK.load(Relaxed) - before)
}

#[test]
fn a_file_is_never_allowed_more_memory_than_the_limit() {
    // Claims past the limit are refused from their headers.
    for (width, height) in [(u32::MAX, u32::MAX), (100_000, 100_000), (65_535, 65_535), (26_000, 1000), (0, 5)] {
        let (shown, peak) = peak_of(&png_claiming(width, height));
        assert!(!shown && peak < 1 << 20, "{width}x{height}: {peak}");
    }
    for (width, height) in [(65_535, 65_535), (26_000, 1000), (0, 5)] {
        let (shown, peak) = peak_of(&jpeg_claiming(width, height));
        assert!(!shown && peak < 1 << 20, "{width}x{height}: {peak}");
    }
    // A real one past the limit is just as cheap, though it's small on the wire.
    let over = bomb(5500, 5000);
    let (shown, peak) = peak_of(&over);
    assert!(!shown && peak < 1 << 20, "{peak}");
    // One at the limit uses what was promised, and no more.
    let at = bomb(5000, 5000);
    let (shown, peak) = peak_of(&at);
    assert!(shown);
    assert!(peak <= MAX_DECODED + SLACK, "{}", peak >> 20);
    // What's kept of it is small.
    let before = LIVE.load(Relaxed);
    let kept = decode(&at).unwrap();
    assert!(LIVE.load(Relaxed) - before <= 2 << 20);
    drop(kept);
    // JPEGs, whose decoder holds more for each pixel, the most for a progressive one.
    use jpeg_encoder::SamplingFactor::{F_1_1, F_2_2};
    for (shows, progressive, sampling, width, height) in [
        (true, false, F_1_1, 6000u16, 6000u16),
        (true, false, F_2_2, 6000, 6000),
        (true, true, F_1_1, 4000, 4000),
        (true, true, F_2_2, 4000, 4000),
        (false, false, F_1_1, 7500, 7500),
        (false, true, F_1_1, 4000, 6000),
    ] {
        let (w, h) = (width as usize, height as usize);
        let mut bytes = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut bytes, 50);
        encoder.set_progressive(progressive);
        encoder.set_sampling_factor(sampling);
        encoder.encode(&vec![80; w * h * 3], width, height, jpeg_encoder::ColorType::Rgb).unwrap();
        let (shown, peak) = peak_of(&bytes);
        eprintln!("jpeg {width}x{height}, progressive {progressive}, {sampling:?}: shown {shown}, peak {} MiB", peak >> 20);
        assert_eq!(shown, shows);
        assert!(peak <= MAX_DECODED + SLACK, "{}", peak >> 20);
    }
}
