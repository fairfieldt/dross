//! The settings settingsd keeps: each key's name, what it may hold, who applies it and its built-in default
//! (DESIGN.md 7.3). A key is described only where its owner is present.
use alloc::{string::String, vec::Vec};

/// Who a key's value goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Owner {
    /// Read by the launcher when a document opens.
    Launcher,
    /// The window server, over the session's `settings` channel.
    Window,
    /// The audio service's control endpoint.
    Audio,
    /// The Wi-Fi service: its radio, at settingsd's start.
    Wifi,
    /// apple-dcpd's brightness.
    Display,
    /// powerd's display turn-off times.
    Power,
}

/// What a key may hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An IANA time zone name.
    Zone,
    /// One of these words.
    Choice(&'static [&'static str]),
    /// A comma list of keyboard layout names, at least one, in order, each once.
    Layouts,
    /// A whole number in this range.
    Range(u32, u32),
    /// `0` or `1`.
    Flag,
    /// Seconds in this range, or `never`.
    Seconds(u32, u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub name: &'static str,
    pub kind: Kind,
    pub owner: Owner,
    /// The built-in default. Empty for one the owner reports (brightness).
    pub default: &'static str,
}

/// The layouts a user can choose: every one but the test composer.
pub const LAYOUTS: &[&str] = &["us", "us-intl", "ar"];
/// The display turn-off times the Display page offers, in seconds; 0 is never.
pub const DISPLAY_OFF: &[u32] = &[60, 120, 300, 600, 900, 1800, 0];

pub const KEYS: &[Key] = &[
    crate::documents::KEYS[0], crate::documents::KEYS[1], crate::documents::KEYS[2],
    crate::documents::KEYS[3], crate::documents::KEYS[4],
    Key { name: "timezone", kind: Kind::Zone, owner: Owner::Window, default: oscar_desktop::timezone::DEFAULT },
    Key { name: "background", kind: Kind::Choice(&["default","slate","blue","green","fit","fill"]), owner: Owner::Window, default: "default" },
    Key { name: "text-size", kind: Kind::Range(13, 21), owner: Owner::Window, default: "13" },
    Key { name: "strong-focus", kind: Kind::Flag, owner: Owner::Window, default: "0" },
    Key { name: "clock", kind: Kind::Choice(&["24", "12"]), owner: Owner::Window, default: "24" },
    Key { name: "layout", kind: Kind::Layouts, owner: Owner::Window, default: "us" },
    Key { name: "key-repeat-delay", kind: Kind::Range(200, 1000), owner: Owner::Window, default: "500" },
    Key { name: "key-repeat-rate", kind: Kind::Range(2, 40), owner: Owner::Window, default: "30" },
    Key { name: "pointer-speed", kind: Kind::Range(1, 10), owner: Owner::Window, default: "5" },
    Key { name: "natural-scroll", kind: Kind::Flag, owner: Owner::Window, default: "0" },
    Key { name: "volume", kind: Kind::Range(0, 100), owner: Owner::Audio, default: "50" },
    Key { name: "mute", kind: Kind::Flag, owner: Owner::Audio, default: "0" },
    Key { name: "wifi", kind: Kind::Flag, owner: Owner::Wifi, default: "1" },
    Key { name: "brightness", kind: Kind::Range(1, 100), owner: Owner::Display, default: "" },
    Key { name: "display-off-battery", kind: Kind::Seconds(60, 1800), owner: Owner::Power, default: "120" },
    Key { name: "display-off-charger", kind: Kind::Seconds(60, 1800), owner: Owner::Power, default: "600" },
];

pub fn find(name: &str) -> Option<&'static Key> {
    KEYS.iter().find(|key| key.name == name)
}

impl Kind {
    /// The value as it is kept, if `text` is one this kind may hold: `0500` is `500`, ` us , ar` is `us,ar`.
    pub fn normal(self, text: &str) -> Option<String> {
        let text = text.trim();
        match self {
            Kind::Zone => oscar_desktop::timezone::zone(text).map(|_| String::from(text)),
            Kind::Choice(words) => words.contains(&text).then(|| String::from(text)),
            Kind::Layouts => {
                let mut names: Vec<&str> = Vec::new();
                for name in text.split(',').map(str::trim) {
                    if !LAYOUTS.contains(&name) || names.contains(&name) {
                        return None;
                    }
                    names.push(name);
                }
                (!names.is_empty()).then(|| names.join(","))
            }
            Kind::Range(least, most) => number(text).filter(|n| (least..=most).contains(n)).map(|n| alloc::format!("{n}")),
            Kind::Flag => matches!(text, "0" | "1").then(|| String::from(text)),
            Kind::Seconds(least, most) => {
                if text == "never" {
                    return Some(String::from("never"));
                }
                number(text).filter(|n| (least..=most).contains(n)).map(|n| alloc::format!("{n}"))
            }
        }
    }
    /// How the kind is described on the wire: `zone`, `choice 24 12`, `layouts us us-intl ar`, `range 0 100`, `flag`,
    /// `seconds 60 1800`.
    pub fn describe(self) -> String {
        match self {
            Kind::Zone => String::from("zone"),
            Kind::Choice(words) => alloc::format!("choice {}", words.join(" ")),
            Kind::Layouts => alloc::format!("layouts {}", LAYOUTS.join(" ")),
            Kind::Range(least, most) => alloc::format!("range {least} {most}"),
            Kind::Flag => String::from("flag"),
            Kind::Seconds(least, most) => alloc::format!("seconds {least} {most}"),
        }
    }
    /// The kind a description names.
    pub fn parse(text: &str) -> Option<Kind> {
        let mut words = text.split(' ');
        let range = |words: &mut core::str::Split<char>| -> Option<(u32, u32)> {
            Some((number(words.next()?)?, number(words.next()?)?))
        };
        match words.next()? {
            "zone" => Some(Kind::Zone),
            "flag" => Some(Kind::Flag),
            "range" => range(&mut words).map(|(a, b)| Kind::Range(a, b)),
            "seconds" => range(&mut words).map(|(a, b)| Kind::Seconds(a, b)),
            // A client knows only the words this version has.
            "choice" => {
                let theirs: Vec<&str> = words.collect();
                KEYS.iter().find_map(|key| match key.kind {
                    Kind::Choice(ours) if ours == theirs.as_slice() => Some(key.kind),
                    _ => None,
                })
            }
            "layouts" => Some(Kind::Layouts),
            _ => None,
        }
    }
}

/// Seconds from a value: `never` is None.
pub fn seconds(value: &str) -> Option<u32> {
    number(value)
}

fn number(text: &str) -> Option<u32> {
    if text.is_empty() || text.len() > 9 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}
