//! The Camera program's messages and its conversion from the camera's NV12 frames to window pixels.
#![cfg_attr(not(test), no_std)]
extern crate alloc;
use alloc::{vec, vec::Vec};

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub const WIDTH: u32 = 640;
pub const HEIGHT: u32 = 400;
/// The preview's size in window pixels: 16:9, with room for nothing else.
pub const PREVIEW: (u32, u32) = (640, 360);

/// One pixel, 0x00RRGGBB, from full-range-clamped BT.709 video-range Y, Cb, Cr.
pub fn rgb(y: u8, cb: u8, cr: u8) -> u32 {
    let (y, cb, cr) = ((y as i32 - 16) * 298, cb as i32 - 128, cr as i32 - 128);
    let clamp = |value: i32| ((value + 128) >> 8).clamp(0, 255) as u32;
    clamp(y + 459 * cr) << 16 | clamp(y - 55 * cb - 136 * cr) << 8 | clamp(y + 541 * cb)
}

/// An NV12 frame of `width` x `height` with rows of `stride` bytes, as `out_width` x `out_height` pixels,
/// each taken from the nearest sample. `None` if the frame is shorter than its size says.
pub fn preview(frame: &[u8], width: u32, height: u32, stride: u32, out_width: u32, out_height: u32) -> Option<Vec<u32>> {
    let (width, height, stride) = (width as usize, height as usize, stride as usize);
    let (out_width, out_height) = (out_width as usize, out_height as usize);
    if width < 2 || height < 2 || stride < width || out_width == 0 || out_height == 0 || frame.len() < stride * height * 3 / 2 {
        return None;
    }
    let (luma, chroma) = frame.split_at(stride * height);
    let mut pixels = vec![0; out_width * out_height];
    for (row, line) in pixels.chunks_exact_mut(out_width).enumerate() {
        let y = row * height / out_height;
        let (luma, chroma) = (&luma[y * stride..], &chroma[y / 2 * stride..]);
        for (column, pixel) in line.iter_mut().enumerate() {
            let x = column * width / out_width;
            *pixel = rgb(luma[x], chroma[x & !1], chroma[x | 1]);
        }
    }
    Some(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn video_range_grey_white_black_and_primaries() {
        assert_eq!(rgb(16, 128, 128), 0x000000);
        assert_eq!(rgb(235, 128, 128), 0xffffff);
        assert_eq!(rgb(126, 128, 128), 0x808080);
        // BT.709 red, video range: Y 63, Cb 102, Cr 240.
        let red = rgb(63, 102, 240);
        assert!(red >> 16 >= 0xfc && red >> 8 & 0xff <= 3 && red & 0xff <= 3, "{red:06x}");
        let blue = rgb(32, 240, 118);
        assert!(blue & 0xff >= 0xfc && blue >> 16 <= 3 && blue >> 8 & 0xff <= 3, "{blue:06x}");
    }
    #[test]
    fn preview_takes_nearest_samples_and_checks_length() {
        // 4x2 luma with stride 8; one chroma row.
        let mut frame = vec![0u8; 8 * 3];
        frame[..4].copy_from_slice(&[16, 235, 16, 235]);
        frame[8..12].copy_from_slice(&[235, 16, 235, 16]);
        frame[16..20].copy_from_slice(&[128, 128, 128, 128]);
        assert_eq!(preview(&frame, 4, 2, 8, 2, 2).unwrap(), [0, 0, 0xffffff, 0xffffff]);
        assert_eq!(preview(&frame, 4, 2, 8, 4, 1).unwrap(), [0, 0xffffff, 0, 0xffffff]);
        assert!(preview(&frame[..20], 4, 2, 8, 2, 2).is_none());
    }
}
