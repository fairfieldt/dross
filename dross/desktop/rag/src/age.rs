//! How long ago something was. Rag says ages and not dates (1.2): the short form that
//! fits at the end of a row, and the long one that reads as a sentence. Both are
//! messages, so the words and their plurals stay in the catalog.
//!
//! Nothing here reads a clock. What a post or a comment was made, and what time it is,
//! come in as arguments — the window knows the time from its `epoch` grant, and a test
//! passes whatever it wants.

use crate::m;
use oscar_intl::Msg;

/// How long ago, in the biggest unit that still says something. A month is thirty days
/// and a year three hundred and sixty-five: past a few weeks the difference between that
/// and a calendar is smaller than the word "months" already leaves to guesswork.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Age {
    /// Under a minute and a half, which is now.
    Now,
    Minutes(i64),
    Hours(i64),
    Days(i64),
    Months(i64),
    Years(i64),
}

const MINUTE: i64 = 60;
const HOUR: i64 = MINUTE * 60;
const DAY: i64 = HOUR * 24;
const MONTH: i64 = DAY * 30;
const YEAR: i64 = DAY * 365;

/// How long ago `made` was, at `now`, both in seconds since 1970.
///
/// Without a clock there is no age: a machine that wasn't told the time at boot can say
/// when a post was made, but not how long ago that was (2.5).
pub fn since(made: i64, now: Option<i64>) -> Option<Age> {
    // Something made in the future — a clock that is behind Reddit's — was just made,
    // not made in -3 hours.
    let ago = (now? - made).max(0);
    // How many of a unit it is, counting only units that have passed: 3 h 59 m is 3 h,
    // and 59 s is not a minute yet. That is what 1.5's thresholds say, and it keeps a
    // row from saying a post is a minute old before it is.
    let count = |unit| ago / unit;
    Some(match ago {
        _ if count(MINUTE) < 1 => Age::Now,
        _ if count(HOUR) < 1 => Age::Minutes(count(MINUTE)),
        _ if count(DAY) < 1 => Age::Hours(count(HOUR)),
        _ if count(MONTH) < 1 => Age::Days(count(DAY)),
        _ if count(YEAR) < 1 => Age::Months(count(MONTH)),
        _ => Age::Years(count(YEAR)),
    })
}

/// The age as it fits at the end of a row: `3 h`, `2 d` (1.5).
pub fn short(age: Age) -> Msg {
    match age {
        Age::Now => m::age_now(),
        Age::Minutes(count) => m::age_short_minutes(count),
        Age::Hours(count) => m::age_short_hours(count),
        Age::Days(count) => m::age_short_days(count),
        Age::Months(count) => m::age_short_months(count),
        Age::Years(count) => m::age_short_years(count),
    }
}

/// The age as a sentence: `3 hours ago` (1.2). What a thread says beside a post or a
/// comment, where there is room for the words.
pub fn long(age: Age) -> Msg {
    match age {
        Age::Now => m::age_long_now(),
        Age::Minutes(count) => m::age_long_minutes(count),
        Age::Hours(count) => m::age_long_hours(count),
        Age::Days(count) => m::age_long_days(count),
        Age::Months(count) => m::age_long_months(count),
        Age::Years(count) => m::age_long_years(count),
    }
}
