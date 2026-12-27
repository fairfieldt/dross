//! Raw ADB mouse report bytes to the relative mouse state `dross_rt::seat::Seat::mouse` takes.
//!
//! The ADB mouse returns two bytes per poll:
//!   byte 0: bit 7 = left button released (1), bits 6..0 = signed Y movement
//!   byte 1: bit 7 = right button released (1), bits 6..0 = signed X movement
//! Movement is 7-bit two's-complement, X positive to the right and Y positive down (the Macintosh desktop's top-left
//! origin). The kernel passes these bytes through untouched.

/// One decoded ADB mouse report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Bit 0 is the primary (left) button, bit 1 the secondary (right) button.
    pub buttons: u8,
    /// Right is positive.
    pub dx: i16,
    /// Down is positive.
    pub dy: i16,
}

/// Sign-extend a 7-bit two's-complement movement field (bit 6 is the sign).
pub fn signed7(bits: u8) -> i16 {
    let value = i16::from(bits & 0x7f);
    if value & 0x40 != 0 { value - 0x80 } else { value }
}

/// Decode ADB mouse bytes `y` then `x`.
pub fn decode(y: u8, x: u8) -> Report {
    let left = y & 0x80 == 0;
    let right = x & 0x80 == 0;
    Report {
        buttons: u8::from(left) | (u8::from(right) << 1),
        dx: signed7(x),
        dy: signed7(y),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_are_active_low_in_bit_7() {
        // Both buttons released.
        assert_eq!(decode(0x80, 0x80).buttons, 0);
        // Left down, right up.
        assert_eq!(decode(0x00, 0x80).buttons, 1);
        // Left up, right down.
        assert_eq!(decode(0x80, 0x00).buttons, 2);
        // Both down.
        assert_eq!(decode(0x00, 0x00).buttons, 3);
    }

    #[test]
    fn movement_is_seven_bit_signed() {
        assert_eq!(signed7(0), 0);
        assert_eq!(signed7(63), 63);
        assert_eq!(signed7(0x40), -64);
        assert_eq!(signed7(0x7f), -1);
        assert_eq!(signed7(0x41), -63);
        // Released buttons contribute bit 7 only; movement stays in bits 6..0.
        let r = decode(0x80 | 3, 0x80 | 0x7d);
        assert_eq!(r, Report { buttons: 0, dx: -3, dy: 3 });
        let r = decode(5, 0x80 | 0x7c);
        assert_eq!(r, Report { buttons: 1, dx: -4, dy: 5 });
        let r = decode(0x80 | 0x7b, 0x80 | 0x41);
        assert_eq!(r, Report { buttons: 0, dx: -63, dy: -5 });
    }
}
