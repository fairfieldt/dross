// SPDX-License-Identifier: GPL-2.0-only
//! One fixed read-only ADSP metadata observation. No power, AOP, PAS, ADSP
//! registers, SMEM publication, FIFO payloads or transport epoch is exposed.
use alloc::{sync::Arc, vec::Vec};
use core::mem::ManuallyDrop;
use dross_abi::Error;
use spin::Mutex;
use crate::{memory::Memory, paging::smem_readonly, resource::{Kind, Resource}};
use super::{qcom_adsp_inventory_model as model, qcom_watchdog_runtime::{self, FiniteGuard}};
struct Platform {
    admission: smem_readonly::Admission,
    command_db: Arc<Memory>,
    command_db_bytes: usize,
}
#[derive(Clone, Copy, Eq, PartialEq)]
enum State { Empty, Ready, Running, Complete, Faulted }
struct Registry {
    platform: Option<Arc<Platform>>,
    mapping: Option<Arc<smem_readonly::Mapping>>,
    page: Option<Arc<Memory>>,
    state: State,
}
static REGISTRY: Mutex<Registry> = Mutex::new(Registry { platform: None, mapping: None, page: None, state: State::Empty });
fn property(n: &fdt::node::FdtNode<'_, '_>, name: &str, expected: &[u8]) -> bool {
    n.property(name).is_some_and(|p| p.value == expected)
}
fn cells(n: &fdt::node::FdtNode<'_, '_>, name: &str, values: &[u32]) -> bool {
    n.property(name).is_some_and(|p| p.value.len() == values.len() * 4
        && p.value.chunks_exact(4).zip(values).all(|(a, b)| a == b.to_be_bytes()))
}
/// Metadata only, before user capabilities exist. Keeps the copied CMDDB owner
/// and an opaque current-FDT readonly reservation admission, not the whole FDT.
pub(super) fn register(tree: &fdt::Fdt<'_>, command_db: Arc<Memory>, bytes: u64) -> Result<(), Error> {
    let adsp = tree.find_node("/soc/qcom,lpass@17300000").ok_or(Error::NotSupported)?;
    let smem = tree.find_node("/soc/qcom,smem@86000000").ok_or(Error::NotSupported)?;
    let lock = tree.find_node("/soc/qcom,ipc-spinlock@1f40000").ok_or(Error::NotSupported)?;
    if !property(&adsp, "compatible", b"qcom,pil-tz-generic\0") || !cells(&adsp, "reg", &[0x17300000, 0x100])
        || !cells(&adsp, "qcom,pas-id", &[1]) || !property(&adsp, "qcom,firmware-name", b"adsp\0")
        || !property(&smem, "compatible", b"qcom,smem\0")
        || !cells(&smem, "reg", &[0x86000000,0x200000,0x17911008,4,0x778000,0x7000,0x1fd4000,8])
        || !property(&smem, "qcom,mpu-enabled", b"")
        || !property(&lock, "compatible", b"qcom,ipc-spinlock-sfpb\0")
        || !cells(&lock, "reg", &[0x1f40000,0x8000]) || !cells(&lock, "qcom,num-locks", &[8])
        || !(144..=65536).contains(&bytes) || command_db.size() != bytes.next_multiple_of(4096) || !command_db.is_ram() {
        return Err(Error::NotSupported);
    }
    let admission = smem_readonly::admit(tree)?;
    let mut slot = REGISTRY.lock();
    if slot.state != State::Empty { return Err(Error::Busy); }
    slot.platform = Some(Arc::new(Platform { admission, command_db, command_db_bytes: bytes as usize }));
    slot.state = State::Ready;
    Ok(())
}
fn fault(error: Error) -> Error { REGISTRY.lock().state = State::Faulted; error }
fn verify(guard: &FiniteGuard) -> Result<(), Error> {
    guard.verify_deadline(crate::time::now_ns(), guard.deadline())
}
pub(crate) struct Pending {
    page: Arc<Memory>,
    guard: ManuallyDrop<FiniteGuard>,
    complete: bool,
}
impl Pending {
    pub(crate) fn memory(&self) -> Arc<Memory> { self.page.clone() }
    /// Runs only after installing a readonly handle. Failure requires the
    /// dispatcher to remove that handle; no partial success may escape.
    pub(crate) fn complete_after_install(mut self) -> Result<(), Error> {
        verify(&self.guard).map_err(fault)?;
        let mut slot = REGISTRY.lock();
        if slot.state != State::Running || slot.page.as_ref().is_none_or(|p| !Arc::ptr_eq(p, &self.page)) {
            return Err(Error::Busy);
        }
        self.guard.complete_after_healthy_operation()?;
        slot.state = State::Complete;
        self.complete = true;
        unsafe { ManuallyDrop::drop(&mut self.guard) };
        Ok(())
    }
}
impl Drop for Pending {
    fn drop(&mut self) {
        if !self.complete { REGISTRY.lock().state = State::Faulted; }
        // Uncertain guard, mapping and copied page remain pinned until reset.
    }
}
pub(super) fn acquire(authority: &Resource) -> Result<Pending, Error> {
    if authority.kind != Kind::AdspInventory { return Err(Error::WrongType); }
    if authority.base != 1 || authority.size != 1 { return Err(Error::AccessDenied); }
    let platform = {
        let mut slot = REGISTRY.lock();
        if slot.state == State::Empty { return Err(Error::NotSupported); }
        if slot.state != State::Ready { return Err(Error::Busy); }
        let platform = slot.platform.clone().ok_or(Error::NotSupported)?;
        slot.state = State::Running; platform
    };
    // No target mapping, hardware-lock access or SMEM read precedes this real
    // accepted whole-boot watchdog ticket. There is no profile6 power claim.
    let guard = ManuallyDrop::new(qcom_watchdog_runtime::borrow_adsp_inventory().map_err(fault)?);
    verify(&guard).map_err(fault)?;
    let mut db = Vec::new(); db.try_reserve_exact(platform.command_db_bytes).map_err(|_| fault(Error::NoMemory))?;
    db.resize(platform.command_db_bytes, 0);
    platform.command_db.read(0, &mut db).map_err(fault)?;
    let commands = model::commands(&db).map_err(|error| {
        crate::println!("qcom-adsp-inventory: copied CMDDB refused {error:?}"); fault(error)
    })?;
    // No power registry/AOP lock is retained while acquiring shared SMEM lock3.
    let mapping = Arc::new(smem_readonly::map(&platform.admission, || verify(&guard)).map_err(fault)?);
    REGISTRY.lock().mapping = Some(mapping.clone());
    let mut diagnostic = model::Diagnostic::default();
    let mut observation = super::qcom_mss_smem::adsp_inventory_diagnosed(&mapping, || verify(&guard), &mut diagnostic).map_err(|error| {
        // Helper has already dropped the actual lock and checked its release
        // receipt. These are cached values only; no diagnostic MMIO follows.
        crate::println!("adsp-ro: {error:?} {:?} at={:x}+{:x} words={} hdr={} read={} rel={}",
            diagnostic.phase, diagnostic.offset, diagnostic.length, diagnostic.words,
            diagnostic.headers, diagnostic.captured, diagnostic.released);
        crate::println!("adsp-ro: part={:x}+{:x} line={} low={:x} high={:x}",
            diagnostic.partition, diagnostic.size, diagnostic.cacheline, diagnostic.low, diagnostic.high);
        crate::println!("adsp-ro: toc={} index={} entry={:x}+{:x} hosts={}/{} flags={:x}",
            diagnostic.toc_count, diagnostic.toc_index, diagnostic.entry_offset, diagnostic.entry_size,
            diagnostic.entry_hosts.0, diagnostic.entry_hosts.1, diagnostic.entry_flags);
        crate::println!("adsp-ro: last-header {:08x?}", diagnostic.header);
        // The private CMDDB copy was parsed before mapping/locking. Print only
        // fixed metadata words after release; this is not a success report.
        for (name, command) in model::wire::COMMAND_NAMES.into_iter().zip(commands) {
            let name = core::str::from_utf8(name).unwrap_or("?");
            let words: [u32; 8] = core::array::from_fn(|index|
                u32::from_le_bytes(command.auxiliary[index * 4..index * 4 + 4].try_into().unwrap()));
            crate::println!("adsp-ro: {name} {:08x} k{} n{} {:08x?}",
                command.address, command.kind, command.auxiliary_len, &words[..4]);
            if command.auxiliary_len > 16 { crate::println!("adsp-ro: {name} aux16 {:08x?}", &words[4..]); }
        }
        fault(error)
    })?;
    verify(&guard).map_err(fault)?;
    observation.commands = commands;
    observation.timestamp_ns = crate::time::now_ns();
    let mut bytes = [0u8; model::wire::PAGE_BYTES];
    observation.encode(&mut bytes).map_err(|_| fault(Error::InvalidArgs))?;
    let page = Arc::new(Memory::anonymous(model::wire::PAGE_BYTES as u64, false, false).map_err(fault)?);
    page.write(0, &bytes).map_err(fault)?;
    verify(&guard).map_err(fault)?;
    REGISTRY.lock().page = Some(page.clone());
    Ok(Pending { page, guard, complete: false })
}
/// Reserve only SMEM and the exact shared lock3 page against generic physical
/// capabilities. This grants no new internal writer or DSP register scope.
pub(super) fn kernel_mmio_owned(base: u64, bytes: u64) -> bool {
    if REGISTRY.lock().platform.is_none() || bytes == 0 { return false; }
    let end = base.checked_add(bytes).unwrap_or(u64::MAX);
    [(0x86000000u64,0x200000u64),(0x1f43000,4096)].iter().any(|&(at, n)| base < at + n && end > at)
}
