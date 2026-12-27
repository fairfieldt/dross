//! Apple Desktop Bus keyboard bytes to the boot keyboard report `dross_rt::seat::Seat::keyboard` takes.
//!
//! The ADB keyboard sends its Macintosh key number in the low seven bits of each byte; bit 7 set is the key-up for
//! that number. The table is the standard Macintosh key number to USB HID usage mapping used by the USB HID to
//! Apple/ADB tables. Modifier usages 0xe0..=0xe7 go in report byte 0; up to six other keys follow in bytes 2..8.
//! Command maps to HID left GUI (Left Super), as the desktop launcher expects Super+Space.

/// The HID usage for an ADB key number (0x00..=0x7f, without its key-up bit).
pub fn usage(adb_code: u8) -> Option<u8> {
    Some(match adb_code & 0x7f {
        0x00 => 0x04, // A
        0x01 => 0x16, // S
        0x02 => 0x07, // D
        0x03 => 0x09, // F
        0x04 => 0x0b, // H
        0x05 => 0x0a, // G
        0x06 => 0x1d, // Z
        0x07 => 0x1b, // X
        0x08 => 0x06, // C
        0x09 => 0x19, // V
        0x0b => 0x05, // B
        0x0c => 0x14, // Q
        0x0d => 0x1a, // W
        0x0e => 0x08, // E
        0x0f => 0x15, // R
        0x10 => 0x1c, // Y
        0x11 => 0x17, // T
        0x12 => 0x1e, // 1
        0x13 => 0x1f, // 2
        0x14 => 0x20, // 3
        0x15 => 0x21, // 4
        0x16 => 0x23, // 6
        0x17 => 0x22, // 5
        0x18 => 0x2e, // =
        0x19 => 0x26, // 9
        0x1a => 0x24, // 7
        0x1b => 0x2d, // -
        0x1c => 0x25, // 8
        0x1d => 0x27, // 0
        0x1e => 0x30, // ]
        0x1f => 0x12, // O
        0x20 => 0x18, // U
        0x21 => 0x2f, // [
        0x22 => 0x0c, // I
        0x23 => 0x13, // P
        0x24 => 0x28, // Return
        0x25 => 0x0f, // L
        0x26 => 0x0d, // J
        0x27 => 0x34, // '
        0x28 => 0x0e, // K
        0x29 => 0x33, // ;
        0x2a => 0x31, // backslash
        0x2b => 0x36, // ,
        0x2c => 0x38, // /
        0x2d => 0x11, // N
        0x2e => 0x10, // M
        0x2f => 0x37, // .
        0x30 => 0x2b, // Tab
        0x31 => 0x2c, // Space
        0x32 => 0x35, // `
        0x33 => 0x2a, // Delete (Backspace)
        0x35 => 0x29, // Escape
        0x36 => 0xe0, // Left Control
        0x37 => 0xe3, // Command -> Left GUI / Super
        0x38 => 0xe1, // Left Shift
        0x39 => 0x39, // Caps Lock
        0x3a => 0xe2, // Left Option -> Left Alt
        0x3b => 0x50, // Left Arrow
        0x3c => 0x4f, // Right Arrow
        0x3d => 0x51, // Down Arrow
        0x3e => 0x52, // Up Arrow
        0x41 => 0x63, // Keypad .
        0x43 => 0x55, // Keypad *
        0x45 => 0x57, // Keypad +
        0x47 => 0x53, // Keypad Clear / Num Lock
        0x48 => 0x80, // Volume Up
        0x49 => 0x81, // Volume Down
        0x4a => 0x7f, // Volume Mute
        0x4b => 0x54, // Keypad /
        0x4c => 0x58, // Keypad Enter
        0x4e => 0x56, // Keypad -
        0x51 => 0x67, // Keypad =
        0x52 => 0x62, // Keypad 0
        0x53 => 0x59, // Keypad 1
        0x54 => 0x5a, // Keypad 2
        0x55 => 0x5b, // Keypad 3
        0x56 => 0x5c, // Keypad 4
        0x57 => 0x5d, // Keypad 5
        0x58 => 0x5e, // Keypad 6
        0x59 => 0x5f, // Keypad 7
        0x5b => 0x60, // Keypad 8
        0x5c => 0x61, // Keypad 9
        0x60 => 0x3e, // F5
        0x61 => 0x3f, // F6
        0x62 => 0x40, // F7
        0x63 => 0x3c, // F3
        0x64 => 0x41, // F8
        0x65 => 0x42, // F9
        0x67 => 0x44, // F11
        0x69 => 0x68, // F13
        0x6b => 0x69, // F14
        0x6d => 0x43, // F10
        0x6f => 0x45, // F12
        0x71 => 0x6a, // F15
        0x72 => 0x49, // Help / Insert
        0x73 => 0x4a, // Home
        0x74 => 0x4b, // Page Up
        0x75 => 0x4c, // Forward Delete
        0x76 => 0x3d, // F4
        0x77 => 0x4d, // End
        0x78 => 0x3b, // F2
        0x79 => 0x4e, // Page Down
        0x7a => 0x3a, // F1
        0x7b => 0xe5, // Right Shift
        0x7c => 0xe6, // Right Option -> Right Alt
        0x7d => 0xe4, // Right Control
        0x7f => 0x66, // Power
        _ => return None,
    })
}

