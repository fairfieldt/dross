//! SD SPI protocol. Every command/data/busy wait has one absolute deadline, and
//! a multiblock transfer is always ended, under that deadline, before it returns.
//! Register definitions: FU740-C000 manual chapter 19. Protocol references:
//! https://www.sdcard.org/downloads/pls/ and Linux drivers/mmc/host/mmc_spi.c.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { Timeout, Controller, Response(u8), Data(u8), Crc, Unsupported, Bounds, ReadOnly, Faulted }
pub type Result<T> = core::result::Result<T, Error>;
pub const BLOCK_SIZE: usize = 512;
use crate::{block::{self, Device}, gpt::{self, Boundary}};
/// The bus owns its mapping and has no outstanding DMA. exchange returns only
/// once the byte has left the controller and its matching RX byte is consumed.
pub trait Bus {
    fn deadline(&self, ms: u64) -> u64;
    fn expired(&self, deadline: u64) -> bool;
    fn exchange(&mut self, value: u8, deadline: u64) -> Result<u8>;
    /// Clock `data` out, discarding what comes back. Controllers with a FIFO override these two.
    fn send(&mut self, data: &[u8], deadline: u64) -> Result<()> {
        for &v in data { if self.expired(deadline) { return Err(Error::Timeout); } self.exchange(v, deadline)?; }
        Ok(())
    }
    /// Clock idle bytes out, keeping what comes back.
    fn receive(&mut self, out: &mut [u8], deadline: u64) -> Result<()> {
        for v in out { if self.expired(deadline) { return Err(Error::Timeout); } *v = self.exchange(0xff, deadline)?; }
        Ok(())
    }
    fn select(&mut self, selected: bool);
    fn clock(&mut self, hz: u32) -> Result<()>;
    /// Disable interrupts, deselect, and drain bounded controller work.
    fn shutdown(&mut self) -> Result<()>;
}

