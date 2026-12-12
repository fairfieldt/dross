//! The PC's battery clock (an MC146818's registers in CMOS) as ACPI uses it to wake a machine: an alarm a number of
//! seconds ahead, written in the clock's own format. The FADT's DAY_ALRM and MON_ALRM name the CMOS registers of a
//! day-of-month and a month alarm where the clock has them; where it does, the alarm also has to match the date.

/// Register B's bits.
pub const BINARY: u8 = 0x04;
pub const HOURS_24: u8 = 0x02;
pub const ALARM_ON: u8 = 0x20;
/// The PM bit of a 12-hour clock's hours.
pub const PM: u8 = 0x80;

/// A time as the clock's registers hold it: seconds (register 0x00), minutes (0x02), hours (0x04), day of the month
/// (0x07) and month (0x08), each in the format register B gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Time {
    pub second: u8,
    pub minute: u8,
    pub hour: u8,
    pub day: u8,
    pub month: u8,
}

fn decode(value: u8, binary: bool) -> u32 {
    if binary { value as u32 } else { (value >> 4) as u32 * 10 + (value & 15) as u32 }
}

fn encode(value: u32, binary: bool) -> u8 {
    if binary { value as u8 } else { ((value / 10) << 4 | value % 10) as u8 }
}

/// What to write for an alarm `seconds` (under a day) after `now`, read with register B `format`: seconds (register
/// 0x01), minutes (0x03), hours (0x05), and the day and month for DAY_ALRM and MON_ALRM. The day and month are
/// today's, or 0 (any day) when the alarm falls after midnight, rather than working out tomorrow's date.
pub fn alarm(now: Time, format: u8, seconds: u32) -> Time {
    let binary = format & BINARY != 0;
    let hour = if format & HOURS_24 != 0 {
        decode(now.hour, binary)
    } else {
        decode(now.hour & !PM, binary) % 12 + if now.hour & PM != 0 { 12 } else { 0 }
    };
    let today = hour * 3600 + decode(now.minute, binary) * 60 + decode(now.second, binary);
    let at = (today + seconds % 86_400) % 86_400;
    let alarm_hour = at / 3600;
    let hour = if format & HOURS_24 != 0 {
        encode(alarm_hour, binary)
    } else {
        encode(if alarm_hour % 12 == 0 { 12 } else { alarm_hour % 12 }, binary) | if alarm_hour >= 12 { PM } else { 0 }
    };
    let tomorrow = at < today;
    Time {
        second: encode(at % 60, binary),
        minute: encode(at / 60 % 60, binary),
        hour,
        day: if tomorrow { 0 } else { now.day },
        month: if tomorrow { 0 } else { now.month },
    }
}
