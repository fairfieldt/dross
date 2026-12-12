//! Scan code set 1, which is what the controller's translation makes of the keyboard's own set 2, into a boot
//! keyboard report: a modifier byte and up to six USB HID keyboard usages, as `dross_rt::seat::Seat::keyboard` takes
//! them from any keyboard.
//!
//! A key's make code is under 0x80 and its break code is the same with bit 7 set. The keys the 101-key keyboard added
//! send `E0` first; Pause sends `E1 1D 45 E1 9D C5` when pressed and nothing when let go. The usages are those of
//! Microsoft's "USB HID to PS/2 Scan Code Translation Table", which is also where F13 to F24 (`64` to `6E`, `76`)
//! come from: QEMU and Linux place those twelve elsewhere, and no keyboard this was written for has them.
//!
//! A keyboard repeats a held key by sending its make code again. Those change nothing in the report, so nothing is
//! published for them: the window server times its own repeats.

/// Before a key's own byte: one of the keys the 101-key keyboard added.
const EXTENDED: u8 = 0xe0;
/// Starts Pause's sequence.
const PAUSE: u8 = 0xe1;
/// Left Ctrl's code, which Pause's sequence borrows after `E1`, and Num Lock's, which ends it.
const PAUSE_CONTROL: u8 = 0x1d;
const PAUSE_KEY: u8 = 0x45;
/// The keyboard passed the self-test it runs when it gets power or is reset. Also Left Shift's break code.
const SELF_TEST_PASSED: u8 = 0xaa;
/// The keyboard had more to say than its buffer holds, and some of it is lost. A translating controller makes this
/// of set 2's 0x00; a keyboard that speaks set 1 itself may send either.
const OVERRUN: [u8; 2] = [0x00, 0xff];
/// The two Korean keys, which have make codes with bit 7 set and no break codes.
const HANJA: u8 = 0xf1;
const HANGUL: u8 = 0xf2;

const USAGE_PRINT_SCREEN: u8 = 0x46;
const USAGE_PAUSE: u8 = 0x48;
const USAGE_HANGUL: u8 = 0x90;
const USAGE_HANJA: u8 = 0x91;
const USAGE_LEFT_CONTROL: u8 = 0xe0;
const USAGE_RIGHT_SUPER: u8 = 0xe7;
/// Left Shift in a report's modifier byte.
const LEFT_SHIFT: u8 = 1 << 1;

