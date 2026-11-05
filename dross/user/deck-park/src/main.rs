//! One-way storage park owner; deliberately never exits after claiming a device.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::vec::Vec;
use deck_park::{
    Error, Identity, Io, SdState, Space, Stage,
    wire::{Health, STORAGE_READY},
};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    pci::{Device, Mmio, Pci},
    println, sys,
};

dross_rt::main!(main);

struct Owner {
    device: Device,
    bar: Option<Mmio>,
}
impl Owner {
    fn bar(&self, offset: usize, size: usize) -> deck_park::Result<&Mmio> {
        let bar = self.bar.as_ref().ok_or(Error::BarLayout)?;
        if offset.checked_add(size).is_none_or(|end| end > bar.len()) {
            return Err(Error::BarLayout);
        }
        Ok(bar)
    }
}
impl Io for Owner {
    fn config_read(&mut self, offset: u16, size: u8) -> deck_park::Result<u32> {
        self.device
            .config_read(offset, size)
            .map_err(|_| Error::Transport)
    }
    fn config_write(&mut self, offset: u16, size: u8, value: u32) -> deck_park::Result<()> {
        self.device
            .config_write(offset, size, value)
            .map_err(|_| Error::Transport)
    }
    fn disable_irqs(&mut self) -> deck_park::Result<()> {
        self.device.disable_irqs().map_err(|_| Error::Transport)
    }
    fn read8(&mut self, offset: usize) -> deck_park::Result<u8> {
        Ok(self.bar(offset, 1)?.read8(offset))
    }
    fn write8(&mut self, offset: usize, value: u8) -> deck_park::Result<()> {
        let bar = self.bar(offset, 1)?;
        // SAFETY: bounds checked above; exclusively owned, mapped device BAR.
        unsafe {
            bar.as_ptr().add(offset).write_volatile(value);
        }
        Ok(())
    }
    fn read16(&mut self, offset: usize) -> deck_park::Result<u16> {
        let bar = self.bar(offset, 2)?;
        if offset & 1 != 0 {
            return Err(Error::BarLayout);
        }
        // SAFETY: aligned and bounds checked, exclusively owned mapping.
        Ok(unsafe { bar.as_ptr().add(offset).cast::<u16>().read_volatile() })
    }
    fn read32(&mut self, offset: usize) -> deck_park::Result<u32> {
        Ok(self.bar(offset, 4)?.read32(offset))
    }
    fn write32(&mut self, offset: usize, value: u32) -> deck_park::Result<()> {
        self.bar(offset, 4)?.write32(offset, value);
        Ok(())
    }
    fn read64(&mut self, offset: usize) -> deck_park::Result<u64> {
        Ok(self.bar(offset, 8)?.read64(offset))
    }
    fn now_us(&mut self) -> u64 {
        sys::clock() / 1000
    }
    fn relax(&mut self) {
        sys::yield_now();
    }
    fn sd_state(&mut self, state: SdState) {
        println!(
            "deck-park: {:04x} SD read-only slot={:#04x} version={:#06x} caps={:#010x}/{:#010x} present={:#010x} power={:#04x} clock={:#06x} reset={:#04x} host2={:#06x} host={:#04x} interrupts={:#010x}/{:#010x}/{:#010x}",
            self.device.bdf(),
            state.slot_info,
            state.version,
            state.capabilities,
            state.capabilities2,
            state.present,
            state.power,
            state.clock,
            state.reset,
            state.host_control2,
            state.host_control,
            state.interrupt_status,
            state.interrupt_enable,
            state.signal_enable
        );
    }
    fn readback_error(
        &mut self,
        space: Space,
        register: u16,
        mask: u32,
        expected: u32,
        actual: u32,
    ) {
        println!(
            "deck-park: {:04x} readback failed {space:?} register={register:#06x} mask={mask:#010x} expected={expected:#010x} actual={actual:#010x}",
            self.device.bdf()
        );
    }
    fn stage(&mut self, stage: Stage, first: u32, second: u32) {
        println!(
            "deck-park: {:04x} {stage:?} {first:#010x} {second:#010x}",
            self.device.bdf()
        );
    }
}

fn identity(device: &Device) -> Identity {
    let i = device.info;
    Identity {
        bdf: i.bdf,
        vendor: i.vendor,
        device: i.device,
        class: i.class,
        bar0_size: i.bars[0].size,
        bar0_flags: i.bars[0].flags,
        bar1_size: i.bars[1].size,
        bar1_flags: i.bars[1].flags,
    }
}