/// Decode one raw ADB keyboard byte: `Some((usage, pressed))`, or `None` for a key number this driver does not map.
pub fn decode(byte: u8) -> Option<(u8, bool)> {
    let code = byte & 0x7f;
    let pressed = byte & 0x80 == 0;
    usage(code).map(|usage| (usage, pressed))
}

/// The keys the keyboard has down, as one boot keyboard report.
pub struct Keyboard {
    modifiers: u8,
    pressed: [bool; 0xe0],
    report: [u8; 8],
}

impl Default for Keyboard {
    fn default() -> Self {
        Self { modifiers: 0, pressed: [false; 0xe0], report: [0; 8] }
    }
}

impl Keyboard {
    pub fn report(&self) -> &[u8; 8] {
        &self.report
    }

    /// Forget the held keys and modifiers, e.g. after the kernel ring overran or before a fresh run releases input.
    pub fn clear(&mut self) {
        self.modifiers = 0;
        self.pressed.fill(false);
        self.report = [0; 8];
    }

    /// Update one usage. Returns the new report and the previous one only when the boot report changed; a press of
    /// a seventh simultaneous key is remembered in the bitmap and appears as soon as a slot opens.
    pub fn set(&mut self, usage: u8, down: bool) -> Option<([u8; 8], [u8; 8])> {
        if (0xe0..=0xe7).contains(&usage) {
            let bit = 1 << (usage - 0xe0);
            if down {
                self.modifiers |= bit;
            } else {
                self.modifiers &= !bit;
            }
        } else if (4..=0xdf).contains(&usage) {
            self.pressed[usage as usize] = down;
        } else {
            return None;
        }
        let mut next = [0u8; 8];
        next[0] = self.modifiers;
        let mut at = 2;
        for usage in 4..=0xdf {
            if self.pressed[usage as usize] {
                if at < 8 {
                    next[at] = usage;
                    at += 1;
                } else {
                    break;
                }
            }
        }
        if next == self.report {
            None
        } else {
            let last = core::mem::replace(&mut self.report, next);
            Some((next, last))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pressed(code: u8) -> (u8, bool) {
        decode(code).unwrap()
    }

    #[test]
    fn command_is_left_gui_super_for_the_launcher() {
        assert_eq!(pressed(0x37), (0xe3, true));
        assert_eq!(decode(0x37 | 0x80), Some((0xe3, false)));
    }

    #[test]
    fn letters_digits_and_modifiers_are_the_usb_usages() {
        assert_eq!(pressed(0x00), (0x04, true), "A");
        assert_eq!(decode(0x00 | 0x80), Some((0x04, false)));
        assert_eq!(pressed(0x1d), (0x27, true), "0");
        assert_eq!(pressed(0x38), (0xe1, true), "Left Shift");
        assert_eq!(pressed(0x36), (0xe0, true), "Left Control");
        assert_eq!(pressed(0x3a), (0xe2, true), "Left Option");
        assert_eq!(pressed(0x24), (0x28, true), "Return");
        assert_eq!(pressed(0x31), (0x2c, true), "Space");
    }

    #[test]
    fn every_qemu_adb_key_maps_to_a_valid_non_modifier_or_modifier_usage() {
        // The key numbers QEMU's ADB keyboard can emit (adb-kbd.c linux_to_adb_keycode).
        let codes = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10, 0x11,
            0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20, 0x21, 0x22,
            0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x2b, 0x2c, 0x2d, 0x2e, 0x2f, 0x30, 0x31, 0x32, 0x33,
            0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x3b, 0x3c, 0x3d, 0x3e, 0x41, 0x43, 0x45, 0x47, 0x48, 0x49, 0x4a,
            0x4b, 0x4c, 0x4e, 0x51, 0x52, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5b, 0x5c, 0x60, 0x61, 0x62,
            0x63, 0x64, 0x65, 0x67, 0x69, 0x6b, 0x6d, 0x6f, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79,
            0x7a, 0x7b, 0x7c, 0x7d, 0x7f,
        ];
        for code in codes {
            let usage = usage(code).unwrap_or_else(|| panic!("missing ADB {code:#04x}"));
            assert!(
                (4..=0xdf).contains(&usage) || (0xe0..=0xe7).contains(&usage),
                "ADB {code:#04x} -> invalid usage {usage:#04x}"
            );
        }
        assert_eq!(usage(0x4e), Some(0x56), "Keypad -");
        assert_eq!(usage(0x59), Some(0x5f), "Keypad 7");
        assert_eq!(usage(0x45), Some(0x57), "Keypad +");
        assert_eq!(usage(0x3e), Some(0x52), "Up");
        assert_eq!(usage(0x3d), Some(0x51), "Down");
    }

    #[test]
    fn keyboard_report_holds_six_keys_and_keeps_a_seventh_for_later() {
        let mut k = Keyboard::default();
        let (r, l) = k.set(0x04, true).unwrap();
        assert_eq!(l, [0; 8]);
        assert_eq!(r[2], 0x04);
        assert!(k.set(0x04, true).is_none(), "repeat makes no report");
        let (r, _) = k.set(0x05, true).unwrap();
        assert_eq!(&r[2..4], &[0x04, 0x05]);
        let (r, _) = k.set(0xe3, true).unwrap();
        assert_eq!(r[0], 0x08, "Command is Left GUI");
        assert_eq!(r[2], 0x04);
        for usage in [0x06, 0x07, 0x08, 0x09] {
            k.set(usage, true);
        }
        let full = *k.report();
        assert_eq!(&full[2..8], &[0x04, 0x05, 0x06, 0x07, 0x08, 0x09]);
        assert!(k.set(0x0b, true).is_none(), "seventh key waits");
        let (r, mid) = k.set(0x04, false).unwrap();
        assert_eq!(&mid[2..8], &[0x04, 0x05, 0x06, 0x07, 0x08, 0x09]);
        assert_eq!(&r[2..8], &[0x05, 0x06, 0x07, 0x08, 0x09, 0x0b]);
    }

    #[test]
    fn clear_forgets_everything() {
        let mut k = Keyboard::default();
        k.set(0xe3, true);
        k.set(0x2c, true);
        assert_ne!(*k.report(), [0; 8]);
        k.clear();
        assert_eq!(*k.report(), [0; 8]);
        assert!(k.set(0x2c, true).is_some());
    }
}
