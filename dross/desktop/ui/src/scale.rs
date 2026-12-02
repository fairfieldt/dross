//! How many physical pixels make a logical one, in 120ths: 120 is 100%, 150 is 125%, 180 is 150%. Windows' display
//! settings move in steps of 25% and Wayland's fractional scales in 120ths, so every scale either asks for is exact.
//!
//! The rules, which at a whole scale are just multiplying and dividing by it:
//! - A logical position lands on the nearest physical pixel ([`Scale::position`]). A rectangle places each of its edges
//!   that way ([`Scale::rect`]), so that rectangles which meet in logical pixels meet in physical ones, with no gap or
//!   overlap between them, wherever they are.
//! - A physical point is in the logical pixel whose physical pixels hold it ([`Scale::point`]): what's drawn at a point
//!   is what a press there finds.
//! - A logical length is at most as many physical pixels as a rectangle that long has anywhere ([`Scale::physical`]),
//!   and a physical length is at least as many logical pixels as hold it ([`Scale::logical`]): text measured in
//!   physical pixels fits the room it asked for.
//! - A line a logical pixel wide is [`Scale::line`] physical pixels wide, the same everywhere, so the edges of a bevel
//!   match.
//! - Text is set at the nearest whole physical size ([`Scale::text_size`]).
use crate::Rect;

/// What [`Scale`] counts in.
pub const SCALE_UNIT: u32 = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Scale(u32);

impl Default for Scale {
    fn default() -> Self {
        Self::ONE
    }
}

impl From<u32> for Scale {
    /// A whole scale.
    fn from(whole: u32) -> Self {
        Self::whole(whole)
    }
}

impl Scale {
    pub const ONE: Self = Self(SCALE_UNIT);
    /// The most a scale can be, 16 times, which keeps every product in range.
    const MOST: u32 = 16 * SCALE_UNIT;

    /// A whole number of physical pixels to a logical one; 0 is taken as 1.
    pub const fn whole(n: u32) -> Self {
        Self::from_120ths(n.saturating_mul(SCALE_UNIT))
    }
    /// `n` 120ths of a physical pixel to a logical one, from a tenth up to 16.
    pub const fn from_120ths(n: u32) -> Self {
        let n = if n < SCALE_UNIT / 10 { SCALE_UNIT / 10 } else { n };
        Self(if n > Self::MOST { Self::MOST } else { n })
    }
    /// The nearest scale to a factor, as a window system reports it: 1.25 for 125%.
    pub fn from_factor(factor: f64) -> Self {
        let n = factor * SCALE_UNIT as f64 + 0.5;
        // Also what a NaN comes to.
        let n = if n >= 1.0 { n as u32 } else { 0 };
        Self::from_120ths(n)
    }
    pub const fn in_120ths(self) -> u32 {
        self.0
    }
    pub fn factor(self) -> f64 {
        self.0 as f64 / SCALE_UNIT as f64
    }
    pub const fn is_whole(self) -> bool {
        self.0.is_multiple_of(SCALE_UNIT)
    }
    /// The whole scale at or below this one, and at least 1: what pixel art that can't be drawn at any size is drawn
    /// at.
    pub const fn whole_part(self) -> u32 {
        let whole = self.0 / SCALE_UNIT;
        if whole == 0 { 1 } else { whole }
    }
    /// How wide, in physical pixels, a line a logical pixel wide is drawn: the same wherever it is.
    pub const fn line(self) -> u32 {
        self.whole_part()
    }

