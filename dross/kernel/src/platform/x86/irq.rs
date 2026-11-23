//! Device interrupts as notifications: an MSI vector on a chosen CPU signals bits on a notification. The driver
//! (or pcid for it) writes the returned address and data into the device's MSI capability. With interrupt
//! remapping (AMD-Vi on the Deck; VT-d where firmware declares it, not the Mac Pro) they name a remapping entry
//! that accepts only the requesting function, so a device can raise only the vectors allocated to it. Without
//! remapping (the Mac Pro) the address names the CPU directly, and the MSI window reservation plus vector
//! hardening (interrupts.rs) are what limit a device.
//!
//! Wired lines (GSIs, `IRQ_BIND`) go through the I/O APICs (ioapic.rs) to a vector on the chosen CPU. A
//! level-triggered line is masked when it fires and unmasked by `IRQ_ACK`, after the driver has served its device;
//! an edge-triggered one stays unmasked. The last handle masks the line and retires its vector on the target CPU.

use alloc::sync::Arc;
use dross_abi::Error;
use spin::Mutex;

use crate::cpu::{self, MAX_CPUS};
use crate::ipc::Notification;

/// Whether `IRQ_BIND` and `IRQ_ACK` have wired lines to work on: the I/O APICs' GSIs.
pub const WIRED: bool = true;
/// The resource kind `IRQ_BIND` takes: on x86 a GSI range (`resource/gsi`); `resource/irq` counts MSIs.
pub const WIRED_KIND: crate::resource::Kind = crate::resource::Kind::Gsi;

/// IRQ_BIND's flags on x86 (dross_abi::irq): GIVEN says LEVEL and ACTIVE_LOW are how the line signals; without
/// it, the firmware's (ioapic::default_trigger).
use dross_abi::irq::{ACTIVE_LOW as FLAG_ACTIVE_LOW, GIVEN as FLAG_GIVEN, LEVEL as FLAG_LEVEL};

pub const FIRST_VECTOR: u8 = 0x40;
pub const LAST_VECTOR: u8 = 0xdf;

enum Slot {
    Free,
    /// Notification, bits, and the GSI to mask when a level-triggered line fires.
    Active(Arc<Notification>, u64, Option<u32>),
    /// The source is masked, but may still own its route or remapping entry.
    Reserved,
    /// Only a delivery already pending on the target local APIC can arrive.
    Retiring(Option<u32>),
}
static TABLES: [Mutex<[Slot; 256]>; MAX_CPUS] = [const { Mutex::new([const { Slot::Free }; 256]) }; MAX_CPUS];

pub struct Interrupt {
    cpu: u32,
    vector: u8,
    /// Requester and index of the remapping entry, when the IOMMU remaps interrupts.
    remap: Option<(u16, u16)>,
    /// The GSI of a wired line, and whether it is level-triggered.
    wired: Option<(u32, bool)>,
    pub msi_address: u64,
    pub msi_data: u32,
}

impl Interrupt {
    /// `requester`: the PCI function that will send the MSI. Required when the IOMMU remaps interrupts.
    pub fn msi(cpu_index: u32, notification: Arc<Notification>, bits: u64, requester: Option<u16>) -> Result<Interrupt, Error> {
        let pc = cpu::get(cpu_index as usize).ok_or(Error::InvalidArgs)?;
        if pc.hw_id > 0xff {
            return Err(Error::NotFound);
        }
        let remapping = crate::iommu::interrupt_remapping();
        if remapping && requester.is_none() {
            return Err(Error::InvalidArgs);
        }
        let v = {
            let mut t = TABLES[cpu_index as usize].lock();
            let v = (FIRST_VECTOR..=LAST_VECTOR).find(|&v| matches!(t[v as usize], Slot::Free)).ok_or(Error::NoResources)?;
            t[v as usize] = Slot::Active(notification, bits, None);
            v
        };
        let mut irq = Interrupt {
            cpu: cpu_index,
            vector: v,
            remap: None,
            wired: None,
            // Fixed delivery, physical destination, edge.
            msi_address: 0xfee0_0000 | (pc.hw_id as u64) << 12,
            msi_data: v as u32,
        };
        if remapping {
            let bdf = requester.unwrap();
            // Dropping `irq` on failure frees the vector.
            let (index, address, data) = crate::iommu::remap_msi(bdf, pc.hw_id, v)?;
            irq.remap = Some((bdf, index));
            irq.msi_address = address;
            irq.msi_data = data;
        }
        Ok(irq)
    }
}

