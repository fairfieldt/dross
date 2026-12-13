// SPDX-License-Identifier: GPL-2.0-only
//! Anti-aliased 416x416 round-AMOLED 2D renderer (`XRGB8888` pixel surface).

use alloc::{vec, vec::Vec};
use core::f32::consts::{FRAC_PI_2, PI, TAU};
use noto_sans_mono_bitmap::{FontWeight, RasterHeight, get_raster, get_raster_width};

use crate::math::{atan2_f32, sin_cos_f32, sqrt_f32};

pub const WATCH_SIZE: usize = 416;
pub const WATCH_CENTER: f32 = 208.0;
pub const WATCH_RADIUS: f32 = 207.0;

#[inline]
pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

#[inline]
pub fn blend_pixel(dst: u32, src: u32, alpha: u8) -> u32 {
    if alpha == 0 {
        return dst;
    }
    if alpha == 255 {
        return src;
    }
    let a = alpha as u32;
    let ia = 255 - a;
    let r = (((src >> 16) & 0xff) * a + ((dst >> 16) & 0xff) * ia + 127) / 255;
    let g = (((src >> 8) & 0xff) * a + ((dst >> 8) & 0xff) * ia + 127) / 255;
    let b = ((src & 0xff) * a + (dst & 0xff) * ia + 127) / 255;
    (r << 16) | (g << 8) | b
}

/// 416x416 XRGB8888 offscreen surface for flicker-free watch rendering.
pub struct Surface {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
}

impl Surface {
    pub fn new(width: usize, height: usize) -> Self {
        Self { width, height, pixels: vec![0u32; width * height] }
    }

