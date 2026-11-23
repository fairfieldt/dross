//! Local time for the clock: a time zone's current rule, and how far it is from UTC at a moment. The rules come from
//! tzdata (`timezone_data.rs`, made by `tools/gen-timezones.py`) as POSIX TZ text, which says when summer time starts
//! and ends each year. Only today's rule for each zone is kept, so times long past may be an hour out.
#[path = "timezone_data.rs"]
mod data;

/// The zone a machine uses until it's told another.
pub const DEFAULT: &str = "America/Los_Angeles";

/// A day of the year that a change falls on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Day {
    /// Month 1 to 12, week 1 to 5 (5 is the last), weekday 0 (Sunday) to 6.
    Month(u8, u8, u8),
    /// Day 1 to 365, never counting February 29.
    Julian(u16),
    /// Day 0 to 365, counting February 29.
    Counted(u16),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Change {
    day: Day,
    /// Seconds after midnight, local time before the change. It can be negative or past a day.
    time: i32,
}
/// A zone's rule: seconds east of UTC, and its summer time if it has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Zone {
    standard: i32,
    summer: Option<(i32, Change, Change)>,
}

struct Text<'a>(&'a [u8]);
impl Text<'_> {
    fn peek(&self) -> Option<u8> {
        self.0.first().copied()
    }
    fn take(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        if found {
            self.0 = &self.0[1..];
        }
        found
    }
    fn number(&mut self) -> Option<i32> {
        let digits = self.0.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 || digits > 4 {
            return None;
        }
        let value = self.0[..digits].iter().fold(0, |n, b| n * 10 + (b - b'0') as i32);
        self.0 = &self.0[digits..];
        Some(value)
    }
    /// A zone's name, which says nothing here: letters, or anything between angle brackets.
    fn name(&mut self) -> Option<()> {
        if self.take(b'<') {
            let end = self.0.iter().position(|b| *b == b'>')?;
            self.0 = &self.0[end + 1..];
            return Some(());
        }
        let letters = self.0.iter().take_while(|b| b.is_ascii_alphabetic()).count();
        if letters < 3 {
            return None;
        }
        self.0 = &self.0[letters..];
        Some(())
    }
    /// `[+-]hh[:mm[:ss]]` as seconds.
    fn time(&mut self) -> Option<i32> {
        let negative = self.take(b'-');
        if !negative {
            self.take(b'+');
        }
        let mut seconds = self.number()? * 3600;
        if self.take(b':') {
            seconds += self.number()? * 60;
            if self.take(b':') {
                seconds += self.number()?;
            }
        }
        Some(if negative { -seconds } else { seconds })
    }
    fn change(&mut self) -> Option<Change> {
        if !self.take(b',') {
            return None;
        }
        let day = if self.take(b'M') {
            let month = self.number()?;
            let week = self.take(b'.').then(|| self.number())??;
            let weekday = self.take(b'.').then(|| self.number())??;
            if !(1..=12).contains(&month) || !(1..=5).contains(&week) || !(0..=6).contains(&weekday) {
                return None;
            }
            Day::Month(month as u8, week as u8, weekday as u8)
        } else if self.take(b'J') {
            let day = self.number()?;
            if !(1..=365).contains(&day) {
                return None;
            }
            Day::Julian(day as u16)
        } else {
            let day = self.number()?;
            if day > 365 {
                return None;
            }
            Day::Counted(day as u16)
        };
        let time = if self.take(b'/') { self.time()? } else { 2 * 3600 };
        Some(Change { day, time })
    }
}

/// Days from 1970-01-01 to this date.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let of_era = y.rem_euclid(400);
    let of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}