/// The usage of the key that sends `code` with no prefix.
fn plain(code: u8) -> Option<u8> {
    Some(match code {
        0x01 => 0x29,                        // Esc
        0x02..=0x0a => 0x1e + (code - 0x02), // 1 to 9
        0x0b => 0x27,                        // 0
        0x0c => 0x2d,                        // -
        0x0d => 0x2e,                        // =
        0x0e => 0x2a,                        // Backspace
        0x0f => 0x2b,                        // Tab
        0x10 => 0x14,                        // Q
        0x11 => 0x1a,                        // W
        0x12 => 0x08,                        // E
        0x13 => 0x15,                        // R
        0x14 => 0x17,                        // T
        0x15 => 0x1c,                        // Y
        0x16 => 0x18,                        // U
        0x17 => 0x0c,                        // I
        0x18 => 0x12,                        // O
        0x19 => 0x13,                        // P
        0x1a => 0x2f,                        // [
        0x1b => 0x30,                        // ]
        0x1c => 0x28,                        // Enter
        0x1d => USAGE_LEFT_CONTROL,
        0x1e => 0x04,                        // A
        0x1f => 0x16,                        // S
        0x20 => 0x07,                        // D
        0x21 => 0x09,                        // F
        0x22 => 0x0a,                        // G
        0x23 => 0x0b,                        // H
        0x24 => 0x0d,                        // J
        0x25 => 0x0e,                        // K
        0x26 => 0x0f,                        // L
        0x27 => 0x33,                        // ;
        0x28 => 0x34,                        // '
        0x29 => 0x35,                        // `
        0x2a => 0xe1,                        // Left Shift
        0x2b => 0x31,                        // Backslash, and the key beside Enter on ISO keyboards
        0x2c => 0x1d,                        // Z
        0x2d => 0x1b,                        // X
        0x2e => 0x06,                        // C
        0x2f => 0x19,                        // V
        0x30 => 0x05,                        // B
        0x31 => 0x11,                        // N
        0x32 => 0x10,                        // M
        0x33 => 0x36,                        // ,
        0x34 => 0x37,                        // .
        0x35 => 0x38,                        // /
        0x36 => 0xe5,                        // Right Shift
        0x37 => 0x55,                        // Keypad *
        0x38 => 0xe2,                        // Left Alt
        0x39 => 0x2c,                        // Space
        0x3a => 0x39,                        // Caps Lock
        0x3b..=0x44 => 0x3a + (code - 0x3b), // F1 to F10
        0x45 => 0x53,                        // Num Lock
        0x46 => 0x47,                        // Scroll Lock
        0x47 => 0x5f,                        // Keypad 7
        0x48 => 0x60,                        // Keypad 8
        0x49 => 0x61,                        // Keypad 9
        0x4a => 0x56,                        // Keypad -
        0x4b => 0x5c,                        // Keypad 4
        0x4c => 0x5d,                        // Keypad 5
        0x4d => 0x5e,                        // Keypad 6
        0x4e => 0x57,                        // Keypad +
        0x4f => 0x59,                        // Keypad 1
        0x50 => 0x5a,                        // Keypad 2
        0x51 => 0x5b,                        // Keypad 3
        0x52 => 0x62,                        // Keypad 0
        0x53 => 0x63,                        // Keypad .
        0x54 => USAGE_PRINT_SCREEN,          // As Print Screen sends it while Alt is held (SysRq)
        0x56 => 0x64,                        // The key beside Left Shift on ISO keyboards
        0x57 => 0x44,                        // F11
        0x58 => 0x45,                        // F12
        0x59 => 0x67,                        // Keypad =
        0x5c => 0x8c,                        // International 6: the PC-9800's keypad comma
        0x64..=0x6e => 0x68 + (code - 0x64), // F13 to F23
        0x70 => 0x88,                        // International 2: Katakana/Hiragana
        0x73 => 0x87,                        // International 1: Ro, and Brazil's second slash key
        0x76 => 0x73,                        // F24
        0x77 => 0x93,                        // Language 4: Hiragana
        0x78 => 0x92,                        // Language 3: Katakana
        0x79 => 0x8a,                        // International 4: Henkan
        0x7b => 0x8b,                        // International 5: Muhenkan
        0x7d => 0x89,                        // International 3: Yen
        0x7e => 0x85,                        // Brazil's keypad comma
        _ => return None,
    })
}

/// The usage of the key that sends `code` after `E0`. The shifts a keyboard puts around some of these keys so that
/// an 84-key keyboard's software reads them right (`E0 2A`, `E0 36` and their breaks) are no key and have no usage.
fn extended(code: u8) -> Option<u8> {
    Some(match code {
        0x1c => 0x58,               // Keypad Enter
        0x1d => 0xe4,               // Right Ctrl
        0x20 => 0x7f,               // Mute
        0x2e => 0x81,               // Volume down
        0x30 => 0x80,               // Volume up
        0x35 => 0x54,               // Keypad /
        0x37 => USAGE_PRINT_SCREEN,
        0x38 => 0xe6,               // Right Alt
        0x46 => USAGE_PAUSE,        // As Pause sends it while Ctrl is held (Break)
        0x47 => 0x4a,               // Home
        0x48 => 0x52,               // Up
        0x49 => 0x4b,               // Page Up
        0x4b => 0x50,               // Left
        0x4d => 0x4f,               // Right
        0x4f => 0x4d,               // End
        0x50 => 0x51,               // Down
        0x51 => 0x4e,               // Page Down
        0x52 => 0x49,               // Insert
        0x53 => 0x4c,               // Delete
        0x5b => 0xe3,               // Left Windows
        0x5c => USAGE_RIGHT_SUPER,  // Right Windows
        0x5d => 0x65,               // Menu
        0x5e => 0x66,               // Power
        _ => return None,
    })
}

/// What the keyboard said of itself, beside the keys it moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// It has just had its power back or been plugged in, and starts with every key up.
    Restarted,
    /// It lost key codes.
    Overrun,
}

