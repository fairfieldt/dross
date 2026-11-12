// SPDX-License-Identifier: GPL-2.0-only
//! Exact SMEM-only kernel RO Normal-NC/NX alias. No payload access, host reset,
//! hardware-lock ownership or writable SMEM permission is created here.
use super::*;
use alloc::vec::Vec;
pub(crate) const PHYSICAL: u64 = 0x86000000;
pub(crate) const BYTES: u64 = 0x200000;
const WINDOW: u64 = 0xffff_8100_0000_0000;
pub(super) fn fixed_alias(page:u64)->u64{WINDOW+page}
pub(crate) struct Admission { _private: () }
pub(crate) struct Mapping {
    _private: (),
    #[cfg(test)] model_base: u64,
}
impl Mapping {
    pub(crate) fn base(&self) -> u64 {
        #[cfg(test)] return self.model_base;
        #[cfg(not(test))] { WINDOW + PHYSICAL }
    }
    /// Synthetic CPU memory only; never present in the native kernel.
    #[cfg(test)]
    pub(crate) unsafe fn fixture(base: u64) -> Self { Self { _private: (), model_base: base } }
}
pub(crate) fn admit(tree: &fdt::Fdt<'_>) -> Result<Admission, Error> {
    let parent = tree.find_node("/reserved-memory").ok_or(Error::AccessDenied)?;
    let mut matched = parent.children().filter(|n| n.property("no-map").is_some_and(|p| p.value.is_empty())
        && n.reg().is_some_and(|mut r| r.next().is_some_and(|r| r.starting_address as u64 == PHYSICAL && r.size == Some(BYTES as usize)) && r.next().is_none()));
    if matched.next().is_none() || matched.next().is_some() { return Err(Error::AccessDenied); }
    Ok(Admission { _private: () })
}
/// Read page-table metadata only. Block aliases are conservatively refused;
/// they are not silently split or changed to another memory type.
fn existing(va: u64) -> Result<u64, Error> {
    let mut root = kernel_map_root();
    for shift in [39, 30, 21] {
        let e = table(root)[(va >> shift & 511) as usize];
        if e & VALID == 0 { return Ok(0); }
        if e & TABLE == 0 { return Err(Error::Busy); }
        root = child(e);
    }
    Ok(table(root)[(va >> 12 & 511) as usize])
}
fn nc_leaf(page: u64) -> u64 {
    page | VALID | TABLE | ACCESSED | SHAREABLE | ATTR_NONCACHED | PXN | UXN
}
fn compatible_shared_alias(page: u64, entry: u64) -> bool {
    entry == 0 || entry == nc_leaf(page) || entry == (nc_leaf(page) | AP_READ_ONLY)
}
/// The admitted no-map reservation is excluded from allocation and has no WB
/// alias. Only this fixed range/window can be mapped. All tables are allocated
/// and every alias is checked before the first readonly leaf is published.
/// The caller holds the actual finite operation guard throughout; `verify`
/// checks it before each bounded mapping phase. PTEs stay pinned until reset.
pub(crate) fn map(_admission: &Admission, mut verify: impl FnMut() -> Result<(), Error>) -> Result<Mapping, Error> {
    verify()?;
    if !ready() || !mem::allocator_reserved(PHYSICAL, BYTES)? { return Err(Error::AccessDenied); }
    let _lock = MMIO_LOCK.lock();
    for page in (PHYSICAL..PHYSICAL + BYTES).step_by(4096) {
        verify()?;
        let par: u64;
        unsafe { asm!("at s1e1r, {va}", "isb", "mrs {par}, par_el1", va=in(reg)mem::virt(page), par=out(reg)par); }
        if par & 1 == 0 { return Err(Error::AccessDenied); }
        if !compatible_shared_alias(page, existing(DEVICE_MAP + page)?) { return Err(Error::Busy); }
        let own = existing(WINDOW + page)?;
        if own != 0 && own != (nc_leaf(page) | AP_READ_ONLY) { return Err(Error::Busy); }
    }
    let mut leaves = Vec::new(); leaves.try_reserve_exact((BYTES / 4096) as usize).map_err(|_| Error::NoMemory)?;
    for page in (PHYSICAL..PHYSICAL + BYTES).step_by(4096) {
        verify()?;
        let slot = leaf_slot(kernel_map_root(), WINDOW + page, || mem::try_alloc_phys_zeroed(1))?;
        // Recheck this exact slot after any preceding table allocation.
        let value = nc_leaf(page) | AP_READ_ONLY;
        if unsafe { *slot } != 0 && unsafe { *slot } != value { return Err(Error::Busy); }
        leaves.push((slot, value));
    }
    verify()?;
    for (slot, value) in leaves { unsafe { *slot = value }; }
    after_install(0, false);
    verify()?;
    Ok(Mapping { _private: (), #[cfg(test)] model_base: WINDOW + PHYSICAL })
}
