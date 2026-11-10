//! Device interrupts as notifications: an MSI vector on a chosen CPU signals bits on a notification. The driver
//! (or pcid for it) writes the returned address and data into the device's MSI capability. With interrupt
//! remapping (AMD-Vi on the Deck; VT-d where firmware declares it, not the Mac Pro) they name a remapping entry
//! that accepts only the requesting function, so a device can raise only the vectors allocated to it. Without
//! remapping (the Mac Pro) the address names the CPU directly, and the MSI window reservation plus vector
//! hardening (interrupts.rs) are what limit a device.

use alloc::sync::Arc;
use dross_abi::Error;
use spin::Mutex;

use crate::cpu::{self, MAX_CPUS};
use crate::ipc::Notification;

/// Whether `IRQ_BIND` and `IRQ_ACK` have wired lines to work on: x86 devices interrupt through MSI.
pub const WIRED: bool = false;

pub const FIRST_VECTOR: u8 = 0x40;
pub const LAST_VECTOR: u8 = 0xdf;

type Slot = Option<(Arc<Notification>, u64)>;
static TABLES: [Mutex<[Slot; 256]>; MAX_CPUS] = [const { Mutex::new([const { None }; 256]) }; MAX_CPUS];

pub struct Interrupt {
    cpu: u32,
    vector: u8,
    /// Requester and index of the remapping entry, when the IOMMU remaps interrupts.
    remap: Option<(u16, u16)>,
    pub msi_address: u64,
    pub msi_data: u32,
}

impl Interrupt {
    /// `requester`: the PCI function that will send the MSI. Required when the IOMMU remaps interrupts.
    pub fn msi(cpu_index: u32, notification: Arc<Notification>, bits: u64, requester: Option<u16>) -> Result<Interrupt, Error> {
        let pc = cpu::get(cpu_index as usize).ok_or(Error::InvalidArgs)?;
        if pc.apic_id > 0xff {
            return Err(Error::NotFound);
        }
        let remapping = crate::iommu::interrupt_remapping();
        if remapping && requester.is_none() {
            return Err(Error::InvalidArgs);
        }
        let v = {
            let mut t = TABLES[cpu_index as usize].lock();
            let v = (FIRST_VECTOR..=LAST_VECTOR).find(|&v| t[v as usize].is_none()).ok_or(Error::NoResources)?;
            t[v as usize] = Some((notification, bits));
            v
        };
        let mut irq = Interrupt {
            cpu: cpu_index,
            vector: v,
            remap: None,
            // Fixed delivery, physical destination, edge.
            msi_address: 0xfee0_0000 | (pc.apic_id as u64) << 12,
            msi_data: v as u32,
        };
        if remapping {
            let bdf = requester.unwrap();
            // Dropping `irq` on failure frees the vector.
            let (index, address, data) = crate::iommu::remap_msi(bdf, pc.apic_id, v)?;
            irq.remap = Some((bdf, index));
            irq.msi_address = address;
            irq.msi_data = data;
        }
        Ok(irq)
    }
}

impl Interrupt {
    /// Never called: `WIRED` is false.
    pub fn bind(_: u32, _: u32, _: Arc<Notification>, _: u64) -> Result<Interrupt, Error> {
        Err(Error::NotSupported)
    }
    /// Never called: `WIRED` is false.
    pub fn ack(&self) {}
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        // The device must lose the vector before another owner can get it.
        if let Some((bdf, index)) = self.remap {
            crate::iommu::unmap_msi(bdf, index);
        }
        TABLES[self.cpu as usize].lock()[self.vector as usize] = None;
    }
}

/// A device vector fired on this CPU. Returns false if nothing owns it.
pub fn dispatch(vector: u8) -> bool {
    let slot = TABLES[cpu::this().index as usize].lock()[vector as usize].clone();
    match slot {
        Some((n, bits)) => {
            n.signal(bits);
            true
        }
        None => false,
    }
}
