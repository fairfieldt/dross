//! TMP451 and DA9063 readout; only DA9063 PAGE_CON is written, then restored.
use crate::i2c::{Error, I2c, Registers, Result};
pub trait RegisterBus {
    fn read(&mut self, address: u8, register: u8, output: &mut [u8]) -> Result<()>;
    fn pmic_page(&mut self, value: u8) -> Result<()>;
}
impl<R: Registers> RegisterBus for I2c<R> {
    fn read(&mut self, address: u8, register: u8, output: &mut [u8]) -> Result<()> { self.read(address, register, output) }
    fn pmic_page(&mut self, value: u8) -> Result<()> { self.write(0x58, 0, &[value]) }
}
fn byte(bus: &mut impl RegisterBus, address: u8, register: u8) -> Result<u8> {
    let mut v = [0]; bus.read(address, register, &mut v)?; Ok(v[0])
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Temperatures { pub manufacturer: u8, pub configuration: u8, pub local_sixteenths: i16, pub remote_sixteenths: i16 }
pub fn temperature(high: u8, low: u8, extended: bool) -> i16 {
    high as i16 * 16 + (low >> 4) as i16 - if extended { 64 * 16 } else { 0 }
}
pub fn tmp451(bus: &mut impl RegisterBus) -> Result<Temperatures> {
    let manufacturer = byte(bus, 0x4c, 0xfe)?;
    if manufacturer != 0x55 { return Err(Error::Identity); }
    let configuration = byte(bus, 0x4c, 3)?;
    // The MSB read locks its partner LSB until the next register read. Read each
    // high/low pair consecutively; configuration and ID reads precede both.
    let local_high = byte(bus, 0x4c, 0)?;
    let local_low = byte(bus, 0x4c, 0x15)?;
    let remote_high = byte(bus, 0x4c, 1)?;
    let remote_low = byte(bus, 0x4c, 0x10)?;
    Ok(Temperatures { manufacturer, configuration,
        local_sixteenths: temperature(local_high, local_low, configuration & 4 != 0),
        remote_sixteenths: temperature(remote_high, remote_low, configuration & 4 != 0) })
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DateTime { pub year: u16, pub month: u8, pub day: u8, pub hour: u8, pub minute: u8, pub second: u8 }
pub fn rtc(raw: [u8; 6], enabled: bool) -> Result<DateTime> {
    if !enabled || raw[0] & 0x80 == 0 { return Err(Error::RtcInvalid); }
    let time = DateTime { year: 2000 + (raw[5] & 0x3f) as u16, month: raw[4] & 15,
        day: raw[3] & 31, hour: raw[2] & 31, minute: raw[1] & 63, second: raw[0] & 63 };
    let days = match time.month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => if time.year % 4 == 0 { 29 } else { 28 },
        _ => return Err(Error::RtcInvalid),
    };
    if time.day == 0 || time.day > days || time.hour > 23 || time.minute > 59 || time.second > 59 { return Err(Error::RtcInvalid); }
    Ok(time)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pmic { pub identity: [u8; 2], pub control_e: u8, pub rtc_raw: [u8; 6], pub time: Option<DateTime>, pub original_page: u8 }
pub fn da9063(bus: &mut impl RegisterBus) -> Result<Pmic> {
    let saved = byte(bus, 0x58, 0)?;
    // I2C page 1 selects the DA9063's page 2: selector shift is 1. Disable
    // repeat-write and automatic page-revert while reading, preserve other bits.
    let normal = saved & 0x38;
    let result = (|| {
        bus.pmic_page(normal | 2)?;
        let mut identity = [0; 2]; bus.read(0x58, 0x81, &mut identity)?;
        if identity[0] != 0x61 { return Err(Error::Identity); }
        bus.pmic_page(normal)?;
        let control_e = byte(bus, 0x58, 0x12)?;
        let mut rtc_raw = [0; 6]; bus.read(0x58, 0x40, &mut rtc_raw)?;
        Ok(Pmic { identity, control_e, rtc_raw, time: rtc(rtc_raw, control_e & 4 != 0).ok(), original_page: saved })
    })();
    // Restoration is attempted after every failure, even a failed page select.
    // A STOP-completed I2C error still permits this bounded restore transaction.
    if bus.pmic_page(saved).is_err() { return Err(Error::Restore); }
    result
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{vec, vec::Vec};
    struct Mock { reads: Vec<(u8, u8)>, pages: Vec<u8>, page: u8, fail_read: Option<u8>, fail_restore: bool }
    impl Mock { fn new() -> Self { Self { reads: Vec::new(), pages: Vec::new(), page: 0xe2, fail_read: None, fail_restore: false } } }
    impl RegisterBus for Mock {
        fn read(&mut self, addr: u8, reg: u8, out: &mut [u8]) -> Result<()> {
            self.reads.push((addr, reg));
            if self.fail_read == Some(reg) { return Err(Error::Timeout); }
            let data: &[u8] = match (addr, reg) {
                (0x4c, 0xfe) => &[0x55], (0x4c, 3) => &[4],
                (0x4c, 0) => &[89], (0x4c, 0x15) => &[0x80],
                (0x4c, 1) => &[14], (0x4c, 0x10) => &[0x10],
                (0x58, 0) => &[self.page],
                (0x58, 0x81) => { assert_eq!(self.page, 0x22); &[0x61, 0x71] },
                (0x58, 0x12) => { assert_eq!(self.page, 0x20); &[4] },
                (0x58, 0x40) => { assert_eq!(self.page, 0x20); &[0xbb, 59, 23, 29, 2, 24] },
                _ => panic!("unexpected device read"),
            };
            out.copy_from_slice(data); Ok(())
        }
        fn pmic_page(&mut self, value: u8) -> Result<()> {
            self.pages.push(value);
            if value == 0xe2 && self.fail_restore { return Err(Error::Nack); }
            self.page = value; Ok(())
        }
    }
    #[test]
    fn temperature_units_unsigned_standard_and_extended_offset() {
        assert_eq!(temperature(25, 0x80, false), 408);
        assert_eq!(temperature(89, 0x80, true), 408);
        assert_eq!(temperature(14, 0x10, true), -799);
        assert_eq!(temperature(255, 0xf0, true), 3071);
    }
    #[test]
    fn reads_each_locked_temperature_pair_consecutively_without_writes() {
        let mut b = Mock::new(); let t = tmp451(&mut b).unwrap();
        assert_eq!(t.local_sixteenths, 408); assert_eq!(t.remote_sixteenths, -799);
        assert_eq!(b.reads, [(0x4c, 0xfe), (0x4c, 3), (0x4c, 0), (0x4c, 0x15), (0x4c, 1), (0x4c, 0x10)]);
        assert!(b.pages.is_empty());
    }
    #[test]
    fn pmic_page_modes_and_selector_are_restored_after_snapshot() {
        let mut b = Mock::new(); let p = da9063(&mut b).unwrap();
        assert_eq!(p.identity, [0x61, 0x71]); assert_eq!(p.original_page, 0xe2);
        assert_eq!(b.pages, [0x22, 0x20, 0xe2]); assert_eq!(b.page, 0xe2);
        assert_eq!(p.time.unwrap(), DateTime { year: 2024, month: 2, day: 29, hour: 23, minute: 59, second: 59 });
    }
    #[test]
    fn pmic_restores_page_on_failed_identity_or_rtc_read() {
        for reg in [0x81, 0x12, 0x40] {
            let mut b = Mock::new(); b.fail_read = Some(reg);
            assert_eq!(da9063(&mut b), Err(Error::Timeout)); assert_eq!(b.page, 0xe2); assert_eq!(b.pages.last(), Some(&0xe2));
        }
        let mut b = Mock::new(); b.fail_read = Some(0x81); b.fail_restore = true;
        assert_eq!(da9063(&mut b), Err(Error::Restore)); assert_eq!(b.pages, vec![0x22, 0xe2]);
    }
    #[test]
    fn rtc_binary_calendar_readiness_and_leap_validation() {
        assert_eq!(rtc([0x80, 0, 0, 29, 2, 23], true), Err(Error::RtcInvalid));
        assert!(rtc([0x80, 0, 0, 29, 2, 24], true).is_ok());
        assert_eq!(rtc([0, 0, 0, 1, 1, 24], true), Err(Error::RtcInvalid));
        assert_eq!(rtc([0x80, 0, 0, 1, 1, 24], false), Err(Error::RtcInvalid));
        assert_eq!(rtc([0xff, 0, 0, 1, 1, 24], true), Err(Error::RtcInvalid));
        assert_eq!(rtc([0x80, 0, 0, 31, 4, 24], true), Err(Error::RtcInvalid));
    }
}
