//! Linux input event codes as the desktop's HID keyboard state and button masks.

/// A key's HID usage, or the bit it holds in a boot keyboard report's modifier byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    Usage(u8),
    Modifier(u8),
}

/// From Linux's uapi/linux/input-event-codes.h and the USB HID usage tables.
pub fn code(event: u16) -> Option<Code> {
    use Code::{Modifier, Usage};
    Some(match event {
        1 => Usage(0x29),                          // Esc
        58 => Usage(0x39),                         // Caps Lock
        59..=68 => Usage(0x3a + (event - 59) as u8), // F1..F10
        69 => Usage(0x53),                         // Num Lock
        70 => Usage(0x47),                         // Scroll Lock
        71 => Usage(0x5f),                         // Keypad 7
        72 => Usage(0x60),
        73 => Usage(0x61),
        74 => Usage(0x56),                         // Keypad -
        75 => Usage(0x5c),                         // Keypad 4
        76 => Usage(0x5d),
        77 => Usage(0x5e),
        78 => Usage(0x57),                         // Keypad +
        79 => Usage(0x59),                         // Keypad 1
        80 => Usage(0x5a),
        81 => Usage(0x5b),
        82 => Usage(0x62),                         // Keypad 0
        83 => Usage(0x63),                         // Keypad .
        86 => Usage(0x64),                         // The extra key beside left Shift
        87 => Usage(0x44),                         // F11
        88 => Usage(0x45),                         // F12
        98 => Usage(0x54),                         // Keypad /
        55 => Usage(0x55),                         // Keypad *
        99 => Usage(0x46),                         // Print Screen
        110 => Usage(0x49),                        // Insert
        116 => Usage(0x66),                        // Power
        119 => Usage(0x48),                        // Pause
        127 => Usage(0x65),                        // Menu
        2..=10 => Usage(0x1e + (event - 2) as u8), // 1..9
        11 => Usage(0x27),                         // 0
        12 => Usage(0x2d),                         // -
        13 => Usage(0x2e),                         // =
        14 => Usage(0x2a),                         // Backspace
        15 => Usage(0x2b),                         // Tab
        16 => Usage(0x14),                         // Q
        17 => Usage(0x1a),
        18 => Usage(0x08),
        19 => Usage(0x15),
        20 => Usage(0x17),
        21 => Usage(0x1c),
        22 => Usage(0x18),
        23 => Usage(0x0c),
        24 => Usage(0x12),
        25 => Usage(0x13), // P
        26 => Usage(0x2f), // [
        27 => Usage(0x30), // ]
        28 => Usage(0x28), // Enter
        29 => Modifier(0x01),
        30 => Usage(0x04), // A
        31 => Usage(0x16),
        32 => Usage(0x07),
        33 => Usage(0x09),
        34 => Usage(0x0a),
        35 => Usage(0x0b),
        36 => Usage(0x0d),
        37 => Usage(0x0e),
        38 => Usage(0x0f), // L
        39 => Usage(0x33), // ;
        40 => Usage(0x34), // '
        41 => Usage(0x35), // `
        42 => Modifier(0x02),
        43 => Usage(0x31), // backslash
        44 => Usage(0x1d), // Z
        45 => Usage(0x1b),
        46 => Usage(0x06),
        47 => Usage(0x19),
        48 => Usage(0x05),
        49 => Usage(0x11),
        50 => Usage(0x10), // M
        51 => Usage(0x36), // ,
        52 => Usage(0x37), // .
        53 => Usage(0x38), // /
        54 => Modifier(0x20),
        56 => Modifier(0x04),
        57 => Usage(0x2c), // Space
        96 => Usage(0x58), // Keypad Enter
        97 => Modifier(0x10),
        100 => Modifier(0x40),
        102 => Usage(0x4a), // Home
        103 => Usage(0x52), // Up
        104 => Usage(0x4b), // Page Up
        105 => Usage(0x50), // Left
        106 => Usage(0x4f), // Right
        107 => Usage(0x4d), // End
        108 => Usage(0x51), // Down
        109 => Usage(0x4e), // Page Down
        111 => Usage(0x4c), // Delete
        125 => Modifier(0x08),
        126 => Modifier(0x80),
        _ => return None,
    })
}

