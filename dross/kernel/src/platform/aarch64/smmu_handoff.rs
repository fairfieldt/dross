// SPDX-License-Identifier: GPL-2.0-only
//! Scoped source-qualified SDM845 Apps/UFS fixed-VMID0 handoff.
//!
//! Fixed VMID0 is the matching R11/Linux 8-bit non-secure stage1 policy, not an
//! arbitrary unused VMID. The complete NS bank inventory must show it inactive.
//! Arm IHI0062D.c §§2.5,2.6.2,5.1,16.5.30: unreferenced enabled contexts can
//! prefetch; local S1_TLBIALL includes global entries for the bank's VMID. Local
//! TLBIASID alone cannot establish initial namespace cleanliness.
//!
//! This source does NOT establish a Qualcomm hardware contract by itself.
//! Unsafe entry requires actual platform/power/master custody, accepted MMU500
//! model/no-lockdown policy, and sole NS configuration ownership until reset.
//! In particular, neither a bootstrap boolean nor this test model can establish
//! absence of implementation-defined locked entries. The kernel fixed-board
//! admission and actual retained power/watchdog owners supply this contract. Evidence: results/oneplus-6/port-20261111/
//! storage/smmu-{namespace-reference,foreign-gr1-scope,v500-model-review}.json.

use super::inventory;
use inventory::{BANKS, CONTEXT_BASE, PAGE};
pub use inventory::{Error, ReadRegisters, Snapshot, observe};
const OUR_CBAR: u32 = (1 << 16) | (15 << 12) | (3 << 8); // source-supported VMID0
const OUR_CBA2R: u32 = 1;
/// Fixed Apps/UFS policy intentionally leaves ASIDPNE=0. Arm IHI0062D.c
/// §§1.6.5,16.5.29 limits it to broadcast-invalidation exclusion; local TLBI,
/// VMID/ASID lookup and nG remain unchanged. UFS7 observed bit12 clear; do not
/// mask its readback or infer architectural RAZ permission. R11/Linux set the
/// hint without reading it back. Evidence: results/oneplus-6/port-20261111/
/// storage/ufs7-asidpne-policy-proposal.json (pinned ARM/R11 source digests).
pub const SCTLR: u32 = (1 << 7) | (1 << 6) | (1 << 5) | (1 << 2) | (1 << 1) | 1;
const FAULTS: u32 = 0xc00001fe;
const POLLS: usize = 1_000_000;

/// Native adapter must implement actual privileged device barriers/timer.
pub trait Registers: ReadRegisters {
    fn write32(&mut self, offset: u64, value: u32) -> Result<(), Error>;
    fn barrier(&mut self) -> Result<(), Error>;
    fn ticks(&mut self) -> u64;
}

/// One fixed Apps namespace reservation per boot. No Drop/retry frees it.
/// Actual integration must retain this ledger with the real kernel singleton,
/// all table/backing custody and guard until reset, including failed attempts.
pub struct Namespace {
    reserved: bool,
}

/// Private non-cloneable reservation, before any namespace write. A reservation
/// is not a clean-TLB or powered-device receipt.
pub struct Reservation {
    before: Snapshot,
    bank: usize,
    stream: usize,
}
/// Only this module's completed local TLBIALL+TLBSYNC constructs this receipt.
/// It remains meaningful only while caller keeps the actual sole-owner lock,
/// finite guard, master-safe-stop and private table/backing custody.
pub struct Clean {
    before: Snapshot,
    bank: usize,
    stream: usize,
}
impl Clean {
    pub fn bank(&self) -> usize {
        self.bank
    }
    pub fn stream(&self) -> usize {
        self.stream
    }
    pub fn vmid(&self) -> u8 {
        0
    }
    pub fn asid(&self) -> u16 {
        self.bank as u16 + 1
    }
    pub fn expected_smr(&self) -> u32 {
        self.before.streams[self.stream].smr
    }
    pub fn expected_s2cr(&self) -> u32 {
        self.before.streams[self.stream].s2cr
    }
    /// Re-observe every public foreign word before retargeting ONLY the owned
    /// UFS stream; private bank configuration is the sole admitted difference.
    /// # Safety
    /// Caller retains sole CONFIG/power/master/watchdog custody and keeps all
    /// foreign banks/streams immutable. No other bank is resumed until reset.
    pub unsafe fn verify_before_rebind(&self, io: &mut impl ReadRegisters) -> Result<(), Error> {
        let now = unsafe { observe(io)? };
        if now.control != self.before.control || now.streams != self.before.streams {
            return Err(Error::Busy);
        }
        for i in 0..BANKS {
            if i != self.bank && now.banks[i] != self.before.banks[i] {
                return Err(Error::Busy);
            }
        }
        let own = now.banks[self.bank];
        if own.cbar != OUR_CBAR || own.cba2r != OUR_CBA2R || own.sctlr != SCTLR {
            return Err(Error::Busy);
        }
        Ok(())
    }
    /// Target attributes may be programmed only AFTER this clean receipt.
    pub fn cbar(&self) -> u32 {
        OUR_CBAR
    }
    pub fn cba2r(&self) -> u32 {
        OUR_CBA2R
    }
}
impl Reservation {
    pub fn bank(&self) -> usize {
        self.bank
    }
    pub fn stream(&self) -> usize {
        self.stream
    }
}
impl Namespace {
    /// # Safety
    /// Construct exactly once for the real kernel Apps-SMMU singleton per boot,
    /// behind its configuration lock; never replace/drop it to retry a claim.
    /// This does not establish hardware/model/power admission by itself.
    pub const unsafe fn new_owner() -> Self {
        Self { reserved: false }
    }