/// Where in a key's sequence the next byte falls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prefix {
    None,
    Extended,
    /// `E1` came: Pause's Ctrl is next.
    Pause,
    /// `E1` and the Ctrl came: Pause's own byte is next.
    PauseKey,
}

/// The keyboard's keys as its bytes say they are.
pub struct Keyboard {
    report: [u8; 8],
    prefix: Prefix,
}

impl Default for Keyboard {
    fn default() -> Self {
        Self { report: [0; 8], prefix: Prefix::None }
    }
}

impl Keyboard {
    /// The report as it stands.
    pub fn report(&self) -> &[u8; 8] {
        &self.report
    }

    /// Takes the keyboard's next byte. `changed` hears each report it makes and the one before; a key with no break
    /// code of its own makes two.
    pub fn byte(&mut self, byte: u8, mut changed: impl FnMut(&[u8; 8], &[u8; 8])) -> Option<Event> {
        let prefix = core::mem::replace(&mut self.prefix, Prefix::None);
        let (code, down) = (byte & 0x7f, byte & 0x80 == 0);
        match prefix {
            // Whatever sequence it interrupts is lost with the rest.
            _ if OVERRUN.contains(&byte) => return self.lost(changed),
            _ if byte == EXTENDED => self.prefix = Prefix::Extended,
            _ if byte == PAUSE => self.prefix = Prefix::Pause,
            Prefix::Pause if code == PAUSE_CONTROL => self.prefix = Prefix::PauseKey,
            Prefix::PauseKey if code == PAUSE_KEY => self.set(USAGE_PAUSE, down, &mut changed),
            Prefix::Extended => {
                if let Some(usage) = extended(code) {
                    self.set(usage, down, &mut changed);
                }
            }
            // No prefix, or one this byte doesn't follow: the byte stands for itself.
            _ => return self.unprefixed(byte, changed),
        }
        None
    }

    fn unprefixed(&mut self, byte: u8, mut changed: impl FnMut(&[u8; 8], &[u8; 8])) -> Option<Event> {
        match byte {
            // Left Shift's break code only while Left Shift is down.
            SELF_TEST_PASSED if self.report[0] & LEFT_SHIFT == 0 => {
                self.release(changed);
                return Some(Event::Restarted);
            }
            HANJA | HANGUL => {
                let usage = if byte == HANJA { USAGE_HANJA } else { USAGE_HANGUL };
                self.set(usage, true, &mut changed);
                self.set(usage, false, &mut changed);
            }
            // The break codes that are also a device's answers (0xfa, 0xfe and the like) fall here too: they let go
            // of keys that are not down.
            _ => {
                if let Some(usage) = plain(byte & 0x7f) {
                    self.set(usage, byte & 0x80 == 0, &mut changed);
                }
            }
        }
        None
    }

    /// Some codes never arrived, and a key's break may be among them: with every key let go, none can stay down
    /// (and repeat in the window server) for a break that will not come. A key still held comes back with its next
    /// repeat.
    fn lost(&mut self, changed: impl FnMut(&[u8; 8], &[u8; 8])) -> Option<Event> {
        self.release(changed);
        Some(Event::Overrun)
    }

    /// Lets go of every key and forgets a sequence left half read.
    pub fn release(&mut self, mut changed: impl FnMut(&[u8; 8], &[u8; 8])) {
        self.prefix = Prefix::None;
        let last = core::mem::take(&mut self.report);
        if last != self.report {
            changed(&self.report, &last);
        }
    }