impl Interrupt {
    /// GSI `gsi` on CPU `cpu_index`, signalling `bits` on `notification`. `flags`: FLAG_*.
    /// Busy while the line is bound or the previous CPU is draining its vector.
    pub fn bind(gsi: u32, cpu_index: u32, notification: Arc<Notification>, bits: u64, flags: u64) -> Result<Interrupt, Error> {
        if flags & !(FLAG_GIVEN | FLAG_LEVEL | FLAG_ACTIVE_LOW) != 0 {
            return Err(Error::InvalidArgs);
        }
        let trigger = if flags & FLAG_GIVEN != 0 {
            crate::ioapic::Trigger { level: flags & FLAG_LEVEL != 0, active_low: flags & FLAG_ACTIVE_LOW != 0 }
        } else {
            crate::ioapic::default_trigger(gsi)
        };
        let (ioapic, _) = crate::ioapic::locate(gsi)?;
        let pc = cpu::get(cpu_index as usize).ok_or(Error::InvalidArgs)?;
        {
            let mut bound = BOUND.lock();
            if bound.contains(&gsi) {
                return Err(Error::Busy);
            }
            bound.push(gsi);
        }
        let v = {
            let mut t = TABLES[cpu_index as usize].lock();
            let Some(v) = (FIRST_VECTOR..=LAST_VECTOR).find(|&v| matches!(t[v as usize], Slot::Free)) else {
                BOUND.lock().retain(|&g| g != gsi);
                return Err(Error::NoResources);
            };
            t[v as usize] = Slot::Active(notification, bits, trigger.level.then_some(gsi));
            v
        };
        // From here, dropping `irq` frees the vector, the remapping entry and the line.
        let mut irq = Interrupt { cpu: cpu_index, vector: v, remap: None, wired: Some((gsi, trigger.level)), msi_address: 0, msi_data: 0 };
        let route = match crate::iommu::ioapic_source(ioapic) {
            Some(source) => {
                let index = crate::iommu::remap_ioapic(source, pc.hw_id, v, trigger.level)?;
                irq.remap = Some((source, index));
                crate::ioapic::Route::Remapped { index, vector: v }
            }
            None => crate::ioapic::Route::Direct { apic_id: pc.hw_id, vector: v },
        };
        crate::ioapic::route(gsi, route, trigger)?;
        crate::ioapic::unmask(gsi);
        Ok(irq)
    }
    /// The driver has served the device: a level-triggered line may fire again.
    pub fn ack(&self) {
        if let Some((gsi, true)) = self.wired {
            crate::ioapic::unmask(gsi);
        }
    }
}

/// GSIs with a binding: one owner per line.
static BOUND: Mutex<alloc::vec::Vec<u32>> = Mutex::new(alloc::vec::Vec::new());

impl Drop for Interrupt {
    fn drop(&mut self) {
        x86_64::instructions::interrupts::without_interrupts(|| self.release());
    }
}

impl Interrupt {
    fn release(&self) {
        let table = &TABLES[self.cpu as usize];
        let gsi = self.wired.map(|(gsi, _)| gsi);
        let (old, stopped) = {
            let mut slots = table.lock();
            // Dispatch takes this lock through the level mask and EOI. It
            // cannot act on the pin after a different binding takes ownership.
            let stopped = gsi.is_none_or(crate::ioapic::release);
            (core::mem::replace(&mut slots[self.vector as usize], Slot::Reserved), stopped)
        };
        drop(old);
        if !stopped {
            let gsi = gsi.unwrap();
            crate::println!("irq: GSI {gsi} masked, delivery did not drain, route retained");
            return;
        }
        if let Some((bdf, index)) = self.remap {
            crate::iommu::unmap_msi(bdf, index);
        }
        // Even with the source stopped or its mapping gone, a message can
        // already be queued on the target APIC. Keep its vector unavailable.
        table.lock()[self.vector as usize] = Slot::Retiring(gsi);
        let target = cpu::get(self.cpu as usize).unwrap();
        crate::apic::send_ipi(target.hw_id, u64::from(crate::interrupts::IRQ_DRAIN));
    }
}

/// Restoring a local APIC can lose the drain IPI that was pending at park.
/// Reissue it on this CPU. Reserved routes still require hardware proof.
pub fn resume_retirements() {
    let here = cpu::this();
    if TABLES[here.index as usize].lock().iter().any(|slot| matches!(slot, Slot::Retiring(_))) {
        crate::apic::send_ipi(here.hw_id, u64::from(crate::interrupts::IRQ_DRAIN));
    }
}

/// The low-priority IPI runs on the vector's CPU after pending device vectors.
/// An earlier drain may already have entered when a new retirement is queued;
/// inspect IRR under the lock and let those pending vectors run before reuse.
pub fn drain_retirements() {
    let here = cpu::this();
    let mut slots = TABLES[here.index as usize].lock();
    let mut again = false;
    for vector in FIRST_VECTOR..=LAST_VECTOR {
        let slot = &mut slots[vector as usize];
        if let Slot::Retiring(gsi) = *slot {
            if crate::apic::pending(vector) {
                again = true;
            } else {
                *slot = Slot::Free;
                // The old CPU has also finished its local EOI. A late EOI
                // must not reach the pin after a successor has routed it.
                if let Some(gsi) = gsi {
                    BOUND.lock().retain(|&g| g != gsi);
                }
            }
        }
    }
    drop(slots);
    if again {
        crate::apic::send_ipi(here.hw_id, u64::from(crate::interrupts::IRQ_DRAIN));
    }
}

/// A device vector fired on this CPU. Returns false if nothing owns it.
pub fn dispatch(vector: u8) -> bool {
    let (notification, bits) = {
        let slots = TABLES[cpu::this().index as usize].lock();
        match &slots[vector as usize] {
            Slot::Active(notification, bits, level) => {
                if let Some(gsi) = level {
                    crate::ioapic::fired_level(*gsi);
                }
                (notification.clone(), *bits)
            }
            Slot::Reserved | Slot::Retiring(_) => return true,
            Slot::Free => return false,
        }
    };
    notification.signal(bits);
    true
}
