//! OpenCores I2C controller, byte registers at aligned 32-bit offsets 0/4/8/12/16.
//! Each transaction has one deadline, including clock stretching. STOP has an
//! independent short bound so timeout cleanup cannot itself wait indefinitely.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { Timeout, Busy, Nack, Arbitration, Bounds, Faulted, Identity, RtcInvalid, Restore }
pub type Result<T> = core::result::Result<T, Error>;
pub trait Registers {
    fn read(&mut self, offset: usize) -> u8;
    fn write(&mut self, offset: usize, value: u8);
    fn deadline(&self, ms: u64) -> u64;
    fn expired(&mut self, deadline: u64) -> bool;
}
const CTRL: usize = 8;
const DATA: usize = 12;
const CMD: usize = 16;
const BUSY: u8 = 0x40;
const TIP: u8 = 2;
const IF: u8 = 1;
const AL: u8 = 0x20;
pub struct I2c<R: Registers> { io: R, saved: [u8; 3], active: bool, stopped: bool, healthy: bool }
pub fn prescaler(input_hz: u64) -> Result<u16> {
    let divisor = input_hz.div_ceil(5 * 100_000);
    if divisor == 0 || divisor > 65536 { return Err(Error::Bounds); }
    Ok((divisor - 1) as u16)
}
impl<R: Registers> I2c<R> {
    pub fn claim(mut io: R, input_hz: u64) -> Result<Self> {
        let pre = prescaler(input_hz)?;
        let saved = [io.read(0), io.read(4), io.read(CTRL)];
        if saved[2] & 0x40 != 0 || io.read(CMD) & (BUSY | TIP) != 0 { return Err(Error::Busy); }
        io.write(CTRL, 0);
        io.write(0, pre as u8); io.write(4, (pre >> 8) as u8);
        io.write(CMD, 1);
        io.write(CTRL, 0x80);
        Ok(Self { io, saved, active: false, stopped: false, healthy: true })
    }
    fn command(&mut self, value: u8, check_ack: bool, end: u64) -> Result<()> {
        if self.io.expired(end) { return Err(Error::Timeout); }
        self.io.write(CMD, value | 1);
        loop {
            let s = self.io.read(CMD);
            if s & AL != 0 {
                // The controller cancels its transfer on arbitration loss. It
                // no longer owns the bus, so never issue STOP onto a winner's
                // transaction and never start another operation in this claim.
                self.active = false; self.healthy = false;
                self.io.write(CMD, 1);
                return Err(Error::Arbitration);
            }
            if s & TIP == 0 && s & IF != 0 {
                if check_ack && s & 0x80 != 0 { return Err(Error::Nack); }
                return Ok(());
            }
            if self.io.expired(end) { return Err(Error::Timeout); }
        }
    }
    fn send(&mut self, byte: u8, start: bool, end: u64) -> Result<()> {
        self.io.write(DATA, byte);
        self.command(if start { 0x90 } else { 0x10 }, true, end)
    }
    fn stop_bus(&mut self) -> Result<()> {
        if !self.active { return Ok(()); }
        let end = self.io.deadline(20);
        self.io.write(CMD, 0x41);
        loop {
            let s = self.io.read(CMD);
            if s & (BUSY | TIP) == 0 {
                self.io.write(CMD, 1); self.active = false; return Ok(());
            }
            if self.io.expired(end) { self.healthy = false; return Err(Error::Timeout); }
        }
    }
    /// A register-pointer write followed by a repeated START and bounded read.
    pub fn read(&mut self, address: u8, register: u8, data: &mut [u8]) -> Result<()> {
        self.transfer(address, register, data, None)
    }
    /// The DA9063 wrapper's PAGE_CON, RTC counter and RTC enable writes; nothing else.
    pub fn write(&mut self, address: u8, register: u8, data: &[u8]) -> Result<()> {
        self.transfer(address, register, &mut [], Some(data))
    }
    fn transfer(&mut self, address: u8, register: u8, output: &mut [u8], input: Option<&[u8]>) -> Result<()> {
        if self.stopped || !self.healthy { return Err(Error::Faulted); }
        let len = input.map_or(output.len(), <[u8]>::len);
        if address >= 0x80 || len == 0 || len > 32 || register as usize + len > 256 { return Err(Error::Bounds); }
        if self.io.read(CMD) & (BUSY | TIP) != 0 { return Err(Error::Busy); }
        let end = self.io.deadline(100);
        self.active = true;
        let result = (|| {
            self.send(address << 1, true, end)?;
            self.send(register, false, end)?;
            if let Some(data) = input {
                for &v in data { self.send(v, false, end)?; }
            } else {
                self.send(address << 1 | 1, true, end)?;
                let last = output.len() - 1;
                for (i, v) in output.iter_mut().enumerate() {
                    // NACK only the final byte; a separately bounded STOP then
                    // releases the bus before any later transaction or restore.
                    self.command(if i == last { 0x28 } else { 0x20 }, false, end)?;
                    *v = self.io.read(DATA);
                }
            }
            Ok(())
        })();
        let cleanup = self.stop_bus();
        match (result, cleanup) { (_, Err(e)) | (Err(e), _) => Err(e), (Ok(()), Ok(())) => Ok(()) }
    }
    pub fn stop(&mut self) -> Result<()> {
        if self.stopped { return Ok(()); }
        let result = self.stop_bus();
        // Do not disable mid-byte or change the prescaler when STOP failed:
        // doing so can hang SDA/SCL. A pending STOP may still complete after
        // the bounded call returns; there is no DMA backing to reclaim.
        if result.is_ok() {
            self.io.write(CTRL, 0);
            self.io.write(0, self.saved[0]); self.io.write(4, self.saved[1]);
            self.io.write(CMD, 1);
            self.io.write(CTRL, self.saved[2]);
        }
        self.stopped = true;
        result
    }
}
impl<R: Registers> Drop for I2c<R> { fn drop(&mut self) { let _ = self.stop(); } }

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{cell::RefCell, collections::VecDeque, rc::Rc, vec::Vec};
    #[derive(Default)]
    struct State { registers: [u8; 5], writes: Vec<(usize, u8)>, responses: VecDeque<u8>, incoming: VecDeque<u8>, status: u8, now: u64, hang_stop: bool }
    struct Mock(Rc<RefCell<State>>);
    impl Registers for Mock {
        fn read(&mut self, off: usize) -> u8 { let mut s = self.0.borrow_mut(); if off == CMD { s.status } else if off == DATA { s.incoming.pop_front().unwrap_or(0) } else { s.registers[off / 4] } }
        fn write(&mut self, off: usize, v: u8) {
            let mut s = self.0.borrow_mut(); s.writes.push((off, v)); s.registers[off / 4] = v;
            if off == CMD {
                if v == 0x41 { s.status = if s.hang_stop { BUSY | TIP } else { 0 }; }
                else if v != 1 { s.status = s.responses.pop_front().unwrap_or(BUSY | IF); }
            }
        }
        fn deadline(&self, ms: u64) -> u64 { self.0.borrow().now + ms }
        fn expired(&mut self, end: u64) -> bool { let mut s = self.0.borrow_mut(); s.now += 1; s.now >= end }
    }
    fn claim() -> (I2c<Mock>, Rc<RefCell<State>>) {
        let s = Rc::new(RefCell::new(State { registers: [0x12, 0x34, 0x80, 0, 0], ..State::default() }));
        (I2c::claim(Mock(s.clone()), 130_000_000).unwrap(), s)
    }
    #[test]
    fn prescaler_never_exceeds_100khz() {
        assert_eq!(prescaler(130_000_000), Ok(259));
        assert_eq!(prescaler(130_000_001), Ok(260));
        assert_eq!(prescaler(0), Err(Error::Bounds));
        assert_eq!(prescaler(u64::MAX), Err(Error::Bounds));
    }
    #[test]
    fn repeated_start_reads_nack_only_last_then_stop_and_restore() {
        let (mut b, s) = claim(); s.borrow_mut().incoming.extend([0xab, 0xcd]);
        let mut bytes = [0; 2]; b.read(0x4c, 0x15, &mut bytes).unwrap(); assert_eq!(bytes, [0xab, 0xcd]);
        let commands: Vec<_> = s.borrow().writes.iter().filter(|&&(r, _)| r == CMD).map(|&(_, v)| v).collect();
        assert_eq!(commands, [1, 0x91, 0x11, 0x91, 0x21, 0x29, 0x41, 1]);
        b.stop().unwrap(); let state = s.borrow(); assert_eq!(&state.registers[..3], &[0x12, 0x34, 0x80]);
    }
    #[test]
    fn nack_gets_stop_before_later_restore_transaction() {
        let (mut b, s) = claim(); s.borrow_mut().responses.push_back(BUSY | IF | 0x80);
        assert_eq!(b.read(0x58, 0, &mut [0]), Err(Error::Nack));
        assert!(s.borrow().writes.contains(&(CMD, 0x41)));
        b.write(0x58, 0, &[0]).unwrap();
    }
    #[test]
    fn arbitration_does_not_stop_winning_master() {
        let (mut b, s) = claim(); s.borrow_mut().responses.push_back(AL | BUSY | IF);
        assert_eq!(b.read(0x58, 0, &mut [0]), Err(Error::Arbitration));
        assert!(!s.borrow().writes.contains(&(CMD, 0x41)));
        assert_eq!(b.write(0x58, 0, &[0]), Err(Error::Faulted));
    }
    #[test]
    fn timeout_stop_failure_is_bounded_and_never_disables_mid_byte() {
        let (mut b, s) = claim(); s.borrow_mut().responses.push_back(BUSY | TIP); s.borrow_mut().hang_stop = true;
        assert_eq!(b.read(0x58, 0, &mut [0]), Err(Error::Timeout));
        let before = s.borrow().writes.len(); assert_eq!(b.stop(), Err(Error::Timeout));
        let state = s.borrow(); assert!(state.now < 200);
        assert!(!state.writes[before..].iter().any(|&(r, _)| r == CTRL || r == 0 || r == 4));
    }
    #[test]
    fn busy_or_interrupt_owner_is_untouched_and_bounds_precede_io() {
        let s = Rc::new(RefCell::new(State { status: BUSY, ..State::default() }));
        assert!(matches!(I2c::claim(Mock(s.clone()), 130_000_000), Err(Error::Busy))); assert!(s.borrow().writes.is_empty());
        let (mut b, s) = claim(); let before = s.borrow().writes.len();
        assert_eq!(b.read(0x80, 0, &mut [0]), Err(Error::Bounds));
        assert_eq!(b.read(0x4c, 255, &mut [0; 2]), Err(Error::Bounds));
        assert_eq!(b.write(0x58, 0, &[]), Err(Error::Bounds)); assert_eq!(before, s.borrow().writes.len());
    }
}