    /// Presses or lets go of one key. A seventh key down at once has no place in the report and is left out.
    fn set(&mut self, usage: u8, down: bool, changed: &mut impl FnMut(&[u8; 8], &[u8; 8])) {
        let last = self.report;
        if (USAGE_LEFT_CONTROL..=USAGE_RIGHT_SUPER).contains(&usage) {
            let bit = 1 << (usage - USAGE_LEFT_CONTROL);
            self.report[0] = if down { self.report[0] | bit } else { self.report[0] & !bit };
        } else {
            let keys = &mut self.report[2..];
            match keys.iter().position(|&key| key == usage) {
                Some(at) if !down => {
                    keys.copy_within(at + 1.., at);
                    keys[5] = 0;
                }
                None if down => {
                    if let Some(free) = keys.iter_mut().find(|key| **key == 0) {
                        *free = usage;
                    }
                }
                _ => {}
            }
        }
        if self.report != last {
            changed(&self.report, &last);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reports `bytes` make, in order, and the events.
    fn feed(keyboard: &mut Keyboard, bytes: &[u8]) -> (Vec<[u8; 8]>, Vec<Event>) {
        let (mut reports, mut events) = (Vec::new(), Vec::new());
        for &byte in bytes {
            let before = *keyboard.report();
            let mut expected = before;
            events.extend(keyboard.byte(byte, |report, last| {
                assert_eq!(*last, expected, "the report before is the last one heard");
                expected = *report;
                reports.push(*report);
            }));
        }
        (reports, events)
    }
    fn reports(bytes: &[u8]) -> Vec<[u8; 8]> {
        feed(&mut Keyboard::default(), bytes).0
    }
    fn keys(modifiers: u8, keys: &[u8]) -> [u8; 8] {
        let mut report = [0; 8];
        report[0] = modifiers;
        report[2..2 + keys.len()].copy_from_slice(keys);
        report
    }

    #[test]
    fn letters_digits_and_modifiers_press_and_release() {
        assert_eq!(reports(&[0x1e, 0x9e]), [keys(0, &[0x04]), keys(0, &[])], "A");
        assert_eq!(reports(&[0x2a, 0x2c, 0xac, 0xaa]), [keys(2, &[]), keys(2, &[0x1d]), keys(2, &[]), keys(0, &[])], "Shift+Z");
        assert_eq!(reports(&[0x1d, 0x38, 0x36]), [keys(0x01, &[]), keys(0x05, &[]), keys(0x25, &[])], "left Ctrl, left Alt, right Shift");
        assert_eq!(reports(&[0x02, 0x0b]), [keys(0, &[0x1e]), keys(0, &[0x1e, 0x27])], "1 then 0");
        assert_eq!(reports(&[0x3b, 0xbb, 0x44, 0xc4, 0x57, 0xd7, 0x58]).iter().step_by(2).map(|r| r[2]).collect::<Vec<_>>(),
            [0x3a, 0x43, 0x44, 0x45], "F1, F10, F11, F12");
    }

    #[test]
    fn every_letter_and_digit_has_its_own_usage() {
        let mut seen = std::collections::BTreeSet::new();
        for code in (0x10..=0x19).chain(0x1e..=0x26).chain(0x2c..=0x32).chain(0x02..=0x0b) {
            let usage = plain(code).unwrap();
            assert!((0x04..=0x27).contains(&usage), "{code:#x}");
            assert!(seen.insert(usage), "{code:#x}");
        }
        assert_eq!(seen.len(), 36);
    }

    #[test]
    fn extended_keys_are_not_the_keypad_keys_that_share_their_codes() {
        assert_eq!(reports(&[0xe0, 0x48, 0xe0, 0xc8]), [keys(0, &[0x52]), keys(0, &[])], "Up");
        assert_eq!(reports(&[0x48, 0xc8]), [keys(0, &[0x60]), keys(0, &[])], "keypad 8");
        assert_eq!(reports(&[0xe0, 0x1d, 0xe0, 0x38]), [keys(0x10, &[]), keys(0x50, &[])], "right Ctrl, right Alt");
        assert_eq!(reports(&[0xe0, 0x5b, 0xe0, 0x5c, 0xe0, 0x5d]), [keys(0x08, &[]), keys(0x88, &[]), keys(0x88, &[0x65])], "Windows keys and Menu");
        assert_eq!(reports(&[0xe0, 0x1c, 0x1c]), [keys(0, &[0x58]), keys(0, &[0x58, 0x28])], "keypad Enter and Enter");
        let navigation = [(0x47, 0x4a), (0x49, 0x4b), (0x4b, 0x50), (0x4d, 0x4f), (0x4f, 0x4d), (0x50, 0x51), (0x51, 0x4e), (0x52, 0x49), (0x53, 0x4c), (0x35, 0x54)];
        for (code, usage) in navigation {
            assert_eq!(reports(&[0xe0, code, 0xe0, code | 0x80]), [keys(0, &[usage]), keys(0, &[])], "E0 {code:#x}");
        }
    }

    #[test]
    fn the_shifts_around_extended_keys_are_no_keys() {
        // Print Screen alone, and Insert with Num Lock on: both arrive wrapped in a Left Shift that nobody pressed.
        assert_eq!(reports(&[0xe0, 0x2a, 0xe0, 0x37, 0xe0, 0xb7, 0xe0, 0xaa]), [keys(0, &[0x46]), keys(0, &[])]);
        assert_eq!(reports(&[0xe0, 0x2a, 0xe0, 0x52, 0xe0, 0xd2, 0xe0, 0xaa]), [keys(0, &[0x49]), keys(0, &[])]);
        // And an arrow with Shift held arrives with the Shift let go around it; the Shift the user holds stays.
        assert_eq!(reports(&[0x36, 0xe0, 0xb6, 0xe0, 0x4b, 0xe0, 0xcb, 0xe0, 0x36]), [keys(0x20, &[]), keys(0x20, &[0x50]), keys(0x20, &[])]);
    }

    #[test]
    fn print_screen_is_one_key_however_it_is_sent() {
        // With Alt held it is a plain 0x54, and a key pressed one way can be let go the other.
        assert_eq!(reports(&[0x38, 0x54, 0xd4]), [keys(4, &[]), keys(4, &[0x46]), keys(4, &[])]);
        assert_eq!(reports(&[0xe0, 0x37, 0xd4]), [keys(0, &[0x46]), keys(0, &[])]);
    }

    #[test]
    fn pause_is_pressed_and_let_go_by_its_one_sequence() {
        assert_eq!(reports(&[0xe1, 0x1d, 0x45, 0xe1, 0x9d, 0xc5]), [keys(0, &[0x48]), keys(0, &[])]);
        // With Ctrl held it is Break, which is the same key.
        assert_eq!(reports(&[0x1d, 0xe0, 0x46, 0xe0, 0xc6]), [keys(1, &[]), keys(1, &[0x48]), keys(1, &[])]);
        // Its Ctrl and Num Lock are neither.
        assert_eq!(reports(&[0xe1, 0x1d, 0x45])[0], keys(0, &[0x48]));
    }

    #[test]
    fn a_sequence_cut_short_does_not_swallow_the_next_key() {
        assert_eq!(reports(&[0xe1, 0x1e]), [keys(0, &[0x04])], "E1 then A");
        assert_eq!(reports(&[0xe1, 0x1d, 0x1e]), [keys(0, &[0x04])], "E1, Ctrl's byte, then A");
        assert_eq!(reports(&[0xe1, 0xe0, 0x48]), [keys(0, &[0x52])], "E1 then Up");
        assert_eq!(reports(&[0xe0, 0xe0, 0x48]), [keys(0, &[0x52])], "E0 twice");
    }

    #[test]
    fn a_repeated_make_code_publishes_nothing() {
        assert_eq!(reports(&[0x1e, 0x1e, 0x1e, 0x9e]), [keys(0, &[0x04]), keys(0, &[])]);
        assert_eq!(reports(&[0xe0, 0x4d, 0xe0, 0x4d]), [keys(0, &[0x4f])]);
        assert_eq!(reports(&[0x2a, 0x2a]), [keys(2, &[])]);
    }

    #[test]
    fn a_seventh_key_is_left_out_until_there_is_room() {
        let mut keyboard = Keyboard::default();
        let (made, _) = feed(&mut keyboard, &[0x1e, 0x30, 0x2e, 0x20, 0x12, 0x21, 0x22]);
        assert_eq!(made.len(), 6);
        assert_eq!(*keyboard.report(), keys(0, &[0x04, 0x05, 0x06, 0x07, 0x08, 0x09]));
        // Its break changes nothing; with a key gone, its next repeat finds room.
        assert!(feed(&mut keyboard, &[0xa2]).0.is_empty());
        assert_eq!(feed(&mut keyboard, &[0x9e, 0x22]).0, [keys(0, &[0x05, 0x06, 0x07, 0x08, 0x09]), keys(0, &[0x05, 0x06, 0x07, 0x08, 0x09, 0x0a])]);
    }

    #[test]
    fn a_self_test_result_nobody_asked_for_is_a_new_keyboard() {
        let mut keyboard = Keyboard::default();
        assert_eq!(feed(&mut keyboard, &[0x1d, 0x1e, 0xaa]), (vec![keys(1, &[]), keys(1, &[0x04]), keys(0, &[])], vec![Event::Restarted]));
        // With nothing down there is nothing to publish, and the event is still told.
        assert_eq!(feed(&mut keyboard, &[0xaa]), (vec![], vec![Event::Restarted]));
        // While Left Shift is down the same byte is Left Shift let go.
        assert_eq!(feed(&mut keyboard, &[0x2a, 0x1e, 0xaa]), (vec![keys(2, &[]), keys(2, &[0x04]), keys(0, &[0x04])], vec![]));
    }

    #[test]
    fn an_overrun_lets_go_of_every_key() {
        for marker in [0x00, 0xff] {
            let mut keyboard = Keyboard::default();
            assert_eq!(feed(&mut keyboard, &[0x2a, 0x1e, marker]), (vec![keys(2, &[]), keys(2, &[0x04]), keys(0, &[])], vec![Event::Overrun]));
            // Also in the middle of a sequence, which is then over.
            assert_eq!(feed(&mut keyboard, &[0xe0, marker, 0x48]), (vec![keys(0, &[0x60])], vec![Event::Overrun]));
        }
    }

    #[test]
    fn a_device_answer_among_the_keys_moves_none() {
        let mut keyboard = Keyboard::default();
        assert_eq!(feed(&mut keyboard, &[0x1e, 0xfa, 0xfe, 0xee, 0xfc, 0xfd]), (vec![keys(0, &[0x04])], vec![]));
        // Yen's break code is one of them, and still lets go of Yen.
        assert_eq!(feed(&mut keyboard, &[0x7d, 0xfd]).0, [keys(0, &[0x04, 0x89]), keys(0, &[0x04])]);
    }

    #[test]
    fn the_korean_keys_are_pressed_and_let_go_at_once() {
        assert_eq!(reports(&[0xf2, 0xf1]), [keys(0, &[0x90]), keys(0, &[]), keys(0, &[0x91]), keys(0, &[])]);
    }

    #[test]
    fn japanese_and_other_added_keys_have_their_usages() {
        for (code, usage) in [(0x70, 0x88), (0x73, 0x87), (0x79, 0x8a), (0x7b, 0x8b), (0x7d, 0x89), (0x56, 0x64), (0x7e, 0x85), (0x59, 0x67)] {
            assert_eq!(reports(&[code, code | 0x80]), [keys(0, &[usage]), keys(0, &[])], "{code:#x}");
        }
        assert_eq!(plain(0x64), Some(0x68), "F13");
        assert_eq!(plain(0x6e), Some(0x72), "F23");
        assert_eq!(plain(0x76), Some(0x73), "F24");
        assert_eq!((extended(0x20), extended(0x2e), extended(0x30), extended(0x5e)), (Some(0x7f), Some(0x81), Some(0x80), Some(0x66)));
    }

    #[test]
    fn no_code_maps_outside_what_a_report_can_carry() {
        for code in 0..0x80 {
            for usage in [plain(code), extended(code)].into_iter().flatten() {
                assert!((0x04..=0xe7).contains(&usage), "{code:#x} gives {usage:#x}");
            }
        }
        // Codes with no key stay unknown rather than guessed at.
        assert_eq!((plain(0x00), plain(0x55), plain(0x7f), extended(0x2a), extended(0x36)), (None, None, None, None, None));
    }

    #[test]
    fn release_lets_go_and_forgets_a_prefix() {
        let mut keyboard = Keyboard::default();
        feed(&mut keyboard, &[0x1d, 0x1e, 0xe0]);
        let mut heard = Vec::new();
        keyboard.release(|report, last| heard.push((*report, *last)));
        assert_eq!(heard, [(keys(0, &[]), keys(1, &[0x04]))]);
        keyboard.release(|_, _| panic!("nothing was down"));
        assert_eq!(feed(&mut keyboard, &[0x48]).0, [keys(0, &[0x60])], "the E0 before the release is forgotten");
    }
}