pub struct Card<B: Bus> {
    bus: B,
    blocks: u64,
    high_capacity: bool,
    boundary: Option<Boundary>,
    writes: Option<(u64, u64)>,
    faulted: bool,
    stopped: bool,
}
impl<B: Bus> Card<B> {
    pub fn initialize(bus: B) -> Result<Self> {
        let mut c = Self { bus, blocks: 0, high_capacity: false, boundary: None, writes: None, faulted: false, stopped: false };
        c.init()?;
        Ok(c)
    }
    fn init(&mut self) -> Result<()> {
        self.bus.clock(400_000)?;
        self.bus.select(false);
        let end = self.bus.deadline(100);
        for _ in 0..10 { self.byte(0xff, end)?; }
        let end = self.bus.deadline(1000);
        loop {
            let r = self.transaction(0, 0, end, |_, r, _| Ok(r))?;
            if r == 1 { break; }
            if self.bus.expired(end) { return Err(Error::Timeout); }
        }
        let mut r7 = [0; 4];
        let r = self.transaction(8, 0x1aa, end, |c, r, end| {
            if r == 1 { c.receive(&mut r7, end)?; }
            Ok(r)
        })?;
        let v2 = match r {
            1 if r7 == [0, 0, 1, 0xaa] => true,
            5 => false, // SD v1 reports idle + illegal command.
            _ => return Err(Error::Unsupported),
        };
        let end = self.bus.deadline(3000);
        loop {
            let r = self.transaction(55, 0, end, |_, r, _| Ok(r))?;
            if r & !1 != 0 { return Err(Error::Response(r)); }
            let r = self.transaction(41, if v2 { 1 << 30 } else { 0 }, end, |_, r, _| Ok(r))?;
            if r == 0 { break; }
            if r != 1 { return Err(Error::Response(r)); }
            if self.bus.expired(end) { return Err(Error::Timeout); }
        }
        let mut ocr = [0; 4];
        self.transaction(58, 0, end, |c, r, end| { Self::ok(r)?; c.receive(&mut ocr, end) })?;
        let ocr = u32::from_be_bytes(ocr);
        if ocr & 0x8000_0000 == 0 || ocr & 0x00ff_8000 == 0 { return Err(Error::Unsupported); }
        self.high_capacity = v2 && ocr & (1 << 30) != 0;
        // Enable command and data CRC checking; a rejected command is an error.
        self.transaction(59, 1, end, |_, r, _| Self::ok(r))?;
        let mut csd = [0; 16];
        self.transaction(9, 0, end, |c, r, end| { Self::ok(r)?; c.data(&mut csd, end) })?;
        if csd[0] >> 6 != if self.high_capacity { 1 } else { 0 } { return Err(Error::Unsupported); }
        self.blocks = capacity(&csd)?;
        if !self.high_capacity {
            self.transaction(16, BLOCK_SIZE as u32, end, |_, r, _| Self::ok(r))?;
            if self.blocks > 1 << 23 { return Err(Error::Unsupported); }
        }
        self.bus.clock(20_000_000)?;
        Ok(())
    }
    pub fn blocks(&self) -> u64 { self.blocks }
    /// Read the partition table and fix the firmware boundary. Until this has
    /// proved where the firmware is, no write can be enabled.
    pub fn load_table(&mut self) -> Result<gpt::Table> {
        let mut header = [0; BLOCK_SIZE];
        self.read(1, &mut header)?;
        let mut entries = [0; (gpt::TABLE_BLOCKS as usize - 2) * BLOCK_SIZE];
        for (i, block) in entries.as_chunks_mut::<BLOCK_SIZE>().0.iter_mut().enumerate() {
            self.read(2 + i as u64, block)?;
        }
        let table = gpt::parse(&header, &entries, self.blocks)?;
        self.boundary = Some(gpt::boundary(&table)?);
        Ok(table)
    }
    pub fn boundary(&self) -> Option<Boundary> { self.boundary }
    /// Explicitly restrict writes to a physical disposable range. The card stays
    /// read-only unless its caller supplies a range wholly above the firmware.
    pub fn allow_writes(&mut self, start: u64, count: u64) -> Result<()> {
        if count == 0 || start.checked_add(count).is_none_or(|e| e > self.blocks) { return Err(Error::Bounds); }
        let boundary = self.boundary.ok_or(Error::ReadOnly)?;
        if !boundary.allows(start, count) { return Err(Error::ReadOnly); }
        self.writes = Some((start, count));
        Ok(())
    }
    fn address(&self, lba: u64) -> Result<u32> {
        if self.faulted || self.stopped { return Err(Error::Faulted); }
        if lba >= self.blocks { return Err(Error::Bounds); }
        u32::try_from(if self.high_capacity { lba } else { lba.checked_mul(512).ok_or(Error::Bounds)? }).map_err(|_| Error::Bounds)
    }
    pub fn read(&mut self, lba: u64, out: &mut [u8; BLOCK_SIZE]) -> Result<()> {
        let arg = self.address(lba)?;
        let end = self.bus.deadline(1000);
        let r = self.transaction(17, arg, end, |c, r, end| { Self::ok(r)?; c.data(out, end) });
        if r.is_err() { self.faulted = true; }
        r
    }
    /// The whole span, before any traffic. The firmware boundary outranks any range.
    fn writable(&self, lba: u64, blocks: u64) -> Result<()> {
        let (start, count) = self.writes.ok_or(Error::ReadOnly)?;
        let end = lba.checked_add(blocks).ok_or(Error::Bounds)?;
        if lba < start || end > start + count { return Err(Error::ReadOnly); }
        if !self.boundary.is_some_and(|b| b.allows(lba, blocks)) { return Err(Error::ReadOnly); }
        Ok(())
    }
    /// One CMD18, ended with CMD12 even after a failure. The deadline covers the
    /// card's read timeout for every block; any error faults the card.
    pub fn read_many(&mut self, lba: u64, out: &mut [u8]) -> Result<()> {
        let blocks = (out.len() / BLOCK_SIZE) as u64;
        if out.is_empty() || !out.len().is_multiple_of(BLOCK_SIZE) || lba.checked_add(blocks).is_none_or(|e| e > self.blocks) { return Err(Error::Bounds); }
        let arg = self.address(lba)?;
        let end = self.bus.deadline(1000 + 100 * blocks);
        let r = self.transaction(18, arg, end, |c, r, end| {
            Self::ok(r)?;
            let mut result = Ok(());
            for block in out.chunks_exact_mut(BLOCK_SIZE) {
                result = c.data(block, end);
                if result.is_err() { break; }
            }
            let stop = c.stop_read(end);
            result.and(stop)
        });
        if r.is_err() { self.faulted = true; }
        r
    }
    fn stop_read(&mut self, end: u64) -> Result<()> {
        let mut packet = [0x40 | 12, 0, 0, 0, 0, 0];
        packet[5] = crc7(&packet[..5]);
        self.bus.send(&packet, end)?;
        self.byte(0xff, end)?; // stuff byte
        let mut response = None;
        for _ in 0..16 {
            let v = self.byte(0xff, end)?;
            if v & 0x80 == 0 { response = Some(v); break; }
        }
        Self::ok(response.ok_or(Error::Timeout)?)?;
        self.ready(end)
    }
    /// One CMD25: every block's data response and busy is checked, then the stop
    /// token and CMD13. Bytes past a failure are uncertain, so any error faults
    /// the card and nothing retries. The deadline covers the SDXC busy limit of
    /// 500 ms per block.
    pub fn write_many(&mut self, lba: u64, data: &[u8]) -> Result<()> {
        let blocks = (data.len() / BLOCK_SIZE) as u64;
        if data.is_empty() || !data.len().is_multiple_of(BLOCK_SIZE) || lba.checked_add(blocks).is_none_or(|e| e > self.blocks) { return Err(Error::Bounds); }
        let arg = self.address(lba)?;
        self.writable(lba, blocks)?;
        let end = self.bus.deadline(1000 + 500 * blocks);
        let r = self.transaction(25, arg, end, |c, r, end| {
            Self::ok(r)?;
            c.byte(0xff, end)?;
            let mut result = Ok(());
            for block in data.chunks_exact(BLOCK_SIZE) {
                result = c.block(0xfc, block, end);
                if result.is_err() { break; }
            }
            // The token ends the transfer after a failure too; its own wait is still bounded.
            c.byte(0xfd, end)?;
            c.byte(0xff, end)?;
            let stop = c.ready(end);
            result.and(stop)
        }).and_then(|()| self.status(end));
        if r.is_err() { self.faulted = true; }
        r
    }
    fn block(&mut self, token: u8, block: &[u8], end: u64) -> Result<()> {
        self.byte(token, end)?;
        self.bus.send(block, end)?;
        self.bus.send(&crc16(block).to_be_bytes(), end)?;
        let response = self.byte(0xff, end)?;
        if response & 0x1f != 5 { return Err(Error::Data(response)); }
        self.ready(end)
    }
    /// CMD13's second status byte catches programming/write protection errors.
    fn status(&mut self, end: u64) -> Result<()> {
        self.transaction(13, 0, end, |c, r, end| {
            Self::ok(r)?;
            let status = c.byte(0xff, end)?;
            if status == 0 { Ok(()) } else { Err(Error::Data(status)) }
        })
    }
    pub fn write(&mut self, lba: u64, data: &[u8; BLOCK_SIZE]) -> Result<()> {
        let arg = self.address(lba)?;
        self.writable(lba, 1)?;
        let end = self.bus.deadline(3000);
        let r = self.transaction(24, arg, end, |c, r, end| {
            Self::ok(r)?;
            c.byte(0xff, end)?;
            c.block(0xfe, data, end)
        }).and_then(|()| self.status(end));
        if r.is_err() { self.faulted = true; }
        r
    }
    /// Single-block writes wait for programming completion and check CMD13, so
    /// there is no host write cache. Probe card status before acknowledging flush.
    pub fn flush(&mut self) -> Result<()> {
        if self.faulted || self.stopped { return Err(Error::Faulted); }
        let end = self.bus.deadline(3000);
        let r = self.status(end);
        if r.is_err() { self.faulted = true; }
        r
    }
    pub fn stop(&mut self) -> Result<()> {
        if self.stopped { return Ok(()); }
        self.stopped = true;
        self.bus.shutdown()
    }
    fn ok(r: u8) -> Result<()> { if r == 0 { Ok(()) } else { Err(Error::Response(r)) } }
    fn byte(&mut self, value: u8, end: u64) -> Result<u8> {
        if self.bus.expired(end) { return Err(Error::Timeout); }
        self.bus.exchange(value, end)
    }
    fn receive(&mut self, data: &mut [u8], end: u64) -> Result<()> { self.bus.receive(data, end) }
    fn ready(&mut self, end: u64) -> Result<()> {
        loop { if self.byte(0xff, end)? == 0xff { return Ok(()); } }
    }
    fn data(&mut self, out: &mut [u8], end: u64) -> Result<()> {
        let token = loop { let v = self.byte(0xff, end)?; if v != 0xff { break v; } };
        if token != 0xfe { return Err(Error::Data(token)); }
        self.receive(out, end)?;
        let received = u16::from_be_bytes([self.byte(0xff, end)?, self.byte(0xff, end)?]);
        if received == crc16(out) { Ok(()) } else { Err(Error::Crc) }
    }
    fn transaction<T>(&mut self, cmd: u8, arg: u32, end: u64,
        body: impl FnOnce(&mut Self, u8, u64) -> Result<T>) -> Result<T> {
        self.bus.select(true);
        let result = (|| {
            self.ready(end)?;
            let mut packet = [0x40 | cmd, 0, 0, 0, 0, 0];
            packet[1..5].copy_from_slice(&arg.to_be_bytes());
            packet[5] = crc7(&packet[..5]);
            for v in packet { self.byte(v, end)?; }
            let mut response = None;
            for _ in 0..16 {
                let v = self.byte(0xff, end)?;
                if v & 0x80 == 0 { response = Some(v); break; }
            }
            body(self, response.ok_or(Error::Timeout)?, end)
        })();
        self.bus.select(false);
        // Always emit trailing clocks, even after a protocol deadline. Its own
        // short bound prevents an error path from waiting on a dead controller.
        let tail = self.bus.deadline(10);
        let cleanup = self.bus.exchange(0xff, tail);
        match (result, cleanup) { (Ok(v), Ok(_)) => Ok(v), (Err(e), _) | (_, Err(e)) => Err(e) }
    }
}
impl<B: Bus> Device for Card<B> {
    fn blocks(&self) -> u64 { self.blocks }
    fn read(&mut self, lba: u64, out: &mut [u8]) -> core::result::Result<(), block::Error> {
        if let Ok(b) = <&mut [u8; BLOCK_SIZE]>::try_from(&mut *out) { return Ok(Card::read(self, lba, b)?); }
        Ok(self.read_many(lba, out)?)
    }
    fn write(&mut self, lba: u64, data: &[u8]) -> core::result::Result<(), block::Error> {
        if let Ok(b) = <&[u8; BLOCK_SIZE]>::try_from(data) { return Ok(Card::write(self, lba, b)?); }
        Ok(self.write_many(lba, data)?)
    }
    fn flush(&mut self) -> core::result::Result<(), block::Error> { Ok(Card::flush(self)?) }
}
impl<B: Bus> Drop for Card<B> { fn drop(&mut self) { let _ = self.stop(); } }

