//! The PS/2 pointing device's stream of movement packets: three bytes, or four from a mouse with a wheel.
//!
//! ```text
//! byte 0   Y overflow, X overflow, Y sign, X sign, 1, middle, secondary, primary
//! byte 1   X movement, low eight bits: right is positive
//! byte 2   Y movement, low eight bits: up is positive
//! byte 3   wheel movement, as a mouse sends it after the 200, 100, 80 sample-rate knock: towards the user is positive
//! ```
//!
//! Nothing in the stream marks where a packet starts, so one lost byte would shift every packet after it. Two things
//! put the stream right again. A first byte must have bit 3 set and neither overflow bit: any other byte is dropped
//! and the next one tried, which also throws away the few packets a device sends with an overflow (they say only that
//! it moved further than it can count). And a packet's bytes come within milliseconds of each other, so one left
//! unfinished for longer than `GAP_NS` is given up when the next byte arrives.

/// The longest silence inside a packet. A device sends a packet's bytes back to back, about a millisecond each.
pub const GAP_NS: u64 = 500_000_000;

/// What a first byte must have, of these bits: bit 3 and neither overflow.
const FIRST_MASK: u8 = 0xc8;
const FIRST: u8 = 0x08;
const BUTTONS: u8 = 0x07;
/// A device that has just been reset or plugged in announces itself with its self-test result and its id.
const SELF_TEST_PASSED: u8 = 0xaa;
const MOUSE_ID: u8 = 0x00;

/// One movement, turned the way the seat has it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Packet {
    /// Bit 0 is the primary button, bit 1 the secondary, bit 2 the middle one.
    pub buttons: u8,
    /// Right is positive.
    pub dx: i32,
    /// Down is positive.
    pub dy: i32,
    /// Notches away from the user.
    pub wheel: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The byte went into a packet that isn't whole yet, or was dropped.
    Pending,
    Packet(Packet),
    /// The device announced itself between packets: it has restarted, forgotten its settings and reports nothing
    /// until it is set up again.
    Restarted,
}

/// The device's bytes as packets.
pub struct Stream {
    /// Bytes in a packet: 3, or 4 with a wheel. 0 while no device is set up, when only its announcement is looked
    /// for.
    length: usize,
    bytes: [u8; 4],
    count: usize,
    /// When the newest byte of an unfinished packet came.
    last: u64,
    /// The byte before this one was the self-test result, where a packet would have started.
    announcing: bool,
}

impl Stream {
    /// No device is set up.
    pub const fn idle() -> Self {
        Self { length: 0, bytes: [0; 4], count: 0, last: 0, announcing: false }
    }
    /// A device reporting in stream mode.
    pub const fn reporting(wheel: bool) -> Self {
        Self { length: if wheel { 4 } else { 3 }, ..Self::idle() }
    }
    /// Whether a device is set up, and then whether it has a wheel.
    pub fn wheel(&self) -> Option<bool> {
        (self.length != 0).then_some(self.length == 4)
    }

