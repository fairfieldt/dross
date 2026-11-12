// SPDX-License-Identifier: GPL-2.0-or-later
//! Wi-Fi mode: after the retained mapping, map one more DMA region, enable bus
//! mastering and run the BCM4387 bring-up from `apple-wifi` over BAR0/BAR2.
use super::*;
use apple_wifi::pcie::{self, Bus};

/// DMA region for rings and buffers, mapped at this device address.
const DMA_IOVA: u64 = 0x100000;
const DMA_BYTES: u64 = 1 << 20;
/// Start chip operations no earlier than this uptime, so a wired log reader can
/// attach first and a stall still leaves a trail.
const START_NS: u64 = 16_000_000_000;
/// Pause after announcing each early chip step (see `Bus::step`).
const STEP_PAUSE_MS: u64 = 2200;

pub(super) struct Window {
    view: Mapping,
    _memory: Memory,
    _resource: OwnedHandle,
}
impl Window {
    pub(super) fn map(resource: OwnedHandle, base: u64, size: u64) -> Result<Self, Error> {
        let r = info(resource.as_handle().as_raw())?;
        if r[0] != 8 || r[2] != size || r[5] != base {
            println!("apple-pcie-link: Wi-Fi window {base:#x} rejected kind={} size={} base={:#x}", r[0], r[2], r[5]);
            return Err(Error::AccessDenied);
        }
        let raw = sys::mem_physical(resource.as_handle().as_raw(), base, size)?;
        // SAFETY: successful MEM_PHYSICAL creates a unique Memory slot.
        let memory = unsafe { Memory::from_raw(raw) };
        let view = memory.map(0, size, vm::READ | vm::WRITE)?;
        Ok(Self { view, _memory: memory, _resource: resource })
    }
    fn at(&self, offset: u32, bytes: u32) -> u64 {
        assert!(offset as u64 + bytes as u64 <= self.view.len(), "Wi-Fi window access out of range");
        self.view.address() + offset as u64
    }
}

/// Firmware module: `DWIFI001`, entry count, then (kind, offset, length)
/// triples and data. Built on the host by `dross/aarch64/apple/wifi-module.py`.
struct Module {
    _map: Mapping,
    _memory: Memory,
    base: usize,
    len: usize,
}
impl Module {
    fn open(handle: OwnedHandle) -> Result<Self, Error> {
        // SAFETY: init passes the module as a Memory handle we now own.
        let memory = unsafe { Memory::from_raw(handle.into_raw()) };
        let size = sys::mem_size(memory.as_handle().as_raw())?;
        let map = memory.map(0, size, vm::READ)?;
        let base = map.address() as usize;
        Ok(Self { _map: map, _memory: memory, base, len: size as usize })
    }
    fn bytes(&self) -> &[u8] {
        // SAFETY: the read-only mapping lives as long as self.
        unsafe { core::slice::from_raw_parts(self.base as *const u8, self.len) }
    }
    fn part(&self, kind: u32) -> Option<&[u8]> {
        let b = self.bytes();
        if b.len() < 12 || &b[..8] != b"DWIFI001" {
            return None;
        }
        let count = u32::from_le_bytes(b[8..12].try_into().ok()?) as usize;
        for i in 0..count.min(16) {
            let at = 12 + i * 12;
            let word = |o: usize| u32::from_le_bytes(b[at + o..at + o + 4].try_into().unwrap());
            if b.len() < at + 12 {
                return None;
            }
            if word(0) == kind {
                let (off, len) = (word(4) as usize, word(8) as usize);
                return b.get(off..off.checked_add(len)?);
            }
        }
        None
    }
}

