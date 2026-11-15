// SPDX-License-Identifier: GPL-2.0-or-later
//! Legacy registration and permanent SIO/PCIe exclusion share one lock. The
//! operations in this module perform no MMIO, callbacks, or device construction.
//! The inherited legacy fault handler in dart.rs still holds GROUPS across
//! MMIO/logging; this module does not change that path.
use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool,Ordering};
use spin::Mutex;
use dross_abi::Error;
use crate::board::pcie_inventory::layout::Geometry;
#[derive(Clone, Copy)]
pub(super) enum Master {
    /// `reset`: the Type-C PHY's PIPEHANDLER_AON_GEN, whose bit 0 releases the controller's reset, where it has one.
    Usb { controller: u64, power: u64, reset: Option<u64> },
    Asc { control: u64 },
    /// `registers`: its window, `channels` of them (the device tree's dma-channels).
    Admac { power: u64, registers: u64, channels: u32 },
    /// A coprocessor iBoot left running on its own tables. The domain keeps
    /// those tables and maps only inside `window`, in second-level slots it adds.
    AdoptedAsc { control: u64, window: (u64, u64) },
    /// The camera ISP: stopped, with its DARTs unpowered until `power` (the
    /// isp_sys PMGR word) is raised. Its firmware segments sit at device address 0.
    Isp { control: u64, power: u64, sets: u64 },
}
pub(super) struct Group {
    pub(super) master: Master,
    pub(super) streams: Vec<(u64, u32)>,
    pub(super) irq: u32,
    pub(super) busy: AtomicBool,
    pub(super) failed: AtomicBool,
    /// Register windows (physical, length, device address) the kernel maps when the group is adopted.
    pub(super) devices: Vec<(u64, u64, u64)>,
    /// Firmware memory outside RAM (physical, length, device address) the kernel maps when the group is taken.
    pub(super) firmware: Vec<(u64, u64, u64)>,
}
pub(super) struct Registry {
    pub(super) groups: Vec<Arc<Group>>,
    sio_reserved: bool,
    /// The reserved PCIe host, once reserve_pcie has run.
    pcie: Option<Geometry>,
}
pub(super) static GROUPS: Mutex<Registry> = Mutex::new(Registry {
    groups: Vec::new(), sio_reserved: false, pcie: None,
});
// Published only by reserve_pcie after exclusion is established under GROUPS.
// Nothing clears the reservation or permits a later conflicting registration.
static PCIE_EXCLUSIVE:AtomicBool=AtomicBool::new(false);
// The reserved host's addresses and interrupts (from the tree), readable without the GROUPS lock.
static PCIE_GEOMETRY:spin::Once<Geometry>=spin::Once::new();
fn conflicts(streams: &[(u64, u32)], irq: u32) -> bool {
    matches!(irq, 769 | 760) || streams.iter().any(|&(base, _)|
        base < 0x235008000 && base.saturating_add(0x4000) > 0x235004000)
}
pub(crate) fn sio_available() -> bool {
    let r = GROUPS.lock();
    !r.groups.iter().any(|g| conflicts(&g.streams, g.irq))
}
pub(crate) fn reserve_sio() -> bool {
    let mut r = GROUPS.lock();
    if r.groups.iter().any(|g| conflicts(&g.streams, g.irq)) { return false; }
    r.sio_reserved = true;
    true
}
fn conflicts_pcie(pcie: &Geometry, streams: &[(u64, u32)], irq: u32) -> bool {
    pcie.owns_irq(irq) || streams.iter().any(|&(base, _)| pcie.overlaps_dart(base, 0x4000))
}
pub(crate) fn pcie_available(pcie: &Geometry) -> bool {
    let r = GROUPS.lock();
    !r.groups.iter().any(|g| conflicts_pcie(pcie, &g.streams, g.irq))
}
/// The reserved PCIe host, once reserve_pcie has published it.
pub(crate) fn pcie_geometry() -> Option<&'static Geometry> {
    PCIE_GEOMETRY.get()
}
/// Reservation is permanent; registration and lookup reject every subsequent
/// conflicting legacy group under this same registry lock. A live cold caller
/// must not acquire that legacy lock: its ISR also holds it across MMIO.
pub(crate) fn pcie_reserved_exclusive()->bool{
    PCIE_EXCLUSIVE.load(Ordering::Acquire)
}
pub(crate) fn reserve_pcie(pcie: &Geometry) -> bool {
    let mut r = GROUPS.lock();
    if r.groups.iter().any(|g| conflicts_pcie(pcie, &g.streams, g.irq)) { return false; }
    r.pcie = Some(*pcie);
    PCIE_GEOMETRY.call_once(|| *pcie);
    PCIE_EXCLUSIVE.store(true,Ordering::Release);
    true
}
pub fn register(controller: u64, power: u64, reset: Option<u64>, streams: [(u64, u32); 2], irq: u32) -> Result<u64, Error> {
    register_group(Master::Usb { controller, power, reset }, streams.to_vec(), irq)
}
pub fn register_asc(control: u64, stream: (u64, u32), irq: u32) -> Result<u64, Error> {
    register_group(Master::Asc { control }, alloc::vec![stream], irq)
}
/// A stopped coprocessor with a DMA controller it powers itself: streams of one DART sharing a table.
pub fn register_asc_streams(control: u64, streams: Vec<(u64, u32)>, irq: u32) -> Result<u64, Error> {
    register_group(Master::Asc { control }, streams, irq)
}
/// `devices`: register windows (physical, length, device address) the kernel maps for the coprocessor on adoption.
pub fn register_adopted_asc(control: u64, stream: (u64, u32), irq: u32, window: (u64, u64),
    devices: Vec<(u64, u64, u64)>) -> Result<u64, Error> {
    register_group_with(Master::AdoptedAsc { control, window }, alloc::vec![stream], irq, devices)
}
/// ADMAC on the SIO DART. `power` is the sio_adma PMGR word, `registers` ADMAC's window: translation is
/// installed only while ADMAC is unpowered or proven stopped (dart_admac.rs), so no inherited channel is running.
pub fn register_admac(power: u64, registers: u64, channels: u32, stream: (u64, u32), irq: u32) -> Result<u64, Error> {
    register_group(Master::Admac { power, registers, channels }, alloc::vec![stream], irq)
}
/// The camera ISP's three DARTs as one group on one table. `firmware`: the loaded
/// firmware's segments and heap (physical, length, device address), mapped when a driver takes the group.
/// `power` is the isp_sys PMGR word; `sets` the first of the ISP's thirteen inner power-domain words, eight bytes apart.
pub fn register_isp(control: u64, power: u64, sets: u64, streams: Vec<(u64, u32)>, irq: u32, firmware: Vec<(u64, u64, u64)>) -> Result<u64, Error> {
    register_group_full(Master::Isp { control, power, sets }, streams, irq, Vec::new(), firmware)
}
fn register_group(master: Master, streams: Vec<(u64, u32)>, irq: u32) -> Result<u64, Error> {
    register_group_with(master, streams, irq, Vec::new())
}
fn register_group_with(master: Master, streams: Vec<(u64, u32)>, irq: u32, devices: Vec<(u64, u64, u64)>) -> Result<u64, Error> {
    register_group_full(master, streams, irq, devices, Vec::new())
}
fn register_group_full(master: Master, streams: Vec<(u64, u32)>, irq: u32, devices: Vec<(u64, u64, u64)>,
    firmware: Vec<(u64, u64, u64)>) -> Result<u64, Error> {
    let mut r = GROUPS.lock();
    if r.sio_reserved && conflicts(&streams, irq) { return Err(Error::AccessDenied); }
    if r.pcie.as_ref().is_some_and(|p| conflicts_pcie(p, &streams, irq)) { return Err(Error::AccessDenied); }
    if let Some(i) = r.groups.iter().position(|g| g.streams == streams && g.irq == irq) { return Ok(i as u64); }
    if streams.iter().any(|s| r.groups.iter().any(|g| g.streams.contains(s))) { return Err(Error::Busy); }
    let index = r.groups.len() as u64;
    r.groups.push(Arc::new(Group { master, streams, irq, busy: AtomicBool::new(false), failed: AtomicBool::new(false), devices, firmware }));
    Ok(index)
}
pub(super) fn lookup(device: u64) -> Result<Arc<Group>, Error> {
    let r = GROUPS.lock();
    let group = r.groups.get(device as usize).ok_or(Error::NotFound)?;
    if r.sio_reserved && conflicts(&group.streams, group.irq) { return Err(Error::AccessDenied); }
    if r.pcie.as_ref().is_some_and(|p| conflicts_pcie(p, &group.streams, group.irq)) { return Err(Error::AccessDenied); }
    Ok(group.clone())
}