    /// Takes the device's next byte, which arrived at `now`.
    pub fn byte(&mut self, byte: u8, now: u64) -> Step {
        if self.count != 0 && now.saturating_sub(self.last) > GAP_NS {
            self.count = 0;
        }
        self.last = now;
        if self.count == 0 {
            let announced = core::mem::replace(&mut self.announcing, byte == SELF_TEST_PASSED);
            if announced && byte == MOUSE_ID {
                return Step::Restarted;
            }
            if self.length == 0 || byte & FIRST_MASK != FIRST {
                return Step::Pending;
            }
        }
        self.bytes[self.count] = byte;
        self.count += 1;
        if self.count < self.length {
            return Step::Pending;
        }
        self.count = 0;
        let [first, x, y, z] = self.bytes;
        // Nine-bit two's complement: the sign bits are bits 4 and 5 of the first byte.
        let (dx, up) = (x as i32 - (((first as i32) << 4) & 0x100), y as i32 - (((first as i32) << 3) & 0x100));
        let towards = if self.length == 4 { z as i8 as i32 } else { 0 };
        Step::Packet(Packet { buttons: first & BUTTONS, dx, dy: -up, wheel: -towards })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    /// The packets `bytes` make when they arrive a millisecond apart.
    fn packets(stream: &mut Stream, bytes: &[u8]) -> Vec<Packet> {
        bytes.iter().enumerate().filter_map(|(at, &byte)| match stream.byte(byte, at as u64 * MS) {
            Step::Packet(packet) => Some(packet),
            Step::Pending => None,
            Step::Restarted => panic!("restart at byte {at}"),
        }).collect()
    }
    fn moved(buttons: u8, dx: i32, dy: i32, wheel: i32) -> Packet {
        Packet { buttons, dx, dy, wheel }
    }

    #[test]
    fn three_bytes_make_a_movement_with_y_turned_over() {
        let mut stream = Stream::reporting(false);
        // Right 5 and up 3, as the device counts.
        assert_eq!(packets(&mut stream, &[0x08, 5, 3]), [moved(0, 5, -3, 0)]);
        // Left 5 and down 3: both signs set.
        assert_eq!(packets(&mut stream, &[0x38, 0xfb, 0xfd]), [moved(0, -5, 3, 0)]);
        // The full nine-bit range either way.
        assert_eq!(packets(&mut stream, &[0x08, 0xff, 0xff, 0x38, 0x00, 0x00]), [moved(0, 255, -255, 0), moved(0, -256, 256, 0)]);
    }

    #[test]
    fn buttons_are_the_low_three_bits() {
        let mut stream = Stream::reporting(false);
        assert_eq!(packets(&mut stream, &[0x09, 0, 0, 0x0a, 0, 0, 0x0c, 0, 0, 0x0f, 0, 0, 0x08, 0, 0]),
            [moved(1, 0, 0, 0), moved(2, 0, 0, 0), moved(4, 0, 0, 0), moved(7, 0, 0, 0), moved(0, 0, 0, 0)]);
    }

    #[test]
    fn a_wheel_mouse_sends_a_fourth_byte_turned_over() {
        let mut stream = Stream::reporting(true);
        assert_eq!(stream.wheel(), Some(true));
        // Rolled away from the user is negative from the device.
        assert_eq!(packets(&mut stream, &[0x08, 0, 0, 0xff, 0x08, 0, 0, 0x01, 0x08, 2, 1, 0xfd]), [moved(0, 0, 0, 1), moved(0, 0, 0, -1), moved(0, 2, -1, 3)]);
        // A fourth byte that looks like a first byte is still the wheel.
        assert_eq!(packets(&mut stream, &[0x08, 0, 0, 0x08, 0x09, 0, 0, 0]), [moved(0, 0, 0, -8), moved(1, 0, 0, 0)]);
    }

    #[test]
    fn a_byte_that_cannot_start_a_packet_is_dropped() {
        let mut stream = Stream::reporting(false);
        // Bit 3 clear, then each overflow bit: none starts a packet, and the packet after them is whole.
        assert_eq!(packets(&mut stream, &[0x00, 0x01, 0x48, 0x88, 0xfe, 0x09, 2, 2]), [moved(1, 2, -2, 0)]);
    }

    #[test]
    fn a_lost_byte_costs_packets_only_until_a_bad_first_byte() {
        let mut stream = Stream::reporting(false);
        // The first packet's first byte is lost. In a slow drift left and up its other bytes are a small negative,
        // which has both overflow bits set, and a small positive, which has bit 3 clear: neither starts a packet.
        assert_eq!(packets(&mut stream, &[0xff, 0x01, 0x18, 0xfe, 0x02, 0x18, 0xfd, 0x03]), [moved(0, -2, -2, 0), moved(0, -3, -3, 0)]);
    }

    #[test]
    fn a_packet_left_unfinished_is_given_up_when_the_next_byte_is_late() {
        let mut stream = Stream::reporting(false);
        assert_eq!(stream.byte(0x08, 0), Step::Pending);
        assert_eq!(stream.byte(0x05, MS), Step::Pending);
        // More than the gap later, this starts a packet rather than ending the old one.
        assert_eq!(stream.byte(0x09, MS + GAP_NS + 1), Step::Pending);
        assert_eq!(stream.byte(0x01, 2 * MS + GAP_NS), Step::Pending);
        assert_eq!(stream.byte(0x02, 3 * MS + GAP_NS), Step::Packet(moved(1, 1, -2, 0)));
        // Exactly the gap is not late, and a whole packet leaves nothing to time out.
        assert_eq!(stream.byte(0x08, 10 * GAP_NS), Step::Pending);
        assert_eq!(stream.byte(0x01, 11 * GAP_NS), Step::Pending);
        assert_eq!(stream.byte(0x01, 12 * GAP_NS), Step::Packet(moved(0, 1, -1, 0)));
        assert_eq!(stream.byte(0x08, 100 * GAP_NS), Step::Pending);
    }

    #[test]
    fn an_announcement_between_packets_is_a_restart() {
        let mut stream = Stream::reporting(true);
        assert_eq!(packets(&mut stream, &[0x08, 1, 1, 0]), [moved(0, 1, -1, 0)]);
        assert_eq!(stream.byte(0xaa, 0), Step::Pending);
        assert_eq!(stream.byte(0x00, MS), Step::Restarted);
        // Inside a packet the same two bytes are movement.
        assert_eq!(packets(&mut stream, &[0x28, 0xaa, 0x00, 0x00]), [moved(0, 170, 256, 0)]);
        // The self-test result alone, or followed by anything else, is noise.
        assert_eq!(packets(&mut stream, &[0xaa, 0x08, 1, 1, 0, 0x00, 0xaa, 0xaa]), [moved(0, 1, -1, 0)]);
        assert_eq!(stream.byte(0x00, 0), Step::Restarted);
    }

    #[test]
    fn with_no_device_set_up_only_an_announcement_is_heard() {
        let mut stream = Stream::idle();
        assert_eq!(stream.wheel(), None);
        assert!(packets(&mut stream, &[0x08, 1, 1, 0x09, 0, 0]).is_empty());
        assert_eq!(stream.byte(0xaa, 0), Step::Pending);
        assert_eq!(stream.byte(0x00, 0), Step::Restarted);
    }
}