struct WifiBus<'a> {
    config: u64,
    regs: &'a Window,
    tcm: &'a Window,
}
impl Bus for WifiBus<'_> {
    fn cfg_read32(&mut self, offset: u16) -> u32 {
        io::device_fence();
        let v = io::read32(self.config + offset as u64);
        io::device_fence();
        v
    }
    fn cfg_write32(&mut self, offset: u16, value: u32) {
        io::device_fence();
        io::write32(self.config + offset as u64, value);
        io::device_fence();
    }
    fn reg_read32(&mut self, offset: u32) -> u32 {
        io::read32(self.regs.at(offset, 4))
    }
    fn reg_write32(&mut self, offset: u32, value: u32) {
        io::write32(self.regs.at(offset, 4), value);
        io::device_fence();
    }
    fn tcm_read32(&mut self, offset: u32) -> u32 {
        io::read32(self.tcm.at(offset, 4))
    }
    fn tcm_write32(&mut self, offset: u32, value: u32) {
        io::write32(self.tcm.at(offset, 4), value);
    }
    fn tcm_read16(&mut self, offset: u32) -> u16 {
        let address = self.tcm.at(offset, 2);
        let value: u32;
        // SAFETY: an aligned halfword inside the owned BAR2 mapping.
        unsafe { core::arch::asm!("ldrh {v:w}, [{a}]", v = out(reg) value, a = in(reg) address, options(nostack)) };
        value as u16
    }
    fn tcm_write16(&mut self, offset: u32, value: u16) {
        let address = self.tcm.at(offset, 2);
        // SAFETY: an aligned halfword inside the owned BAR2 mapping.
        unsafe { core::arch::asm!("strh {v:w}, [{a}]", v = in(reg) value as u32, a = in(reg) address, options(nostack)) };
    }
    fn tcm_read8(&mut self, offset: u32) -> u8 {
        io::read8(self.tcm.at(offset, 1))
    }
    fn now_ns(&mut self) -> u64 {
        sys::clock()
    }
    fn sleep_us(&mut self, us: u64) {
        if us < 1000 {
            let until = sys::clock() + us * 1000;
            while sys::clock() < until {
                core::hint::spin_loop();
            }
        } else {
            dross_rt::thread::sleep(Duration::from_nanos(us * 1000));
        }
    }
    fn random(&mut self, out: &mut [u8]) {
        if sys::random(out).is_err() {
            let mut x = sys::clock() | 1;
            for b in out {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                *b = x as u8;
            }
        }
    }
    fn dma_release(&mut self) {
        io::dma_release();
        io::device_fence();
    }
    fn dma_acquire(&mut self) {
        io::dma_acquire();
    }
    fn log(&mut self, args: core::fmt::Arguments<'_>) {
        println!("{args}");
    }
    fn step(&mut self, what: &str) {
        println!("wifi: step {what}");
        dross_rt::thread::sleep(Duration::from_millis(STEP_PAUSE_MS));
    }
}

/// Halfword COMMAND store; `value` keeps memory decoding on.
unsafe fn command_store(address: u64, value: u16) {
    // SAFETY: caller passes the mapped COMMAND halfword of an owned function.
    unsafe {
        core::arch::asm!("strh {v:w}, [{a}]", v = in(reg) value as u32, a = in(reg) address, options(nostack, preserves_flags));
    }
    io::device_fence();
}

