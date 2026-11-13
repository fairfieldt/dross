// SPDX-License-Identifier: GPL-2.0-only
//! Fixed kernel ADSP image/host2 SMEM Normal-NC/NX windows. No data authority.
//! Included only after the native owner/alias policy receives source review.
use super::*;
use alloc::vec::Vec;
const IMAGE_BASE: u64 = 0x8c500000;
const IMAGE_BYTES: u64 = 0x1a00000;
const SMEM_BASE: u64 = 0x86000000;
const SMEM_BYTES: u64 = 0x200000;
#[derive(Clone, Copy)]
pub(crate) struct Admission { _private: () }
/// # Safety
/// Implemented only by the actual exclusively claimed Initialized/Start owner,
/// retaining Process/profile6 epoch and SAME accepted original finite guard.
/// No resource observation, bootstrap bool, raw PA or integer epoch supplies it.
pub(crate) unsafe trait Owner {
    fn verify(&self) -> Result<(), Error>;
    /// SAME actual live guard/ticket and software custody only. Called under
    /// MMIO_LOCK: must not map MMIO, allocate, or enter the AOP/power broker.
    /// Full acknowledged power verification brackets the mapping transaction.
    fn verify_mapping_window(&self) -> Result<(), Error>;
}
pub(crate) fn admit(tree: &fdt::Fdt<'_>) -> Result<Admission, Error> {
    let parent = tree.find_node("/reserved-memory").ok_or(Error::AccessDenied)?;
    for (base, bytes) in [(IMAGE_BASE, IMAGE_BYTES), (SMEM_BASE, SMEM_BYTES)] {
        let mut matches = parent.children().filter(|n| n.property("no-map").is_some_and(|p| p.value.is_empty())
            && n.reg().is_some_and(|mut regs| regs.next().is_some_and(|r| r.starting_address as u64 == base && r.size == Some(bytes as usize)) && regs.next().is_none()));
        if matches.next().is_none() || matches.next().is_some() { return Err(Error::AccessDenied); }
    }
    Ok(Admission { _private: () })
}
fn leaf(page: u64) -> u64 { page | VALID | TABLE | ACCESSED | SHAREABLE | ATTR_NONCACHED | PXN | UXN }
fn existing(va: u64) -> Result<u64, Error> {
    let mut root = kernel_map_root();
    for shift in [39, 30, 21] {
        let entry = table(root)[(va >> shift & 511) as usize];
        if entry & VALID == 0 { return Ok(0); }
        // Unknown blocks are not split or retyped by a firmware load owner.
        if entry & TABLE == 0 { return Err(Error::Busy); }
        root = child(entry);
    }
    Ok(table(root)[(va >> 12 & 511) as usize])
}
fn shared_readonly_alias(page: u64, value: u64) -> bool { value == 0 || value == leaf(page) | AP_READ_ONLY }
fn map(base: u64, bytes: u64, smem: bool, owner: &impl Owner) -> Result<u64, Error> {
    owner.verify()?;
    if !ready() || !mem::allocator_reserved(base, bytes)? { return Err(Error::AccessDenied); }
    let _lock = MMIO_LOCK.lock();
    for page in (base..base + bytes).step_by(4096) {
        owner.verify_mapping_window()?;
        let par: u64;
        unsafe { asm!("at s1e1r, {va}", "isb", "mrs {par}, par_el1", va=in(reg)mem::virt(page), par=out(reg)par); }
        if par & 1 == 0 { return Err(Error::AccessDenied); }
        let current = existing(DEVICE_MAP + page)?;
        if current != 0 && current != leaf(page) { return Err(Error::Busy); }
        if smem && !shared_readonly_alias(page, existing(super::smem_readonly::fixed_alias(page))?) {
            return Err(Error::Busy);
        }
    }
    let mut entries = Vec::new();
    entries.try_reserve_exact((bytes / 4096) as usize).map_err(|_| Error::NoMemory)?;
    for page in (base..base + bytes).step_by(4096) {
        owner.verify_mapping_window()?;
        let slot = leaf_slot(kernel_map_root(), DEVICE_MAP + page, || mem::try_alloc_phys_zeroed(1))?;
        let value = leaf(page);
        if unsafe { *slot } != 0 && unsafe { *slot } != value { return Err(Error::Busy); }
        entries.push((slot, value));
    }
    owner.verify_mapping_window()?;
    for (slot, value) in entries { unsafe { *slot = value }; }
    after_install(0, false);
    drop(_lock);
    owner.verify()?;
    Ok(DEVICE_MAP + base)
}
pub(crate) struct Image { base: u64 }
pub(crate) struct Smem { base: u64 }
/// The admission excludes allocation but grants no image writes. Actual Start
/// owner/authority and fixed early raw-Physical exclusion remain mandatory.
pub(crate) fn map_image(_admission: &Admission, owner: &impl Owner) -> Result<Image, Error> {
    Ok(Image { base: map(IMAGE_BASE, IMAGE_BYTES, false, owner)? })
}
pub(crate) fn map_smem(_admission: &Admission, owner: &impl Owner) -> Result<Smem, Error> {
    Ok(Smem { base: map(SMEM_BASE, SMEM_BYTES, true, owner)? })
}
impl Smem { pub(crate) fn base(&self) -> u64 { self.base } }
impl Image {
    fn chunk(&self, physical: u64, bytes: usize) -> Result<*mut u8, Error> {
        let offset = physical.checked_sub(IMAGE_BASE).ok_or(Error::OutOfRange)?;
        if bytes == 0 || bytes > 4096 || offset.checked_add(bytes as u64).is_none_or(|n| n > IMAGE_BYTES) { return Err(Error::OutOfRange); }
        Ok((self.base + offset) as *mut u8)
    }
    /// Only the sealed exact-image stager supplies these physical ranges. No
    /// public Memory/PA or blanket-clear interface exists. Normal-NC permits
    /// aligned integer accesses; the target is never mapped as Device memory.
    pub(crate) fn write(&self, owner: &impl Owner, physical: u64, bytes: &[u8]) -> Result<(), Error> {
        owner.verify()?;
        let address = self.chunk(physical, bytes.len())?;
        let mut at = 0;
        unsafe {
            while at < bytes.len() && (address.add(at) as usize) & 7 != 0 {
                core::ptr::write_volatile(address.add(at), bytes[at]); at += 1;
            }
            while at + 8 <= bytes.len() {
                core::ptr::write_volatile(address.add(at) as *mut u64, u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())); at += 8;
            }
            while at < bytes.len() { core::ptr::write_volatile(address.add(at), bytes[at]); at += 1; }
            asm!("dsb sy", options(nostack, preserves_flags));
        }
        owner.verify()
    }
    pub(crate) fn readback(&self, owner: &impl Owner, physical: u64, bytes: &[u8]) -> Result<bool, Error> {
        owner.verify()?;
        let address = self.chunk(physical, bytes.len())?;
        let mut at = 0;
        unsafe {
            while at < bytes.len() && (address.add(at) as usize) & 7 != 0 {
                if core::ptr::read_volatile(address.add(at)) != bytes[at] { return Ok(false); } at += 1;
            }
            while at + 8 <= bytes.len() {
                if core::ptr::read_volatile(address.add(at) as *const u64) != u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()) { return Ok(false); } at += 8;
            }
            while at < bytes.len() { if core::ptr::read_volatile(address.add(at)) != bytes[at] { return Ok(false); } at += 1; }
            asm!("dsb sy", options(nostack, preserves_flags));
        }
        owner.verify()?;
        Ok(true)
    }
}
