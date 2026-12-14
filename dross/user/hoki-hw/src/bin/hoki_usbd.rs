// SPDX-License-Identifier: GPL-2.0-only
//! `hoki-usbd`: restartable Dross userspace USB control service for Fossil Gen 6 (`hoki`).
//!
//! Drives the SDM429W ChipIdea CI13XXX HS-USB device controller (`0x078db000`) using the
//! kernel-delegated Normal-NC DMA pool (`@resource/hoki-usb-dma` at `0xbff70000`).
//! Enumerates as `1209:0006` ("Fossil Gen 6 (hoki)", serial `K6F1V42203B2365`) so the
//! host can ping Dross and trigger a clean reboot directly into `lk2nd` fastboot (or stock
//! fastboot) over USB without manual button presses.
//!
//! Quiesces USB DMA, detaches pull-up, and resets the controller cleanly on `Service` stop
//! and before every host-triggered reboot. Runs as a quiet idle service in QEMU when the
//! USB grants are absent.
#![no_std]
#![no_main]

extern crate alloc;

use dross_rt::{
    Error, FOREVER, Handle,
    abi::{io, restart, vm},
    bootstrap::Bootstrap,
    deadline::Duration,
    println,
    service::Service,
    sys, thread,
};
use hoki_hw::ci13xxx::{Ci13xxxHw, Ci13xxxUdc, DMA_POOL_MIN_SIZE, HostAction};

dross_rt::main!(main);

const STOP_BIT: u64 = 1;

const RAMOOPS_SIG: u32 = 0x4347_4244; // "DBGC"
const RAMOOPS_HDR: usize = 12;

struct MappedUsb {
    mmio: u64,
    dma_va: u64,
    dma_phys: u32,
    ramoops_va: u64,
    ramoops_cap: usize,
}

impl MappedUsb {
    fn from_boot(boot: &Bootstrap) -> Option<Self> {
        let core_res = boot.handle("resource/hoki-usb-core")?;
        let core_base = boot.value_u64("hoki-usb-core-base")?;
        let core_size = boot.value_u64("hoki-usb-core-size")?;
        let dma_mem = boot.handle("resource/hoki-usb-dma")?;
        let dma_phys = boot.value_u64("hoki-usb-dma-base")?;
        let dma_size = boot.value_u64("hoki-usb-dma-size")?;
        if (dma_size as usize) < DMA_POOL_MIN_SIZE || dma_phys > u32::MAX as u64 {
            return None;
        }
        let core_mem = sys::mem_physical(core_res, core_base, core_size).ok()?;
        let mmio = sys::vm_map(core_mem, 0, core_size, 0, vm::READ | vm::WRITE).ok()?;
        let _ = sys::close(core_mem);
        let dma_va = sys::vm_map(dma_mem, 0, dma_size, 0, vm::READ | vm::WRITE).ok()?;
        let (ramoops_va, ramoops_cap) = if let (Some(rmem), Some(rsize)) = (
            boot.handle("resource/hoki-ramoops"),
            boot.value_u64("hoki-ramoops-size"),
        ) && rsize as usize > RAMOOPS_HDR
            && let Ok(va) = sys::vm_map(rmem, 0, rsize, 0, vm::READ)
        {
            (va, (rsize as usize) - RAMOOPS_HDR)
        } else {
            (0, 0)
        };
        Some(Self {
            mmio,
            dma_va,
            dma_phys: dma_phys as u32,
            ramoops_va,
            ramoops_cap,
        })
    }
}

impl Ci13xxxHw for MappedUsb {
    fn read32(&mut self, offset: u64) -> u32 {
        io::device_fence();
        let v = io::read32(self.mmio + offset);
        io::device_fence();
        v
    }

    fn write32(&mut self, offset: u64, value: u32) {
        io::write32(self.mmio + offset, value);
        io::device_fence();
    }

    fn dma_phys(&self) -> u32 {
        self.dma_phys
    }

    fn dma_read32(&self, offset: usize) -> u32 {
        io::device_fence();
        unsafe { ((self.dma_va + offset as u64) as *const u32).read_volatile() }
    }

    fn dma_write32(&mut self, offset: usize, value: u32) {
        unsafe { ((self.dma_va + offset as u64) as *mut u32).write_volatile(value) };
        io::device_fence();
    }

    fn dma_write_bytes(&mut self, offset: usize, data: &[u8]) {
        let dst = (self.dma_va + offset as u64) as *mut u8;
        for (i, &b) in data.iter().enumerate() {
            unsafe { dst.add(i).write_volatile(b) };
        }
        io::device_fence();
    }

    fn dma_zero(&mut self, offset: usize, len: usize) {
        let dst = (self.dma_va + offset as u64) as *mut u8;
        for i in 0..len {
            unsafe { dst.add(i).write_volatile(0) };
        }
        io::device_fence();
    }

    fn delay_ms(&mut self, ms: u32) {
        thread::sleep(Duration::from_millis(ms as u64));
    }

