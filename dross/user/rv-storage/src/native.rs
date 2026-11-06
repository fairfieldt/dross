//! FU740 QSPI2 (non-flash SPI) and the existing fsd block-channel contract.
use crate::{block::{self, Device, View, WINDOW}, sd::{self, Bus}};
use dross_abi::{rights, vm};
use dross_rt::{bootstrap::Bootstrap, sys, Error, Handle};

const SAVED: [usize; 10] = [0, 4, 0x10, 0x14, 0x18, 0x28, 0x2c, 0x40, 0x50, 0x54];
pub struct Spi {
    memory: Handle,
    base: u64,
    hz: u64,
    saved: [u32; 10],
    inflight: bool,
    stopped: bool,
    failed: bool,
}
impl Spi {
    /// This is the dedicated non-flash microSD controller, never QSPI0/1.
    /// The resource and mapping grant exclusive ownership until drop.
    pub fn from_boot(boot: &Bootstrap) -> core::result::Result<Self, Error> {
        let mut values = boot.value("spi0").ok_or(Error::NotFound)?.split_whitespace();
        let parse = |v: Option<&str>| u64::from_str_radix(v.and_then(|s| s.strip_prefix("0x")).ok_or(Error::InvalidArgs)?, 16).map_err(|_| Error::InvalidArgs);
        let phys = parse(values.next())?;
        let len = parse(values.next())?;
        if phys != 0x1005_0000 || len != 0x1000 || values.next().is_some() { return Err(Error::InvalidArgs); }
        let hz = boot.value_u64("spi0-hz").filter(|&hz| hz > 0).ok_or(Error::InvalidArgs)?;
        let memory = sys::mem_physical(boot.handle("resource/spi0").ok_or(Error::NotFound)?, phys, len)?;
        let base = match sys::vm_map(memory, 0, len, 0, vm::READ | vm::WRITE) {
            Ok(base) => base,
            Err(e) => { let _ = sys::close(memory); return Err(e); }
        };
        let mut s = Self { memory, base, hz, saved: [0; 10], inflight: false, stopped: false, failed: false };
        for (i, &reg) in SAVED.iter().enumerate() { s.saved[i] = s.read(reg); }
        // No shared IRQ: the dedicated SPI controller is polled, never bound to
        // PLIC. Refuse takeover if firmware left an interrupt owner installed.
        if s.read(0x70) != 0 { s.stopped = true; return Err(Error::Busy); }
        s.write(0x70, 0);
        s.write(0x18, 3); // CS inactive while preparing the controller.
        s.write(0x10, 0);
        s.write(0x14, 1);
        s.write(4, 0);
        s.write(0x28, 1 | 1 << 16);
        s.write(0x2c, 1);
        s.write(0x40, 8 << 16); // single-lane, MSB first, receive enabled.
        s.write(0x50, 1);
        s.write(0x54, 0);
        // Drain at most the eight FIFO frames plus one shifter frame inherited
        // from firmware. With CS off these clocks cannot issue a card command.
        // TXWM alone proves FIFO empty, not shifter idle, so wait the worst-case
        // inherited frame duration before declaring the RX stream empty.
        let settle_ms = (9 * 16 * ((s.saved[0] as u64 & 0xffff) + 1) * 1000).div_ceil(hz) + 1;
        if settle_ms > 500 { s.stopped = true; return Err(Error::InvalidArgs); }
        let end = sys::after_ms(settle_ms);
        while sys::clock() < end {
            for _ in 0..8 { if s.read(0x4c) & 0x8000_0000 != 0 { break; } }
            sys::yield_now();
        }
        for _ in 0..8 { if s.read(0x4c) & 0x8000_0000 != 0 { break; } }
        if s.read(0x74) & 1 == 0 { s.stopped = true; return Err(Error::Busy); }
        Ok(s)
    }
    fn read(&self, offset: usize) -> u32 {
        dross_rt::io::device_fence();
        let v = unsafe { ((self.base as usize + offset) as *const u32).read_volatile() };
        dross_rt::io::device_fence();
        v
    }
    fn write(&self, offset: usize, value: u32) {
        dross_rt::io::device_fence();
        unsafe { ((self.base as usize + offset) as *mut u32).write_volatile(value); }
        dross_rt::io::device_fence();
    }
}
impl Spi {
    /// Keeps the 8-entry FIFOs moving instead of waiting out each byte, and reads
    /// the clock only every few hundred register polls: on this board it costs a
    /// trap to the SBI firmware. `results/rv64-sd-rtc-20261106/`
    fn burst(&mut self, len: usize, tx: impl Fn(usize) -> u8, mut rx: impl FnMut(usize, u8), end: u64) -> sd::Result<()> {
        if self.failed || self.stopped || self.inflight { return Err(sd::Error::Controller); }
        let (mut sent, mut got, mut polls) = (0, 0, 0u32);
        while got < len {
            // RX first: each frame popped makes TX room, so TX can't be full here for long.
            if got < sent {
                let v = self.read(0x4c);
                if v & 0x8000_0000 == 0 { rx(got, v as u8); got += 1; polls = 0; continue; }
            }
            if sent < len && sent - got < 8 {
                self.write(0x48, tx(sent) as u32);
                sent += 1;
                self.inflight = true;
                continue;
            }
            polls += 1;
            if polls >= 256 {
                polls = 0;
                if self.expired(end) { self.failed = true; return Err(sd::Error::Timeout); }
            }
        }
        self.inflight = false;
        Ok(())
    }
}
impl Bus for Spi {
    fn deadline(&self, ms: u64) -> u64 { sys::after_ms(ms) }
    fn expired(&self, end: u64) -> bool { sys::clock() >= end }
    fn select(&mut self, selected: bool) { self.write(0x18, if selected { 2 } else { 3 }); }
    fn clock(&mut self, hz: u32) -> sd::Result<()> {
        if self.inflight || self.stopped || hz == 0 { return Err(sd::Error::Controller); }
        let div = self.hz.div_ceil(2 * hz as u64).saturating_sub(1);
        // Use the conservative 12-bit divisor subset supported by this IP ABI.
        if div > 0xfff { return Err(sd::Error::Unsupported); }
        self.write(0, div as u32);
        Ok(())
    }
    fn exchange(&mut self, byte: u8, end: u64) -> sd::Result<u8> {
        if self.failed || self.stopped || self.inflight { return Err(sd::Error::Controller); }
        while self.read(0x48) & 0x8000_0000 != 0 {
            if self.expired(end) { self.failed = true; return Err(sd::Error::Timeout); }
        }
        if self.expired(end) { return Err(sd::Error::Timeout); }
        self.write(0x48, byte as u32);
        self.inflight = true;
        loop {
            let v = self.read(0x4c);
            if v & 0x8000_0000 == 0 { self.inflight = false; return Ok(v as u8); }
            if self.expired(end) { self.failed = true; return Err(sd::Error::Timeout); }
        }
    }
    fn send(&mut self, data: &[u8], end: u64) -> sd::Result<()> { self.burst(data.len(), |i| data[i], |_, _| {}, end) }
    fn receive(&mut self, out: &mut [u8], end: u64) -> sd::Result<()> {
        let out = out.as_mut_ptr_range();
        let len = out.end as usize - out.start as usize;
        // burst's closures run one at a time.
        self.burst(len, |_| 0xff, |i, v| unsafe { out.start.add(i).write(v) }, end)
    }
    fn shutdown(&mut self) -> sd::Result<()> {
        if self.stopped { return Ok(()); }
        self.write(0x70, 0);
        self.write(0x18, 3);
        let end = self.deadline(10);
        // After a failed transfer, up to 8 frames remain. A frame coming back
        // shows the shifter isn't stuck; the window outlasts them at any clock used.
        if self.inflight {
            let mut moved = false;
            while !self.expired(end) { moved |= self.read(0x4c) & 0x8000_0000 == 0; }
            if !moved { self.stopped = true; return Err(sd::Error::Timeout); }
            self.inflight = false;
        }
        // Restore only after the matching RX byte proves the shifter is idle.
        for (i, &reg) in SAVED.iter().enumerate().filter(|&(_, &reg)| reg != 0x18) { self.write(reg, self.saved[i]); }
        self.write(0x18, self.saved[4]);
        self.stopped = true;
        Ok(())
    }
}
impl Drop for Spi {
    fn drop(&mut self) {
        let _ = self.shutdown();
        let _ = sys::vm_unmap(self.base, 0x1000);
        let _ = sys::close(self.memory);
    }
}

