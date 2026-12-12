//! LCD Deck EC transactions and platform input. Register offsets come from the
//! firmware's PNP0C09 ERAM/XEC3 regions, not from the unrelated OLED controller.
#![no_std]

pub mod rtc;

pub const EC_DATA: u16 = 0x62;
pub const EC_STATUS: u16 = 0x66;
pub const EC_MMIO: u64 = 0xfe70_0000;
pub const PM1_STATUS: u16 = 0x400;
pub const POWER_BUTTON_STATUS: u16 = 1 << 8;

/// A monotonic clock is essential: an absent/busy EC must never wedge a service.
pub trait EcIo {
    fn status(&mut self) -> u8;
    fn read_data(&mut self) -> u8;
    fn write_command(&mut self, value: u8);
    fn write_data(&mut self, value: u8);
    fn now_us(&mut self) -> u64;
    fn relax(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EcError {
    InputBusy,
    OutputEmpty,
    /// The EC still offers output after a transaction read away `DRAIN` unread bytes; none is taken for an answer.
    StaleOutput,
    AddressRange,
}

/// One owner must serialize both command/data ports for the entire transaction.
/// Only the ACPI owner may consume queries: it must execute each matching _Qxx
/// method. The initial telemetry/button service does not call query().
pub struct Ec<I> {
    io: I,
    timeout_us: u64,
    drained: u32,
}

/// The most unread bytes a transaction reads away before it starts; an EC still offering more is refused.
const DRAIN: u32 = 4;

impl<I: EcIo> Ec<I> {
    pub fn new(io: I, timeout_us: u64) -> Self {
        Self {
            io,
            timeout_us,
            drained: 0,
        }
    }

    pub fn into_inner(self) -> I {
        self.io
    }

    /// Unread bytes dropped so far: answers to transactions that gave up waiting for them (their callers had the
    /// error), read away before a later transaction so it can't take one for its own answer.
    pub fn drained(&self) -> u32 {
        self.drained
    }

    /// The status is looked at before the deadline is: an owner that ran late (descheduled, or `relax` slept past the
    /// deadline) still sees an EC that has answered meanwhile.
    fn wait(&mut self, start: u64, mask: u8, wanted: u8, error: EcError) -> Result<u8, EcError> {
        loop {
            let status = self.io.status();
            if status & mask == wanted {
                return Ok(status);
            }
            if self.io.now_us().wrapping_sub(start) >= self.timeout_us {
                return Err(error);
            }
            self.io.relax();
        }
    }

    /// Before a transaction: an output byte nobody read is the late answer of one that timed out, whose caller already
    /// had its error. It is read away (the ACPI spec's host reads OBF's byte; Linux's EC driver drops it the same way)
    /// rather than refused, which left the EC refusing every later transaction until a restart. `StaleOutput` only if
    /// the EC keeps offering bytes.
    fn drain(&mut self, mut status: u8) -> Result<(), EcError> {
        let mut read = 0;
        while status & 1 != 0 {
            if read == DRAIN {
                return Err(EcError::StaleOutput);
            }
            let _ = self.io.read_data();
            read += 1;
            self.drained = self.drained.saturating_add(1);
            status = self.io.status();
        }
        Ok(())
    }

    pub fn read(&mut self, address: u8) -> Result<u8, EcError> {
        let start = self.io.now_us();
        self.read_at(address, start)
    }
    fn read_at(&mut self, address: u8, start: u64) -> Result<u8, EcError> {
        let status = self.wait(start, 2, 0, EcError::InputBusy)?;
        self.drain(status)?;
        self.io.write_command(0x80);
        self.wait(start, 2, 0, EcError::InputBusy)?;
        self.io.write_data(address);
        self.wait(start, 1, 1, EcError::OutputEmpty)?;
        Ok(self.io.read_data())
    }

    pub fn read_bytes(&mut self, address: u8, out: &mut [u8]) -> Result<(), EcError> {
        if out.len() > 256 - address as usize {
            return Err(EcError::AddressRange);
        }
        let start = self.io.now_us();
        for (offset, byte) in out.iter_mut().enumerate() {
            *byte = self.read_at(address.wrapping_add(offset as u8), start)?;
        }
        Ok(())
    }

    /// Used by the AML EmbeddedControl OpRegion owner, never by telemetry.
    pub fn write(&mut self, address: u8, value: u8) -> Result<(), EcError> {
        let start = self.io.now_us();
        let status = self.wait(start, 2, 0, EcError::InputBusy)?;
        self.drain(status)?;
        self.io.write_command(0x81);
        self.wait(start, 2, 0, EcError::InputBusy)?;
        self.io.write_data(address);
        self.wait(start, 2, 0, EcError::InputBusy)?;
        self.io.write_data(value);
        self.wait(start, 2, 0, EcError::InputBusy)?;
        Ok(())
    }

    /// Consume one pending SCI query. Requires an AML owner to dispatch _Qxx.
    pub fn query(&mut self) -> Result<Option<u8>, EcError> {
        let start = self.io.now_us();
        let status = self.wait(start, 2, 0, EcError::InputBusy)?;
        if status & 0x20 == 0 {
            return Ok(None);
        }
        self.drain(status)?;
        self.io.write_command(0x84);
        self.wait(start, 1, 1, EcError::OutputEmpty)?;
        let query = self.io.read_data();
        Ok((query != 0).then_some(query))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Power,
    VolumeUp,
    VolumeDown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ButtonEvent {
    pub button: Button,
    pub pressed: bool,
}

/// The Deck's i8042 keyboard uses translated Set 2, i.e. Set 1 on the host.
/// Ignore other scan codes, ACKs, AUX data, and repeat make codes.
#[derive(Default)]
pub struct VolumeKeys {
    extended: bool,
    pause_left: u8,
    held: u8,
}

impl VolumeKeys {
    pub fn feed(&mut self, status: u8, byte: u8) -> Option<ButtonEvent> {
        if status & 0xe0 != 0 {
            self.extended = false;
            return None;
        }
        if self.pause_left != 0 {
            self.pause_left -= 1;
            return None;
        }
        if byte == 0xe1 {
            self.extended = false;
            self.pause_left = 5;
            return None;
        }
        if byte == 0xe0 {
            self.extended = true;
            return None;
        }
        let extended = core::mem::take(&mut self.extended);
        if !extended {
            return None;
        }
        let (button, mask) = match byte & 0x7f {
            0x30 => (Button::VolumeUp, 1),
            0x2e => (Button::VolumeDown, 2),
            _ => return None,
        };
        let pressed = byte & 0x80 == 0;
        if (self.held & mask != 0) == pressed {
            return None;
        }
        if pressed {
            self.held |= mask;
        } else {
            self.held &= !mask;
        }
        Some(ButtonEvent { button, pressed })
    }
}

/// Raw fixed-width fields in the DSDT's XEC3 region. Firmware exposes battery
/// capacities in mAh (PBIF power unit = 1); current is signed two's complement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Telemetry {
    pub ac: bool,
    pub battery_present: bool,
    pub battery_state: u8,
    pub current_ma: i16,
    pub remaining_mah: u16,
    pub full_mah: u16,
    pub design_mah: u16,
    pub voltage_mv: u16,
    pub cpu_temp_c: u8,
    pub fan_rpm: u16,
}

impl Telemetry {
    pub fn read(mut read: impl FnMut(usize) -> u8) -> Self {
        fn word(read: &mut impl FnMut(usize) -> u8, at: usize) -> u16 {
            u16::from_le_bytes([read(at), read(at + 1)])
        }
        Self {
            ac: read(0x340) & 1 != 0,
            battery_present: read(0x3a4) & 1 != 0,
            battery_state: read(0x382),
            current_ma: word(&mut read, 0x383) as i16,
            remaining_mah: word(&mut read, 0x385),
            full_mah: word(&mut read, 0x372),
            design_mah: word(&mut read, 0x370),
            voltage_mv: word(&mut read, 0x387),
            cpu_temp_c: read(0x186),
            fan_rpm: word(&mut read, 0x3b0),
        }
    }

    /// Reject unavailable/invalid EC values instead of displaying a false level.
    pub fn battery_percent(&self) -> Option<u8> {
        if !self.battery_present
            || self.full_mah == 0
            || self.full_mah == u16::MAX
            || self.remaining_mah & 0x8000 != 0
        {
            return None;
        }
        Some(((self.remaining_mah as u32 * 100) / self.full_mah as u32).min(100) as u8)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{collections::VecDeque, vec::Vec};

    struct Io {
        status: VecDeque<u8>,
        last: u8,
        now: u64,
        writes: Vec<(bool, u8)>,
    }
    impl Io {
        fn new(status: &[u8]) -> Self {
            Self {
                status: status.iter().copied().collect(),
                last: 0,
                now: 0,
                writes: Vec::new(),
            }
        }
    }
    impl EcIo for Io {
        fn status(&mut self) -> u8 {
            self.last = self.status.pop_front().unwrap_or(self.last);
            self.last
        }
        fn read_data(&mut self) -> u8 {
            0xa5
        }
        fn write_command(&mut self, v: u8) {
            self.writes.push((true, v));
        }
        fn write_data(&mut self, v: u8) {
            self.writes.push((false, v));
        }
        fn now_us(&mut self) -> u64 {
            self.now
        }
        fn relax(&mut self) {
            self.now += 1;
        }
    }
    #[test]
    fn ec_read_protocol_and_delayed_response() {
        let mut ec = Ec::new(Io::new(&[2, 0, 2, 0, 0, 1]), 10);
        assert_eq!(ec.read(0x40), Ok(0xa5));
        assert_eq!(ec.into_inner().writes, [(true, 0x80), (false, 0x40)]);
    }
    #[test]
    fn ec_deadlines_and_stale_output() {
        let mut ec = Ec::new(Io::new(&[2]), 3);
        assert_eq!(ec.read(0), Err(EcError::InputBusy));
        assert!(ec.into_inner().writes.is_empty());
        let mut ec = Ec::new(Io::new(&[0, 0, 0]), 3);
        assert_eq!(ec.read(0), Err(EcError::OutputEmpty));
        let mut ec = Ec::new(Io::new(&[1]), 3);
        assert_eq!(ec.read(0), Err(EcError::StaleOutput));
        assert_eq!(ec.drained(), DRAIN);
        assert!(ec.into_inner().writes.is_empty());
    }
    #[test]
    fn ec_reads_away_an_answer_left_by_a_timed_out_transaction() {
        // The VAIO C1MSX, 2026-12-12: one read gave up after its 50 ms, the EC answered after, and every later
        // transaction refused on the unread byte, so the battery, the adapter and the lid were gone for the session.
        let mut ec = Ec::new(Io::new(&[1, 0, 0, 0, 1]), 10);
        assert_eq!(ec.read(0x40), Ok(0xa5));
        assert_eq!(ec.drained(), 1);
        assert_eq!(ec.into_inner().writes, [(true, 0x80), (false, 0x40)]);
        let mut ec = Ec::new(Io::new(&[1, 0, 0, 0, 0]), 10);
        assert_eq!(ec.write(0x42, 0x13), Ok(()));
        assert_eq!(ec.drained(), 1);
        let mut ec = Ec::new(Io::new(&[0x21, 0x20, 0x20, 0x21]), 10);
        assert_eq!(ec.query(), Ok(Some(0xa5)));
        assert_eq!(ec.drained(), 1);
        assert_eq!(ec.into_inner().writes, [(true, 0x84)]);
    }
    #[test]
    fn ec_answer_seen_after_a_late_wake_is_taken() {
        // An owner that wakes after the deadline still looks at the status once.
        struct Late(Io);
        impl EcIo for Late {
            fn status(&mut self) -> u8 {
                self.0.status()
            }
            fn read_data(&mut self) -> u8 {
                self.0.read_data()
            }
            fn write_command(&mut self, v: u8) {
                self.0.write_command(v)
            }
            fn write_data(&mut self, v: u8) {
                self.0.write_data(v)
            }
            fn now_us(&mut self) -> u64 {
                self.0.now_us()
            }
            fn relax(&mut self) {
                self.0.now += 1000
            }
        }
        let mut ec = Ec::new(Late(Io::new(&[0, 0, 0, 1])), 10);
        assert_eq!(ec.read(0x40), Ok(0xa5));
    }
    #[test]
    fn ec_block_does_not_wrap_address() {
        let mut ec = Ec::new(Io::new(&[]), 3);
        assert_eq!(ec.read_bytes(255, &mut [0; 2]), Err(EcError::AddressRange));
        assert!(ec.into_inner().writes.is_empty());
    }
    #[test]
    fn ec_one_deadline_covers_every_phase() {
        let mut ec = Ec::new(Io::new(&[2, 2, 0, 2, 2, 0, 1]), 3);
        assert_eq!(ec.read(0x40), Err(EcError::InputBusy));
        assert_eq!(ec.into_inner().writes, [(true, 0x80)]);
    }
    #[test]
    fn ec_aml_write_and_query_protocols() {
        let mut ec = Ec::new(Io::new(&[0, 2, 0, 2, 0, 2, 0]), 10);
        assert_eq!(ec.write(0x42, 0x13), Ok(()));
        assert_eq!(
            ec.into_inner().writes,
            [(true, 0x81), (false, 0x42), (false, 0x13)]
        );
        let mut ec = Ec::new(Io::new(&[0]), 10);
        assert_eq!(ec.query(), Ok(None));
        assert!(ec.into_inner().writes.is_empty());
        let mut ec = Ec::new(Io::new(&[0x20, 0x20, 0x21]), 10);
        assert_eq!(ec.query(), Ok(Some(0xa5)));
        assert_eq!(ec.into_inner().writes, [(true, 0x84)]);
    }
    #[test]
    fn volume_transitions_aux_error_repeat_and_pause() {
        let mut keys = VolumeKeys::default();
        assert_eq!(keys.feed(1, 0x30), None);
        assert_eq!(keys.feed(1, 0xe0), None);
        assert_eq!(
            keys.feed(1, 0x30),
            Some(ButtonEvent {
                button: Button::VolumeUp,
                pressed: true
            })
        );
        keys.feed(1, 0xe0);
        assert_eq!(keys.feed(1, 0x30), None);
        keys.feed(1, 0xe0);
        assert_eq!(
            keys.feed(1, 0xb0),
            Some(ButtonEvent {
                button: Button::VolumeUp,
                pressed: false
            })
        );
        keys.feed(1, 0xe0);
        assert_eq!(keys.feed(0x21, 0x2e), None);
        keys.feed(1, 0xe1);
        for b in [0x1d, 0x45, 0xe1, 0x9d, 0xc5] {
            assert_eq!(keys.feed(1, b), None);
        }
        keys.feed(1, 0xe0);
        assert_eq!(
            keys.feed(1, 0x2e),
            Some(ButtonEvent {
                button: Button::VolumeDown,
                pressed: true
            })
        );
    }
    #[test]
    fn firmware_telemetry_fields_and_invalid_levels() {
        let mut bytes = [0; 4096];
        bytes[0x340] = 1;
        bytes[0x3a4] = 1;
        bytes[0x382] = 1;
        bytes[0x383..0x385].copy_from_slice(&(-650i16).to_le_bytes());
        bytes[0x385..0x387].copy_from_slice(&2500u16.to_le_bytes());
        bytes[0x372..0x374].copy_from_slice(&5000u16.to_le_bytes());
        bytes[0x387..0x389].copy_from_slice(&8100u16.to_le_bytes());
        bytes[0x3b0..0x3b2].copy_from_slice(&2300u16.to_le_bytes());
        let t = Telemetry::read(|at| bytes[at]);
        assert_eq!(
            (
                t.ac,
                t.current_ma,
                t.voltage_mv,
                t.fan_rpm,
                t.battery_percent()
            ),
            (true, -650, 8100, 2300, Some(50))
        );
        bytes[0x385..0x387].copy_from_slice(&0xffffu16.to_le_bytes());
        assert_eq!(Telemetry::read(|at| bytes[at]).battery_percent(), None);
    }
}