/// Hold the exact leases/mappings/connection even on error or control-peer EOF.
/// Health responses use cached bytes only: no PCI or MMIO traffic during S3.
fn retained(
    pci: Pci,
    owners: Vec<Owner>,
    lease: Handle,
    control: Option<Handle>,
    health: Health,
) -> ! {
    let _retained = (pci, owners, lease);
    let bytes = health.encode();
    println!(
        "deck-park: retained health {health:?}; ISA unsupported, platform readiness not asserted"
    );
    if let Some(channel) = control {
        let mut request = [0; 64];
        let mut handles = [Handle(0); 64];
        loop {
            match sys::channel_read(channel, &mut request, &mut handles, dross_rt::FOREVER) {
                Ok((n, count)) => {
                    for &handle in &handles[..count] {
                        let _ = sys::close(handle);
                    }
                    if count != 0 || request[..n] != deck_park::wire::QUERY[..] {
                        continue;
                    }
                    if sys::channel_write(channel, &bytes, &[]).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = sys::close(channel);
    }
    println!("deck-park: control closed/absent; retaining owners until reset");
    match sys::notify_create() {
        Ok(notify) => loop {
            let _ = sys::notify_wait(notify, dross_rt::FOREVER);
        },
        Err(_) => loop {
            sys::yield_now();
        },
    }
}

fn main(handle: Handle) -> i32 {
    let bootstrap = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(e) => {
            println!("deck-park: bootstrap failed {e:?}");
            return 1;
        }
    };
    let _ = sys::close(handle);
    let Some(connection) = bootstrap.handle("pci") else {
        println!("deck-park: pci connection required");
        return 1;
    };
    // Keep a quiet twin: SDK timeout closes its active endpoint, but must NOT
    // cause pcid EOF/release_function to clear unproven firmware bus masters.
    // This is the same endpoint/owner index, never a new connection.
    let lease = match sys::dup(connection, dross_abi::rights::ALL) {
        Ok(handle) => handle,
        Err(e) => {
            println!("deck-park: lease retention failed {e:?}");
            return 1;
        }
    };
    let pci = Pci::with_timeout(connection, 1000);
    let mut owners = Vec::with_capacity(2);
    let mut health = Health {
        unsupported: deck_park::ISA_MASK,
        ..Health::default()
    };
    let control = bootstrap.handle("park");
    let result = (|| -> deck_park::Result<()> {
        let inventory = pci.list().map_err(|_| Error::Transport)?;
        if let Some(isa) = inventory.iter().find(|i| i.bdf == deck_park::ISA_BDF) {
            println!(
                "deck-park: ISA {:04x}:{:04x} class{:06x} untouched; unsupported DMA proof",
                isa.vendor, isa.device, isa.class
            );
        }
        // Validate inventory for BOTH controllers before claiming/mutating any.
        for bdf in [deck_park::NVME_BDF, deck_park::SD_BDF] {
            let info = inventory
                .iter()
                .find(|i| i.bdf == bdf)
                .ok_or(Error::Identity)?;
            let id = Identity {
                bdf: info.bdf,
                vendor: info.vendor,
                device: info.device,
                class: info.class,
                bar0_size: info.bars[0].size,
                bar0_flags: info.bars[0].flags,
                bar1_size: info.bars[1].size,
                bar1_flags: info.bars[1].flags,
            };
            id.kind()?;
        }
        for bdf in [deck_park::NVME_BDF, deck_park::SD_BDF] {
            let device = pci.open(bdf).map_err(|_| Error::Transport)?;
            // Store the owner BEFORE map/proof operations can fail.
            owners.push(Owner { device, bar: None });
            let owner = owners.last_mut().ok_or(Error::Identity)?;
            let id = identity(&owner.device);
            let kind = id.kind()?;
            owner.bar = Some(owner.device.map_bar(0).map_err(|_| Error::Transport)?);
            println!(
                "deck-park: {:04x} {kind:?} claim BAR0 mapped, no DMA/IRQ allocation",
                id.bdf
            );
            let report = match deck_park::park(owner, id) {
                Ok(report) => report,
                Err(e) => {
                    health.failed |= kind.mask();
                    return Err(e);
                }
            };
            println!("deck-park: {:04x} parked {report:?}", id.bdf);
            health.parked |= kind.mask();
        }
        Ok(())
    })();
    health.completed_us = sys::clock() / 1000;
    if let Err(error) = result {
        health.error = error as u32;
        health.failed |= (deck_park::NVME_MASK | deck_park::SD_MASK) & !health.parked;
        println!("deck-park: quarantined {error:?}; no readiness acknowledgement");
    } else if health.storage_ready() {
        if let Some(ready) = bootstrap.handle("ready") {
            if let Err(e) = sys::channel_write(ready, STORAGE_READY, &[]) {
                println!("deck-park: readiness delivery failed {e:?}");
            }
            let _ = sys::close(ready);
        }
        println!("deck-park: both storage controllers inactive/BMEoff; leases retained");
    }
    retained(pci, owners, lease, control, health)
}