    /// The physical pixel a logical position lands on: the nearest, halves going up.
    pub fn position(self, logical: i32) -> i32 {
        let scaled = logical as i64 * self.0 as i64 + (SCALE_UNIT / 2) as i64;
        clamp_i32(scaled.div_euclid(SCALE_UNIT as i64))
    }
    /// A logical rectangle's physical pixels, each edge placed as [`Scale::position`] places it.
    pub fn rect(self, logical: Rect) -> Rect {
        let (left, top) = (self.position(logical.x), self.position(logical.y));
        let right = self.position(clamp_i32(logical.x as i64 + logical.w as i64));
        let bottom = self.position(clamp_i32(logical.y as i64 + logical.h as i64));
        Rect::new(left, top, (right as i64 - left as i64) as u32, (bottom as i64 - top as i64) as u32)
    }
    /// The logical pixel whose physical pixels hold this physical one.
    pub fn point(self, physical: i32) -> i32 {
        // The last logical position at or before it: `position(l) <= p` while `l * n < 120 p + 60`.
        let scaled = physical as i64 * SCALE_UNIT as i64 + (SCALE_UNIT / 2) as i64 - 1;
        clamp_i32(scaled.div_euclid(self.0 as i64))
    }
    /// A physical rectangle's logical pixels: all that it touches.
    pub fn rect_covering(self, physical: Rect) -> Rect {
        let (left, top) = (self.point(physical.x), self.point(physical.y));
        if physical.w == 0 || physical.h == 0 {
            return Rect::new(left, top, 0, 0);
        }
        let right = self.point(clamp_i32(physical.x as i64 + physical.w as i64 - 1)) + 1;
        let bottom = self.point(clamp_i32(physical.y as i64 + physical.h as i64 - 1)) + 1;
        Rect::new(left, top, (right as i64 - left as i64) as u32, (bottom as i64 - top as i64) as u32)
    }
    /// A physical rectangle's logical pixels that it holds whole, as a window's size is taken: what fits.
    pub fn rect_within(self, physical: Rect) -> Rect {
        let left = self.position_at_or_after(physical.x);
        let top = self.position_at_or_after(physical.y);
        let right = self.point(clamp_i32(physical.x as i64 + physical.w as i64));
        let bottom = self.point(clamp_i32(physical.y as i64 + physical.h as i64));
        Rect::new(left, top, (right as i64 - left as i64).max(0) as u32, (bottom as i64 - top as i64).max(0) as u32)
    }
    /// The first logical position that lands at or after this physical one.
    fn position_at_or_after(self, physical: i32) -> i32 {
        let at = self.point(physical);
        if self.position(at) < physical { at + 1 } else { at }
    }

    /// The physical pixels a logical length is sure to have, wherever it is: rounded down.
    pub fn physical(self, logical: u32) -> u32 {
        clamp_u32(logical as u64 * self.0 as u64 / SCALE_UNIT as u64)
    }
    /// The same for a length that may be negative, rounded towards negative infinity.
    pub fn physical_signed(self, logical: i32) -> i32 {
        clamp_i32((logical as i64 * self.0 as i64).div_euclid(SCALE_UNIT as i64))
    }
    /// The logical pixels that hold a physical length: rounded up, so that what was measured fits.
    pub fn logical(self, physical: u32) -> u32 {
        clamp_u32((physical as u64 * SCALE_UNIT as u64).div_ceil(self.0 as u64))
    }
    /// A physical length in logical pixels, rounded down.
    pub fn logical_down(self, physical: u32) -> u32 {
        clamp_u32(physical as u64 * SCALE_UNIT as u64 / self.0 as u64)
    }
    /// A physical distance in logical pixels, rounded towards positive infinity.
    pub fn logical_ceil(self, physical: i32) -> i32 {
        -self.logical_floor(physical.saturating_neg())
    }
    /// A physical distance, as from a control's top to a text's baseline, in logical pixels: rounded towards negative
    /// infinity.
    pub fn logical_floor(self, physical: i32) -> i32 {
        clamp_i32((physical as i64 * SCALE_UNIT as i64).div_euclid(self.0 as i64))
    }
    /// The same, rounded towards zero, as `/` does.
    pub fn logical_toward_zero(self, physical: i32) -> i32 {
        clamp_i32(physical as i64 * SCALE_UNIT as i64 / self.0 as i64)
    }
    /// A physical distance at this scale, as at another: the nearest. Going up a scale and back gives what it was.
    pub fn rescale(self, physical: i32, to: Scale) -> i32 {
        let scaled = physical as i64 * to.0 as i64 * 2 + self.0 as i64;
        clamp_i32(scaled.div_euclid(self.0 as i64 * 2))
    }
    /// A font size in physical pixels for one in logical pixels: the nearest whole size.
    pub fn text_size(self, logical: u32) -> u32 {
        clamp_u32((logical as u64 * self.0 as u64 + (SCALE_UNIT / 2) as u64) / SCALE_UNIT as u64)
    }
    /// A window's logical size for its physical one. At a whole scale, the logical pixels it holds whole, as it always
    /// was. At a fractional one, the logical pixels that cover it, so that no strip at its edge goes unpainted.
    pub fn window(self, physical: u32) -> u32 {
        if self.is_whole() {
            physical / self.whole_part()
        } else {
            // The least whose last edge lands at or past the window's: `position(l) >= p` while `l * n >= 120 p - 60`.
            let least = (physical as u64 * SCALE_UNIT as u64).saturating_sub((SCALE_UNIT / 2) as u64);
            clamp_u32(least.div_ceil(self.0 as u64))
        }
    }
    /// A size in physical pixels, as a window's, for a logical one: the nearest.
    pub fn size(self, logical: u32) -> u32 {
        self.text_size(logical)
    }
}