    pub fn clear(&mut self, color: u32) {
        self.pixels.fill(color);
    }

    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, color: u32, alpha: u8) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let idx = (y as usize) * self.width + (x as usize);
        self.pixels[idx] = blend_pixel(self.pixels[idx], color, alpha);
    }

    #[inline]
    pub fn set(&mut self, x: i32, y: i32, color: u32) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        self.pixels[(y as usize) * self.width + (x as usize)] = color;
    }

    /// Anti-aliased filled circle with optional alpha (`0..=255`).
    pub fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, color: u32, alpha: u8) {
        if radius <= 0.0 || alpha == 0 {
            return;
        }
        let x0 = ((cx - radius - 1.5) as i32).max(0);
        let x1 = ((cx + radius + 1.5) as i32).min(self.width as i32 - 1);
        let y0 = ((cy - radius - 1.5) as i32).max(0);
        let y1 = ((cy + radius + 1.5) as i32).min(self.height as i32 - 1);
        let outer2 = (radius + 1.0) * (radius + 1.0);
        let inner = (radius - 1.0).max(0.0);
        let inner2 = inner * inner;
        for y in y0..=y1 {
            let dy = (y as f32 + 0.5) - cy;
            let dy2 = dy * dy;
            let row = (y as usize) * self.width;
            for x in x0..=x1 {
                let dx = (x as f32 + 0.5) - cx;
                let d2 = dx * dx + dy2;
                if d2 <= inner2 {
                    if alpha == 255 {
                        self.pixels[row + x as usize] = color;
                    } else {
                        self.pixels[row + x as usize] = blend_pixel(self.pixels[row + x as usize], color, alpha);
                    }
                } else if d2 < outer2 {
                    let dist = sqrt_f32(d2);
                    let cov = ((radius + 0.5 - dist).clamp(0.0, 1.0) * (alpha as f32)) as u8;
                    if cov > 0 {
                        self.pixels[row + x as usize] = blend_pixel(self.pixels[row + x as usize], color, cov);
                    }
                }
            }
        }
    }

    /// Anti-aliased circular ring stroke centered at `(cx, cy)`.
    pub fn stroke_circle(&mut self, cx: f32, cy: f32, radius: f32, thickness: f32, color: u32, alpha: u8) {
        let half = thickness * 0.5;
        let r_out = radius + half;
        let r_in = (radius - half).max(0.0);
        let x0 = ((cx - r_out - 1.5) as i32).max(0);
        let x1 = ((cx + r_out + 1.5) as i32).min(self.width as i32 - 1);
        let y0 = ((cy - r_out - 1.5) as i32).max(0);
        let y1 = ((cy + r_out + 1.5) as i32).min(self.height as i32 - 1);
        let out_hi2 = (r_out + 1.0) * (r_out + 1.0);
        let in_lo = (r_in - 1.0).max(0.0);
        let in_lo2 = in_lo * in_lo;
        for y in y0..=y1 {
            let dy = (y as f32 + 0.5) - cy;
            let dy2 = dy * dy;
            let row = (y as usize) * self.width;
            for x in x0..=x1 {
                let dx = (x as f32 + 0.5) - cx;
                let d2 = dx * dx + dy2;
                if d2 > out_hi2 || d2 < in_lo2 {
                    continue;
                }
                let d = sqrt_f32(d2);
                let edge = half - (d - radius).abs();
                let cov = ((edge + 0.5).clamp(0.0, 1.0) * (alpha as f32)) as u8;
                if cov > 0 {
                    self.pixels[row + x as usize] = blend_pixel(self.pixels[row + x as usize], color, cov);
                }
            }
        }
    }

    /// Anti-aliased circular arc from `start_deg` clockwise by `sweep_deg` (0 deg = 12 o'clock).
    pub fn stroke_arc(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        thickness: f32,
        start_deg: f32,
        sweep_deg: f32,
        color: u32,
    ) {
        if sweep_deg <= 0.2 {
            return;
        }
        if sweep_deg >= 359.8 {
            self.stroke_circle(cx, cy, radius, thickness, color, 255);
            return;
        }
        let half = thickness * 0.5;
        let r_out = radius + half;
        let r_in = (radius - half).max(0.0);
        let x0 = ((cx - r_out - 1.5) as i32).max(0);
        let x1 = ((cx + r_out + 1.5) as i32).min(self.width as i32 - 1);
        let y0 = ((cy - r_out - 1.5) as i32).max(0);
        let y1 = ((cy + r_out + 1.5) as i32).min(self.height as i32 - 1);
        let out_hi2 = (r_out + 1.0) * (r_out + 1.0);
        let in_lo = (r_in - 1.0).max(0.0);
        let in_lo2 = in_lo * in_lo;
        let start_rad = (start_deg % 360.0 + 360.0) % 360.0 * (PI / 180.0);
        let sweep_rad = sweep_deg.clamp(0.0, 360.0) * (PI / 180.0);

        for y in y0..=y1 {
            let dy = (y as f32 + 0.5) - cy;
            let dy2 = dy * dy;
            let row = (y as usize) * self.width;
            for x in x0..=x1 {
                let dx = (x as f32 + 0.5) - cx;
                let d2 = dx * dx + dy2;
                if d2 > out_hi2 || d2 < in_lo2 {
                    continue;
                }
                // Angle clockwise from 12 o'clock (0..TAU)
                let mut ang = atan2_f32(dx, -dy);
                if ang < 0.0 {
                    ang += TAU;
                }
                let mut rel = ang - start_rad;
                if rel < 0.0 {
                    rel += TAU;
                }
                if rel <= sweep_rad {
                    let d = sqrt_f32(d2);
                    let edge = half - (d - radius).abs();
                    let cov = ((edge + 0.5).clamp(0.0, 1.0) * 255.0) as u8;
                    if cov > 0 {
                        self.pixels[row + x as usize] = blend_pixel(self.pixels[row + x as usize], color, cov);
                    }
                }
            }
        }
        // Rounded endcaps
        let (s0, c0) = sin_cos_f32(start_rad);
        let (s1, c1) = sin_cos_f32(start_rad + sweep_rad);
        self.fill_circle(cx + radius * s0, cy - radius * c0, half, color, 255);
        self.fill_circle(cx + radius * s1, cy - radius * c1, half, color, 255);
    }

    /// Anti-aliased thick line segment with rounded ends (ideal for watch hands and vector icons).
    pub fn draw_capsule(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, radius: f32, color: u32, alpha: u8) {
        let min_x = (x0.min(x1) - radius - 1.5) as i32;
        let max_x = (x0.max(x1) + radius + 1.5) as i32;
        let min_y = (y0.min(y1) - radius - 1.5) as i32;
        let max_y = (y0.max(y1) + radius + 1.5) as i32;
        let sx = min_x.max(0);
        let ex = max_x.min(self.width as i32 - 1);
        let sy = min_y.max(0);
        let ey = max_y.min(self.height as i32 - 1);
        let vx = x1 - x0;
        let vy = y1 - y0;
        let len2 = vx * vx + vy * vy;
        let outer2 = (radius + 1.0) * (radius + 1.0);

        for y in sy..=ey {
            let py = y as f32 + 0.5;
            let row = (y as usize) * self.width;
            for x in sx..=ex {
                let px = x as f32 + 0.5;
                let t = if len2 > 1e-4 {
                    (((px - x0) * vx + (py - y0) * vy) / len2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let dx = px - (x0 + t * vx);
                let dy = py - (y0 + t * vy);
                let d2 = dx * dx + dy * dy;
                if d2 < outer2 {
                    let dist = sqrt_f32(d2);
                    let cov = ((radius + 0.5 - dist).clamp(0.0, 1.0) * (alpha as f32)) as u8;
                    if cov > 0 {
                        self.pixels[row + x as usize] = blend_pixel(self.pixels[row + x as usize], color, cov);
                    }
                }
            }
        }
    }

    /// Anti-aliased filled rounded rectangle / pill button.
    pub fn fill_rounded_rect(&mut self, x: i32, y: i32, w: i32, h: i32, r: f32, color: u32, alpha: u8) {
        if w <= 0 || h <= 0 || alpha == 0 {
            return;
        }
        let r = r.min(w as f32 * 0.5).min(h as f32 * 0.5);
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w - 1).min(self.width as i32 - 1);
        let y1 = (y + h - 1).min(self.height as i32 - 1);
        let cx0 = x as f32 + r;
        let cy0 = y as f32 + r;
        let cx1 = (x + w) as f32 - r;
        let cy1 = (y + h) as f32 - r;

        for py in y0..=y1 {
            let fy = py as f32 + 0.5;
            let dy = if fy < cy0 {
                cy0 - fy
            } else if fy > cy1 {
                fy - cy1
            } else {
                0.0
            };
            let row = (py as usize) * self.width;
            for px in x0..=x1 {
                let fx = px as f32 + 0.5;
                let dx = if fx < cx0 {
                    cx0 - fx
                } else if fx > cx1 {
                    fx - cx1
                } else {
                    0.0
                };
                let cov = if dx == 0.0 || dy == 0.0 {
                    alpha
                } else {
                    let d = sqrt_f32(dx * dx + dy * dy);
                    ((r + 0.5 - d).clamp(0.0, 1.0) * (alpha as f32)) as u8
                };
                if cov > 0 {
                    self.pixels[row + px as usize] = blend_pixel(self.pixels[row + px as usize], color, cov);
                }
            }
        }
    }

    /// Crisp anti-aliased monospace text drawn at `(x, y)` top-left.
    pub fn text(&mut self, x: i32, y: i32, s: &str, height: RasterHeight, weight: FontWeight, color: u32) {
        let cw = get_raster_width(weight, height) as i32;
        let mut cursor = x;
        for ch in s.chars() {
            if let Some(glyph) = get_raster(ch, weight, height) {
                for (ry, row) in glyph.rows().enumerate() {
                    let py = y + ry as i32;
                    if py < 0 || py >= self.height as i32 {
                        continue;
                    }
                    let base = (py as usize) * self.width;
                    for (rx, &cov) in row.iter().enumerate() {
                        if cov == 0 {
                            continue;
                        }
                        let px = cursor + rx as i32;
                        if px >= 0 && px < self.width as i32 {
                            self.pixels[base + px as usize] = blend_pixel(self.pixels[base + px as usize], color, cov);
                        }
                    }
                }
            }
            cursor += cw;
        }
    }

    /// Horizontally centered text around `cx`, top at `y`.
    pub fn text_centered(&mut self, cx: i32, y: i32, s: &str, height: RasterHeight, weight: FontWeight, color: u32) {
        let cw = get_raster_width(weight, height) as i32;
        let total = cw * (s.chars().count() as i32);
        self.text(cx - total / 2, y, s, height, weight, color);
    }

    /// Enforce pure OLED black outside the 416x416 circular display bezel with anti-aliased edge.
    pub fn apply_round_bezel(&mut self) {
        let cx = self.width as f32 * 0.5;
        let cy = self.height as f32 * 0.5;
        let r = (self.width.min(self.height) as f32) * 0.5 - 1.0;
        let r_in2 = (r - 1.0) * (r - 1.0);
        let r_out2 = (r + 1.0) * (r + 1.0);
        for y in 0..self.height {
            let dy = (y as f32 + 0.5) - cy;
            let dy2 = dy * dy;
            let row = y * self.width;
            for x in 0..self.width {
                let dx = (x as f32 + 0.5) - cx;
                let d2 = dx * dx + dy2;
                if d2 <= r_in2 {
                    continue;
                }
                if d2 >= r_out2 {
                    self.pixels[row + x] = 0;
                } else {
                    let d = sqrt_f32(d2);
                    let keep = ((r + 0.5 - d).clamp(0.0, 1.0) * 255.0) as u8;
                    self.pixels[row + x] = blend_pixel(0, self.pixels[row + x], keep);
                }
            }
        }
    }

    /// Convenience polar point helper (`deg = 0` is 12 o'clock, clockwise positive).
    pub fn polar(cx: f32, cy: f32, r: f32, deg: f32) -> (f32, f32) {
        let rad = deg * (PI / 180.0) - FRAC_PI_2;
        let (s, c) = sin_cos_f32(rad);
        (cx + r * c, cy + r * s)
    }
}