pub fn civil(days: i64) -> (i64,u32,u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let of_era = z.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    // March starts this year; January and February belong to the next.
    let mp = (5 * of_year + 2) / 153;
    let day = (of_year - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (year_of_era + era * 400 + i64::from(of_year >= 306), month as u32, day)
}
fn year_of(days: i64) -> i64 { civil(days).0 }
fn leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

impl Change {
    /// Seconds from 1970 to this change in `year`, as local time before it.
    fn local(&self, year: i64) -> i64 {
        let day = match self.day {
            Day::Counted(day) => days_from_civil(year, 1, 1) + day as i64,
            Day::Julian(day) => days_from_civil(year, 1, 1) + day as i64 - 1 + i64::from(leap(year) && day >= 60),
            Day::Month(month, week, weekday) => {
                let first = days_from_civil(year, month as i64, 1);
                // 1970-01-01 was a Thursday.
                let first_weekday = (first + 4).rem_euclid(7);
                let mut day = first + (weekday as i64 - first_weekday).rem_euclid(7) + 7 * (week as i64 - 1);
                let next = if month == 12 { days_from_civil(year + 1, 1, 1) } else { days_from_civil(year, month as i64 + 1, 1) };
                while day >= next {
                    day -= 7;
                }
                day
            }
        };
        day * 86_400 + self.time as i64
    }
}

impl Zone {
    /// A zone from POSIX TZ text, such as `PST8PDT,M3.2.0,M11.1.0`. None if it isn't that.
    pub fn parse(rule: &str) -> Option<Self> {
        let mut text = Text(rule.as_bytes());
        text.name()?;
        // The text counts hours west of UTC.
        let standard = -text.time()?;
        if text.0.is_empty() {
            return Some(Self { standard, summer: None });
        }
        text.name()?;
        let summer = if matches!(text.peek(), Some(b',') | None) { standard + 3600 } else { -text.time()? };
        let (start, end) = (text.change()?, text.change()?);
        if !text.0.is_empty() || !(-26 * 3600..=26 * 3600).contains(&standard) || !(-26 * 3600..=26 * 3600).contains(&summer) {
            return None;
        }
        Some(Self { standard, summer: Some((summer, start, end)) })
    }

    /// Seconds east of UTC at this moment, in seconds from 1970 UTC.
    pub fn offset_at(&self, utc: i64) -> i32 {
        let Some((summer, start, end)) = self.summer else { return self.standard };
        let year = year_of((utc + self.standard as i64).div_euclid(86_400));
        // Summer time starts by the standard clock and ends by the summer one.
        let start = start.local(year) - self.standard as i64;
        let end = end.local(year) - summer as i64;
        let in_summer = if start < end { (start..end).contains(&utc) } else { !(end..start).contains(&utc) };
        if in_summer { summer } else { self.standard }
    }
}

/// The zone of this IANA name, such as `Europe/London`.
pub fn zone(name: &str) -> Option<Zone> {
    let at = data::ZONES.binary_search_by(|(zone, _)| (*zone).cmp(name)).ok()?;
    Zone::parse(data::ZONES[at].1)
}
/// Every zone's name, in order.
pub fn names() -> impl Iterator<Item = &'static str> {
    data::ZONES.iter().map(|(name, _)| *name)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Seconds from 1970 UTC.
    fn at(year: i64, month: i64, day: i64, hour: i64, minute: i64) -> i64 {
        days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60
    }
    #[test]
    fn los_angeles_changes_at_two_in_the_morning_local() {
        let zone = zone("America/Los_Angeles").unwrap();
        // 2026: summer time from March 8 to November 1.
        assert_eq!(zone.offset_at(at(2026, 3, 8, 9, 59)), -8 * 3600);
        assert_eq!(zone.offset_at(at(2026, 3, 8, 10, 0)), -7 * 3600);
        assert_eq!(zone.offset_at(at(2026, 11, 1, 8, 59)), -7 * 3600);
        assert_eq!(zone.offset_at(at(2026, 11, 1, 9, 0)), -8 * 3600);
        assert_eq!(zone.offset_at(at(2026, 1, 1, 0, 0)), -8 * 3600, "the year by the local clock is still 2025");
        assert_eq!(zone.offset_at(at(2026, 7, 4, 12, 0)), -7 * 3600);
        // 2027: March 14 and November 7.
        assert_eq!(zone.offset_at(at(2027, 3, 14, 9, 59)), -8 * 3600);
        assert_eq!(zone.offset_at(at(2027, 3, 14, 10, 0)), -7 * 3600);
        assert_eq!(zone.offset_at(at(2027, 11, 7, 9, 0)), -8 * 3600);
        // The run that showed the clock in UTC: 01:59 UTC on November 13 is 17:59 the day before.
        assert_eq!(zone.offset_at(at(2026, 11, 13, 1, 59)), -8 * 3600);
    }
    #[test]
    fn other_shapes_of_rule() {
        let london = zone("Europe/London").unwrap();
        assert_eq!(london.offset_at(at(2026, 3, 29, 0, 59)), 0);
        assert_eq!(london.offset_at(at(2026, 3, 29, 1, 0)), 3600, "the last Sunday of March");
        assert_eq!(london.offset_at(at(2026, 10, 25, 0, 59)), 3600);
        assert_eq!(london.offset_at(at(2026, 10, 25, 1, 0)), 0);
        // South of the equator, summer spans the new year.
        let sydney = zone("Australia/Sydney").unwrap();
        assert_eq!(sydney.offset_at(at(2026, 1, 15, 0, 0)), 11 * 3600);
        assert_eq!(sydney.offset_at(at(2026, 4, 4, 15, 59)), 11 * 3600);
        assert_eq!(sydney.offset_at(at(2026, 4, 4, 16, 0)), 10 * 3600);
        assert_eq!(sydney.offset_at(at(2026, 10, 3, 16, 0)), 11 * 3600);
        assert_eq!(sydney.offset_at(at(2026, 7, 1, 0, 0)), 10 * 3600);
        assert_eq!(zone("Asia/Kolkata").unwrap().offset_at(0), 5 * 3600 + 1800);
        assert_eq!(zone("Asia/Tehran").unwrap().offset_at(0), 3 * 3600 + 1800, "a name in angle brackets");
        assert_eq!(zone("UTC").unwrap().offset_at(at(2026, 7, 1, 0, 0)), 0);
        // Half an hour of summer time, and a change at a negative hour.
        let lord_howe = zone("Australia/Lord_Howe").unwrap();
        assert_eq!((lord_howe.offset_at(at(2026, 7, 1, 0, 0)), lord_howe.offset_at(at(2026, 1, 1, 0, 0))), (37_800, 39_600));
        let nuuk = zone("America/Nuuk").unwrap();
        assert_eq!(nuuk.offset_at(at(2026, 3, 29, 0, 59)), -2 * 3600);
        assert_eq!(nuuk.offset_at(at(2026, 3, 29, 1, 0)), -3600);
        assert_eq!(Zone::parse("EST5EDT,J60/2,300/2").unwrap().offset_at(at(2024, 3, 1, 12, 0)), -4 * 3600, "counted days");
    }
    #[test]
    fn every_zone_parses_and_bad_text_does_not() {
        assert!(names().count() > 400);
        for name in names() {
            let zone = zone(name).unwrap_or_else(|| panic!("{name}"));
            for moment in [0, at(2026, 1, 1, 0, 0), at(2026, 7, 1, 0, 0), at(2100, 12, 31, 23, 59)] {
                assert!((-12 * 3600..=14 * 3600).contains(&zone.offset_at(moment)), "{name}");
            }
        }
        assert!(names().is_sorted());
        assert_eq!(zone("Mars/Olympus"), None);
        for bad in ["", "PST", "8", "PST8PDT", "PST8PDT,M3.2.0", "PST8PDT,M13.2.0,M11.1.0", "PST8PDT,M3.2.0,M11.1.0x", "PS8"] {
            assert_eq!(Zone::parse(bad), None, "{bad}");
        }
    }
}