fn clamp_i32(value: i64) -> i32 {
    value.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

fn clamp_u32(value: u64) -> u32 {
    value.min(u32::MAX as u64) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRACTIONS: [u32; 6] = [150, 180, 210, 144, 168, 132];

    #[test]
    fn whole_scales_multiply_and_divide() {
        for k in 1..=4u32 {
            let s = Scale::whole(k);
            let ki = k as i32;
            for v in -50..50i32 {
                assert_eq!(s.position(v), v * ki);
                assert_eq!(s.point(v), v.div_euclid(ki));
                assert_eq!(s.logical_floor(v), v.div_euclid(ki));
                assert_eq!(s.logical_toward_zero(v), v / ki);
                assert_eq!(s.physical_signed(v), v * ki);
            }
            for v in 0..100u32 {
                assert_eq!(s.physical(v), v * k);
                assert_eq!(s.logical(v), v.div_ceil(k));
                assert_eq!(s.text_size(v), v * k);
            }
            let r = Rect::new(-3, 7, 11, 5);
            assert_eq!(s.rect(r), Rect::new(-3 * ki, 7 * ki, 11 * k, 5 * k));
            assert_eq!(s.line(), k);
        }
    }

    #[test]
    fn rectangles_that_meet_still_meet() {
        for n in FRACTIONS {
            let s = Scale::from_120ths(n);
            for x in -20..40 {
                for w in 0..12u32 {
                    let a = s.rect(Rect::new(x, 0, w, 1));
                    let b = s.rect(Rect::new(x + w as i32, 0, 3, 1));
                    assert_eq!(a.x + a.w as i32, b.x, "scale {n}, x {x}, w {w}");
                }
            }
        }
    }

    #[test]
    fn a_point_finds_what_was_drawn_there() {
        for n in FRACTIONS {
            let s = Scale::from_120ths(n);
            for logical in -30..30 {
                let drawn = s.rect(Rect::new(logical, 0, 1, 1));
                for p in drawn.x..drawn.x + drawn.w as i32 {
                    assert_eq!(s.point(p), logical, "scale {n}, physical {p}");
                }
            }
        }
    }

    #[test]
    fn lengths_fit_where_they_land() {
        for n in FRACTIONS {
            let s = Scale::from_120ths(n);
            for x in -10..30 {
                for w in 0..40u32 {
                    let r = s.rect(Rect::new(x, 0, w, 1));
                    assert!(r.w >= s.physical(w), "scale {n}: {w} at {x} is {} < {}", r.w, s.physical(w));
                }
            }
            for p in 0..80u32 {
                assert!(s.physical(s.logical(p)) >= p, "scale {n}: {p} doesn't fit");
            }
        }
    }

    #[test]
    fn a_window_covers_its_pixels_and_keeps_its_logical_size() {
        for n in FRACTIONS {
            let s = Scale::from_120ths(n);
            for p in 1..300u32 {
                let l = s.window(p);
                assert!(s.position(l as i32) >= p as i32, "scale {n}: {p} isn't covered by {l}");
                assert!(s.position(l as i32 - 1) < p as i32, "scale {n}: {l} is more than covers {p}");
            }
            for l in 1..200u32 {
                assert_eq!(s.window(s.size(l)), l, "scale {n}: {l} logical pixels");
            }
        }
    }

    #[test]
    fn a_distance_comes_back_from_a_larger_scale() {
        for n in FRACTIONS {
            let (one, other) = (Scale::ONE, Scale::from_120ths(n));
            for p in -100..100 {
                assert_eq!(other.rescale(one.rescale(p, other), one), p, "scale {n}, {p}");
            }
        }
        assert_eq!(Scale::ONE.rescale(10, Scale::whole(2)), 20);
    }

    #[test]
    fn factors_round_to_120ths() {
        assert_eq!(Scale::from_factor(1.25), Scale::from_120ths(150));
        assert_eq!(Scale::from_factor(1.5), Scale::from_120ths(180));
        assert_eq!(Scale::from_factor(2.0), Scale::whole(2));
        assert_eq!(Scale::from_factor(f64::NAN), Scale::from_120ths(12));
        assert_eq!(Scale::from_120ths(150).line(), 1);
        assert_eq!(Scale::from_120ths(210).line(), 1);
        assert_eq!(Scale::from_120ths(270).line(), 2);
        assert!(!Scale::from_120ths(150).is_whole());
    }

    #[test]
    fn a_window_holds_whole_logical_pixels() {
        for n in FRACTIONS {
            let s = Scale::from_120ths(n);
            for p in 1..200u32 {
                let r = s.rect_within(Rect::new(0, 0, p, p));
                assert!(s.position(r.w as i32) <= p as i32);
                assert!(s.position(r.w as i32 + 1) > p as i32);
            }
        }
    }
}