    /// No MMIO and no arbitrary tag request. Two equal full snapshots are
    /// necessary but do not replace the caller's source-qualified sole-writer
    /// contract; firmware ownership cannot be inferred from repeated reads.
    pub fn reserve(&mut self, first: &Snapshot, second: &Snapshot) -> Result<Reservation, Error> {
        if self.reserved || first != second {
            return Err(Error::Busy);
        }
        let mut referenced = [false; BANKS];
        let mut owned = None;
        for (index, stream) in first.streams.iter().copied().enumerate() {
            if !stream.valid() {
                continue;
            }
            let sid = stream.smr & 0xffff;
            let mask = (stream.smr >> 16) & 0x7fff;
            if (sid ^ 0x100) & !(mask | 0xf) == 0 {
                // Exact captured canonical master only: no alias/duplicate or
                // broader match, caller-selected SID/mask, or free-SMR fallback.
                if index != 5 || stream.smr != 0x800f0100 || stream.s2cr != 2 || owned.is_some() {
                    return Err(Error::Busy);
                }
                owned = Some(index);
            }
            if stream.translating() {
                referenced[stream.bank()] = true;
            }
        }
        let stream = owned.ok_or(Error::Busy)?;
        for bank in first.banks {
            if !bank.enabled() {
                continue;
            }
            if (bank.cbar >> 16) & 3 != 1 || bank.cbar & (1 << 10) != 0 || bank.cba2r & !1 != 0 {
                return Err(Error::Unsupported);
            }
            if bank.vmid() == 0 {
                return Err(Error::Busy);
            }
        }
        // A referenced M0 bank remains unavailable but does not allocate TLB
        // entries (§2.1/5.1). Its configuration and fault/resume state are kept
        // immutable until whole-SoC reset; never transfer that bank's custody.
        let bank = 3;
        let b = first.banks[bank];
        if referenced[bank]
            || b.enabled()
            || b.vmid() != 0
            || b.cbar & ((3 << 16) | (1 << 10)) != 1 << 16
            || b.cba2r != 1
        {
            return Err(Error::Busy);
        }
        // Old disabled bank must ALREADY be normal S1/VMID0: §5.1 requires
        // old-namespace maintenance before changing attributes/tables. Never
        // reconfigure an old VMID3 bank then pretend a VMID0 flush covers it.
        // Permanently consume before any maintenance/write; no retry on error.
        self.reserved = true;
        Ok(Reservation { before: first.clone(), bank, stream })
    }
}

/// Initial VMID0-wide maintenance via the selected private bank, including old
/// global S1 entries. Never touches GR0 TLBIALL/TLBIVMID or any foreign bank.
/// Does not publish a stream or enable the context. No timeout retry/fallback.
///
/// # Safety
/// In addition to observe's contract, caller must have accepted the actual
/// standard MMU500 no-TLB-lockdown model and source-supported NS VMID0 policy.
/// It must own the selected disabled/unreferenced old-S1/VMID0 bank and keep
/// ALL its configuration unchanged until this operation completes. Do not
/// write CBAR/CBA2R/TCR/TTBR or repurpose table storage before the clean receipt.
/// Retain all owners on error; never flush a different old namespace to retry.
/// The kernel board admission accepts the matching standard MMU500 model;
/// this function never manufactures that contract from a userspace flag.
/// The SDM845 wait-for-safe quirk can stall completion; this function neither
/// changes that global policy nor calls SCM. The independent accepted finite
/// boot watchdog must bound even an MMIO instruction that never returns.
pub unsafe fn initial_invalidate(
    reservation: Reservation,
    io: &mut impl Registers,
    tick_hz: u64,
) -> Result<Clean, Error> {
    if tick_hz < 10 {
        return Err(Error::Unsupported);
    }
    let now = unsafe { observe(io)? };
    if now != reservation.before {
        return Err(Error::Busy);
    }
    let cb = CONTEXT_BASE + reservation.bank as u64 * PAGE;
    if io.read32(cb + 0x58)? & FAULTS != 0 {
        return Err(Error::Fault);
    }
    io.barrier()?;
    io.write32(cb + 0x618, 0)?; // S1_TLBIALL: all unlocked entries for own VMID0
    io.barrier()?;
    io.write32(cb + 0x7f0, 0)?; // bank-local TLBSYNC
    let start = io.ticks();
    let bound = tick_hz / 10; // fixed100ms, outer finiteBootGuard covers AXI stalls
    for _ in 0..POLLS {
        if io.read32(cb + 0x7f4)? & 1 == 0 {
            io.barrier()?;
            if io.read32(cb + 0x58)? & FAULTS != 0 {
                return Err(Error::Fault);
            }
            return Ok(Clean { before: reservation.before, bank: reservation.bank, stream: reservation.stream });
        }
        if io.ticks().wrapping_sub(start) >= bound {
            return Err(Error::TimedOut);
        }
        core::hint::spin_loop();
    }
    Err(Error::TimedOut)
}
