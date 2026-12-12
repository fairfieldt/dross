//! Boot keyboard reports as the log names them when no seat takes them ("key a"), as usbd's xHCI engine does.
use alloc::string::String;

/// New keys in `report` that weren't in `last` (boot keyboard reports: keys in bytes 2-7).
pub fn pressed<'a>(report: &'a [u8; 8], last: &'a [u8; 8]) -> impl Iterator<Item = u8> + 'a {
    report[2..8].iter().copied().filter(move |&k| k != 0 && !last[2..8].contains(&k))
}

/// A key's name: the letter or digit, shifted with either shift held, or a word for a few others.
pub fn key_name(k: u8, modifiers: u8) -> String {
    let shift = modifiers & 0x22 != 0;
    let c = match k {
        0x04..=0x1d => (b'a' + k - 0x04) as char,
        0x1e..=0x26 => (b'1' + k - 0x1e) as char,
        0x27 => '0',
        0x28 => return String::from("enter"),
        0x29 => return String::from("escape"),
        0x2a => return String::from("backspace"),
        0x2b => return String::from("tab"),
        0x2c => return String::from("space"),
        _ => return alloc::format!("{k:#04x}"),
    };
    let mut s = String::new();
    s.push(if shift { c.to_ascii_uppercase() } else { c });
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_new_keys() {
        assert_eq!(key_name(0x04, 0), "a");
        assert_eq!(key_name(0x05, 0x02), "B");
        assert_eq!(key_name(0x27, 0), "0");
        assert_eq!(key_name(0x2c, 0), "space");
        assert_eq!(key_name(0x3a, 0), "0x3a");
        let last = [0, 0, 4, 0, 0, 0, 0, 0];
        let now = [0, 0, 4, 5, 0, 0, 0, 0];
        assert_eq!(pressed(&now, &last).collect::<alloc::vec::Vec<_>>(), [5]);
        assert_eq!(pressed(&last, &now).count(), 0);
    }
}
