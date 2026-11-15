//! The check's seat relay: qcom-touchd writes its seat (a channel this check holds the other end of) and the check
//! passes each input on to the window server's seat, checking the driver's seat protocol on the way: a cancel first
//! (each run drops what an earlier one left down), then complete TouchFrames from its one device, and a cancel at the
//! end if contacts are still down when it stops.
use dross_abi::Error;
use oscar_desktop::protocol::{Input, Message, Packet};

/// The touchscreen's seat device (qcom_touchd::seat::DEVICE).
pub const DEVICE: u32 = 1;

#[derive(Default)]
pub struct Relay {
    started: bool,
    down: bool,
    pub frames: u32,
    pub contacts: u32,
    pub lifts: u32,
    pub cancels: u32,
    time: u64,
}

impl Relay {
    /// One message from the driver: the input to pass on, or why the driver broke its protocol.
    pub fn accept(&mut self, bytes: &[u8], handles: usize) -> Result<Input, Error> {
        if handles != 0 {
            return Err(Error::InvalidArgs);
        }
        let packet = Packet::decode(bytes).map_err(|_| Error::InvalidArgs)?;
        let Message::Input(input @ Input::TouchFrame { device, time, count, cancel, .. }) = packet.message else {
            return Err(Error::InvalidArgs);
        };
        if device != DEVICE || count > 16 || cancel && count != 0 || time < self.time {
            return Err(Error::InvalidArgs);
        }
        if !self.started {
            // A run starts with the cancel that drops whatever an earlier run left down.
            if !cancel {
                return Err(Error::InvalidArgs);
            }
            self.started = true;
        }
        self.time = time;
        if cancel {
            self.cancels += 1;
            self.down = false;
        } else {
            self.frames += 1;
            if count > 0 {
                self.contacts += u32::from(!self.down);
                self.down = true;
            } else if self.down {
                self.lifts += 1;
                self.down = false;
            }
        }
        Ok(input)
    }
    /// Contacts are down: a stop must be followed by the driver's cancel.
    pub fn down(&self) -> bool {
        self.down
    }
    /// The driver's first contact has been lifted: the check can end shortly.
    pub fn lifted(&self) -> bool {
        self.lifts > 0 && !self.down
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oscar_desktop::protocol::TouchPoint;
    fn frame(time: u64, count: u8, cancel: bool) -> Vec<u8> {
        let mut contacts = [TouchPoint::default(); 16];
        for (i, c) in contacts.iter_mut().take(count as usize).enumerate() {
            *c = TouchPoint { id: i as u32, x: 10, y: 20 };
        }
        Packet::new(0, 0, Message::Input(Input::TouchFrame { device: DEVICE, time, count, contacts, cancel }))
            .encode()
            .unwrap()
    }
    #[test]
    fn a_run_starts_with_a_cancel_then_frames_down_and_a_lift() {
        let mut r = Relay::default();
        for (time, count, cancel) in [(1, 0, true), (2, 0, false), (3, 1, false), (4, 2, false), (5, 0, false)] {
            r.accept(&frame(time, count, cancel), 0).unwrap();
        }
        assert_eq!((r.frames, r.contacts, r.lifts, r.cancels), (4, 1, 1, 1));
        assert!(r.lifted() && !r.down());
    }
    #[test]
    fn a_driver_that_skips_the_cancel_or_sends_anything_else_is_refused() {
        assert!(Relay::default().accept(&frame(1, 0, false), 0).is_err());
        let mut r = Relay::default();
        r.accept(&frame(5, 0, true), 0).unwrap();
        assert!(r.accept(&frame(4, 0, false), 0).is_err(), "time went back");
        assert!(r.accept(&frame(6, 0, false), 1).is_err(), "a handle");
        let key = Packet::new(0, 0, Message::Input(Input::Pointer { x: 0, y: 0, down: true })).encode().unwrap();
        assert!(r.accept(&key, 0).is_err());
    }
    #[test]
    fn a_stop_with_contacts_down_ends_with_the_drivers_cancel() {
        let mut r = Relay::default();
        r.accept(&frame(1, 0, true), 0).unwrap();
        r.accept(&frame(2, 1, false), 0).unwrap();
        assert!(r.down());
        r.accept(&frame(3, 0, true), 0).unwrap();
        assert!(!r.down() && !r.lifted());
    }
}