/// One capability block client with a CPU-only shared buffer. No controller can
/// access this window; unlike USB's BOT window, it is never a DMA allocation.
pub struct BlockService<D: Device> {
    pub device: D,
    channel: Handle,
    memory: Handle,
    base: u64,
    shared: bool,
    view: View,
}
impl<D: Device> BlockService<D> {
    pub fn new(device: D, channel: Handle, view: Option<(u64, u64)>) -> core::result::Result<Self, Error> {
        let view = View::new(device.blocks(), view).ok_or(Error::InvalidArgs)?;
        let memory = sys::mem_create(WINDOW as u64, 0)?;
        let base = match sys::vm_map(memory, 0, WINDOW as u64, 0, vm::READ | vm::WRITE) {
            Ok(base) => base,
            Err(e) => { let _ = sys::close(memory); return Err(e); }
        };
        Ok(Self { device, channel, memory, base, shared: false, view })
    }
    /// Unmaps the window and returns the device, unstopped.
    pub fn into_device(self) -> D {
        let this = core::mem::ManuallyDrop::new(self);
        let _ = sys::vm_unmap(this.base, WINDOW as u64);
        let _ = sys::close(this.memory);
        // Each field is read once and `this` never drops.
        unsafe { core::ptr::read(&this.device) }
    }
    /// Process at most one request; false means no pending request.
    pub fn poll(&mut self) -> core::result::Result<bool, Error> {
        let mut req = [0u8; 16];
        let (n, _) = match sys::channel_read(self.channel, &mut req, &mut [], 0) {
            Ok(v) => v,
            Err(Error::ShouldWait | Error::TimedOut) => return Ok(false),
            Err(e) => return Err(e),
        };
        if n == 1 && req[0] == 0 {
            let reply = block::info(self.view);
            if self.shared { sys::channel_write(self.channel, &reply, &[])?; }
            else {
                let h = sys::dup(self.memory, rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER)?;
                if let Err(e) = sys::channel_write(self.channel, &reply, &[h]) { let _ = sys::close(h); return Err(e); }
                self.shared = true;
            }
            return Ok(true);
        }
        let window = unsafe { core::slice::from_raw_parts_mut(self.base as *mut u8, WINDOW) };
        let status = block::request(&mut self.device, self.view, window, &req[..n]);
        sys::channel_write(self.channel, &status.to_le_bytes(), &[])?;
        Ok(true)
    }
}
impl<D: Device> Drop for BlockService<D> {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.base, WINDOW as u64);
        let _ = sys::close(self.memory);
    }
}