    fn log_info(&self) -> Option<(u32, u32, u32)> {
        if self.ramoops_va == 0 || self.ramoops_cap == 0 {
            return None;
        }
        io::device_fence();
        let hdr = self.ramoops_va as *const u32;
        let sig = unsafe { hdr.read_volatile() };
        if sig != RAMOOPS_SIG {
            return Some((0, 0, self.ramoops_cap as u32));
        }
        let start = unsafe { hdr.add(1).read_volatile() };
        let size = unsafe { hdr.add(2).read_volatile() }.min(self.ramoops_cap as u32);
        Some((start, size, self.ramoops_cap as u32))
    }

    fn read_log(&self, offset: u32, out: &mut [u8]) -> usize {
        let Some((start, size, cap)) = self.log_info() else {
            return 0;
        };
        if offset >= size || cap == 0 {
            return 0;
        }
        let avail = (size - offset) as usize;
        let take = avail.min(out.len());
        let cap_usize = cap as usize;
        // Chronological start in ring: if wrapped (size == cap), oldest byte is at `start`;
        // otherwise oldest byte is at 0.
        let base = if size == cap { (start as usize) % cap_usize } else { 0 };
        let data_ptr = (self.ramoops_va + RAMOOPS_HDR as u64) as *const u8;
        for (i, dst) in out[..take].iter_mut().enumerate() {
            let pos = (base + (offset as usize) + i) % cap_usize;
            *dst = unsafe { data_ptr.add(pos).read_volatile() };
        }
        take
    }
}

fn trigger_reboot(system: Option<Handle>, udc: &mut Ci13xxxUdc<MappedUsb>, action: HostAction) {
    let (label, mode) = match action {
        HostAction::RebootLk2nd => ("lk2nd fastboot (NORMAL)", restart::NORMAL),
        HostAction::RebootStock => ("stock fastboot (BOOTLOADER)", restart::BOOTLOADER),
    };
    println!("hoki-usbd: host requested reboot -> {label}");
    // Let the EP0 status ACK finish on the wire, then detach USB cleanly before resetting.
    thread::sleep(Duration::from_millis(25));
    udc.stop();
    thread::sleep(Duration::from_millis(20));
    if let Some(sys_h) = system {
        let _ = sys::system_reset(sys_h, mode);
    } else {
        println!("hoki-usbd: no resource/system handle; cannot reboot");
    }
}

fn main(handle: Handle) -> i32 {
    let boot = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(e) => {
            println!("hoki-usbd: bootstrap {e:?}");
            return 1;
        }
    };
    let service = Service::from(&boot);
    let system = boot.handle("resource/system");

    let mut udc = MappedUsb::from_boot(&boot).map(|hw| {
        let mut dev = Ci13xxxUdc::new(hw);
        let id = dev.chip_id();
        let ok = dev.init_and_attach();
        println!(
            "hoki-usbd: run {} ChipIdea CI13XXX id={id:#x} attach={} (1209:0006 K6F1V42203B2365)",
            service.start(),
            if ok { "ok" } else { "failed" }
        );
        dev
    });
    if udc.is_none() {
        println!("hoki-usbd: run {} (no USB MMIO/DMA grants; VM mode)", service.start());
    }

    let Ok(wake) = sys::notify_create() else {
        return 1;
    };
    if let Some(stop) = service.stop_channel() {
        let _ = sys::channel_bind(stop, wake, STOP_BIT);
    }

    let mut pending_since_ns: Option<u64> = None;
    let mut logged_configured = false;

    loop {
        if service.stop_requested() {
            if let Some(dev) = udc.as_mut() {
                dev.stop();
            }
            println!("hoki-usbd: stopped cleanly (USB detached & reset)");
            return 0;
        }

        if let Some(dev) = udc.as_mut() {
            // Drain any burst of USB SETUP / completion events without sleeping.
            let mut spins = 0u32;
            while dev.poll() && spins < 32 {
                spins += 1;
            }
            if !logged_configured && dev.config_value() != 0 {
                logged_configured = true;
                println!(
                    "hoki-usbd: USB enumerated (config={}, hs={}, setups={})",
                    dev.config_value(),
                    dev.high_speed(),
                    dev.setup_count()
                );
            }
            if let Some(action) = dev.take_ready_action() {
                trigger_reboot(system, dev, action);
            } else if let Some(action) = dev.pending_action() {
                let now = sys::clock();
                let start = *pending_since_ns.get_or_insert(now);
                // Fallback in case the host closed the control pipe before we saw EPT_TX0.
                if now.saturating_sub(start) >= 100_000_000 {
                    trigger_reboot(system, dev, action);
                }
            } else {
                pending_since_ns = None;
            }
        }

        let timeout = if udc.is_some() { 2_000_000 } else { FOREVER };
        match sys::notify_wait(wake, timeout) {
            Ok(_) | Err(Error::TimedOut) => {}
            Err(_) => {
                if let Some(dev) = udc.as_mut() {
                    dev.stop();
                }
                return 1;
            }
        }
    }
}
