// SPDX-License-Identifier: GPL-2.0-or-later
//! Bounded T8112/G14 firmware 13.5 handoff observation and ownership transactions.
//!
//! Source: Asahi Linux Contributors' m1n1 cf37927d (hw/asc.py), Aurora fc0a0695
//! (driver.rs, regs.rs, mmu.rs). Exact hashes and the startup/cache contract are
//! recorded in apple-agx/OPERATIONAL.md and uat/OWNERSHIP.md. No RTKit transport
//! or DMA allocation; prepared UAT mutations run only in bounded caller callbacks.
use alloc::format;
use apple_agx::{bootstrap as wire, handoff, uat};
use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};
use dross_abi::{Error, io, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};

const ASC_BASE: u64 = 0x206400000;
const ASC_CONTROL_BYTES: u64 = 4096;
const CPU_CONTROL: u64 = 0x44;
const CPU_STATUS: u64 = 0x48;
const CPU_RUN: u32 = 1 << 4;
const BUDGET_NS: u64 = 1_000_000_000;
const MAX_PAUSES: u32 = 1024;
const MAX_TABLE_PAGES: usize = 64;
const TABLE_PHYSICAL_MASK: u64 = 0x0000_ffff_ffff_c000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Inputs,
    MapViews,
    Authority,
    BeforeStart,
    StartRequested,
    ApInitialized,
    WaitFirmware,
    FirmwareReady,
    TableAdmission,
    Complete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub cpu_control: u32,
    pub cpu_status: u32,
    pub magic_ap: u64,
    pub magic_fw: u64,
    pub lock_ap: u8,
    pub lock_fw: u8,
    pub turn: u32,
    pub current_context: u32,
    pub unknown2: u8,
    pub unknown3: u64,
    pub active_contexts: u32,
    pub context0: [u64; 2],
    pub upper_root: [u64; 8],
    pub under_handoff_lock: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkRejection {
    OutsideGrant,
    AddressWidth,
    ConflictingLevel,
    InvalidLeaf,
    TableLimit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RejectedLink {
    pub parent: u64,
    pub index: u32,
    pub level: u8,
    pub word: u64,
    pub child: u64,
    pub reason: LinkRejection,
}

/// The caller must retain this report and park after a possible ASC start until
/// the supervisor performs a full watchdog reset. No Drop closes/unmaps these
/// views. Borrowed reservations remain machine-pinned; no DMA was allocated here.
#[must_use]
pub struct Preflight {
    pub stage: Stage,
    pub error: Option<Error>,
    pub asc_may_be_running: bool,
    pub handoff_ready: bool,
    pub ap_intent_clear: bool,
    pub table_links_validated: bool,
    pub before: Option<Snapshot>,
    pub after: Option<Snapshot>,
    pub validated_table_pages: u32,
    pub observed_leaves: u32,
    pub rejected_link: Option<RejectedLink>,
    /// Adopting only: links from the granted tables to pages outside the grant, which only the handed-over owned
    /// table pages may be (Uat::adopt checks them against the handoff).
    pub owned_links: [u64; MAX_OWNED_LINKS],
    pub owned_link_count: usize,
    /// Taken by preflight_adopted.
    adopted: bool,
    // Raw handles intentionally have no cleanup side effect. Dropping a Rust
    // value is never treated as hardware quiescence or permission to reclaim.
    retained: [Option<Mapping>; 4],
    authority: Option<Inputs>,
}
impl Preflight {
    fn new() -> Self {
        Self {
            stage: Stage::Inputs,
            error: None,
            asc_may_be_running: false,
            handoff_ready: false,
            ap_intent_clear: false,
            table_links_validated: false,
            before: None,
            after: None,
            validated_table_pages: 0,
            observed_leaves: 0,
            rejected_link: None,
            owned_links: [0; MAX_OWNED_LINKS],
            owned_link_count: 0,
            adopted: false,
            retained: [None; 4],
            authority: None,
        }
    }
    pub fn retained_views(&self) -> usize {
        self.retained.iter().flatten().count()
    }
    fn stage(&mut self, stage: Stage) {
        self.stage = stage;
        println!("agx owner: stage={stage:?}");
    }
    fn views(&self) -> Result<Views, Error> {
        Ok(Views {
            asc: self.retained[0].ok_or(Error::NotFound)?.view,
            ttbs: self.retained[1].ok_or(Error::NotFound)?.view,
            tables: self.retained[2].ok_or(Error::NotFound)?.view,
            handoff: self.retained[3].ok_or(Error::NotFound)?.view,
        })
    }

    /// The preflight does not transfer ownership of any borrowed table page.
    /// Adopted (preflight_adopted): the epoch an earlier run published and handed over (RESTART.md), so context 0,
    /// its active contexts and the owner's upper roots are live; the roots inherited from the bootloader are
    /// entries 0 and 1, as the first run found them.
    pub(crate) fn publication_layout(&self) -> Result<PublicationLayout, Error> {
        if self.error.is_some()
            || self.stage != Stage::Complete
            || !self.handoff_ready
            || !self.table_links_validated
            || !self.ap_intent_clear
        {
            return Err(Error::Busy);
        }
        let mut snapshot = self.after.ok_or(Error::NotFound)?;
        if self.adopted {
            snapshot.upper_root[2..].fill(0);
        } else if snapshot.context0 != [0, 0]
            || snapshot.active_contexts != 0
            || snapshot.upper_root[2..].iter().any(|word| *word != 0)
        {
            return Err(Error::Busy);
        }
        let inputs = self.authority.ok_or(Error::NotFound)?;
        Ok(PublicationLayout {
            ttbs_base: inputs.spans[0].base,
            ttbs_size: inputs.spans[0].size,
            root_base: inputs.spans[1].base,
            root_size: inputs.spans[1].size,
            inherited: snapshot.upper_root,
            dma: inputs._dma,
            maintenance: inputs.maintenance,
        })
    }

    /// The callback must only perform its already-prepared bounded publication:
    /// no allocation, protocol waits or logging while the peer lock is held.
    pub(crate) fn under_handoff_lock<T>(
        &self,
        action: impl FnOnce(Snapshot) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let layout = self.publication_layout()?;
        let views = self.views()?;
        let mut budget = Budget::new()?;
        let guard = lock(views.handoff, &mut budget)?;
        let observed = snapshot(views, true)?;
        if observed.magic_ap != handoff::PPL_MAGIC
            || observed.magic_fw != handoff::PPL_MAGIC
            || !matches!(observed.current_context, 0 | u32::MAX)
            || observed.upper_root != layout.inherited
            || observed.context0 != [0, 0]
            || observed.active_contexts != 0
        {
            return Err(Error::Busy);
        }
        budget.check()?;
        let result = action(observed)?;
        budget.check()?;
        drop(guard);
        Ok(result)
    }

    /// Admit only the already-owned kernel publication while binding the first
    /// execution slot. No borrowed word is adopted from an unexpected snapshot.
    pub(crate) fn under_execution_handoff_lock<T>(
        &self,
        expected_root: [u64; 8],
        expected_context0: [u64; 2],
        action: impl FnOnce() -> Result<T, Error>,
    ) -> Result<T, Error> {
        let layout = self.publication_layout()?;
        if expected_root[..2] != layout.inherited[..2]
            || expected_root[2] == 0
            || expected_root[3..] != layout.inherited[3..]
            || expected_context0[0] == 0
            || expected_context0[1] == 0
        {
            return Err(Error::Busy);
        }
        let views = self.views()?;
        let mut budget = Budget::new()?;
        let guard = lock(views.handoff, &mut budget)?;
        let observed = snapshot(views, true)?;
        if observed.magic_ap != handoff::PPL_MAGIC
            || observed.magic_fw != handoff::PPL_MAGIC
            || !matches!(observed.current_context, 0 | u32::MAX)
            || observed.upper_root != expected_root
            || observed.context0 != expected_context0
            || observed.active_contexts != 1
        {
            return Err(Error::Busy);
        }
        budget.check()?;
        let result = action()?;
        budget.check()?;
        drop(guard);
        Ok(result)
    }

    /// Serialize a prepared mutation against the firmware using our complete
    /// ownership ledger. Expected words are never learned from the live TTBAT.
    /// The callback must not allocate, wait for protocols, or log under this lock.
    pub(crate) fn under_owned_handoff<T>(
        &self,
        expected_root: [u64; 8],
        expected_ttbat: [u64; 128],
        action: impl FnOnce(Snapshot) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let layout = self.publication_layout()?;
        if expected_root[..2] != layout.inherited[..2]
            || expected_root[2] == 0
            || expected_root[3..] != layout.inherited[3..]
            || expected_ttbat[0] == 0
            || expected_ttbat[1] == 0
            || (1..64).any(|slot| expected_ttbat[slot * 2 + 1] != 0)
        {
            return Err(Error::AccessDenied);
        }
        let views = self.views()?;
        let mut budget = Budget::new()?;
        let guard = lock(views.handoff, &mut budget)?;
        let observed = snapshot(views, true)?;
        if observed.magic_ap != handoff::PPL_MAGIC
            || observed.magic_fw != handoff::PPL_MAGIC
            || !(observed.current_context < 64 || observed.current_context == u32::MAX)
            || observed.upper_root != expected_root
        {
            return Err(Error::Busy);
        }
        for (index, expected) in expected_ttbat.into_iter().enumerate() {
            if views.ttbs.read64(index as u64 * 8)? != expected {
                return Err(Error::Busy);
            }
        }
        budget.check()?;
        let result = action(observed)?;
        budget.check()?;
        drop(guard);
        Ok(result)
    }

    /// A stable owned slot lease must cover this call and the whole firmware
    /// request. This does not acquire the AP peer lock or wait for firmware.
    pub(crate) fn flush_record(&self, slot: u8) -> Result<FlushSnapshot, Error> {
        self.publication_layout()?;
        read_flush(self.views()?.handoff, slot)
    }

    /// Publish address/length before state=1, matching G14 HandoffFlush. The
    /// caller has already downgraded cached PTEs and invalidated translations.
    pub(crate) fn arm_flush(&self, slot: u8, range: uat::PageRange) -> Result<(), Error> {
        self.publication_layout()?;
        arm_flush_view(self.views()?.handoff, slot, range)
    }

    /// Ring consumption alone is insufficient: check firmware's exact range
    /// and state=2 before acknowledging it. Errors leave the record untouched.
    pub(crate) fn finish_flush(&self, slot: u8, range: uat::PageRange) -> Result<(), Error> {
        self.publication_layout()?;
        finish_flush_view(self.views()?.handoff, slot, range)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FlushSnapshot {
    pub state: u64,
    pub address: u64,
    pub bytes: u64,
}
fn flush_offset(slot: u8) -> Result<u64, Error> {
    if !(1..=64).contains(&slot) {
        return Err(Error::OutOfRange);
    }
    Ok((handoff::FLUSH_BASE + slot as usize * handoff::FLUSH_BYTES) as u64)
}
fn read_flush(view: View, slot: u8) -> Result<FlushSnapshot, Error> {
    let at = flush_offset(slot)?;
    Ok(FlushSnapshot {
        state: view.read64(at)?,
        address: view.read64(at + 8)?,
        bytes: view.read64(at + 16)?,
    })
}
fn arm_flush_view(view: View, slot: u8, range: uat::PageRange) -> Result<(), Error> {
    let at = flush_offset(slot)?;
    if range.pages() > u16::MAX as u64 || (slot == 64) != (range.start().indices()[0] == 1) {
        return Err(Error::InvalidArgs);
    }
    if read_flush(view, slot)?.state != 0 {
        return Err(Error::Busy);
    }
    view.write64(at + 8, range.start().canonical())?;
    view.write64(at + 16, range.size())?;
    io::device_fence();
    view.write64(at, 1)?;
    io::device_fence();
    Ok(())
}
fn finish_flush_view(view: View, slot: u8, range: uat::PageRange) -> Result<(), Error> {
    if read_flush(view, slot)?
        != (FlushSnapshot {
            state: 2,
            address: range.start().canonical(),
            bytes: range.size(),
        })
    {
        return Err(Error::Busy);
    }
    view.write64(flush_offset(slot)?, 0)?;
    io::device_fence();
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PublicationLayout {
    pub ttbs_base: u64,
    pub ttbs_size: u64,
    pub root_base: u64,
    pub root_size: u64,
    pub inherited: [u64; 8],
    pub dma: Handle,
    pub maintenance: Handle,
}

#[derive(Clone, Copy, Debug)]
struct Span {
    base: u64,
    size: u64,
}
impl Span {
    fn end(self) -> u64 {
        self.base + self.size
    }
    fn contains_page(self, physical: u64) -> bool {
        physical % uat::PAGE_SIZE == 0
            && physical >= self.base
            && physical
                .checked_add(uat::PAGE_SIZE)
                .is_some_and(|end| end <= self.end())
    }
}

#[derive(Clone, Copy, Debug)]
struct Inputs {
    asc: Handle,
    live: [Handle; 3],
    spans: [Span; 3],
    // Retain these authorities without allocating or reclaiming any DMA.
    _dma: Handle,
    maintenance: Handle,
}
impl Inputs {
    fn read(b: &Bootstrap) -> Result<Self, Error> {
        if !cfg!(target_arch = "aarch64")
            || b.value_u64("chip") != Some(0x8112)
            || b.value_u64("firmware-major") != Some(13)
            || b.value_u64("firmware-minor") != Some(5)
            || b.value_u64("firmware-patch") != Some(0)
        {
            return Err(Error::NotSupported);
        }
        let mut all = [Span { base: 0, size: 0 }; 6];
        for (index, name) in [
            "ttbs",
            "pagetables",
            "handoff",
            "hw-cal-a",
            "hw-cal-b",
            "globals",
        ]
        .iter()
        .enumerate()
        {
            let base = b
                .value_u64(&format!("{name}-base"))
                .ok_or(Error::InvalidArgs)?;
            let size = b
                .value_u64(&format!("{name}-size"))
                .ok_or(Error::InvalidArgs)?;
            let used = b
                .value_u64(&format!("{name}-used"))
                .ok_or(Error::InvalidArgs)?;
            let end = base.checked_add(size).ok_or(Error::OutOfRange)?;
            if base == 0
                || size == 0
                || size > 1 << 20
                || (base | size) % uat::PAGE_SIZE != 0
                || end > 1 << 40
                || all[..index]
                    .iter()
                    .any(|old| base < old.end() && end > old.base)
            {
                return Err(Error::InvalidArgs);
            }
            let expected = match index {
                0..=2 => size,
                3 => wire::HW_CAL_A_BYTES as u64,
                4 => wire::HW_CAL_B_BYTES as u64,
                _ => wire::GLOBALS_BYTES as u64,
            };
            if used != expected || used > size {
                return Err(Error::InvalidArgs);
            }
            all[index] = Span { base, size };
        }
        if all[0].size < uat::CONTEXT_TABLE_BYTES as u64
            || all[1].size < uat::PAGE_SIZE
            || all[2].size < handoff::REGION_BYTES as u64
        {
            return Err(Error::OutOfRange);
        }
        let asc_size = b.value_u64("asc-size").ok_or(Error::InvalidArgs)?;
        if b.value_u64("asc-base") != Some(ASC_BASE)
            || asc_size < ASC_CONTROL_BYTES
            || asc_size > 0x40000
            || asc_size % 4096 != 0
        {
            return Err(Error::InvalidArgs);
        }
        let live = [
            b.handle("ttbs-live").ok_or(Error::NotFound)?,
            b.handle("pagetables-live").ok_or(Error::NotFound)?,
            b.handle("handoff-live").ok_or(Error::NotFound)?,
        ];
        if live.iter().any(|handle| handle.0 == 0)
            || live[0] == live[1]
            || live[0] == live[2]
            || live[1] == live[2]
        {
            return Err(Error::BadHandle);
        }
        Ok(Self {
            asc: b.handle("asc").ok_or(Error::NotFound)?,
            live,
            spans: [all[0], all[1], all[2]],
            _dma: b.handle("dma").ok_or(Error::NotFound)?,
            maintenance: b.handle("translation-maintenance").ok_or(Error::NotFound)?,
        })
    }
}

#[derive(Clone, Copy)]
struct View {
    span: Span,
    at: u64,
    writable: bool,
}
impl View {
    fn address(self, offset: u64, width: u64) -> Result<u64, Error> {
        if offset % width != 0
            || offset
                .checked_add(width)
                .is_none_or(|end| end > self.span.size)
        {
            return Err(Error::OutOfRange);
        }
        self.at.checked_add(offset).ok_or(Error::OutOfRange)
    }
    fn read64(self, offset: u64) -> Result<u64, Error> {
        let address = self.address(offset, 8)?;
        // SAFETY: readable mapped Normal WB memory, naturally aligned and
        // retained for this probe. A scalar aligned AArch64 load is atomic;
        // volatile access does not impose Atomic::from_ptr's write permission.
        let value = unsafe { (address as *const u64).read_volatile() };
        io::dma_acquire();
        Ok(value)
    }
    fn read32(self, offset: u64) -> Result<u32, Error> {
        let address = self.address(offset, 4)?;
        // SAFETY: as read64, with this field's aligned u32 width.
        let value = unsafe { (address as *const u32).read_volatile() };
        io::dma_acquire();
        Ok(value)
    }
    fn read8(self, offset: u64) -> Result<u8, Error> {
        let address = self.address(offset, 1)?;
        // SAFETY: as read64; byte flags have no further alignment requirement.
        let value = unsafe { (address as *const u8).read_volatile() };
        io::dma_acquire();
        Ok(value)
    }
    fn write64(self, offset: u64, value: u64) -> Result<(), Error> {
        if !self.writable {
            return Err(Error::AccessDenied);
        }
        let address = self.address(offset, 8)?;
        // SAFETY: this mapped view additionally permits writes; only AP-owned
        // documented handoff fields are passed to this method.
        unsafe { AtomicU64::from_ptr(address as *mut u64) }.store(value, Ordering::Release);
        Ok(())
    }
    fn write32(self, offset: u64, value: u32) -> Result<(), Error> {
        if !self.writable {
            return Err(Error::AccessDenied);
        }
        let address = self.address(offset, 4)?;
        // SAFETY: as write64, with the field's u32 width.
        unsafe { AtomicU32::from_ptr(address as *mut u32) }.store(value, Ordering::Release);
        Ok(())
    }
    fn write8(self, offset: u64, value: u8) -> Result<(), Error> {
        if !self.writable {
            return Err(Error::AccessDenied);
        }
        let address = self.address(offset, 1)?;
        // SAFETY: as write64, with the field's byte width.
        unsafe { AtomicU8::from_ptr(address as *mut u8) }.store(value, Ordering::Release);
        Ok(())
    }
}
#[derive(Clone, Copy)]
struct Mapping {
    _memory: Handle,
    view: View,
}
fn map(memory: Handle, span: Span, writable: bool) -> Result<Mapping, Error> {
    if sys::mem_size(memory)? != span.size {
        return Err(Error::InvalidArgs);
    }
    let at = sys::vm_map(
        memory,
        0,
        span.size,
        0,
        vm::READ | if writable { vm::WRITE } else { 0 },
    )?;
    if at == 0 || at % 4096 != 0 {
        return Err(Error::InvalidArgs);
    }
    Ok(Mapping {
        _memory: memory,
        view: View { span, at, writable },
    })
}
#[derive(Clone, Copy)]
struct Views {
    asc: View,
    ttbs: View,
    tables: View,
    handoff: View,
}

struct Budget {
    deadline: u64,
    pauses: u32,
}
impl Budget {
    fn new() -> Result<Self, Error> {
        Ok(Self {
            deadline: sys::clock()
                .checked_add(BUDGET_NS)
                .ok_or(Error::OutOfRange)?,
            pauses: MAX_PAUSES,
        })
    }
    fn check_at(&self, now: u64) -> Result<(), Error> {
        if now >= self.deadline || self.pauses == 0 {
            Err(Error::TimedOut)
        } else {
            Ok(())
        }
    }
    fn check(&self) -> Result<(), Error> {
        self.check_at(sys::clock())
    }
    fn pause(&mut self) -> Result<(), Error> {
        let now = sys::clock();
        self.check_at(now)?;
        self.pauses -= 1;
        let until = now.saturating_add(1_000_000).min(self.deadline);
        let word = AtomicU32::new(0);
        // One bounded park, without thread::sleep's retry loop. A broken clock
        // still cannot create an unlimited number of retries.
        match sys::park(&word, 0, until) {
            Ok(()) | Err(Error::TimedOut) | Err(Error::ShouldWait) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

struct HandoffGuard {
    view: View,
}
impl Drop for HandoffGuard {
    fn drop(&mut self) {
        let _ = self.view.write32(handoff::TURN as u64, 1);
        let _ = self.view.write8(handoff::LOCK_AP as u64, 0);
        io::device_fence();
    }
}
fn lock(view: View, budget: &mut Budget) -> Result<HandoffGuard, Error> {
    budget.check()?;
    if view.read8(handoff::LOCK_AP as u64)? != 0 {
        return Err(Error::Busy);
    }
    view.write8(handoff::LOCK_AP as u64, 1)?;
    io::device_fence();
    let attempt = (|| {
        loop {
            budget.check()?;
            match view.read8(handoff::LOCK_FW as u64)? {
                0 => {
                    io::device_fence();
                    return Ok(());
                }
                1 => {}
                _ => return Err(Error::InvalidArgs),
            }
            match view.read32(handoff::TURN as u64)? {
                0 => budget.pause()?,
                1 => {
                    view.write8(handoff::LOCK_AP as u64, 0)?;
                    io::device_fence();
                    loop {
                        budget.check()?;
                        match view.read32(handoff::TURN as u64)? {
                            0 => break,
                            1 => budget.pause()?,
                            _ => return Err(Error::InvalidArgs),
                        }
                    }
                    view.write8(handoff::LOCK_AP as u64, 1)?;
                    io::device_fence();
                }
                _ => return Err(Error::InvalidArgs),
            }
        }
    })();
    if let Err(error) = attempt {
        let _ = view.write8(handoff::LOCK_AP as u64, 0);
        io::device_fence();
        return Err(error);
    }
    Ok(HandoffGuard { view })
}

fn snapshot(views: Views, under_handoff_lock: bool) -> Result<Snapshot, Error> {
    io::device_fence();
    let mut roots = [0; 8];
    for (index, value) in roots.iter_mut().enumerate() {
        *value = views.tables.read64(index as u64 * 8)?;
    }
    let mut active_contexts = 0;
    let mut context0 = [0; 2];
    for index in 0..uat::CONTEXTS as u64 {
        let pair = [
            views.ttbs.read64(index * 16)?,
            views.ttbs.read64(index * 16 + 8)?,
        ];
        if pair != [0, 0] {
            active_contexts += 1;
        }
        if index == 0 {
            context0 = pair;
        }
    }
    let h = views.handoff;
    Ok(Snapshot {
        cpu_control: io::read32(views.asc.at + CPU_CONTROL),
        cpu_status: io::read32(views.asc.at + CPU_STATUS),
        magic_ap: h.read64(handoff::MAGIC_AP as u64)?,
        magic_fw: h.read64(handoff::MAGIC_FW as u64)?,
        lock_ap: h.read8(handoff::LOCK_AP as u64)?,
        lock_fw: h.read8(handoff::LOCK_FW as u64)?,
        turn: h.read32(handoff::TURN as u64)?,
        current_context: h.read32(handoff::CURRENT_CONTEXT as u64)?,
        unknown2: h.read8(handoff::UNK2 as u64)?,
        unknown3: h.read64(handoff::UNK3 as u64)?,
        active_contexts,
        context0,
        upper_root: roots,
        under_handoff_lock,
    })
}
fn log_snapshot(name: &str, snapshot: Snapshot) {
    println!(
        "agx owner: {name} cpu-control={:#x} cpu-status={:#x} ap={:#x} fw={:#x} ap-lock={} fw-lock={} turn={} current={} under-lock={}",
        snapshot.cpu_control,
        snapshot.cpu_status,
        snapshot.magic_ap,
        snapshot.magic_fw,
        snapshot.lock_ap,
        snapshot.lock_fw,
        snapshot.turn,
        snapshot.current_context,
        snapshot.under_handoff_lock
    );
    println!(
        "agx owner: {name} active-contexts={} context0={:x?} upper-root={:x?}",
        snapshot.active_contexts, snapshot.context0, snapshot.upper_root
    );
}
/// For a restarted owner: the flush slots an earlier run used keep their last request (a cache flush, state 1,
/// or an unmap, state 2), since completion is tracked through the firmware's ring rather than by clearing the slot.
/// The earlier run handed over only with no retirement in progress, so none of them is pending; only a word no
/// owner writes refuses the epoch.
fn settled_flush_records(view: View) -> Result<(), Error> {
    for index in 0..handoff::FLUSH_SLOTS {
        let offset = handoff::FLUSH_BASE + index * handoff::FLUSH_BYTES;
        if view.read64(offset as u64)? > 2 {
            return Err(Error::Busy);
        }
    }
    Ok(())
}
fn empty_flush_records(view: View) -> Result<(), Error> {
    for index in 0..handoff::FLUSH_SLOTS {
        let offset = handoff::FLUSH_BASE + index * handoff::FLUSH_BYTES;
        for field in [0, 8, 16] {
            if view.read64((offset + field) as u64)? != 0 {
                return Err(Error::Busy);
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct TableNode {
    physical: u64,
    level: u8,
}
/// Most links from the granted tables into the owner's own table pages that an adopting start takes.
pub const MAX_OWNED_LINKS: usize = 16;
/// `adopt`: an earlier run linked its own table pages into the granted ones, so a link outside the grant is
/// recorded, not followed, for Uat::adopt to match against the pages handed over. Fresh, any is refused.
fn validate_tables(view: View, budget: &Budget, report: &mut Preflight, adopt: bool) -> Result<(), Error> {
    let mut nodes = [TableNode {
        physical: 0,
        level: 0,
    }; MAX_TABLE_PAGES];
    nodes[0] = TableNode {
        physical: view.span.base,
        level: 1,
    };
    let (mut cursor, mut count) = (0, 1);
    while cursor < count {
        let node = nodes[cursor];
        budget.check()?;
        let entries = if node.level == 1 {
            8
        } else {
            uat::TABLE_ENTRIES
        };
        let page_offset = node.physical - view.span.base;
        for index in 0..entries {
            if index % 64 == 0 {
                budget.check()?;
            }
            let word = view.read64(page_offset + index as u64 * 8)?;
            if word & 1 == 0 {
                continue;
            }
            let child = word & TABLE_PHYSICAL_MASK;
            let reject = |reason| RejectedLink {
                parent: node.physical,
                index: index as u32,
                level: node.level,
                word,
                child,
                reason,
            };
            if node.level == 3 {
                if word & 2 == 0 {
                    report.rejected_link = Some(reject(LinkRejection::InvalidLeaf));
                    return Err(Error::NotSupported);
                }
                report.observed_leaves += 1;
                continue;
            }
            if word & 2 == 0 {
                // A block is a leaf, not a table pointer or a memory grant.
                report.observed_leaves += 1;
                continue;
            }
            if child >= 1 << 40 {
                report.rejected_link = Some(reject(LinkRejection::AddressWidth));
                return Err(Error::OutOfRange);
            }
            // No allocation exists in this probe. Only the granted pagetables
            // reservation may be followed; TTBS/handoff are not table custody.
            if !view.span.contains_page(child) {
                if adopt && report.owned_link_count < MAX_OWNED_LINKS {
                    report.owned_links[report.owned_link_count] = child;
                    report.owned_link_count += 1;
                    continue;
                }
                report.rejected_link = Some(reject(LinkRejection::OutsideGrant));
                return Err(Error::AccessDenied);
            }
            if let Some(existing) = nodes[..count].iter().find(|old| old.physical == child) {
                if existing.level != node.level + 1 {
                    report.rejected_link = Some(reject(LinkRejection::ConflictingLevel));
                    return Err(Error::InvalidArgs);
                }
                continue;
            }
            if count == nodes.len() {
                report.rejected_link = Some(reject(LinkRejection::TableLimit));
                return Err(Error::NoResources);
            }
            nodes[count] = TableNode {
                physical: child,
                level: node.level + 1,
            };
            count += 1;
        }
        cursor += 1;
        report.validated_table_pages = cursor as u32;
    }
    Ok(())
}

/// `adopt`: the owner restarted (RESTART.md), so the firmware an earlier run started must still be running
/// with its handoff live; nothing is started.
fn run(b: &Bootstrap, report: &mut Preflight, adopt: bool) -> Result<(), Error> {
    let inputs = Inputs::read(b)?;
    report.authority = Some(inputs);
    report.stage(Stage::MapViews);
    let asc_memory = sys::mem_physical(inputs.asc, ASC_BASE, ASC_CONTROL_BYTES)?;
    report.retained[0] = Some(map(
        asc_memory,
        Span {
            base: ASC_BASE,
            size: ASC_CONTROL_BYTES,
        },
        true,
    )?);
    for index in 0..3 {
        // Memory capabilities carry the kernel's WB policy. Read-only table
        // views prevent accidental root writes; only handoff needs CPU writes.
        report.retained[index + 1] =
            Some(map(inputs.live[index], inputs.spans[index], index == 2)?);
    }
    let views = report.views()?;
    report.stage(Stage::Authority);
    sys::device_translation_invalidate(inputs.maintenance)?;
    report.stage(Stage::BeforeStart);
    let before = snapshot(views, false)?;
    report.before = Some(before);
    log_snapshot("before", before);
    if adopt {
        if before.cpu_control & CPU_RUN == 0
            || before.magic_ap != handoff::PPL_MAGIC
            || before.magic_fw != handoff::PPL_MAGIC
        {
            return Err(Error::Busy);
        }
        report.asc_may_be_running = true;
        let budget = Budget::new()?;
        let mut waiting = Budget::new()?;
        let guard = lock(views.handoff, &mut waiting)?;
        admit_tables(views, &budget, report, true)?;
        drop(guard);
        report.stage(Stage::Complete);
        return Ok(());
    }
    // This probe admits only a fresh AP handoff. Unknown prior state is retained
    // for supervisor reset, never overwritten as a shortcut to initialization.
    if before.cpu_control & CPU_RUN != 0
        || before.cpu_status & 1 != 0
        || before.magic_ap != 0
        || before.magic_fw != 0
        || before.lock_ap != 0
        || before.lock_fw != 0
        || before.turn != 0
        || before.current_context != 0
        || before.unknown2 != 0
        || before.unknown3 != 0
        || before.active_contexts != 0
    {
        report.asc_may_be_running = true;
        return Err(Error::Busy);
    }
    if let Err(error) = empty_flush_records(views.handoff) {
        report.asc_may_be_running = true;
        return Err(error);
    }
    let mut budget = Budget::new()?;
    report.stage(Stage::StartRequested);
    report.asc_may_be_running = true;
    budget.check()?;
    // Source-exact ASC read/modify/set. Preserve all unrelated control bits.
    let control = io::read32(views.asc.at + CPU_CONTROL);
    if control & CPU_RUN != 0 {
        return Err(Error::Busy);
    }
    io::write32(views.asc.at + CPU_CONTROL, control | CPU_RUN);
    io::device_fence();
    if io::read32(views.asc.at + CPU_CONTROL) & CPU_RUN == 0 {
        return Err(Error::Busy);
    }
    budget.check()?;
    let h = views.handoff;
    h.write64(handoff::MAGIC_AP as u64, handoff::PPL_MAGIC)?;
    h.write32(handoff::CURRENT_CONTEXT as u64, 0)?;
    h.write8(handoff::UNK2 as u64, 0)?;
    h.write64(handoff::UNK3 as u64, 0)?;
    io::device_fence();
    report.stage(Stage::ApInitialized);
    report.stage(Stage::WaitFirmware);
    loop {
        let guard = lock(h, &mut budget)?;
        if h.read64(handoff::MAGIC_FW as u64)? == handoff::PPL_MAGIC {
            admit_tables(views, &budget, report, false)?;
            drop(guard);
            report.stage(Stage::Complete);
            return Ok(());
        }
        drop(guard);
        budget.pause()?;
    }
}

/// With the handoff lock held and the firmware ready: its tables are validated and must not change meanwhile.
/// No logging while holding the peer's lock.
fn admit_tables(views: Views, budget: &Budget, report: &mut Preflight, adopt: bool) -> Result<(), Error> {
    let h = views.handoff;
    report.handoff_ready = true;
    report.stage = Stage::FirmwareReady;
    report.after = Some(snapshot(views, true)?);
    if adopt {
        settled_flush_records(h)?;
    } else {
        empty_flush_records(h)?;
    }
    report.stage = Stage::TableAdmission;
    validate_tables(views.tables, budget, report, adopt)?;
    let after = snapshot(views, true)?;
    budget.check()?;
    let earlier = report.after.unwrap();
    report.after = Some(after);
    if earlier.upper_root != after.upper_root
        || earlier.context0 != after.context0
        || earlier.active_contexts != after.active_contexts
        || after.magic_ap != handoff::PPL_MAGIC
        || after.magic_fw != handoff::PPL_MAGIC
    {
        return Err(Error::Busy);
    }
    report.table_links_validated = true;
    Ok(())
}

/// Consumes no bootstrap handles and allocates no DMA. The caller retains the
/// hardware Bootstrap and this report; an ASC control attempt always requires
/// supervisor watchdog reset, regardless of whether handoff/table admission passed.
pub fn preflight(b: &Bootstrap) -> Preflight {
    checked(b, false)
}
/// Preflight for a restarted owner (RESTART.md): the same views and table admission, on firmware that an
/// earlier run started and handed over. Refuses an ASC that is not running with its handoff live.
pub fn preflight_adopted(b: &Bootstrap) -> Preflight {
    checked(b, true)
}
fn checked(b: &Bootstrap, adopt: bool) -> Preflight {
    let mut report = Preflight::new();
    report.adopted = adopt;
    if let Err(error) = run(b, &mut report, adopt) {
        report.error = Some(error);
    }
    if report.after.is_none() && report.asc_may_be_running {
        if let Ok(views) = report.views() {
            report.after = snapshot(views, false).ok();
        }
    }
    if let Some(after) = report.after {
        log_snapshot("after", after);
    }
    if let Ok(views) = report.views() {
        report.ap_intent_clear = views.handoff.read8(handoff::LOCK_AP as u64) == Ok(0);
    }
    if let Some(link) = report.rejected_link {
        println!("agx owner: rejected-link={link:x?}");
    }
    println!(
        "agx owner: stage={:?} error={:?} asc-may-run={} handoff-ready={} ap-intent-clear={} table-links-valid={} table-pages={} leaves={} retained-views={}",
        report.stage,
        report.error,
        report.asc_may_be_running,
        report.handoff_ready,
        report.ap_intent_clear,
        report.table_links_validated,
        report.validated_table_pages,
        report.observed_leaves,
        report.retained_views()
    );
    println!(
        "agx owner: roots preserved; no UAT publication, RTKit boot, submission or stop proof"
    );
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};

    fn memory(pages: usize) -> (Vec<u64>, View) {
        let mut bytes = vec![0u64; pages * uat::TABLE_ENTRIES];
        let view = View {
            span: Span {
                base: 0x810000000,
                size: pages as u64 * uat::PAGE_SIZE,
            },
            at: bytes.as_mut_ptr() as u64,
            writable: true,
        };
        (bytes, view)
    }
    #[test]
    fn live_flush_records_keep_other_slots_and_refuse_unproved_completion() {
        let (mut data, view) = memory(1);
        data.fill(0x123456789abcdef0);
        let at = flush_offset(63).unwrap() as usize / 8;
        data[at] = 0;
        let before = data.clone();
        let range = uat::PageRange::new(uat::GpuVa::new(0x3000000000).unwrap(), 2 * uat::PAGE_SIZE)
            .unwrap();
        arm_flush_view(view, 63, range).unwrap();
        assert_eq!(
            read_flush(view, 63),
            Ok(FlushSnapshot {
                state: 1,
                address: 0x3000000000,
                bytes: 2 * uat::PAGE_SIZE
            })
        );
        for index in 0..data.len() {
            if !(at..at + 3).contains(&index) {
                assert_eq!(data[index], before[index]);
            }
        }
        assert_eq!(arm_flush_view(view, 63, range), Err(Error::Busy));
        assert_eq!(finish_flush_view(view, 63, range), Err(Error::Busy));
        assert_eq!(data[at], 1);
        data[at] = 2;
        data[at + 2] += uat::PAGE_SIZE;
        assert_eq!(finish_flush_view(view, 63, range), Err(Error::Busy));
        assert_eq!(data[at], 2);
        data[at + 2] = range.size();
        finish_flush_view(view, 63, range).unwrap();
        assert_eq!(data[at], 0);
        assert_eq!(data[at + 1], range.start().canonical());
        assert_eq!(data[at + 2], range.size());
        let upper =
            uat::PageRange::new(uat::GpuVa::new(0xffffffa000000000).unwrap(), uat::PAGE_SIZE)
                .unwrap();
        data[flush_offset(64).unwrap() as usize / 8] = 0;
        assert_eq!(arm_flush_view(view, 64, range), Err(Error::InvalidArgs));
        assert_eq!(arm_flush_view(view, 63, upper), Err(Error::InvalidArgs));
        arm_flush_view(view, 64, upper).unwrap();
        let readonly = View {
            writable: false,
            ..view
        };
        assert_eq!(finish_flush_view(readonly, 64, upper), Err(Error::Busy));
        data[flush_offset(64).unwrap() as usize / 8] = 2;
        assert_eq!(
            finish_flush_view(readonly, 64, upper),
            Err(Error::AccessDenied)
        );
        assert_eq!(flush_offset(0), Err(Error::OutOfRange));
        assert_eq!(flush_offset(65), Err(Error::OutOfRange));
    }

    fn budget() -> Budget {
        Budget {
            deadline: u64::MAX - 1,
            pauses: MAX_PAUSES,
        }
    }

    #[test]
    fn walk_follows_only_table_pages_and_preserves_every_word() {
        let (mut bytes, view) = memory(3);
        bytes[0] = view.span.base + uat::PAGE_SIZE | 3;
        bytes[uat::TABLE_ENTRIES + 1] = view.span.base + 2 * uat::PAGE_SIZE | 3;
        // Leaf backing can be outside the table grant; it must never be followed.
        bytes[2 * uat::TABLE_ENTRIES + 7] = 0x240000000 | 3;
        let original = bytes.clone();
        let mut report = Preflight::new();
        validate_tables(view, &budget(), &mut report, false).unwrap();
        assert_eq!(report.validated_table_pages, 3);
        assert_eq!(report.observed_leaves, 1);
        assert_eq!(report.rejected_link, None);
        assert_eq!(bytes, original);
    }

    #[test]
    fn outside_table_grant_is_a_refusal_without_a_read_or_write() {
        let (mut bytes, view) = memory(1);
        bytes[2] = view.span.end() | 3;
        let original = bytes.clone();
        let mut report = Preflight::new();
        assert_eq!(
            validate_tables(view, &budget(), &mut report, false),
            Err(Error::AccessDenied)
        );
        let rejected = report.rejected_link.unwrap();
        assert_eq!(rejected.reason, LinkRejection::OutsideGrant);
        assert_eq!(rejected.parent, view.span.base);
        assert_eq!(rejected.index, 2);
        assert_eq!(rejected.child, view.span.end());
        assert_eq!(bytes, original);
    }

    #[test]
    fn cycles_and_out_of_width_links_cannot_be_followed() {
        let (mut bytes, view) = memory(1);
        bytes[0] = view.span.base | 3;
        let mut report = Preflight::new();
        assert_eq!(
            validate_tables(view, &budget(), &mut report, false),
            Err(Error::InvalidArgs)
        );
        assert_eq!(
            report.rejected_link.unwrap().reason,
            LinkRejection::ConflictingLevel
        );
        bytes[0] = (1 << 40) | 3;
        report = Preflight::new();
        assert_eq!(
            validate_tables(view, &budget(), &mut report, false),
            Err(Error::OutOfRange)
        );
        assert_eq!(
            report.rejected_link.unwrap().reason,
            LinkRejection::AddressWidth
        );
    }

    #[test]
    fn same_level_shared_table_is_checked_once() {
        let (mut bytes, view) = memory(2);
        bytes[0] = view.span.base + uat::PAGE_SIZE | 3;
        bytes[1] = bytes[0];
        let mut report = Preflight::new();
        validate_tables(view, &budget(), &mut report, false).unwrap();
        assert_eq!(report.validated_table_pages, 2);
    }

    #[test]
    fn invalid_final_leaf_does_not_become_a_table_link() {
        let (mut bytes, view) = memory(3);
        bytes[0] = view.span.base + uat::PAGE_SIZE | 3;
        bytes[uat::TABLE_ENTRIES] = view.span.base + 2 * uat::PAGE_SIZE | 3;
        bytes[2 * uat::TABLE_ENTRIES] = 1;
        let mut report = Preflight::new();
        assert_eq!(
            validate_tables(view, &budget(), &mut report, false),
            Err(Error::NotSupported)
        );
        assert_eq!(
            report.rejected_link.unwrap().reason,
            LinkRejection::InvalidLeaf
        );
    }

    #[test]
    fn timeout_and_retry_limits_do_not_depend_on_peer_progress() {
        let limit = Budget {
            deadline: 100,
            pauses: 1,
        };
        assert_eq!(limit.check_at(99), Ok(()));
        assert_eq!(limit.check_at(100), Err(Error::TimedOut));
        assert_eq!(limit.check_at(u64::MAX), Err(Error::TimedOut));
        let exhausted = Budget {
            deadline: u64::MAX,
            pauses: 0,
        };
        assert_eq!(exhausted.check_at(0), Err(Error::TimedOut));
    }

    #[test]
    fn handoff_lock_releases_ap_intent_on_error_and_guard_drop() {
        let (_bytes, view) = memory(1);
        view.write8(handoff::LOCK_FW as u64, 2).unwrap();
        assert_eq!(lock(view, &mut budget()).err(), Some(Error::InvalidArgs));
        assert_eq!(view.read8(handoff::LOCK_AP as u64), Ok(0));
        view.write8(handoff::LOCK_FW as u64, 0).unwrap();
        let guard = lock(view, &mut budget()).unwrap();
        assert_eq!(view.read8(handoff::LOCK_AP as u64), Ok(1));
        drop(guard);
        assert_eq!(view.read8(handoff::LOCK_AP as u64), Ok(0));
        assert_eq!(view.read32(handoff::TURN as u64), Ok(1));
        assert_eq!(view.read64(handoff::MAGIC_AP as u64), Ok(0));
    }

    #[test]
    fn views_enforce_bounds_width_and_write_policy() {
        let (_bytes, mut view) = memory(1);
        assert_eq!(view.read64(1), Err(Error::OutOfRange));
        assert_eq!(view.read64(uat::PAGE_SIZE), Err(Error::OutOfRange));
        view.writable = false;
        assert_eq!(
            view.write64(0, handoff::PPL_MAGIC),
            Err(Error::AccessDenied)
        );
        assert_eq!(view.read64(0), Ok(0));
    }

    #[test]
    #[cfg(target_arch = "aarch64")]
    fn inputs_require_exact_chip_abi_regions_and_control_identity() {
        let mut text = alloc::string::String::from(
            "chip 0x8112\nfirmware-major 13\nfirmware-minor 5\nfirmware-patch 0\nasc-base 0x206400000\nasc-size 0x40000\n@asc\n@ttbs-live\n@pagetables-live\n@handoff-live\n@dma\n@translation-maintenance\n",
        );
        let names = [
            "ttbs",
            "pagetables",
            "handoff",
            "hw-cal-a",
            "hw-cal-b",
            "globals",
        ];
        let sizes = [0x4000u64, 0x40000, 0x4000, 0x8000, 0x4000, 0x14000];
        let used = [
            sizes[0],
            sizes[1],
            sizes[2],
            wire::HW_CAL_A_BYTES as u64,
            wire::HW_CAL_B_BYTES as u64,
            wire::GLOBALS_BYTES as u64,
        ];
        for index in 0..names.len() {
            let name = names[index];
            text.push_str(&format!(
                "{name}-base {}\n{name}-size {}\n{name}-used {}\n",
                0x810000000 + index as u64 * 0x100000,
                sizes[index],
                used[index]
            ));
        }
        let handles = [
            Handle(1),
            Handle(2),
            Handle(3),
            Handle(4),
            Handle(5),
            Handle(6),
        ];
        let make = || Bootstrap::parse(text.as_bytes(), &handles);
        Inputs::read(&make()).unwrap();
        for (key, bad, expected) in [
            ("chip", "0x8103", Error::NotSupported),
            ("firmware-minor", "6", Error::NotSupported),
            ("asc-base", "0x206404000", Error::InvalidArgs),
            ("hw-cal-a-used", "4", Error::InvalidArgs),
            ("pagetables-base", "0x810000000", Error::InvalidArgs),
        ] {
            let mut input = make();
            input
                .values
                .iter_mut()
                .find(|(name, _)| name == key)
                .unwrap()
                .1 = bad.into();
            assert_eq!(Inputs::read(&input).err(), Some(expected));
        }
        let mut duplicate = make();
        duplicate.handles[2].1 = duplicate.handles[1].1;
        assert_eq!(Inputs::read(&duplicate).err(), Some(Error::BadHandle));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn shared_reads_work_with_an_os_enforced_readonly_mapping() {
        use core::ffi::c_void;
        unsafe extern "C" {
            fn mmap(
                address: *mut c_void,
                size: usize,
                prot: i32,
                flags: i32,
                fd: i32,
                offset: i64,
            ) -> *mut c_void;
            fn mprotect(address: *mut c_void, size: usize, prot: i32) -> i32;
            fn munmap(address: *mut c_void, size: usize) -> i32;
        }
        struct Page(*mut c_void);
        impl Drop for Page {
            fn drop(&mut self) {
                // SAFETY: this test owns the one successful mmap allocation.
                unsafe {
                    munmap(self.0, uat::PAGE_SIZE as usize);
                }
            }
        }
        // Darwin MAP_PRIVATE|MAP_ANON, anonymous normal RAM, initially RW.
        let at = unsafe {
            mmap(
                core::ptr::null_mut(),
                uat::PAGE_SIZE as usize,
                3,
                2 | 0x1000,
                -1,
                0,
            )
        };
        assert_ne!(at as usize, usize::MAX);
        let page = Page(at);
        // SAFETY: all three initialized fields lie within this fresh RW page.
        unsafe {
            (at as *mut u64).write(0x123456789abcdef0);
            (at.cast::<u8>().add(8) as *mut u32).write(0x76543210);
            at.cast::<u8>().add(12).write(0x5a);
        }
        // SAFETY: mprotect covers the complete owned page and permits reads only.
        assert_eq!(unsafe { mprotect(at, uat::PAGE_SIZE as usize, 1) }, 0);
        let view = View {
            span: Span {
                base: 0x810000000,
                size: uat::PAGE_SIZE,
            },
            at: at as u64,
            writable: false,
        };
        assert_eq!(view.read64(0), Ok(0x123456789abcdef0));
        assert_eq!(view.read32(8), Ok(0x76543210));
        assert_eq!(view.read8(12), Ok(0x5a));
        assert_eq!(view.write64(0, 1), Err(Error::AccessDenied));
        drop(page);
    }
}
