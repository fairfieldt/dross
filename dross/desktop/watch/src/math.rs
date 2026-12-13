// SPDX-License-Identifier: GPL-2.0-only
//! Zero-dependency `no_std` trigonometry and date/time helpers for the watch renderer.

use core::f32::consts::{FRAC_PI_2, PI, TAU};

/// Fast accurate `sin(x)` for `no_std` (7th-order minimax polynomial on `[-pi/2, pi/2]`).
pub fn sin_f32(mut x: f32) -> f32 {
    // Wrap to [-PI, PI]
    x -= ((x + PI) / TAU) as i32 as f32 * TAU;
    if x > PI {
        x -= TAU;
    } else if x < -PI {
        x += TAU;
    }
    // Fold into [-PI/2, PI/2]
    if x > FRAC_PI_2 {
        x = PI - x;
    } else if x < -FRAC_PI_2 {
        x = -PI - x;
    }
    let x2 = x * x;
    x * (1.0 - x2 * (0.166_666_67 - x2 * (0.008_333_334 - x2 * (0.000_198_412_7 - x2 * 2.755_732e-6))))
}

pub fn cos_f32(x: f32) -> f32 {
    sin_f32(x + FRAC_PI_2)
}

pub fn sin_cos_f32(x: f32) -> (f32, f32) {
    (sin_f32(x), cos_f32(x))
}

/// Fast `sqrt(x)` via Newton-Raphson iterations (`x >= 0`).
pub fn sqrt_f32(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut g = f32::from_bits((x.to_bits() >> 1) + 0x1fc0_0000);
    g = 0.5 * (g + x / g);
    g = 0.5 * (g + x / g);
    g = 0.5 * (g + x / g);
    g
}

/// Approximate `atan2(y, x)` in radians `[-PI, PI]`.
pub fn atan2_f32(y: f32, x: f32) -> f32 {
    if x == 0.0 && y == 0.0 {
        return 0.0;
    }
    let ax = if x < 0.0 { -x } else { x };
    let ay = if y < 0.0 { -y } else { y };
    let a = if ax < ay { ax / ay } else { ay / ax };
    let s = a * a;
    let mut r = ((-0.046_496_474 * s + 0.159_314_22) * s - 0.327_622_76) * s * a + a;
    if ay > ax {
        r = FRAC_PI_2 - r;
    }
    if x < 0.0 {
        r = PI - r;
    }
    if y < 0.0 {
        r = -r;
    }
    r
}

/// Civil UTC calendar fields broken out from Unix epoch seconds (Howard Hinnant's algorithm).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CivilTime {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub weekday: u8, // 0 = Sun .. 6 = Sat
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl CivilTime {
    pub fn from_epoch_secs(epoch: u64) -> Self {
        let secs_day = (epoch % 86_400) as u32;
        let days = (epoch / 86_400) as i64;
        let weekday = ((days + 4).rem_euclid(7)) as u8; // 1970-01-01 was Thursday (4)

        let z = days + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = (z - era * 146_097) as u64;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
        let y = (yoe as i64) + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = (doy - (153 * mp + 2) / 5 + 1) as u8;
        let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u8;
        let year = (y + i64::from(m <= 2)) as i32;

        Self {
            year,
            month: m,
            day: d,
            weekday,
            hour: (secs_day / 3600) as u8,
            minute: ((secs_day % 3600) / 60) as u8,
            second: (secs_day % 60) as u8,
        }
    }

    pub const fn weekday_short(self) -> &'static str {
        match self.weekday {
            0 => "SUN",
            1 => "MON",
            2 => "TUE",
            3 => "WED",
            4 => "THU",
            5 => "FRI",
            _ => "SAT",
        }
    }

    pub const fn month_short(self) -> &'static str {
        match self.month {
            1 => "JAN",
            2 => "FEB",
            3 => "MAR",
            4 => "APR",
            5 => "MAY",
            6 => "JUN",
            7 => "JUL",
            8 => "AUG",
            9 => "SEP",
            10 => "OCT",
            11 => "NOV",
            _ => "DEC",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trig_and_sqrt_accuracy() {
        assert!((sin_f32(0.0)).abs() < 1e-5);
        assert!((sin_f32(FRAC_PI_2) - 1.0).abs() < 1e-4);
        assert!((cos_f32(0.0) - 1.0).abs() < 1e-4);
        assert!((cos_f32(PI) + 1.0).abs() < 1e-4);
        assert!((sqrt_f32(169.0) - 13.0).abs() < 1e-4);
    }

    #[test]
    fn civil_time_known_dates() {
        let ep = CivilTime::from_epoch_secs(0);
        assert_eq!((ep.year, ep.month, ep.day, ep.weekday), (1970, 1, 1, 4));
        // 2026-12-12 10:09:30 UTC (Saturday)
        let t = CivilTime::from_epoch_secs(1_797_070_170);
        assert_eq!((t.year, t.month, t.day, t.hour, t.minute, t.second), (2026, 12, 12, 10, 9, 30));
        assert_eq!(t.weekday_short(), "SAT");
        assert_eq!(t.month_short(), "DEC");
    }
}