/// A pointer button's bit in a mouse report.
pub fn button(event: u16) -> Option<u8> {
    match event {
        0x110 => Some(1),
        0x111 => Some(2),
        0x112 => Some(4),
        0x113 => Some(8),
        0x114 => Some(16),
        _ => None,
    }
}

/// A boot keyboard report: modifiers, a reserved byte and up to six pressed usages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report(pub [u8; 8]);

impl Report {
    pub fn set(&mut self, code: Code, down: bool) {
        match code {
            Code::Modifier(bit) => {
                if down {
                    self.0[0] |= bit;
                } else {
                    self.0[0] &= !bit;
                }
            }
            Code::Usage(usage) => {
                let keys = &mut self.0[2..];
                if let Some(at) = keys.iter().position(|&k| k == usage) {
                    if !down {
                        keys.copy_within(at + 1.., at);
                        keys[5] = 0;
                    }
                } else if down {
                    if let Some(slot) = keys.iter_mut().find(|k| **k == 0) {
                        *slot = usage;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_beyond_typing_map_to_hid() {
        assert_eq!(code(59), Some(Code::Usage(0x3a)), "F1");
        assert_eq!(code(68), Some(Code::Usage(0x43)), "F10");
        assert_eq!(code(87), Some(Code::Usage(0x44)), "F11");
        assert_eq!(code(88), Some(Code::Usage(0x45)), "F12");
        assert_eq!(code(58), Some(Code::Usage(0x39)), "Caps Lock");
        assert_eq!(code(69), Some(Code::Usage(0x53)), "Num Lock");
        assert_eq!(code(79), Some(Code::Usage(0x59)), "Keypad 1");
        assert_eq!(code(82), Some(Code::Usage(0x62)), "Keypad 0");
        assert_eq!(code(110), Some(Code::Usage(0x49)), "Insert");
        assert_eq!(code(127), Some(Code::Usage(0x65)), "Menu");
        assert_eq!(code(116), Some(Code::Usage(0x66)), "Power");
        assert_eq!(button(0x113), Some(8), "back");
        assert_eq!(button(0x114), Some(16), "forward");
    }

    #[test]
    fn letters_digits_and_modifiers_map_to_hid() {
        assert_eq!(code(30), Some(Code::Usage(0x04)));
        assert_eq!(code(44), Some(Code::Usage(0x1d)));
        assert_eq!(code(2), Some(Code::Usage(0x1e)));
        assert_eq!(code(10), Some(Code::Usage(0x26)));
        assert_eq!(code(11), Some(Code::Usage(0x27)));
        assert_eq!(code(42), Some(Code::Modifier(0x02)));
        assert_eq!(code(0x110), None);
    }

    #[test]
    fn every_letter_has_a_distinct_usage() {
        let rows = [16..=25u16, 30..=38, 44..=50];
        let mut seen = std::collections::HashSet::new();
        for event in rows.into_iter().flatten() {
            let Some(Code::Usage(usage)) = code(event) else { panic!("{event}") };
            assert!((0x04..=0x1d).contains(&usage), "{event}");
            assert!(seen.insert(usage), "{event}");
        }
        assert_eq!(seen.len(), 26);
    }

    #[test]
    fn a_report_tracks_presses_and_releases_in_order() {
        let mut report = Report::default();
        report.set(Code::Modifier(0x02), true);
        report.set(Code::Usage(4), true);
        report.set(Code::Usage(5), true);
        report.set(Code::Usage(4), true);
        assert_eq!(report.0, [2, 0, 4, 5, 0, 0, 0, 0]);
        report.set(Code::Usage(4), false);
        report.set(Code::Modifier(0x02), false);
        assert_eq!(report.0, [0, 0, 5, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn a_seventh_key_is_dropped_and_releases_are_harmless() {
        let mut report = Report::default();
        for usage in 4..11 {
            report.set(Code::Usage(usage), true);
        }
        assert_eq!(report.0[2..], [4, 5, 6, 7, 8, 9]);
        report.set(Code::Usage(10), false);
        assert_eq!(report.0[2..], [4, 5, 6, 7, 8, 9]);
    }
}
