// SPDX-License-Identifier: GPL-2.0-only
//! Scoped SDM845 stage1 SMMUv2 domains. No global reset, bypass or identity
//! fallback. Exact stopped UFS stream100/f may transfer to private bank3;
//! every foreign stream/context binding remains unchanged.
//! Sources/hashes: results/oneplus-6/port-20261111/graphics/references.json
//! and target-independent upstream references in driver/adreno630/UPSTREAM.json.
#[path = "smmu_handoff.rs"]
mod handoff;
#[path = "smmu_inventory.rs"]
mod inventory;
#[path = "smmu_model.rs"]
mod model;
#[path = "smmu_wlan.rs"]
mod wlan;
use wlan::{prepare_wlan, wlan_namespace_unchanged, wlan_only_own_rows_changed};
#[cfg(test)]
use crate::smmu_test_io as io;
use crate::{account, mem, memory::Memory};
use alloc::{sync::Arc, vec::Vec};
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
use core::arch::asm;
use core::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(test))]
use dross_abi::io;
use dross_abi::{Error, dma};
use spin::Mutex;
const PAGE: u64 = 4096;
const TAG: u64 = 1 << 63;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UfsScope {
    pub controller: u64,
    pub gcc: u64,
    pub smmu: u64,
    pub smmu_size: u64,
    pub stream: u32,
    pub mask: u32,
    pub irq: u32,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Master {
    Ufs,
    AdrenoGpu,
    AdrenoGmu,
    /// WCN3990 copy engines, Apps stream 0x40/1: a kernel-owned private bank
    /// with its own unused VMID, beside the installed Apps/UFS domain.
    Wlan,
    /// ADSP ASM shared memory, Apps stream 0x1821/0 (sdm845.dtsi q6asmdai
    /// iommus): a private bank as for WLAN, for the speaker test tone.
    AdspAudio,
    /// The DWC3 USB controller, Apps stream 0x740/0 (stock ssusb@a600000
    /// iommus): a private bank as for WLAN, owned by the user process that
    /// holds the USB power lease.
    Usb,
}
/// Private Apps banks beside the installed Apps/UFS domain.
fn private(master: Master) -> bool {
    matches!(master, Master::Wlan | Master::AdspAudio | Master::Usb)
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlatformPowerProfile {
    Ufs,
    Gpu,
    Usb,
}
/// Registry metadata only: central DMA admission uses the actual caller-bound
/// power lease before Domain::new_platform may inspect any hardware.
pub fn platform_power_profile(index: u64) -> Result<PlatformPowerProfile, Error> {
    let groups = GROUPS.lock();
    let group = groups.get(usize::try_from(index).map_err(|_| Error::NotFound)?).ok_or(Error::NotFound)?;
    Ok(match group.master {
        Master::Ufs => PlatformPowerProfile::Ufs,
        Master::AdrenoGpu | Master::AdrenoGmu => PlatformPowerProfile::Gpu,
        Master::Usb => PlatformPowerProfile::Usb,
        Master::Wlan | Master::AdspAudio => return Err(Error::NotSupported),
    })
}
struct Group {
    master: Master,
    scope: UfsScope,
    busy: AtomicBool,
    failed: AtomicBool,
    attempted: AtomicBool,
    active: Mutex<Option<Binding>>,
    namespace: Option<Mutex<handoff::Namespace>>,
    clean: Mutex<Option<Arc<handoff::Clean>>>,
    guard: Mutex<Option<crate::board::UfsHandoffGuard>>,
    /// WLAN only: the installed Apps/UFS group whose power and aperture it relies on.
    peer: Option<Arc<Group>>,
    /// WLAN only: the complete namespace snapshot its bank/SMR choice was made from.
    snapshot: Mutex<Option<inventory::Snapshot>>,
    /// A releasable master's bank after its owner has gone (`release`), for the next owner to adopt.
    retained: Mutex<Option<Retained>>,
}
/// What a group keeps between owners (DRIVER-RESTART.md §3, "proven release"). The bank, its SMR and VMID stay
/// programmed and translating: an SMMU context is never disabled and an SMR never invalidated, as either may fall
/// back to firmware bypass. Until `released`, `state` still maps the old owner's memory, pinned, because the master
/// was not yet shown stopped; once released only the root table is left, zeroed, because TTBR0 still names it.
struct Retained {
    binding: Binding,
    geometry: model::Geometry,
    state: State,
    released: bool,
    /// Apps/UFS: the namespace handoff the bank was installed from, which its health checks compare against.
    clean: Option<Arc<handoff::Clean>>,
}
#[derive(Clone, Copy)]
struct Binding {
    base: u64,
    cb: u64,
    bank: usize,
    smr: usize,
    asid: u32,
    irq: u32,
    /// CBAR VMID: 0 for the fixed Apps/UFS and Adreno policies; WLAN's is unused elsewhere.
    vmid: u8,
}
static GROUPS: Mutex<Vec<Arc<Group>>> = Mutex::new(Vec::new());
// Serialize context/SMR selection across different devices on one SMMU.
static CONFIG: Mutex<()> = Mutex::new(());
// Domains cannot release live DMA or translation tables when their driver dies.
static QUARANTINE: Mutex<Vec<State>> = Mutex::new(Vec::new());
/// Registration is metadata-only. Exact scopes must be derived and checked by
/// the kernel FDT owner, never from a driver's boolean "powered" assertion.
pub fn register_ufs(scope: UfsScope) -> Result<u64, Error> {
    if scope
        != (UfsScope {
            controller: 0x1d84000,
            gcc: 0x100000,
            smmu: 0x15000000,
            smmu_size: 0x80000,
            stream: 0x100,
            mask: 15,
            irq: 128,
        })
    {
        return Err(Error::NotSupported);
    }
    register(Master::Ufs, scope)
}
pub fn register_adreno(stream: u32, irq: u32) -> Result<u64, Error> {
    let master = match (stream, irq) {
        (0, 396) => Master::AdrenoGpu,
        (5, 397) => Master::AdrenoGmu,
        _ => return Err(Error::NotSupported),
    };
    register(
        master,
        UfsScope { controller: 0x506a000, gcc: 0x100000, smmu: 0x5040000, smmu_size: 0x10000, stream, mask: 0, irq },
    )
}
/// WCN3990 CE stream 0x40/1 on the Apps SMMU (stock qcom,icnss iommus). Metadata
/// only; requires the Apps/UFS group, whose installed domain proves the aperture.
pub fn register_wlan() -> Result<u64, Error> {
    register(
        Master::Wlan,
        UfsScope { controller: 0x18800000, gcc: 0x100000, smmu: 0x15000000, smmu_size: 0x80000, stream: 0x40, mask: 1, irq: 0 },
    )
}
/// ADSP ASM stream 0x1821/0 on the Apps SMMU (Linux sdm845.dtsi q6asmdai,
/// R11 msm-audio-ion iommus). Metadata only; requires the Apps/UFS group.
/// `controller` is the LPASS Q6 base, used for nothing but identity.
pub fn register_adsp_audio() -> Result<u64, Error> {
    register(
        Master::AdspAudio,
        UfsScope { controller: 0x17300000, gcc: 0x100000, smmu: 0x15000000, smmu_size: 0x80000, stream: 0x1821, mask: 0, irq: 0 },
    )
}
/// DWC3 stream 0x740/0 on the Apps SMMU (stock ssusb@a600000 iommus, mainline
/// usb_1_dwc3). Metadata only; requires the Apps/UFS group. A domain is made by
/// the USB lease holder, with the controller halted (master_quiescent).
pub fn register_usb() -> Result<u64, Error> {
    register(
        Master::Usb,
        UfsScope { controller: 0x0a600000, gcc: 0x100000, smmu: 0x15000000, smmu_size: 0x80000, stream: 0x740, mask: 0, irq: 0 },
    )
}
fn register(master: Master, scope: UfsScope) -> Result<u64, Error> {
    let mut groups = GROUPS.lock();
    let peer = if private(master) {
        Some(
            groups
                .iter()
                .find(|g| g.master == Master::Ufs && g.scope.smmu == scope.smmu && g.scope.smmu_size == scope.smmu_size)
                .cloned()
                .ok_or(Error::NotSupported)?,
        )
    } else {
        None
    };
    for (i, g) in groups.iter().enumerate() {
        if g.master == master && g.scope == scope {
            return Ok(TAG | i as u64);
        }
        if g.scope.smmu == scope.smmu && model::overlap(g.scope.stream, g.scope.mask, scope.stream, scope.mask) {
            return Err(Error::Busy);
        }
    }
    groups.try_reserve(1).map_err(|_| Error::NoMemory)?;
    let index = groups.len();
    groups.push(Arc::new(Group {
        master,
        scope,
        busy: AtomicBool::new(false),
        failed: AtomicBool::new(false),
        attempted: AtomicBool::new(false),
        active: Mutex::new(None),
        // SAFETY: canonical UFS scope is registered once per Apps SMMU;
        // duplicate registry admission returns its original Group above.
        namespace: (master == Master::Ufs).then(|| Mutex::new(unsafe { handoff::Namespace::new_owner() })),
        clean: Mutex::new(None),
        guard: Mutex::new(None),
        peer,
        snapshot: Mutex::new(None),
        retained: Mutex::new(None),
    }));
    Ok(TAG | index as u64)
}
pub fn present() -> bool {
    !GROUPS.lock().is_empty()
}
pub fn kernel_mmio_owned(physical: u64, len: u64) -> bool {
    GROUPS
        .lock()
        .iter()
        .any(|g| physical < g.scope.smmu + g.scope.smmu_size && physical.saturating_add(len) > g.scope.smmu)
}
pub fn owns_irq(irq: u32) -> bool {
    GROUPS.lock().iter().any(|g| {
        if g.master == Master::Ufs {
            (0..64).any(|b| model::context_irq(false, b) == Some(irq))
        } else {
            irq == g.scope.irq
        }
    })
}
fn mapped_read(physical: u64) -> u32 {
    io::read32(mem::map_mmio(physical & !4095, 4096) + (physical & 4095))
}
fn branch_on(physical: u64) -> bool {
    let v = mapped_read(physical);
    v & 1 != 0 && v & (1 << 31) == 0
}
fn power_ready(group: &Group) -> Result<(), Error> {
    if private(group.master) {
        // The Apps SMMU stays reachable only while the Apps/UFS domain it was
        // proven with stays installed, healthy and powered.
        let peer = group.peer.as_ref().ok_or(Error::NotSupported)?;
        if peer.active.lock().is_none() || peer.failed.load(Ordering::Acquire) {
            return Err(Error::Busy);
        }
        return power_ready(peer);
    }
    // GCC is the always-on configuration block. Check it before touching any
    // power-gated master/GMU registers; SMMU accesses follow these checks.
    let gcc = group.scope.gcc;
    if group.master == Master::Ufs {
        if mapped_read(gcc + 0x77008) & (1 << 16) == 0 || !branch_on(gcc + 0x77010) || !branch_on(gcc + 0x7700c) {
            return Err(Error::Busy);
        }
    } else {
        if !branch_on(gcc + 0x71004) || !branch_on(gcc + 0x7100c) {
            return Err(Error::Busy);
        }
        if mapped_read(0x5090000 + 0x1540) & (1 << 31) == 0
            || !branch_on(0x5090000 + 0x1098)
            || !branch_on(0x5090000 + 0x109c)
        {
            return Err(Error::Busy);
        }
    }
    Ok(())
}
/// The USB controller can't address memory: its power domain is up, the
/// branches the kernel profile holds are on (so DSTS is readable) and the core
/// reports halted (DSTS.DEVCTRLHLT, Linux core.h). Only the lease holder asks.
/// Its TBU (anoc_2, HLOS1_VOTE_AGGRE_NOC_MMU_TBU2_GDSC) must report power too.
fn usb_quiescent(group: &Group) -> Result<(), Error> {
    let gcc = group.scope.gcc;
    if mapped_read(gcc + 0xf008) & (1 << 16) == 0
        || mapped_read(gcc + 0x7d038) & (1 << 31) == 0
        || !branch_on(gcc + 0xf00c)
        || !branch_on(gcc + 0x502c)
        || !branch_on(gcc + 0x8201c)
    {
        return Err(Error::Busy);
    }
    let process = crate::sched::try_current_process().ok_or(Error::AccessDenied)?;
    crate::board::qcom_power::require_usb_owner(&process)?;
    if mapped_read(group.scope.controller + 0xc70c) & (1 << 22) == 0 {
        crate::println!("smmu: Usb controller not halted; no bank");
        return Err(Error::Busy);
    }
    Ok(())
}
/// Whether a master's bank can pass to another owner once its owner has gone (DRIVER-RESTART.md §3): only a
/// master with a stop proof the kernel can read (`master_stopped`). USB (dwc3d) and Apps/UFS (ufsd). The Apps/UFS
/// bank's one-shot part is the namespace handoff at its first install (`smmu_handoff.rs`); once installed, it is
/// released and adopted in place like USB's, with the handoff's record kept for its health checks. Adreno's
/// firmware runs on its tables, so it moves only with its domain handle (a service handoff). WLAN and ADSP audio
/// banks belong to the kernel.
fn releasable(master: Master) -> bool {
    matches!(master, Master::Usb | Master::Ufs)
}
/// The release proof for a master whose owner has gone, read from registers only the kernel trusts. No owner
/// check: there is none. USB: powered and clocked as at creation, then the kernel stops the core as the driver's
/// own stop does (dwc3d `Controller::shut_down`, Linux `dwc3_gadget_run_stop`): Run/Stop cleared, events
/// acknowledged until DSTS.DEVCTRLHLT, at most 100 ms (as dart.rs gives xHCI), then device events off and the
/// event buffer pointed away. A core that was already halted (a clean stop) is written the same way, which
/// changes nothing it uses. The tables still map the old owner's memory meanwhile, so events written while it
/// halts land where it put its event buffer.
fn master_stopped(group: &Group) -> bool {
    if group.master == Master::Ufs {
        // Read only: the kernel writes nothing to the UFS controller. Transfer and task lists stopped and both
        // doorbells zero (master_quiescent) mean no command can still move data; ufsd's own stop leaves it so.
        // A list still running keeps the old memory pinned, and the next owner retries.
        return match master_quiescent(group) {
            Ok(()) => true,
            Err(e) => {
                crate::println!("smmu: Ufs lists or doorbells still running ({e:?}); its memory stays pinned");
                false
            }
        };
    }
    if group.master != Master::Usb {
        return false;
    }
    let gcc = group.scope.gcc;
    if mapped_read(gcc + 0xf008) & (1 << 16) == 0
        || mapped_read(gcc + 0x7d038) & (1 << 31) == 0
        || !branch_on(gcc + 0xf00c)
        || !branch_on(gcc + 0x502c)
        || !branch_on(gcc + 0x8201c)
    {
        crate::println!("smmu: Usb not powered as at creation; its core is not read");
        return false;
    }
    let core = mem::map_mmio(group.scope.controller + 0xc000, PAGE);
    let (dctl, devten, dsts) = (core + 0x704, core + 0x708, core + 0x70c);
    let count = core + 0x40c;
    // DCTL: Run/Stop (bit 31) and the link state change request (8:5) cleared, as dwc3d's write_dctl does.
    io::write32(dctl, io::read32(dctl) & !(1 << 31 | 0xf << 5));
    let start = crate::platform::ticks();
    let bound = (crate::time::tick_hz() / 10).max(1);
    let halted = loop {
        let pending = io::read32(count) & 0xfffc;
        if pending != 0 {
            io::write32(count, pending);
        }
        if io::read32(dsts) & (1 << 22) != 0 {
            break true;
        }
        if crate::platform::ticks().wrapping_sub(start) >= bound {
            break false;
        }
        core::hint::spin_loop();
    };
    io::write32(devten, 0);
    if !halted {
        crate::println!("smmu: Usb core did not halt in 100 ms (DSTS={:08x})", io::read32(dsts));
        return false;
    }
    // GEVNTADRLO/HI zero and GEVNTSIZ masked and empty: the core has nowhere to write an event.
    io::write32(core + 0x400, 0);
    io::write32(core + 0x404, 0);
    io::write32(core + 0x408, 1 << 31);
    let stale = io::read32(count);
    io::write32(count, stale);
    true
}
/// The bank still holds exactly what `install` wrote: its SMR matches only this master's stream and selects the
/// bank, CBAR/CBA2R carry its VMID, SCTLR still translates. For the Apps/UFS bank, the SMR, CBAR and CBA2R are
/// those its namespace handoff (`clean`) recorded. Reads only.
fn rows_ours(group: &Group, b: Binding, clean: Option<&handoff::Clean>) -> bool {
    // Apps/UFS: the SMR is firmware's, kept exactly as the namespace handoff recorded it.
    let smr = clean.map_or(1 << 31 | (group.scope.mask << 16) | group.scope.stream, |c| c.expected_smr());
    io::read32(b.base + 0x800 + b.smr as u64 * 4) == smr
        && io::read32(b.base + 0xc00 + b.smr as u64 * 4) == stream_control(group.master, b.bank)
        && io::read32(b.base + PAGE + b.bank as u64 * 4)
            == clean.map_or((1 << 16) | (15 << 12) | (3 << 8) | u32::from(b.vmid), |c| c.cbar())
        && io::read32(b.base + PAGE + 0x800 + b.bank as u64 * 4) == clean.map_or(1, |c| c.cba2r())
        && io::read32(b.cb) & 1 != 0
}
/// Releases a retained bank whose owner has gone: the master is proven stopped, the bank is still ours and
/// unfaulted, every table entry is zeroed and cleaned, and the bank's TLB and walk cache are invalidated (TLBIASID
/// + TLBSYNC). Only then are the old owner's pages unpinned and its tables freed, all but the root, which TTBR0
/// still names until the next owner's replaces it. The bank stays enabled throughout: with an empty table any
/// access by the stream faults instead of reaching memory. The caller holds CONFIG.
fn release(group: &Group, retained: &mut Retained) -> Result<(), Error> {
    if retained.released {
        return Ok(());
    }
    if group.failed.load(Ordering::Acquire) {
        return Err(Error::AccessDenied);
    }
    power_ready(group)?;
    if !master_stopped(group) {
        return Err(Error::Busy);
    }
    let b = retained.binding;
    if !rows_ours(group, b, retained.clean.as_deref()) || io::read32(b.cb + 0x58) & 0xc00001fe != 0 {
        group.failed.store(true, Ordering::Release);
        return Err(Error::AccessDenied);
    }
    for table in &retained.state.tables {
        for i in 0..512 {
            // SAFETY: a private table page of this state, never mapped to a user.
            unsafe { table.entry(i).write_volatile(0) };
        }
    }
    retained.state.clean()?;
    if let Err(e) = flush(b, None) {
        group.failed.store(true, Ordering::Release);
        return Err(e);
    }
    // Nothing translates through the old tables now: free all but the root, and unpin the old owner's memory.
    let mut tables = core::mem::take(&mut retained.state.tables);
    tables.truncate(1);
    retained.state.tables = tables;
    retained.state.mappings.clear();
    retained.released = true;
    Ok(())
}
/// A new owner takes a released bank (a USB lease holder with its core halted, as for a new bank): the rows are
/// still ours and unfaulted, a fresh root table replaces the zeroed one in TTBR0, and the bank's TLB is invalidated
/// before the old root is freed. Nothing but TTBR0 and the bank's TLBI/SYNC is written. A bank still holding the
/// old owner's memory is released first, if its master can now be shown stopped. The caller holds CONFIG.
fn adopt(group: &Arc<Group>) -> Result<Option<Domain>, Error> {
    let mut slot = group.retained.lock();
    let Some(retained) = slot.as_mut() else {
        return Ok(None);
    };
    if group.master == Master::Ufs {
        // The caller holds the UFS lease, as for a first install.
        apps_profile_owner(group)?;
    }
    if let Err(e) = release(group, retained) {
        crate::println!("smmu: {:?} bank kept from the previous owner: not released ({e:?})", group.master);
        return Err(if e == Error::AccessDenied { e } else { Error::Busy });
    }
    master_quiescent(group)?;
    let b = retained.binding;
    if !rows_ours(group, b, retained.clean.as_deref()) || io::read32(b.cb + 0x58) & 0xc00001fe != 0 {
        group.failed.store(true, Ordering::Release);
        return Err(Error::AccessDenied);
    }
    let root = Table::new(1, 0)?;
    if root.physical >= 1u64 << retained.geometry.physical_bits {
        return Err(Error::OutOfRange);
    }
    io::write64(b.cb + 0x20, root.physical | ((b.asid as u64) << 48));
    if let Err(e) = flush(b, None) {
        // TTBR0 may name either root now: both stay, with the group, until reboot.
        retained.state.tables.push(root);
        group.failed.store(true, Ordering::Release);
        return Err(e);
    }
    let retained = slot.take().ok_or(Error::Busy)?;
    // The old root is freed here: TTBR0 names the new one and the TLB was invalidated after the write.
    drop(retained.state);
    crate::println!("smmu: {:?} CB{} SMR{} VMID{} taken over from the previous owner", group.master, b.bank, b.smr, b.vmid);
    Ok(Some(Domain {
        group: group.clone(),
        binding: b,
        geometry: retained.geometry,
        state: Mutex::new(State { tables: alloc::vec![root], mappings: Vec::new() }),
        clean: retained.clean,
        installed: AtomicBool::new(true),
        trace: Mutex::new(InstallTrace::default()),
    }))
}
fn master_quiescent(group: &Group) -> Result<(), Error> {
    power_ready(group)?;
    if group.master == Master::Usb {
        return usb_quiescent(group);
    }
    if private(group.master) {
        // Before binding, no host CE ring exists, so stream 0x40 cannot address
        // host memory. After binding, unmap refuses separately.
        return Ok(());
    }
    if group.master == Master::Ufs {
        let base = mem::map_mmio(group.scope.controller, 4096);
        // HCE may remain enabled: stopped transfer/task lists and zero
        // doorbells prove no host DMA commands without destroying inherited UFS state.
        if [0x58, 0x60, 0x78, 0x80].iter().any(|o| io::read32(base + o) != 0) {
            return Err(Error::Busy);
        }
    } else {
        let base = mem::map_mmio(0x506a000, 0x30000);
        if group.master == Master::AdrenoGmu {
            if io::read32(base + qcom_platform::adreno::addresses::CM3_SYSRESET_OFFSET as u64) & 1 == 0 {
                return Err(Error::Busy);
            }
        } else if io::read32(base + 0x50d0 * 4) & 0xc0 != 0xc0 {
            return Err(Error::Busy);
        }
    }
    Ok(())
}
struct Table {
    physical: u64,
    level: u8,
    key: u64,
    _charge: account::Charge,
}
impl Table {
    fn new(level: u8, key: u64) -> Result<Self, Error> {
        let charge = account::current().reserve(PAGE)?;
        let physical = mem::alloc_phys(1, PAGE, u64::MAX).ok_or(Error::NoMemory)?;
        mem::zero_phys(physical, 1);
        let table = Self { physical, level, key, _charge: charge };
        table.clean()?;
        Ok(table)
    }
    fn entry(&self, index: usize) -> *mut u64 {
        assert!(index < 512);
        (mem::virt(self.physical) + index as u64 * 8) as *mut u64
    }
    fn clean(&self) -> Result<(), Error> {
        let line = crate::cpu::minimum_data_cache_line().ok_or(Error::NotSupported)?;
        if !line.is_power_of_two() || line > PAGE {
            return Err(Error::NotSupported);
        }
        for offset in (0..PAGE).step_by(line as usize) {
            // Private WB table backing, with no user aliases. Clean to PoC for
            // non-coherent SMMU table walkers; never an invalidate of dirty data.
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            unsafe {
                asm!("dc cvac, {}",in(reg)mem::virt(self.physical+offset),options(nostack,preserves_flags));
            }
            #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
            let _ = offset;
        }
        device_fence();
        Ok(())
    }
}
impl Drop for Table {
    fn drop(&mut self) {
        mem::free_phys(self.physical, 1);
    }
}
struct Mapping {
    _memory: Arc<Memory>,
    iova: u64,
    len: u64,
}
struct State {
    tables: Vec<Table>,
    mappings: Vec<Mapping>,
}
impl State {
    fn clean(&self) -> Result<(), Error> {
        for table in &self.tables {
            table.clean()?;
        }
        Ok(())
    }
    fn table(&self, level: u8, key: u64) -> Option<&Table> {
        self.tables.iter().find(|t| t.level == level && t.key == key)
    }
    fn clear(&mut self) {
        for table in self.tables.iter().filter(|t| t.level == 3) {
            for i in 0..512 {
                unsafe {
                    table.entry(i).write_volatile(0);
                }
            }
        }
    }
}
#[derive(Clone, Copy, Debug, Default)]
enum InstallStage {
    #[default]
    Start,
    Irq,
    PrivateRegisters,
    FirstAsidFlush,
    SctlrEnable,
    ForeignSnapshot,
    RebindGuard,
    S2crRebind,
    FinalAsidFlush,
    CompletionGuard,
    Complete,
}
#[derive(Clone, Copy, Default)]
struct InstallTrace {
    stage: InstallStage,
    reads: u32,
    control: u32,
    cbar: u32,
    cba2r: u32,
    sctlr: u32,
    s2cr: u32,
    smr: u32,
    sync: u32,
}
#[derive(Clone, Copy, Debug)]
pub struct FaultRegisters {
    pub bank: usize,
    pub fsr: u32,
    pub far: u64,
    pub fsynr0: u32,
    pub fsynr1: u32,
    pub gfsr: u32,
    pub gfar: u64,
    pub gfsynr0: u32,
    pub gfsynr1: u32,
}
pub struct Domain {
    group: Arc<Group>,
    binding: Binding,
    geometry: model::Geometry,
    state: Mutex<State>,
    clean: Option<Arc<handoff::Clean>>,
    installed: AtomicBool,
    trace: Mutex<InstallTrace>,
}
impl Domain {
    /// Fixed actual group metadata only; creates no new mapping/ownership claim.
    pub(super) fn rmtfs_source_scope(&self)->Result<(),Error>{
        if self.group.master!=Master::Ufs||self.group.scope!=(UfsScope{controller:0x1d84000,gcc:0x100000,smmu:0x15000000,smmu_size:0x80000,stream:0x100,mask:15,irq:128}){return Err(Error::WrongType)}
        Ok(())
    }
    /// Actual namespace/fault and final list-state observations on this retained
    /// domain. A trusted user MMIO writer is still obligated not to restart DMA.
    pub(super) fn verify_rmtfs_source(&self)->Result<(),Error>{
        self.rmtfs_source_scope()?;
        if !self.installed.load(Ordering::Acquire){return Err(Error::AccessDenied)}
        self.healthy()?;master_quiescent(&self.group)
    }
    pub fn attach(&self, _: u16) -> Result<(), Error> {
        Err(Error::NotSupported)
    }
    /// The kernel-owned WLAN copy-engine domain (register_wlan first).
    pub fn new_wlan() -> Result<Self, Error> {
        let index = GROUPS.lock().iter().position(|g| g.master == Master::Wlan).ok_or(Error::NotSupported)?;
        Self::new_platform(index as u64)
    }
    /// The kernel-owned ADSP ASM shared-memory domain (register_adsp_audio first).
    pub fn new_adsp_audio() -> Result<Self, Error> {
        let index = GROUPS.lock().iter().position(|g| g.master == Master::AdspAudio).ok_or(Error::NotSupported)?;
        Self::new_platform(index as u64)
    }
    pub fn new_platform(index: u64) -> Result<Self, Error> {
        let group = GROUPS
            .lock()
            .get(index as usize)
            .cloned()
            .ok_or(Error::NotFound)?;
        if group.master == Master::Ufs && group.failed.load(Ordering::Acquire) {
            return Err(Error::AccessDenied);
        }
        group
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Error::Busy)?;
        let _configuration = CONFIG.lock();
        if releasable(group.master) {
            match adopt(&group) {
                Ok(Some(domain)) => return Ok(domain),
                Ok(None) => {}
                Err(e) => {
                    if !group.failed.load(Ordering::Acquire) {
                        group.busy.store(false, Ordering::Release);
                    }
                    return Err(e);
                }
            }
        }
        let prepared = prepare(&group);
        let (binding, geometry, root, clean) = match prepared {
            Ok(v) => v,
            Err(e) => {
                crate::println!("smmu: {:?} attach prepare refused {e:?}", group.master);
                // An issued Apps namespace operation remains one-shot/pinned.
                if group.master == Master::Ufs && group.attempted.load(Ordering::Acquire) {
                    group.failed.store(true, Ordering::Release);
                } else if !group.failed.load(Ordering::Acquire) {
                    group.busy.store(false, Ordering::Release);
                }
                return Err(e);
            }
        };
        let domain = Self {
            group: group.clone(),
            binding,
            geometry,
            state: Mutex::new(State {
                tables: alloc::vec![root],
                mappings: Vec::new(),
            }),
            clean,
            installed: AtomicBool::new(false),
            trace: Mutex::new(InstallTrace::default()),
        };
        // Publish the exact binding before enabling its IRQ. From this point,
        // every failure pins tables and reserves this group until reboot.
        *group.active.lock() = Some(binding);
        let result = domain.install().and_then(|()| {
            if group.master == Master::Ufs {
                domain.trace.lock().stage = InstallStage::CompletionGuard;
                if group.failed.load(Ordering::Acquire) {
                    return Err(Error::AccessDenied);
                }
                apps_live_custody(&group)?;
                if !domain.owned_namespace_valid() {
                    return Err(Error::AccessDenied);
                }
                if io::read32(binding.cb + 0x58) & 0xc00001fe != 0 {
                    return Err(Error::AccessDenied);
                }
                group
                    .guard
                    .lock()
                    .as_mut()
                    .ok_or(Error::AccessDenied)?
                    .complete_after_healthy_operation()?;
            }
            Ok(())
        });
        if let Err(e) = result {
            if group.master == Master::Ufs || private(group.master) {
                domain.report_install_failure(e);
            }
            crate::println!(
                "smmu: {:?} install context {} refused {e:?}",
                group.master,
                binding.bank
            );
            group.failed.store(true, Ordering::Release);
            return Err(e);
        }
        // Never clear the asynchronous fault latch during publication.
        domain.trace.lock().stage = InstallStage::Complete;
        domain.installed.store(true, Ordering::Release);
        crate::println!(
            "smmu: stream {:#x} mask {:#x}, context {}, 4KiB translated DMA",
            group.scope.stream,
            group.scope.mask,
            binding.bank
        );
        Ok(domain)
    }
    fn install(&self) -> Result<(), Error> {
        let b = self.binding;
        let gr1 = b.base + 4096;
        let root = self.state.lock().tables[0].physical;
        if root >= 1u64 << self.geometry.physical_bits {
            return Err(Error::OutOfRange);
        }
        if private(self.group.master) {
            // Re-read the complete namespace immediately before the first write.
            wlan_namespace_unchanged(&self.group, b.base)?;
        }
        self.trace.lock().stage = InstallStage::Irq;
        crate::irq::enable_iommu_irq(b.irq)?;
        self.trace.lock().stage = InstallStage::PrivateRegisters;
        let cbar = (1 << 16) | (15 << 12) | (3 << 8) | u32::from(b.vmid); // stage1, stage2 bypass only
        io::write32(gr1 + 0x800 + b.bank as u64 * 4, 1); // CBA2R.VA64
        io::write32(gr1 + b.bank as u64 * 4, cbar);
        if private(self.group.master) {
            wlan::configured(b, cbar)?;
        }
        io::write32(
            b.cb + 0x10,
            (7 << 15) | (1 << 4) | self.geometry.output_encoding,
        );
        io::write32(b.cb + 0x30, (1 << 23) | (2 << 12) | 32); // TTBR0 32-bit input, 4KiB, NC table walk, TTBR1 disabled
        io::write64(b.cb + 0x20, root | ((b.asid as u64) << 48));
        io::write64(b.cb + 0x28, (b.asid as u64) << 48);
        io::write32(b.cb + 0x38, 0x44);
        io::write32(b.cb + 0x3c, 0);
        // Apps has already completed initial VMID0-wide TLBIALL before any
        // Domain/table construction. This is only its private ASID maintenance.
        self.trace.lock().stage = InstallStage::FirstAsidFlush;
        self.flush_owned()?;
        // Apps SMMU banks (UFS, WLAN) opt out of the optional broadcast exclusion
        // hint: this Apps SMMU stores ASIDPNE as 0 (UFS7 wrote 000010e7, read
        // 000000e7; wlan-ce-1 refused CB4 the same way). Adreno keeps ASIDPNE=1.
        let control = handoff::SCTLR | if self.group.master == Master::Ufs || private(self.group.master) { 0 } else { 1 << 12 };
        self.trace.lock().stage = InstallStage::SctlrEnable;
        io::write32(b.cb, control);
        let observed = io::read32(b.cb);
        {
            let mut trace = self.trace.lock();
            trace.sctlr = observed;
            trace.reads |= 8;
        }
        if observed != control {
            return Err(Error::AccessDenied);
        }
        if let Some(clean) = &self.clean {
            self.trace.lock().stage = InstallStage::ForeignSnapshot;
            let mut reader = AppsRegisters {
                base: b.base,
                group: &self.group,
            };
            // SAFETY: actual sole CONFIG/power/finite-guard owners are retained;
            // bank3 is the only changed context, all original stream words stay.
            unsafe { clean.verify_before_rebind(&mut reader) }.map_err(handoff_error)?;
            self.trace.lock().stage = InstallStage::RebindGuard;
            apps_live_custody(&self.group)?; // fresh master/guard just before S2CR
            if clean.bank() != b.bank || clean.stream() != b.smr {
                return Err(Error::AccessDenied);
            }
            let s2cr = stream_control(self.group.master, b.bank);
            self.trace.lock().stage = InstallStage::S2crRebind;
            io::write32(b.base + 0xc00 + b.smr as u64 * 4, s2cr);
            device_fence();
            let observed = io::read32(b.base + 0xc00 + b.smr as u64 * 4);
            {
                let mut trace = self.trace.lock();
                trace.s2cr = observed;
                trace.reads |= 16;
            }
            if observed != s2cr {
                return Err(Error::AccessDenied);
            }
            let observed = io::read32(b.base + 0x800 + b.smr as u64 * 4);
            {
                let mut trace = self.trace.lock();
                trace.smr = observed;
                trace.reads |= 32;
            }
            if observed != clean.expected_smr() {
                return Err(Error::AccessDenied);
            }
            // Never invalidate/rewrite SMR5: it stays exact/valid throughout.
        } else {
            let s2cr = stream_control(self.group.master, b.bank);
            io::write32(b.base + 0xc00 + b.smr as u64 * 4, s2cr);
            if io::read32(b.base + 0xc00 + b.smr as u64 * 4) != s2cr {
                return Err(Error::AccessDenied);
            }
            let smr = 1 << 31 | (self.group.scope.mask << 16) | self.group.scope.stream;
            device_fence();
            io::write32(b.base + 0x800 + b.smr as u64 * 4, smr);
            if io::read32(b.base + 0x800 + b.smr as u64 * 4) != smr {
                return Err(Error::AccessDenied);
            }
        }
        self.trace.lock().stage = InstallStage::FinalAsidFlush;
        self.flush_owned()?;
        if private(self.group.master) {
            wlan_only_own_rows_changed(&self.group, b)?;
        }
        Ok(())
    }
    fn report_install_failure(&self, error: Error) {
        let t = *self.trace.lock(); // Cached values only, no diagnostic MMIO.
        crate::println!("smmu: stage {:?} {error:?} cached={:02x}", t.stage, t.reads);
        crate::println!(
            "smmu: mode={:08x} CBAR={:08x} CBA2R={:08x}",
            t.control,
            t.cbar,
            t.cba2r
        );
        crate::println!(
            "smmu: SCTLR={:08x} S2CR={:08x} SMR={:08x}",
            t.sctlr,
            t.s2cr,
            t.smr
        );
        if let Some(clean) = &self.clean {
            crate::println!(
                "smmu: expect CBAR={:08x} CBA2R={:08x}",
                clean.cbar(),
                clean.cba2r()
            );
            crate::println!(
                "smmu: expect SCTLR={:08x} S2CR={:08x}",
                handoff::SCTLR,
                stream_control(self.group.master, self.binding.bank)
            );
        }
        if t.reads & 64 != 0 {
            crate::println!("smmu: last SYNC={:08x}", t.sync);
        }
    }
    fn owned_namespace_valid(&self) -> bool {
        if private(self.group.master) {
            let b = self.binding;
            return io::read32(b.base + 0x1000 + b.bank as u64 * 4) == (1 << 16) | (15 << 12) | (3 << 8) | u32::from(b.vmid)
                && io::read32(b.base + 0x1800 + b.bank as u64 * 4) == 1;
        }
        if self.group.master != Master::Ufs {
            return true;
        }
        let Some(clean) = self.clean.as_ref() else {
            return false;
        };
        if clean.bank() != self.binding.bank || clean.stream() != self.binding.smr {
            return false;
        }
        let control = io::read32(self.binding.base);
        {
            let mut t = self.trace.lock();
            t.control = control;
            t.reads |= 1;
        }
        if control & inventory::FORBIDDEN_CONTROL != 0 {
            return false;
        }
        let cbar = io::read32(self.binding.base + 0x1000 + self.binding.bank as u64 * 4);
        {
            let mut t = self.trace.lock();
            t.cbar = cbar;
            t.reads |= 2;
        }
        if cbar != clean.cbar() {
            return false;
        }
        let cba2r = io::read32(self.binding.base + 0x1800 + self.binding.bank as u64 * 4);
        {
            let mut t = self.trace.lock();
            t.cba2r = cba2r;
            t.reads |= 4;
        }
        cba2r == clean.cba2r()
    }
    /// Read-only fault state of a WLAN domain: its bank's FSR, FAR, FSYNR0/1 and
    /// the global GFSR, GFAR, GFSYNR0/1 (an unmatched stream lands there).
    /// Nothing is cleared, resumed or written.
    pub fn wlan_fault_registers(&self) -> Result<FaultRegisters, Error> {
        if !private(self.group.master) {
            return Err(Error::WrongType);
        }
        power_ready(&self.group)?;
        let (g, cb) = (self.binding.base, self.binding.cb);
        Ok(FaultRegisters {
            bank: self.binding.bank,
            fsr: io::read32(cb + 0x58),
            far: io::read64(cb + 0x60),
            fsynr0: io::read32(cb + 0x68),
            fsynr1: io::read32(cb + 0x6c),
            gfsr: io::read32(g + 0x48),
            gfar: io::read64(g + 0x40),
            gfsynr0: io::read32(g + 0x50),
            gfsynr1: io::read32(g + 0x54),
        })
    }
    fn flush_owned(&self) -> Result<(), Error> {
        if self.group.master == Master::Ufs && self.group.failed.load(Ordering::Acquire) {
            return Err(Error::AccessDenied);
        }
        if !self.owned_namespace_valid() {
            self.group.failed.store(true, Ordering::Release);
            return Err(Error::AccessDenied);
        }
        flush(self.binding, Some(&self.trace))
    }
    fn healthy(&self) -> Result<(), Error> {
        if self.group.failed.load(Ordering::Acquire) {
            return Err(Error::AccessDenied);
        }
        power_ready(&self.group)?;
        if !self.owned_namespace_valid() {
            self.group.failed.store(true, Ordering::Release);
            return Err(Error::AccessDenied);
        }
        if io::read32(self.binding.cb + 0x58) & 0xc00001fe != 0 {
            self.group.failed.store(true, Ordering::Release);
            return Err(Error::AccessDenied);
        }
        Ok(())
    }
    pub fn map(&self, memory: Arc<Memory>, offset: u64, len: u64, iova: u64, flags: u64) -> Result<(), Error> {
        self.healthy()?;
        if len == 0
            || (offset | len | iova) & 4095 != 0
            || iova < PAGE
            || iova.checked_add(len).is_none_or(|v| v > 1 << 32)
            || offset.checked_add(len).is_none_or(|v| v > memory.size())
            || (!memory.is_ram() && !memory.is_dma_noncached())
            || flags & dma::READ == 0
            || flags & !(dma::READ | dma::WRITE | dma::EXECUTE | dma::PRIVILEGED) != 0
            || (self.group.master != Master::AdrenoGpu && flags & (dma::EXECUTE | dma::PRIVILEGED) != 0)
        {
            return Err(Error::InvalidArgs);
        }
        for position in (offset..offset + len).step_by(4096) {
            model::leaf_permissions(
                memory.page_phys((position / 4096) as usize),
                flags & dma::WRITE != 0,
                flags & dma::EXECUTE != 0,
                flags & dma::PRIVILEGED != 0,
                self.geometry.physical_bits,
            )
            .ok_or(Error::OutOfRange)?;
        }
        let mut state = self.state.lock();
        if state
            .mappings
            .iter()
            .any(|m| (iova < m.iova + m.len && iova + len > m.iova) || Arc::ptr_eq(&m._memory, &memory))
        {
            return Err(Error::Busy);
        }
        // Only private, permanently backed allocations can transfer cache
        // ownership. Reject aliases before discarding any cache lines. Whole
        // pages keep each operation inside one bounded non-preempting span.
        if memory.is_dma_noncached() {
            // Kernel-owned NC pool pages never have a cacheable alias. Shared
            // CPU/device header lines require ordering, not WB cache ownership.
            device_fence();
        } else {
            for position in (offset..offset + len).step_by(4096) {
                memory.dma_cache_sync(position, PAGE, dma::sync::CLEAN_INVALIDATE)?;
            }
        }
        state.mappings.try_reserve(1).map_err(|_| Error::NoMemory)?;
        // Allocate all missing tables before publishing a parent descriptor.
        let mut added = Vec::new();
        for key in iova >> 30..=(iova + len - 1) >> 30 {
            if state.table(2, key).is_none() {
                added.push(Table::new(2, key)?);
            }
        }
        for key in iova >> 21..=(iova + len - 1) >> 21 {
            if state.table(3, key).is_none() {
                added.push(Table::new(3, key)?);
            }
        }
        state.tables.try_reserve(added.len()).map_err(|_| Error::NoMemory)?;
        state.tables.extend(added);
        // Pin memory before any PTE can make it reachable by the device.
        state.mappings.push(Mapping { _memory: memory.clone(), iova, len });
        for key in iova >> 30..=(iova + len - 1) >> 30 {
            let child = state.table(2, key).unwrap();
            unsafe {
                state.tables[0].entry(key as usize).write_volatile(child.physical | 3);
            }
        }
        for key in iova >> 21..=(iova + len - 1) >> 21 {
            let parent = state.table(2, key >> 9).unwrap();
            let child = state.table(3, key).unwrap();
            unsafe {
                parent.entry((key & 511) as usize).write_volatile(child.physical | 3);
            }
        }
        for position in (0..len).step_by(4096) {
            let address = iova + position;
            let table = state.table(3, address >> 21).unwrap();
            let physical = memory.page_phys(((offset + position) / 4096) as usize);
            let entry = model::leaf_permissions(
                physical,
                flags & dma::WRITE != 0,
                flags & dma::EXECUTE != 0,
                flags & dma::PRIVILEGED != 0,
                self.geometry.physical_bits,
            )
            .unwrap();
            unsafe {
                table.entry(((address >> 12) & 511) as usize).write_volatile(entry);
            }
        }
        if let Err(e) = state.clean().and_then(|_| self.flush_owned()).and_then(|_| self.healthy()) {
            self.group.failed.store(true, Ordering::Release);
            return Err(e);
        }
        Ok(())
    }
    pub fn unmap(&self, iova: u64, len: u64) -> Result<(), Error> {
        if private(self.group.master) {
            // Copy engines or the ADSP may still own any mapped buffer; nothing is unmapped.
            return Err(Error::Busy);
        }
        self.healthy()?;
        master_quiescent(&self.group)?;
        let mut state = self.state.lock();
        let index = state.mappings.iter().position(|m| m.iova == iova && m.len == len).ok_or(Error::NotFound)?;
        for address in (iova..iova + len).step_by(4096) {
            let table = state.table(3, address >> 21).ok_or(Error::NotFound)?;
            unsafe {
                table.entry(((address >> 12) & 511) as usize).write_volatile(0);
            }
        }
        if let Err(e) = state.clean().and_then(|_| self.flush_owned()).and_then(|_| self.healthy()) {
            self.group.failed.store(true, Ordering::Release);
            return Err(e);
        }
        state.mappings.swap_remove(index);
        Ok(())
    }
}
fn stream_control(master: Master, bank: usize) -> u32 {
    // Preserve incoming GPU CP transaction privilege for explicit privileged
    // control mappings. All data-only devices remain forced-unprivileged.
    (if master == Master::AdrenoGpu { 0 } else { 2 << 24 }) | bank as u32
}
/// Read-only public GR1 metadata for the source-admitted Apps SMMU only.
/// Arm IHI0062D.c §§2.6.2,8.2,9.6.24,10.1: NS NUMCB includes CBAR/CBA2R;
/// GASRAE restricts architected GR0 and GR1 together. The caller has already
/// read valid architected GR0 IDs/control/SMR/S2CR, not peripheral ID aliases.
/// This diagnostic proves no namespace availability and never authorizes DMA.
fn foreign_attributes(
    master: Master,
    geometry: model::Geometry,
    bank: usize,
    id2: u32,
    control: u32,
    mut read: impl FnMut(u64) -> u32,
) -> Option<(u32, u32)> {
    // The physical Apps observation is VMID8. Do not extend this new read
    // scope to Adreno, VMID16, an invisible bank or a guessed secure alias.
    if master != Master::Ufs || bank >= geometry.contexts || id2 & (1 << 15) != 0 || control & (1 << 31) != 0 {
        return None;
    }
    let cbar = read(PAGE + bank as u64 * 4);
    let cba2r = read(PAGE + 0x800 + bank as u64 * 4);
    Some((cbar, cba2r))
}
fn report_namespace_row(row: inventory::Row) {
    match row {
        inventory::Row::Control(value) => crate::println!("ns: sCR0={value:08x}"),
        inventory::Row::Streams { first, last, smr, s2cr } => {
            crate::println!("ns: S{first:02}-{last:02} {smr:08x} {s2cr:08x}")
        }
        inventory::Row::Banks { first, last, cbar, cba2r, sctlr } => {
            crate::println!("ns: B{first:02}-{last:02} {cbar:08x} {cba2r:08x} {sctlr:08x}")
        }
        inventory::Row::Counts(c) => {
            crate::println!("ns: VMID0 enabled={} referenced={}", c.vmid0_enabled, c.vmid0_referenced);
            crate::println!("ns: unreferenced disabled VMID0 S1={}", c.disabled_unreferenced_vmid0_s1);
        }
    }
}
fn namespace_camera_pause() {
    // CPU generic counter only: all SMMU reads are already complete. Actual
    // 19.2MHz timebase is initialized before this diagnostic. A finite poll
    // backstop and the independent18s BootGuard also bound a stopped counter;
    // no watchdog pet, SMMU access or clock/power operation occurs here.
    let bound = crate::time::tick_hz().max(1);
    let start = crate::platform::ticks();
    for _ in 0..2_000_000_000u64 {
        if crate::platform::ticks().wrapping_sub(start) >= bound {
            break;
        }
        core::hint::spin_loop();
    }
}
fn report_foreign_apps_inventory(group: &Group, base: u64) {
    if group.master != Master::Ufs || group.scope.smmu != 0x15000000 || group.scope.smmu_size != 0x80000 {
        return;
    }
    struct ReadOnly(u64);
    impl inventory::ReadRegisters for ReadOnly {
        fn read32(&mut self, offset: u64) -> Result<u32, inventory::Error> {
            Ok(io::read32(self.0 + offset))
        }
    }
    let mut reader = ReadOnly(base);
    // SAFETY: Group admission is fixed Apps15000000+80000 with non-static NS
    // context policy from FDT. Actual power/master-stop and CONFIG are held by
    // prepare. Reader rechecks exact IDs/VMID8 before expanded public reads;
    // only NS-visible45 SCTLR and GR1 pairs, never TTBR/foreignFSR/securealias.
    let snapshots = unsafe {
        inventory::observe(&mut reader).and_then(|first| inventory::observe(&mut reader).map(|second| (first, second)))
    };
    match snapshots {
        Ok((first, second)) => {
            crate::println!("ns: inventory stable={}", first == second);
            crate::println!("ns: page 1; S=SMR/S2CR B=CBAR/CBA2R/SCTLR");
            let mut page = 1;
            let mut camera = inventory::CameraPages::new(report_namespace_row, || {
                namespace_camera_pause();
                page += 1;
                crate::println!("ns: page {page}");
            });
            first.report(|row| camera.row(row));
            if first != second {
                crate::println!("ns: changed rows");
                second.report_changes(&first, |row| camera.row(row));
            }
        }
        Err(error) => crate::println!("ns: inventory refused {error:?}"),
    }
}
fn handoff_error(error: handoff::Error) -> Error {
    match error {
        handoff::Error::Unsupported => Error::NotSupported,
        handoff::Error::Busy => Error::Busy,
        handoff::Error::TimedOut => Error::TimedOut,
        handoff::Error::Fault | handoff::Error::Transport => Error::AccessDenied,
    }
}
fn apps_profile_owner(group: &Group) -> Result<(), Error> {
    if group.master != Master::Ufs
        || group.scope.smmu != 0x15000000
        || group.scope.smmu_size != 0x80000
        || group.scope.stream != 0x100
        || group.scope.mask != 0xf
    {
        return Err(Error::AccessDenied);
    }
    let process = crate::sched::try_current_process().ok_or(Error::AccessDenied)?;
    crate::board::qcom_power::require_ufs_owner(&process)
}
fn apps_live_custody(group: &Group) -> Result<(), Error> {
    apps_profile_owner(group)?;
    master_quiescent(group)?;
    let guard = group.guard.lock();
    let guard = guard.as_ref().ok_or(Error::AccessDenied)?;
    guard.verify_deadline(crate::time::now_ns(), guard.deadline())
}
struct AppsRegisters<'a> {
    base: u64,
    group: &'a Group,
}
impl inventory::ReadRegisters for AppsRegisters<'_> {
    fn read32(&mut self, offset: u64) -> Result<u32, handoff::Error> {
        if offset & 3 != 0 || offset >= 0x80000 {
            return Err(handoff::Error::Unsupported);
        }
        Ok(io::read32(self.base + offset))
    }
}
impl handoff::Registers for AppsRegisters<'_> {
    fn write32(&mut self, offset: u64, value: u32) -> Result<(), handoff::Error> {
        // Only initial maintenance in the source-admitted old bank3/VMID0.
        if value != 0 || ![0x43618, 0x437f0].contains(&offset) {
            return Err(handoff::Error::Unsupported);
        }
        apps_live_custody(self.group).map_err(|error| match error {
            Error::TimedOut => handoff::Error::TimedOut,
            Error::Busy => handoff::Error::Busy,
            _ => handoff::Error::Transport,
        })?;
        io::write32(self.base + offset, value);
        Ok(())
    }
    fn barrier(&mut self) -> Result<(), handoff::Error> {
        device_fence();
        Ok(())
    }
    fn ticks(&mut self) -> u64 {
        crate::platform::ticks()
    }
}
fn prepare_apps(group: &Group, base: u64, geometry: model::Geometry) -> Result<Prepared, Error> {
    apps_profile_owner(group)?;
    let mut io = AppsRegisters { base, group };
    // SAFETY: fixed source/FDT NS Apps aperture, real120 owner/master stop and
    // sole CONFIG held. Full actual bank/stream namespace is observed twice.
    let first = unsafe { handoff::observe(&mut io) }.map_err(handoff_error)?;
    let second = unsafe { handoff::observe(&mut io) }.map_err(handoff_error)?;
    let reservation =
        group.namespace.as_ref().ok_or(Error::AccessDenied)?.lock().reserve(&first, &second).map_err(handoff_error)?;
    // Sticky attempt custody precedes guard/Arc/table allocation and writes.
    // It is distinct from the asynchronous fault latch, which is NEVER cleared
    // to publish a completed Domain. Any returned error poisons the attempt.
    group.attempted.store(true, Ordering::Release);
    *group.guard.lock() = Some(crate::board::borrow_ufs_handoff()?);
    apps_live_custody(group)?;
    // SAFETY: accepted exact MMU500/VMID0 profile; old bank3 is disabled S1/0
    // and remains unchanged. Native writes reverify actual power/master/guard
    // immediately before each618/SYNC operation. Error keeps ticket+ledger.
    let clean = Arc::new(
        unsafe { handoff::initial_invalidate(reservation, &mut io, crate::time::tick_hz()) }.map_err(handoff_error)?,
    );
    *group.clean.lock() = Some(clean.clone());
    let bank = clean.bank();
    let smr = clean.stream();
    let irq = model::context_irq(false, bank).ok_or(Error::NotSupported)?;
    let binding = Binding {
        base,
        cb: base + geometry.context_offset + bank as u64 * PAGE,
        bank,
        smr,
        asid: u32::from(clean.asid()),
        irq,
        vmid: clean.vmid(),
    };
    // Initial namespace cleanliness precedes even private table allocation.
    // Any allocation/cache failure leaves the real Clean+guard in Group.
    let root = Table::new(1, 0)?;
    crate::println!("smmu: Apps VMID0 clean; owned SMR{smr} private CB{bank}");
    Ok((binding, geometry, root, Some(clean)))
}
type Prepared = (Binding, model::Geometry, Table, Option<Arc<handoff::Clean>>);
fn prepare(group: &Group) -> Result<Prepared, Error> {
    if group.master == Master::Ufs {
        apps_profile_owner(group)?;
    }
    master_quiescent(group).map_err(|error| {
        crate::println!("smmu: {:?} master readiness/quiescence refused {error:?}", group.master);
        error
    })?;
    let base = mem::map_mmio(group.scope.smmu, group.scope.smmu_size);
    // These are exactly the four reads previously passed directly to decode.
    // Retain values for bounded diagnostics. The foreign Apps refusal below
    // additionally observes source-qualified public GR1/SCTLR metadata twice;
    // no TTBR/CONTEXTIDR/foreignFSR or secure alias is probed.
    let id0 = io::read32(base + 0x20);
    let id1 = io::read32(base + 0x24);
    let id2 = io::read32(base + 0x28);
    let control = io::read32(base);
    crate::println!(
        "smmu: {:?} base={:x} bytes={:x} stream={:x}",
        group.master,
        group.scope.smmu,
        group.scope.smmu_size,
        group.scope.stream
    );
    crate::println!("smmu: ID0={id0:08x} ID1={id1:08x}");
    crate::println!("smmu: ID2={id2:08x} sCR0={control:08x}");
    let geometry = model::Geometry::decode(id0, id1, id2, control, group.scope.smmu_size).ok_or_else(|| {
        crate::println!("smmu: geometry/global state refused");
        Error::NotSupported
    })?;
    if (group.scope.stream | group.scope.mask) & !geometry.sid_mask != 0 {
        crate::println!("smmu: SID width refused mask={:x}", geometry.sid_mask);
        return Err(Error::NotSupported);
    }
    if group.master == Master::Ufs {
        return prepare_apps(group, base, geometry);
    }
    if private(group.master) {
        return prepare_wlan(group, base, geometry);
    }
    let mut occupied = [false; 64];
    let mut free_smr = None;
    for index in 0..geometry.groups {
        let smr = io::read32(base + 0x800 + index as u64 * 4);
        if smr & (1 << 31) == 0 {
            free_smr.get_or_insert(index);
            continue;
        }
        let sid = smr & 0xffff;
        let mask = (smr >> 16) & 0x7fff;
        if model::overlap(sid, mask, group.scope.stream, group.scope.mask) {
            crate::println!("smmu: foreign overlapping SMR{index}={smr:08x}");
            return Err(Error::Busy);
        }
        let s2cr = io::read32(base + 0xc00 + index as u64 * 4);
        if (s2cr >> 16) & 3 == 0 {
            let cb = (s2cr & 255) as usize;
            if cb >= geometry.contexts {
                crate::println!("smmu: S2CR{index}={s2cr:08x} exceeds {} contexts", geometry.contexts);
                return Err(Error::NotSupported);
            }
            // TLBs can be tagged by ASID+VMID across context banks. Linux's
            // bank-derived ASID allocator assumes ownership/reset of all CBs;
            // it cannot qualify coexistence with unknown firmware ASIDs.
            // Read no foreign TTBR or secure context registers to guess tags.
            let known = GROUPS.lock().iter().any(|g| {
                g.scope.smmu == group.scope.smmu
                    && g.active
                        .lock()
                        .as_ref()
                        .is_some_and(|b| b.smr == index && b.bank == cb && s2cr == stream_control(g.master, cb))
            });
            if !known {
                // Existing public mapping observations only: do not read a
                // foreign CB/TTBR or change policy to obtain more diagnostics.
                crate::println!("smmu: foreign SMR{index}={smr:08x} S2CR={s2cr:08x}");
                crate::println!("smmu: SID={sid:04x} mask={mask:04x} CB={cb}; unknown ASID/VMID, refused");
                if let Some((cbar, cba2r)) =
                    foreign_attributes(group.master, geometry, cb, id2, control, |offset| io::read32(base + offset))
                {
                    crate::println!("smmu: CB{cb} CBAR={cbar:08x} CBA2R={cba2r:08x} VMID8");
                }
                report_foreign_apps_inventory(group, base);
                return Err(Error::Busy);
            }
            occupied[cb] = true;
        }
    }
    let smr = free_smr.ok_or_else(|| {
        crate::println!("smmu: no free SMR");
        Error::NoResources
    })?;
    let candidates = match group.master {
        Master::Ufs | Master::Wlan | Master::AdspAudio | Master::Usb => geometry.stage2..geometry.contexts,
        Master::AdrenoGpu => 0..1,
        Master::AdrenoGmu => 1..2,
    };
    let bank = candidates
        .filter(|&b| b < geometry.contexts && !occupied[b])
        .find(|&b| io::read32(base + geometry.context_offset + b as u64 * PAGE) & 1 == 0)
        .ok_or_else(|| {
            crate::println!("smmu: no inactive owned candidate CB");
            Error::Busy
        })?;
    let irq = model::context_irq(group.master != Master::Ufs, bank).ok_or_else(|| {
        crate::println!("smmu: context {bank} IRQ unavailable");
        Error::NotSupported
    })?;
    let cb = base + geometry.context_offset + bank as u64 * PAGE;
    let fault = io::read32(cb + 0x58);
    if fault & 0xc00001fe != 0 {
        crate::println!("smmu: context {bank} FSR={fault:08x} not clean");
        return Err(Error::Busy);
    }
    let root = Table::new(1, 0).map_err(|error| {
        crate::println!("smmu: root table allocation/cache refused {error:?}");
        error
    })?;
    Ok((Binding { base, cb, bank, smr, asid: bank as u32 + 1, irq, vmid: 0 }, geometry, root, None))
}
/// Read-only Apps SMMU stream query: sCR0 and each valid SMR that matches
/// `stream`, with its S2CR. Only after the Apps/UFS domain is installed (its
/// power and aperture are proven) and under CONFIG; reads the approved
/// SMR/S2CR words only and writes nothing.
pub fn apps_stream_matches(stream: u32) -> Result<(u32, Vec<(usize, u32, u32)>), Error> {
    let group = GROUPS
        .lock()
        .iter()
        .find(|g| g.master == Master::Ufs && g.scope.smmu == 0x15000000)
        .cloned()
        .ok_or(Error::NotSupported)?;
    let _configuration = CONFIG.lock();
    if group.active.lock().is_none() || group.failed.load(Ordering::Acquire) {
        return Err(Error::Busy);
    }
    power_ready(&group)?;
    let base = mem::map_mmio(group.scope.smmu, group.scope.smmu_size);
    let control = io::read32(base);
    let geometry = model::Geometry::decode(
        io::read32(base + 0x20),
        io::read32(base + 0x24),
        io::read32(base + 0x28),
        control,
        group.scope.smmu_size,
    )
    .ok_or(Error::NotSupported)?;
    let mut matches = Vec::new();
    for index in 0..geometry.groups {
        let smr = io::read32(base + 0x800 + index as u64 * 4);
        if smr & (1 << 31) != 0 && model::overlap(smr & 0xffff, (smr >> 16) & 0x7fff, stream, 0) {
            matches.try_reserve(1).map_err(|_| Error::NoMemory)?;
            matches.push((index, smr, io::read32(base + 0xc00 + index as u64 * 4)));
        }
    }
    Ok((control, matches))
}
/// Read-only complete Apps namespace inventory, observed twice: every NS-visible
/// SMR/S2CR and CBAR/CBA2R plus each bank's SCTLR (smmu_inventory::observe; no
/// TTBR, CONTEXTIDR, FSR or secure alias, no write). Printed as lossless ranges
/// in 25-row pages with `pause` between pages, then the VMIDs and the enabled
/// and stream-referenced banks. Only after the Apps/UFS domain is installed
/// (power and aperture proven) and under CONFIG. Returns whether both reads agree.
pub fn apps_inventory_report(mut pause: impl FnMut()) -> Result<bool, Error> {
    let group = GROUPS
        .lock()
        .iter()
        .find(|g| g.master == Master::Ufs && g.scope.smmu == 0x15000000 && g.scope.smmu_size == 0x80000)
        .cloned()
        .ok_or(Error::NotSupported)?;
    let _configuration = CONFIG.lock();
    if group.active.lock().is_none() || group.failed.load(Ordering::Acquire) {
        return Err(Error::Busy);
    }
    power_ready(&group)?;
    struct ReadOnly(u64);
    impl inventory::ReadRegisters for ReadOnly {
        fn read32(&mut self, offset: u64) -> Result<u32, inventory::Error> {
            if offset & 3 != 0 || offset >= 0x80000 {
                return Err(inventory::Error::Unsupported);
            }
            Ok(io::read32(self.0 + offset))
        }
    }
    let mut reader = ReadOnly(mem::map_mmio(group.scope.smmu, group.scope.smmu_size));
    // SAFETY: fixed FDT-admitted Apps 15000000+80000 with the installed UFS
    // domain's power, the caller's finite guard and the sole CONFIG lock held.
    // observe() rechecks exact IDs/control and reads only public NS words.
    let (first, second) = unsafe {
        inventory::observe(&mut reader).and_then(|first| inventory::observe(&mut reader).map(|second| (first, second)))
    }
    .map_err(handoff_error)?;
    crate::println!("ns: inventory stable={}", first == second);
    crate::println!("ns: page 1; S=SMR/S2CR B=CBAR/CBA2R/SCTLR");
    let mut page = 1;
    let mut camera = inventory::CameraPages::new(report_namespace_row, || {
        pause();
        page += 1;
        crate::println!("ns: page {page}");
    });
    first.report(|row| camera.row(row));
    if first != second {
        crate::println!("ns: changed rows");
        second.report_changes(&first, |row| camera.row(row));
    }
    for line in namespace_summary(&first) {
        crate::println!("{line}");
    }
    Ok(first == second)
}
/// Compact use summary of a cached snapshot: banks per CBAR VMID (enabled
/// count), enabled banks, and banks a valid translating stream references.
fn namespace_summary(s: &inventory::Snapshot) -> [alloc::string::String; 3] {
    use core::fmt::Write;
    let mut vmids = alloc::string::String::from("ns: vmid:banks/enabled");
    let mut seen = [false; 256];
    for bank in s.banks {
        let vmid = bank.vmid() as usize;
        if seen[vmid] {
            continue;
        }
        seen[vmid] = true;
        let same = s.banks.iter().filter(|b| b.vmid() as usize == vmid);
        let (total, enabled) = same.fold((0, 0), |(t, e), b| (t + 1, e + usize::from(b.enabled())));
        let _ = write!(vmids, " {vmid:02x}:{total}/{enabled}");
    }
    let mut enabled = alloc::string::String::from("ns: enabled banks");
    for (index, bank) in s.banks.iter().enumerate().filter(|(_, b)| b.enabled()) {
        let _ = write!(enabled, " {index}");
    }
    let mut referenced = alloc::string::String::from("ns: referenced banks");
    let mut marked = [false; inventory::BANKS];
    for stream in s.streams.iter().filter(|st| st.translating()) {
        marked[stream.bank()] = true;
    }
    for (index, _) in marked.iter().enumerate().filter(|(_, m)| **m) {
        let _ = write!(referenced, " {index}");
    }
    [vmids, enabled, referenced]
}
fn flush(binding: Binding, diagnostic: Option<&Mutex<InstallTrace>>) -> Result<(), Error> {
    device_fence();
    io::write32(binding.cb + 0x610, binding.asid);
    io::write32(binding.cb + 0x7f0, 0);
    let start = crate::platform::ticks();
    let bound = (crate::time::tick_hz() / 10).max(1);
    let (last, result) = loop {
        let status = io::read32(binding.cb + 0x7f4);
        if status & 1 == 0 {
            break (status, Ok(()));
        }
        if crate::platform::ticks().wrapping_sub(start) >= bound {
            break (status, Err(Error::TimedOut));
        }
        core::hint::spin_loop();
    };
    if let Some(diagnostic) = diagnostic {
        let mut t = diagnostic.lock();
        t.sync = last;
        t.reads |= 64;
    }
    result?;
    device_fence();
    Ok(())
}
impl Drop for Domain {
    fn drop(&mut self) {
        // A releasable master's installed, unfaulted bank goes back to its group for the next owner, released at once
        // if its master can be shown stopped. CONFIG is free here: every Drop under it follows a failure.
        // The Apps/UFS bank also needs the namespace handoff it was installed from; without it, it is uncertain.
        if releasable(self.group.master)
            && self.installed.load(Ordering::Acquire)
            && !self.group.failed.load(Ordering::Acquire)
            && (self.group.master != Master::Ufs || self.clean.is_some())
        {
            let _configuration = CONFIG.lock();
            let state = core::mem::replace(self.state.get_mut(), State { tables: Vec::new(), mappings: Vec::new() });
            let clean = self.clean.clone();
            let mut retained = Retained { binding: self.binding, geometry: self.geometry, state, released: false, clean };
            let (master, bank) = (self.group.master, self.binding.bank);
            match release(&self.group, &mut retained) {
                Ok(()) => crate::println!("smmu: {master:?} CB{bank} released: its master has stopped; kept for the next owner"),
                Err(e) => crate::println!("smmu: {master:?} CB{bank} kept with its memory ({e:?}); the next owner retries the release"),
            }
            *self.group.retained.lock() = Some(retained);
            if !self.group.failed.load(Ordering::Acquire) {
                self.group.busy.store(false, Ordering::Release);
            }
            return;
        }
        let failed = self.group.failed.swap(true, Ordering::AcqRel);
        let uncertain_apps = self.group.master == Master::Ufs
            && (!self.installed.load(Ordering::Acquire) || failed || self.clean.is_none());
        if !uncertain_apps {
            let state = self.state.get_mut();
            state.clear();
            let _ = state.clean();
        }
        // Never disable SCTLR or invalidate an SMR: unmatched/disabled state
        // may become firmware bypass. Retain the enabled empty context instead.
        if !uncertain_apps && power_ready(&self.group).is_ok() && self.owned_namespace_valid() {
            let _ = flush(self.binding, None);
        }
        let state = core::mem::replace(self.state.get_mut(), State { tables: Vec::new(), mappings: Vec::new() });
        let mut pinned = QUARANTINE.lock();
        if pinned.try_reserve(1).is_ok() {
            pinned.push(state);
        } else {
            core::mem::forget(state);
        }
    }
}
pub fn handle_fault(source: u32) -> bool {
    let groups = GROUPS.lock();
    for group in groups.iter() {
        let Some(binding) = *group.active.lock() else {
            continue;
        };
        if binding.irq != source {
            continue;
        }
        group.failed.store(true, Ordering::Release);
        if power_ready(group).is_err() {
            return true;
        }
        let status = io::read32(binding.cb + 0x58);
        let address = io::read64(binding.cb + 0x60);
        // Leave the fault stalled and the interrupt masked. No resume, global
        // reset or FAULT/BYPASS quirk probe; backing stays pinned until reboot.
        crate::println!("smmu: context {} fault {status:#x}, IOVA {address:#x}; owner pinned", binding.bank);
        return true;
    }
    false
}