pub fn crc7(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &v in data {
        let mut byte = v;
        for _ in 0..8 {
            crc <<= 1;
            if (byte ^ crc) & 0x80 != 0 { crc ^= 0x09; }
            byte <<= 1;
        }
    }
    crc << 1 | 1
}
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &v in data {
        crc ^= (v as u16) << 8;
        for _ in 0..8 { crc = if crc & 0x8000 != 0 { crc << 1 ^ 0x1021 } else { crc << 1 }; }
    }
    crc
}
/// Decode CSD v1/v2 geometry as 512-byte logical blocks. Reject reserved layouts.
pub fn capacity(csd: &[u8; 16]) -> Result<u64> {
    match csd[0] >> 6 {
        1 => {
            let size = ((csd[7] as u64 & 0x3f) << 16) | (csd[8] as u64) << 8 | csd[9] as u64;
            Ok((size + 1) * 1024)
        }
        0 => {
            let len = csd[5] & 15;
            if !(9..=11).contains(&len) { return Err(Error::Unsupported); }
            let size = ((csd[6] as u64 & 3) << 10) | (csd[7] as u64) << 2 | (csd[8] as u64 >> 6);
            let mult = ((csd[9] & 3) << 1) | (csd[10] >> 7);
            Ok((size + 1) << (mult + 2 + len - 9))
        }
        _ => Err(Error::Unsupported),
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{cell::RefCell, collections::VecDeque, rc::Rc, vec::Vec};
    #[derive(Default)]
    struct State { script: VecDeque<(u8, u8)>, now: u64, selected: bool, stopped: bool, clocks: Vec<u32>, count: usize }
    struct Mock(Rc<RefCell<State>>);
    impl Bus for Mock {
        fn deadline(&self, ms: u64) -> u64 { self.0.borrow().now + ms }
        fn expired(&self, end: u64) -> bool { self.0.borrow().now >= end }
        fn exchange(&mut self, tx: u8, end: u64) -> Result<u8> {
            let mut s = self.0.borrow_mut();
            if s.now >= end { return Err(Error::Timeout); }
            s.now += 1; s.count += 1;
            if let Some((want, rx)) = s.script.pop_front() { assert_eq!(tx, want); Ok(rx) }
            else { Ok(0xff) }
        }
        fn select(&mut self, on: bool) { self.0.borrow_mut().selected = on; }
        fn clock(&mut self, hz: u32) -> Result<()> { self.0.borrow_mut().clocks.push(hz); Ok(()) }
        fn shutdown(&mut self) -> Result<()> { let mut s = self.0.borrow_mut(); s.stopped = true; s.selected = false; Ok(()) }
    }
    fn command(s: &mut State, cmd: u8, arg: u32, response: u8, body: &[u8]) {
        s.script.push_back((0xff, 0xff));
        let mut p = [0x40 | cmd, 0, 0, 0, 0, 0];
        p[1..5].copy_from_slice(&arg.to_be_bytes()); p[5] = crc7(&p[..5]);
        for v in p { s.script.push_back((v, 0xff)); }
        s.script.push_back((0xff, response));
        for &v in body { s.script.push_back((0xff, v)); }
        s.script.push_back((0xff, 0xff));
    }
    fn initialized() -> (Card<Mock>, Rc<RefCell<State>>) {
        let mut s = State::default();
        for _ in 0..10 { s.script.push_back((0xff, 0xff)); }
        command(&mut s, 0, 0, 1, &[]);
        command(&mut s, 8, 0x1aa, 1, &[0, 0, 1, 0xaa]);
        command(&mut s, 55, 0, 1, &[]);
        command(&mut s, 41, 1 << 30, 0, &[]);
        command(&mut s, 58, 0, 0, &[0xc0, 0xff, 0x80, 0]);
        command(&mut s, 59, 1, 0, &[]);
        let mut csd = [0; 16]; csd[0] = 0x40; csd[8] = 3; csd[9] = 0xff;
        let mut data = Vec::from([0xfe]); data.extend_from_slice(&csd); data.extend_from_slice(&crc16(&csd).to_be_bytes());
        command(&mut s, 9, 0, 0, &data);
        let state = Rc::new(RefCell::new(s));
        let card = Card::initialize(Mock(state.clone())).unwrap();
        assert!(state.borrow().script.is_empty());
        (card, state)
    }
    #[test]
    fn published_crc_vectors() {
        assert_eq!(crc7(&[0x40, 0, 0, 0, 0]), 0x95);
        assert_eq!(crc7(&[0x48, 0, 0, 1, 0xaa]), 0x87);
        assert_eq!(crc16(b"123456789"), 0x31c3);
        assert_eq!(crc16(&[0xff; 512]), 0x7fa1);
    }
    #[test]
    fn csd_capacity_and_reserved_layouts() {
        let mut c = [0; 16]; c[0] = 0x40; c[7] = 0x3f; c[8] = 255; c[9] = 255;
        assert_eq!(capacity(&c), Ok(1 << 32)); // maximum SDXC SPI address space
        c = [0; 16]; c[5] = 9; c[6] = 3; c[7] = 255; c[8] = 0xc0; c[9] = 3; c[10] = 0x80;
        assert_eq!(capacity(&c), Ok(2_097_152));
        c[0] = 0x80; assert_eq!(capacity(&c), Err(Error::Unsupported));
        c[0] = 0; c[5] = 15; assert_eq!(capacity(&c), Err(Error::Unsupported));
    }
    #[test]
    fn init_geometry_read_crc_and_clean_stop() {
        let (mut card, state) = initialized();
        assert_eq!(card.blocks(), 1_048_576);
        assert_eq!(state.borrow().clocks, [400_000, 20_000_000]);
        let mut data = Vec::from([0xfe]); data.extend_from_slice(&[0xa5; 512]); data.extend_from_slice(&crc16(&[0xa5; 512]).to_be_bytes());
        command(&mut state.borrow_mut(), 17, 123, 0, &data);
        let mut out = [0; 512]; card.read(123, &mut out).unwrap();
        assert_eq!(out, [0xa5; 512]); assert!(!state.borrow().selected);
        card.stop().unwrap(); assert!(state.borrow().stopped);
        assert_eq!(card.read(0, &mut out), Err(Error::Faulted));
    }
    #[test]
    fn write_permission_and_overflow_bounds_precede_io() {
        let (mut card, state) = initialized();
        let before = state.borrow().count;
        assert_eq!(card.write(1, &[0; 512]), Err(Error::ReadOnly));
        // No table read yet, so no range can be enabled at all.
        assert_eq!(card.allow_writes(10, 2), Err(Error::ReadOnly));
        card.boundary = Some(Boundary { floor: 10, ceiling: 1000 });
        assert_eq!(card.allow_writes(u64::MAX, 2), Err(Error::Bounds));
        assert_eq!(card.allow_writes(10, 0), Err(Error::Bounds));
        card.allow_writes(10, 2).unwrap();
        assert_eq!(card.write(9, &[0; 512]), Err(Error::ReadOnly));
        assert_eq!(card.write(12, &[0; 512]), Err(Error::ReadOnly));
        assert_eq!(card.read(card.blocks(), &mut [0; 512]), Err(Error::Bounds));
        assert_eq!(before, state.borrow().count);
    }
    #[test]
    fn read_crc_error_poisons_card_without_reusing_transport() {
        let (mut card, state) = initialized();
        let mut data = Vec::from([0xfe]); data.extend_from_slice(&[0xa5; 512]); data.extend_from_slice(&[0, 0]);
        command(&mut state.borrow_mut(), 17, 0, 0, &data);
        assert_eq!(card.read(0, &mut [0; 512]), Err(Error::Crc));
        let before = state.borrow().count;
        assert_eq!(card.read(0, &mut [0; 512]), Err(Error::Faulted));
        assert_eq!(card.flush(), Err(Error::Faulted));
        assert_eq!(before, state.borrow().count); assert!(!state.borrow().selected);
        drop(card); assert!(state.borrow().stopped);
    }
    fn queue_read(s: &mut State, lba: u32, data: &[u8; 512]) {
        let mut body = Vec::from([0xfe]); body.extend_from_slice(data); body.extend_from_slice(&crc16(data).to_be_bytes());
        command(s, 17, lba, 0, &body);
    }
    #[test]
    fn firmware_blocks_are_refused_before_any_card_traffic() {
        // Stock Unmatched layout within this mock's 1,048,576 blocks.
        let parts = [(34, 2081), (2082, 10273), (16384, 282623), (286720, 900000)];
        let (header, entries) = gpt::tests::table(1_048_576, &parts);
        let (mut card, state) = initialized();
        {
            let mut s = state.borrow_mut();
            queue_read(&mut s, 1, &header);
            for (i, b) in entries.as_chunks::<512>().0.iter().enumerate() { queue_read(&mut s, 2 + i as u32, b); }
        }
        card.load_table().unwrap();
        let before = state.borrow().count;
        for (first, count) in [(0, 1), (1, 33), (34, 2048), (2082, 8192), (16384, 266240), (282623, 2), (1_048_576 - 33, 33)] {
            assert_eq!(card.allow_writes(first, count), Err(Error::ReadOnly), "{first}");
        }
        // A permitted range cannot be stretched to reach firmware.
        card.allow_writes(300_000, 10).unwrap();
        for lba in [0, 34, 2082, 16384, 282623, 299_999, 300_010, 1_048_576 - 1] {
            assert_eq!(card.write(lba, &[0; 512]), Err(Error::ReadOnly), "{lba}");
        }
        assert_eq!(before, state.borrow().count);
        assert!(!card.faulted);
    }
    #[test]
    fn a_table_that_fails_to_load_leaves_the_card_read_only() {
        let (header, entries) = gpt::tests::table(1_048_576, &[(34, 2081)]); // no `mmc 0:3`
        let (mut card, state) = initialized();
        {
            let mut s = state.borrow_mut();
            queue_read(&mut s, 1, &header);
            for (i, b) in entries.as_chunks::<512>().0.iter().enumerate() { queue_read(&mut s, 2 + i as u32, b); }
        }
        assert_eq!(card.load_table(), Err(Error::Unsupported));
        assert_eq!(card.allow_writes(300_000, 1), Err(Error::ReadOnly));
    }
    #[test]
    fn absent_response_and_data_token_are_bounded() {
        let (mut card, state) = initialized();
        assert_eq!(card.read(0, &mut [0; 512]), Err(Error::Timeout));
        assert!(!state.borrow().selected);
        assert!(state.borrow().count < 200);
        drop(card); assert!(state.borrow().stopped);
        let (mut card, state) = initialized();
        // Valid command with no data token; the absolute deadline terminates it.
        command(&mut state.borrow_mut(), 17, 0, 0, &[]);
        assert_eq!(card.read(0, &mut [0; 512]), Err(Error::Timeout));
        assert!(state.borrow().count < 1200); assert!(!state.borrow().selected);
    }
    #[test]
    fn single_block_write_waits_busy_and_checks_status() {
        let (mut card, state) = initialized();
        card.boundary = Some(Boundary { floor: 200, ceiling: 1000 });
        card.allow_writes(200, 1).unwrap();
        let mut s = state.borrow_mut();
        // Remove command's final idle byte so we can append the data-out phase.
        command(&mut s, 24, 200, 0, &[]); s.script.pop_back();
        s.script.push_back((0xff, 0xff)); s.script.push_back((0xfe, 0xff));
        for _ in 0..512 { s.script.push_back((0xa5, 0xff)); }
        for v in crc16(&[0xa5; 512]).to_be_bytes() { s.script.push_back((v, 0xff)); }
        for v in [5, 0, 0, 0xff, 0xff] { s.script.push_back((0xff, v)); }
        command(&mut s, 13, 0, 0, &[0]); drop(s);
        card.write(200, &[0xa5; 512]).unwrap();
        assert!(state.borrow().script.is_empty()); assert!(!state.borrow().selected);
    }
    fn write_prefix(s: &mut State, lba: u32, blocks: &[(u8, u8)]) {
        command(s, 25, lba, 0, &[]); s.script.pop_back();
        s.script.push_back((0xff, 0xff));
        for &(fill, response) in blocks {
            s.script.push_back((0xfc, 0xff));
            for _ in 0..512 { s.script.push_back((fill, 0xff)); }
            for v in crc16(&[fill; 512]).to_be_bytes() { s.script.push_back((v, 0xff)); }
            s.script.push_back((0xff, response));
            if response & 0x1f == 5 { s.script.push_back((0xff, 0)); s.script.push_back((0xff, 0xff)); }
        }
        s.script.push_back((0xfd, 0xff));
        s.script.push_back((0xff, 0xff));
        s.script.push_back((0xff, 0));
        s.script.push_back((0xff, 0xff));
    }
    fn writable_card() -> (Card<Mock>, Rc<RefCell<State>>) {
        let (mut card, state) = initialized();
        card.boundary = Some(Boundary { floor: 200, ceiling: 1000 });
        card.allow_writes(200, 10).unwrap();
        (card, state)
    }
    #[test]
    fn multiblock_write_checks_each_block_stops_and_checks_status() {
        let (mut card, state) = writable_card();
        {
            let mut s = state.borrow_mut();
            write_prefix(&mut s, 200, &[(1, 5), (2, 5)]);
            s.script.push_back((0xff, 0xff));
            command(&mut s, 13, 0, 0, &[0]);
        }
        let mut data = [1u8; 1024]; data[512..].fill(2);
        card.write_many(200, &data).unwrap();
        assert!(state.borrow().script.is_empty()); assert!(!state.borrow().selected);
    }
    #[test]
    fn multiblock_write_rejection_stops_and_faults_without_retry() {
        let (mut card, state) = writable_card();
        { let mut s = state.borrow_mut(); write_prefix(&mut s, 200, &[(1, 5), (2, 0x0b)]); s.script.push_back((0xff, 0xff)); }
        let mut data = [1u8; 1536]; data[512..].fill(2);
        assert_eq!(card.write_many(200, &data), Err(Error::Data(0x0b)));
        assert!(state.borrow().script.is_empty());
        let before = state.borrow().count;
        assert_eq!(card.write_many(200, &data), Err(Error::Faulted));
        assert_eq!(before, state.borrow().count);
    }
    #[test]
    fn multiblock_write_span_is_refused_whole_before_traffic() {
        let (mut card, state) = writable_card();
        let before = state.borrow().count;
        assert_eq!(card.write_many(199, &[0; 1024]), Err(Error::ReadOnly)); // begins below the range
        assert_eq!(card.write_many(209, &[0; 1024]), Err(Error::ReadOnly)); // runs past it
        assert_eq!(card.write_many(200, &[0; 100]), Err(Error::Bounds));
        assert_eq!(card.write_many(card.blocks(), &[0; 512]), Err(Error::Bounds));
        assert_eq!(before, state.borrow().count); assert!(!card.faulted);
    }
    fn read_body(fill: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        for &f in fill {
            body.push(0xfe); body.extend_from_slice(&[f; 512]); body.extend_from_slice(&crc16(&[f; 512]).to_be_bytes());
        }
        body
    }
    fn stop_script(s: &mut State) {
        let mut p = [0x4c, 0, 0, 0, 0, 0]; p[5] = crc7(&p[..5]);
        for v in p { s.script.push_back((v, 0xff)); }
        s.script.push_back((0xff, 0xff));
        s.script.push_back((0xff, 0));
        s.script.push_back((0xff, 0));
        s.script.push_back((0xff, 0xff));
    }
    #[test]
    fn multiblock_read_checks_every_crc_and_ends_with_cmd12() {
        let (mut card, state) = initialized();
        {
            let mut s = state.borrow_mut();
            command(&mut s, 18, 7, 0, &read_body(&[3, 4])); s.script.pop_back();
            stop_script(&mut s);
            s.script.push_back((0xff, 0xff));
        }
        let mut out = [0; 1024];
        card.read_many(7, &mut out).unwrap();
        assert_eq!(out[0], 3); assert_eq!(out[1023], 4);
        assert!(state.borrow().script.is_empty()); assert!(!state.borrow().selected);
        // A bad CRC on the last block still stops the transfer, and faults.
        let (mut card, state) = initialized();
        {
            let mut s = state.borrow_mut();
            let mut body = read_body(&[3, 4]); let n = body.len(); body[n - 1] ^= 1;
            command(&mut s, 18, 7, 0, &body); s.script.pop_back();
            stop_script(&mut s);
            s.script.push_back((0xff, 0xff));
        }
        assert_eq!(card.read_many(7, &mut out), Err(Error::Crc));
        assert!(state.borrow().script.is_empty());
        assert_eq!(card.read_many(7, &mut out), Err(Error::Faulted));
    }
}
