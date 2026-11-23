//! What settingsd tells the window server on the session's `settings` channel: `SETTING`, then `KEY VALUE` in UTF-8,
//! one message a key, at most `MAX_SETTING` bytes and no handles. Each replaces that key's value.

/// What every message starts with.
pub const SETTING: &[u8] = b"SETV";
pub const MAX_SETTING: usize = 260;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting<'a> {
    /// An IANA name this build knows.
    TimeZone(&'a str),
    /// `clock 12`, as opposed to `clock 24`.
    TwelveHour(bool),
    Background(Option<u32>),
    /// Layout names, in order, separated by commas: `Server::set_layouts` takes it.
    Layouts(&'a str),
    RepeatDelayMs(u32),
    RepeatRate(u32),
    PointerSpeed(u8),
    NaturalScroll(bool),
    TextSize(u8),
    StrongFocus(bool),
}

/// Appearance of newly opened toolkit windows. Shared with the launcher and tray on their private channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Appearance {
    pub text_size: u8,
    pub strong_focus: bool,
}
impl Default for Appearance {
    fn default() -> Self { Self { text_size: 13, strong_focus: false } }
}
impl Appearance {
    pub fn message(self) -> [u8; 6] {
        [b'U', b'I', b'S', b'T', self.text_size, u8::from(self.strong_focus)]
    }
    pub fn from_message(bytes: &[u8]) -> Option<Self> {
        match bytes {
            [b'U', b'I', b'S', b'T', size @ 13..=21, focus @ 0..=1] => Some(Self { text_size: *size, strong_focus: *focus == 1 }),
            _ => None,
        }
    }
}

/// Why a message changes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused<'a> {
    /// Not `SETTING` and a key and value.
    Malformed,
    /// A key this server doesn't take.
    Unknown(&'a str),
    /// A key it takes, with a value it doesn't.
    Invalid(&'a str, &'a str),
}

pub fn parse(bytes: &[u8]) -> Result<Setting<'_>, Refused<'_>> {
    if bytes.len() > MAX_SETTING || !bytes.starts_with(SETTING) {
        return Err(Refused::Malformed);
    }
    let text = core::str::from_utf8(&bytes[SETTING.len()..]).map_err(|_| Refused::Malformed)?;
    let (key, value) = text.split_once(' ').ok_or(Refused::Malformed)?;
    let number = |range: core::ops::RangeInclusive<u32>| {
        value.bytes().all(|b| b.is_ascii_digit()).then(|| value.parse().ok()).flatten().filter(|n| range.contains(n))
    };
    let flag = |off: &str, on: &str| match value {
        v if v == off => Some(false),
        v if v == on => Some(true),
        _ => None,
    };
    let setting = match key {
        "timezone" => crate::timezone::zone(value).is_some().then_some(Setting::TimeZone(value)),
        "background" => match value {
            "default" => Some(Setting::Background(None)),
            "slate" => Some(Setting::Background(Some(0x5b6469))),
            "blue" => Some(Setting::Background(Some(0x334e74))),
            "green" => Some(Setting::Background(Some(0x415849))),
            _ => None,
        },
        "clock" => flag("24", "12").map(Setting::TwelveHour),
        "layout" => value.split(',').all(|name| crate::layouts::find(name).is_some()).then_some(Setting::Layouts(value)),
        "key-repeat-delay" => number(200..=1000).map(Setting::RepeatDelayMs),
        "key-repeat-rate" => number(2..=40).map(Setting::RepeatRate),
        "pointer-speed" => number(1..=10).map(|n| Setting::PointerSpeed(n as u8)),
        "text-size" => number(13..=21).map(|n| Setting::TextSize(n as u8)),
        "strong-focus" => flag("0", "1").map(Setting::StrongFocus),
        "natural-scroll" => flag("0", "1").map(Setting::NaturalScroll),
        _ => return Err(Refused::Unknown(key)),
    };
    setting.ok_or(Refused::Invalid(key, value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn message(text: &str) -> Vec<u8> {
        [SETTING, text.as_bytes()].concat()
    }

    #[test]
    fn each_key_takes_its_values() {
        for (text, setting) in [
            ("timezone Europe/London", Setting::TimeZone("Europe/London")),
            ("clock 12", Setting::TwelveHour(true)),
            ("clock 24", Setting::TwelveHour(false)),
            ("layout us", Setting::Layouts("us")),
            ("text-size 21", Setting::TextSize(21)),
            ("strong-focus 1", Setting::StrongFocus(true)),
            ("key-repeat-delay 200", Setting::RepeatDelayMs(200)),
            ("key-repeat-delay 1000", Setting::RepeatDelayMs(1000)),
            ("key-repeat-rate 2", Setting::RepeatRate(2)),
            ("key-repeat-rate 40", Setting::RepeatRate(40)),
            ("pointer-speed 1", Setting::PointerSpeed(1)),
            ("pointer-speed 10", Setting::PointerSpeed(10)),
            ("natural-scroll 1", Setting::NaturalScroll(true)),
            ("natural-scroll 0", Setting::NaturalScroll(false)),
        ] {
            assert_eq!(parse(&message(text)), Ok(setting), "{text}");
        }
    }

    #[test]
    fn layouts_are_names_this_build_has() {
        let text = message("layout us-intl,ar,us");
        assert_eq!(parse(&text), Ok(Setting::Layouts("us-intl,ar,us")));
        for bad in ["layout ", "layout us,", "layout us,nowhere", "layout us us"] {
            assert!(matches!(parse(&message(bad)), Err(Refused::Invalid("layout", _))), "{bad}");
        }
    }

    #[test]
    fn invalid_values_and_unknown_keys_are_refused() {
        for bad in [
            "timezone Nowhere/Else",
            "timezone ",
            "clock 13",
            "clock  24",
            "text-size 12",
            "text-size 22",
            "strong-focus 2",
            "key-repeat-delay 199",
            "key-repeat-delay 1001",
            "key-repeat-delay +500",
            "key-repeat-rate 1",
            "key-repeat-rate 41",
            "pointer-speed 0",
            "pointer-speed 11",
            "pointer-speed 99999999999",
            "natural-scroll yes",
            "natural-scroll 1 ",
        ] {
            let (key, _) = bad.split_once(' ').unwrap();
            assert!(matches!(parse(&message(bad)), Err(Refused::Invalid(k, _)) if k == key), "{bad}");
        }
        assert_eq!(parse(&message("volume 50")), Err(Refused::Unknown("volume")));
        assert_eq!(parse(&message("clock")), Err(Refused::Malformed));
        assert_eq!(parse(b"SETXclock 24"), Err(Refused::Malformed));
        assert_eq!(parse(b"SETVclock \xff"), Err(Refused::Malformed));
        let long = alloc::format!("timezone {}", "A".repeat(MAX_SETTING));
        assert_eq!(parse(&message(&long)), Err(Refused::Malformed));
    }
}