impl<P: PinCtrl> Native<P> {
    pub fn wifi(&mut self) {
        if let Err(error) = self.wifi_inner() {
            println!("apple-pcie-link: Wi-Fi STOP {error:?}");
        }
    }
    fn wifi_inner(&mut self) -> Result<(), Error> {
        let firmware = self.firmware.take().ok_or(Error::NotFound)?;
        let module = Module::open(firmware)?;
        let parts = [1, 2, 3, 4, 5, 6].map(|k| module.part(k));
        let [Some(code), Some(nvram), Some(clm), txcap, calibration, Some(mac)] = parts else {
            println!("apple-pcie-link: Wi-Fi firmware module incomplete");
            return Err(Error::InvalidArgs);
        };
        let mac: [u8; 6] = mac.try_into().map_err(|_| Error::InvalidArgs)?;
        let fw = pcie::Firmware {
            code,
            nvram,
            clm,
            txcap: txcap.unwrap_or(&[]),
            calibration: calibration.unwrap_or(&[]),
            mac,
        };
        println!(
            "apple-pcie-link: Wi-Fi firmware code={} nvram={} clm={} txcap={} cal={}",
            fw.code.len(), fw.nvram.len(), fw.clm.len(), fw.txcap.len(), fw.calibration.len()
        );
        let mut windows = core::mem::take(&mut self.wifi_windows);
        if windows.len() != 2 {
            return Err(Error::NotFound);
        }
        let tcm = Window::map(windows.pop().unwrap(), 0x6c0000000, 0x1000000)?;
        let regs = Window::map(windows.pop().unwrap(), 0x6c1000000, 0x10000)?;
        // All DART mappings precede bus mastering; MAP compares the whole
        // config inventory with its creation baseline.
        let memory = Memory::create(DMA_BYTES, vm::CONTIGUOUS)?;
        let view = memory.map(0, DMA_BYTES, vm::READ | vm::WRITE)?;
        self.dma.as_mut().ok_or(Error::NotFound)?.map_extra(&memory, DMA_BYTES, DMA_IOVA)?;
        println!("apple-pcie-link: Wi-Fi DMA {DMA_BYTES:#x} bytes at IOVA {DMA_IOVA:#x}");
        let now = sys::clock();
        if now < START_NS {
            println!("apple-pcie-link: Wi-Fi waiting {} ms for the log reader", (START_NS - now) / 1_000_000);
            dross_rt::thread::sleep_until(Deadline::at_monotonic_ns(START_NS));
        }
        println!("wifi: step enable bus mastering");
        dross_rt::thread::sleep(Duration::from_millis(STEP_PAUSE_MS));
        let root = self.pages[2].view.address();
        let wifi = self.pages[3].view.address();
        // SAFETY: owned root and Wi-Fi ECAM pages; keep MSE, add BME.
        unsafe {
            command_store(root + 4, 6);
            command_store(wifi + 4, 6);
        }
        println!(
            "apple-pcie-link: Wi-Fi BME on; root command={:#x} wifi command={:#x}",
            io::read32(root + 4) & 0xffff,
            io::read32(wifi + 4) & 0xffff
        );
        let bus = WifiBus { config: wifi, regs: &regs, tcm: &tcm };
        // SAFETY: `view` and `memory` stay alive below, and the device sees
        // the region at DMA_IOVA through the retained DART domain.
        let dma = unsafe { pcie::Dma::new(view.address() as usize, DMA_IOVA, DMA_BYTES as usize) };
        let mut device = match pcie::start(bus, dma, &fw) {
            Ok(device) => device,
            Err(error) => {
                println!("apple-pcie-link: Wi-Fi start failed {error:?}");
                core::mem::forget((view, memory, regs, tcm, module));
                return Ok(());
            }
        };
        let result = (|| -> apple_wifi::Result<()> {
            device.console();
            device.preinit(&fw)?;
            device.console();
            device.enable_events(&[0, 3, 5, 6, 7, 11, 12, 16, 46, 54, 69])?;
            device.set_int(pcie::C_SET_INFRA, 1)?;
            device.set_int(pcie::C_UP, 1)?;
            println!("apple-pcie-link: Wi-Fi interface up");
            let seen = pcie::escan(&mut device, 15_000_000_000)?;
            for s in &seen {
                println!("apple-pcie-link: Wi-Fi scan {}", pcie::describe(s));
            }
            Ok(())
        })();
        device.console();
        println!("apple-pcie-link: Wi-Fi result {result:?}; events {}", device.events.len());
        for e in device.events.iter().filter(|e| e.kind != 69).take(32) {
            println!("apple-pcie-link: Wi-Fi event kind={} status={} reason={} flags={:#x} len={}", e.kind, e.status, e.reason, e.flags, e.data.len());
        }
        // Keep the device, its DMA region and windows until watchdog reset.
        loop {
            let _ = device.poll();
            device.console();
            dross_rt::thread::sleep(Duration::from_millis(200));
        }
    }
}