fn device_fence() {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    unsafe {
        asm!("dsb sy", options(nostack, preserves_flags));
    }
}
#[cfg(test)]
pub fn test_reset() {
    QUARANTINE.lock().clear();
    GROUPS.lock().clear();
}

#[cfg(test)]
mod foreign_metadata_tests {
    use super::*;
    fn apps() -> model::Geometry {
        model::Geometry::decode(0x4c017e4c, 0x5000002d, 0x5555, 0x002b0406, 0x80000).unwrap()
    }
    #[test]
    fn foreign_metadata_reads_only_two_public_gr1_words_at_visible_boundaries() {
        for bank in [0, 44] {
            let mut reads = Vec::new();
            let raw = foreign_attributes(Master::Ufs, apps(), bank, 0x5555, 0x002b0406, |offset| {
                reads.push(offset);
                offset as u32
            });
            let expected = [0x1000 + bank as u64 * 4, 0x1800 + bank as u64 * 4];
            assert_eq!(reads.as_slice(), expected);
            assert_eq!(raw, Some((expected[0] as u32, expected[1] as u32)));
        }
    }
    #[test]
    fn foreign_metadata_refuses_other_masters_modes_and_invisible_banks_without_reads() {
        for (master, bank, id2, control) in [
            (Master::AdrenoGpu, 0, 0x5555, 0x002b0406),
            (Master::AdrenoGmu, 0, 0x5555, 0x002b0406),
            (Master::Ufs, 45, 0x5555, 0x002b0406),
            (Master::Ufs, usize::MAX, 0x5555, 0x002b0406),
            (Master::Ufs, 0, 0xd555, 0x002b0406),
            (Master::Ufs, 0, 0x5555, 0x802b0406),
        ] {
            assert_eq!(
                foreign_attributes(master, apps(), bank, id2, control, |_| panic!("unqualified GR1 read")),
                None
            );
        }
    }
}
