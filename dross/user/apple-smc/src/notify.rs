// SPDX-License-Identifier: GPL-2.0-or-later
//! SMC notifications (message type 0x18), enabled by NTAP=1 as Linux's macsmc.c
//! does at probe. The event is the message's upper 32 bits: type in [31:16],
//! two data bytes below. Asahi Linux's macsmc-hid decodes type 0x7201 as a
//! button (data1 0x01 power or 0x06 Touch ID, the M2 Air's power button;
//! data2 1 pressed, 0 released; 0xfe means held long enough that the hardware
//! will force power off) and 0x7203 as the lid (data1 1 closed).
use powerd::platform::Event;
pub fn is_notification(message: u64) -> bool {
    message & 255 == 0x18
}
/// The event in a notification, or None for one powerd has no use for.
pub fn decode(message: u64) -> Option<Event> {
    let event = (message >> 32) as u32;
    let (kind, d1, d2) = (event >> 16, (event >> 8) as u8, event as u8);
    match (kind, d1, d2) {
        (0x7201, 0x01 | 0x06, 0 | 1) => Some(Event::PowerButton { pressed: d2 == 1 }),
        (0x7201, 0xfe, 1) => Some(Event::PowerHeld),
        (0x7203, 0 | 1, _) => Some(Event::Lid { closed: d1 == 1 }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn message(kind: u64, d1: u64, d2: u64) -> u64 {
        (kind << 48) | (d1 << 40) | (d2 << 32) | (5 << 12) | 0x18
    }
    #[test]
    fn linux_event_layout() {
        assert_eq!(decode(message(0x7201, 6, 1)), Some(Event::PowerButton { pressed: true }));
        assert_eq!(decode(message(0x7201, 1, 0)), Some(Event::PowerButton { pressed: false }));
        assert_eq!(decode(message(0x7201, 0xfe, 1)), Some(Event::PowerHeld));
        assert_eq!(decode(message(0x7203, 1, 0)), Some(Event::Lid { closed: true }));
        assert_eq!(decode(message(0x7203, 0, 0)), Some(Event::Lid { closed: false }));
        assert_eq!(decode(message(0x7202, 1, 0)), None);
        assert_eq!(decode(message(0x7201, 2, 1)), None);
        assert!(is_notification(message(0x7203, 1, 0)));
        assert!(!is_notification((0x7203 << 48) | 0x10));
    }
}
