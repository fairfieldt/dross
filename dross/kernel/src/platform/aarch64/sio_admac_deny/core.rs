// SPDX-License-Identifier: GPL-2.0-only
//! Fixed J413 SID2 deny transaction. The native wrapper adds only this fixed deny authority.
//! Linux6ba0637d apple-dart.c:364-371,607-628,947-966,1665-1689:
//! blocked T8110 DMA uses TCR=0 with streams enabled. m1n1 cf37927d
//! dart8110.py:277-279 enables with read/OR/write; do not assume W1S.
//! Each advance performs one bounded action; there is no kernel polling loop.
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

pub const SIDS: usize = 16;
pub const WORDS: usize = 54;
pub const LIMIT_NS: u64 = 1_000_000_000;
pub const FLUSH_LIMIT_NS: u64 = 100_000_000;
const TCR: usize = 22;
const TTBR: usize = 38;
const ENABLE: usize = 21;
const TLB: usize = 14;
const SID: usize = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Read {
    Power(u16),
    Shutdown,
    Dart(u16),
}
fn register(i: usize) -> Read {
    const POWER: [u16; 9] = [
        0x120, 0x1b0, 0x1b8, 0x208, 0x210, 0x218, 0x2b0, 0x1c0, 0x2a8,
    ];
    match i {
        0..=8 => Read::Power(POWER[i]),
        9 => Read::Shutdown,
        10..=21 => Read::Dart(
            [
                0, 4, 8, 12, 0x80, 0x100, 0x104, 0x170, 0x174, 0x200, 0x208, 0xc00,
            ][i - 10],
        ),
        22..=37 => Read::Dart(0x1000 + (i - TCR) as u16 * 4),
        38..=53 => Read::Dart(0x1400 + (i - TTBR) as u16 * 4),
        _ => unreachable!(),
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Store {
    /// Exactly DART0x1008=0; never restores inherited bypass/remap bits.
    DenySid2,
    /// Exactly DART0x80=0x102 (flush SID2), never a global flush.
    FlushSid2,
    /// Core immediately guarded-read/compares0xc00 before this store.
    /// Retained kernel ownership excludes other writers. No W1S interpretation.
    EnableSid2Preserving { expected: u32 },
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Barrier {
    /// Match existing Stream::flush: dsb oshst before the command write.
    BeforeFlush,
    /// Match existing Stream::flush: dsb sy after BUSY clears.
    AfterFlush,
}
/// Kernel backend must use the fixed mapped device pages, fences around reads
/// and stores, and these actual architecture barriers. This trait is not IPC.
pub trait Io {
    /// Native masked-source observation; CPU backends may inject their latch directly.
    fn observe_fault(&mut self) {}
    fn now(&mut self) -> u64;
    fn read(&mut self, register: Read) -> Result<u32, ()>;
    fn store(&mut self, store: Store) -> Result<(), ()>;
    fn barrier(&mut self, barrier: Barrier) -> Result<(), ()>;
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct IrqRecord {
    pub at_ns: u64,
    pub source: u32,
    pub error: u32,
    pub address_lo: u32,
    pub address_hi: u32,
}
/// Preallocated first-fault storage. AIC acknowledgement keeps769 masked.
/// The future IRQ adapter must record without clearing shared DART error state,
/// unmasking, allocating, taking the transaction lock or changing another SID.
pub struct FaultLatch {
    state: AtomicU32,
    duplicate: AtomicBool,
    closed: AtomicBool,
    at: AtomicU64,
    source: AtomicU32,
    error: AtomicU32,
    lo: AtomicU32,
    hi: AtomicU32,
}
impl FaultLatch {
    pub const fn new() -> Self {
        Self {
            state: AtomicU32::new(0),
            duplicate: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            at: AtomicU64::new(0),
            source: AtomicU32::new(0),
            error: AtomicU32::new(0),
            lo: AtomicU32::new(0),
            hi: AtomicU32::new(0),
        }
    }
    pub fn record(&self, r: IrqRecord) {
        if self
            .state
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.duplicate.store(true, Ordering::Release);
            return;
        }
        self.at.store(r.at_ns, Ordering::Relaxed);
        self.source.store(r.source, Ordering::Relaxed);
        self.error.store(r.error, Ordering::Relaxed);
        self.lo.store(r.address_lo, Ordering::Relaxed);
        self.hi.store(r.address_hi, Ordering::Relaxed);
        self.state.store(2, Ordering::Release);
    }
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }
    pub fn closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
    pub fn pending(&self) -> bool {
        self.state.load(Ordering::Acquire) != 0
    }
    pub fn receipt(&self) -> Option<(IrqRecord, bool)> {
        if self.state.load(Ordering::Acquire) != 2 {
            return None;
        }
        Some((
            IrqRecord {
                at_ns: self.at.load(Ordering::Relaxed),
                source: self.source.load(Ordering::Relaxed),
                error: self.error.load(Ordering::Relaxed),
                address_lo: self.lo.load(Ordering::Relaxed),
                address_hi: self.hi.load(Ordering::Relaxed),
            },
            self.duplicate.load(Ordering::Acquire),
        ))
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Principal {
    pub process: u64,
    pub incarnation: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Epoch(u64);
impl Epoch {
    pub const fn from_wire(value: u64) -> Option<Self> {
        if value == 0 { None } else { Some(Self(value)) }
    }
    pub const fn raw(self) -> u64 {
        self.0
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u64)]
pub enum Fault {
    Binding,
    Busy,
    Clock,
    Deadline,
    Admission,
    Changed,
    Io,
    Irq,
    OwnerLost,
    Guard,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u64)]
pub enum Phase {
    Unclaimed,
    Before,
    BeforeAgain,
    Deny,
    DenyReadback,
    Flush1,
    Wait1,
    Enable,
    Flush2,
    Wait2,
    After,
    DenyRetained,
    FaultRetained,
}
/// The wrapper must retain this object, MMIO mappings, AIC reservations and
/// principal tombstone through reboot. Drop has no action and grants no wake.
pub struct Engine {
    principal: Option<Principal>,
    epoch: Epoch,
    phase: Phase,
    fault: Option<Fault>,
    cursor: usize,
    before: [u32; WORDS],
    current: [u32; WORDS],
    started: u64,
    last: u64,
    deadline: u64,
    flush_deadline: u64,
    attempted_store: bool,
}
impl Engine {
    pub const fn new() -> Self {
        Self {
            principal: None,
            epoch: Epoch(0),
            phase: Phase::Unclaimed,
            fault: None,
            cursor: 0,
            before: [0; WORDS],
            current: [0; WORDS],
            started: 0,
            last: 0,
            deadline: 0,
            flush_deadline: 0,
            attempted_store: false,
        }
    }
    /// # Safety
    /// Kernel wrapper has reserved the fixed controller and AIC769/760,
    /// installed a preallocated769 handler, kept760 masked, and serialized a
    /// permanent live-process/control tombstone with publication. No other
    /// kernel writer can access this DART during the retained epoch. These are
    /// actual kernel identities, never IDs or readiness booleans from a wire.
    /// This pure engine does not implement or prove that wrapper.
    pub unsafe fn claim_after_containment(
        &mut self,
        p: Principal,
        now: u64,
    ) -> Result<Epoch, Fault> {
        if self.phase != Phase::Unclaimed {
            return Err(Fault::Busy);
        }
        if p.process == 0 || p.incarnation == 0 {
            return Err(Fault::Binding);
        }
        let deadline = now.checked_add(LIMIT_NS).ok_or(Fault::Clock)?;
        self.principal = Some(p);
        self.epoch = Epoch(1); // One use per boot; there is no reset/reclaim API.
        self.phase = Phase::Before;
        self.started = now;
        self.last = now;
        self.deadline = deadline;
        Ok(self.epoch)
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn fault(&self) -> Option<Fault> {
        self.fault
    }
    pub fn attempted_store(&self) -> bool {
        self.attempted_store
    }
    pub fn before(&self) -> &[u32; WORDS] {
        &self.before
    }
    pub fn observed(&self) -> &[u32; WORDS] {
        &self.current
    }
    pub fn times(&self) -> (u64, u64, u64) {
        (self.started, self.last, self.deadline)
    }
    pub fn owner_lost(&mut self, p: Principal, epoch: Epoch) -> bool {
        if self.principal != Some(p) || self.epoch != epoch {
            return false;
        }
        self.fail(Fault::OwnerLost);
        true
    }
    fn fail(&mut self, error: Fault) {
        self.fault.get_or_insert(error);
        self.phase = Phase::FaultRetained;
    }
    fn tick(&mut self, io: &mut impl Io, latch: &FaultLatch) -> Result<u64, Fault> {
        if latch.closed() {
            return Err(Fault::OwnerLost);
        }
        if latch.pending() {
            return Err(Fault::Irq);
        }
        let now = io.now();
        if latch.closed() {
            return Err(Fault::OwnerLost);
        }
        if latch.pending() {
            return Err(Fault::Irq);
        }
        if now < self.last {
            return Err(Fault::Clock);
        }
        self.last = now;
        if now >= self.deadline {
            return Err(Fault::Deadline);
        }
        Ok(now)
    }
    // Fresh guards are mandatory for each individual DART read/store/barrier,
    // including across ADVANCE calls. The two frame prefixes are not a lease.
    // Existing trusted PMGR/pinctrl raw-page owners must continuously retain
    // these states; these observations cannot prevent an adversarial TCB write.
    fn guard(&mut self, io: &mut impl Io, latch: &FaultLatch) -> Result<[u32; 10], Fault> {
        let mut v = [0; 10];
        self.tick(io, latch)?;
        for (i, word) in v.iter_mut().enumerate() {
            *word = io.read(register(i)).map_err(|_| io_fault(latch))?;
            self.tick(io, latch)?;
        }
        if !valid_guards(&v) {
            return Err(Fault::Guard);
        }
        Ok(v)
    }
    fn read(&mut self, io: &mut impl Io, r: Read, latch: &FaultLatch) -> Result<u32, Fault> {
        if !matches!(r, Read::Dart(_)) {
            return io.read(r).map_err(|_| io_fault(latch));
        }
        let before = self.guard(io, latch)?;
        let value = io.read(r).map_err(|_| io_fault(latch))?;
        let after = self.guard(io, latch)?;
        if before != after {
            return Err(Fault::Changed);
        }
        Ok(value)
    }
    fn store(&mut self, io: &mut impl Io, value: Store, latch: &FaultLatch) -> Result<(), Fault> {
        let before = self.guard(io, latch)?;
        self.attempted_store = true; // Even Err may follow a reached MMIO store.
        io.store(value).map_err(|_| io_fault(latch))?;
        let after = self.guard(io, latch)?;
        if before != after {
            return Err(Fault::Changed);
        }
        Ok(())
    }
    fn barrier(
        &mut self,
        io: &mut impl Io,
        value: Barrier,
        latch: &FaultLatch,
    ) -> Result<(), Fault> {
        let before = self.guard(io, latch)?;
        io.barrier(value).map_err(|_| io_fault(latch))?;
        let after = self.guard(io, latch)?;
        if before != after {
            return Err(Fault::Changed);
        }
        Ok(())
    }
    pub fn advance(
        &mut self,
        p: Principal,
        epoch: Epoch,
        io: &mut impl Io,
        latch: &FaultLatch,
    ) -> Result<Phase, Fault> {
        // Wrong/stale public correlation is not process death or self-poisoning.
        if self.principal != Some(p) || self.epoch != epoch {
            return Err(Fault::Binding);
        }
        if self.phase == Phase::FaultRetained {
            return Err(self.fault.unwrap());
        }
        let result = self.advance_inner(io, latch);
        if let Err(error) = result {
            self.fail(error);
        }
        result.map(|_| self.phase)
    }
    fn advance_inner(&mut self, io: &mut impl Io, latch: &FaultLatch) -> Result<(), Fault> {
        self.tick(io, latch)?;
        match self.phase {
            Phase::Before | Phase::BeforeAgain | Phase::After => {
                self.current[self.cursor] = self.read(io, register(self.cursor), latch)?;
                self.cursor += 1;
                if self.cursor == WORDS {
                    validate(&self.current, self.phase == Phase::After)?;
                    if self.phase == Phase::Before {
                        self.before = self.current;
                        self.phase = Phase::BeforeAgain;
                    } else if self.phase == Phase::BeforeAgain {
                        if self.current != self.before {
                            return Err(Fault::Changed);
                        }
                        self.phase = Phase::Deny;
                    } else {
                        for i in 0..WORDS {
                            let expected = match i {
                                TLB => 0x102,
                                ENABLE => self.before[i] | 4,
                                _ if i == TCR + SID => 0,
                                _ => self.before[i],
                            };
                            if self.current[i] != expected {
                                return Err(Fault::Changed);
                            }
                        }
                        self.phase = Phase::DenyRetained;
                    }
                    self.cursor = 0;
                }
            }
            Phase::Deny => {
                self.store(io, Store::DenySid2, latch)?;
                self.phase = Phase::DenyReadback;
            }
            Phase::DenyReadback => {
                if self.read(io, Read::Dart(0x1008), latch)? != 0 {
                    return Err(Fault::Changed);
                }
                self.phase = Phase::Flush1;
            }
            Phase::Flush1 | Phase::Flush2 => {
                let first = self.phase == Phase::Flush1;
                self.barrier(io, Barrier::BeforeFlush, latch)?;
                self.tick(io, latch)?;
                self.store(io, Store::FlushSid2, latch)?;
                self.flush_deadline = self.last.saturating_add(FLUSH_LIMIT_NS).min(self.deadline);
                self.phase = if first { Phase::Wait1 } else { Phase::Wait2 };
            }
            Phase::Wait1 | Phase::Wait2 => {
                if self.last >= self.flush_deadline {
                    return Err(Fault::Deadline);
                }
                let command = self.read(io, Read::Dart(0x80), latch)?;
                if self.tick(io, latch)? >= self.flush_deadline {
                    return Err(Fault::Deadline);
                }
                if command & !(0x8000_0000 | 0x7ff) != 0 {
                    return Err(Fault::Changed);
                }
                if command & (1 << 31) == 0 {
                    if command != 0x102 {
                        return Err(Fault::Changed);
                    }
                    self.barrier(io, Barrier::AfterFlush, latch)?;
                    if self.tick(io, latch)? >= self.flush_deadline {
                        return Err(Fault::Deadline);
                    }
                    self.phase = if self.phase == Phase::Wait1 {
                        Phase::Enable
                    } else {
                        Phase::After
                    };
                }
            }
            Phase::Enable => {
                if self.read(io, Read::Dart(0xc00), latch)? != self.before[ENABLE] {
                    return Err(Fault::Changed);
                }
                self.store(
                    io,
                    Store::EnableSid2Preserving {
                        expected: self.before[ENABLE],
                    },
                    latch,
                )?;
                self.phase = Phase::Flush2;
            }
            Phase::DenyRetained => {}
            _ => return Err(Fault::Binding),
        }
        self.tick(io, latch)?;
        Ok(())
    }
}
fn active(raw: u32) -> bool {
    raw & 255 == 255 && raw & ((1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) == 0
}
fn valid_guards(v: &[u32]) -> bool {
    v.len() == 10
        && v[..8].iter().copied().all(active)
        && v[8] & (255 | (1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) == 0
        && v[9] & (1 << 21) == 0
        && (v[9] >> 5) & 3 == 0
        && (v[9] >> 1) & 7 == 1
        && v[9] & 1 == 0
}
pub const PARAMS: [u32; 4] = [0xbed01022, 0x31221003, 0x24200101, 0x00040010];
fn validate(v: &[u32; WORDS], after: bool) -> Result<(), Fault> {
    // Hallow's two inherited bypass words differ only in the inactive remap selector.
    // Both clear T8110 REMAP_EN (bit 7), and both must read back exactly zero after deny.
    let sid2_tcr_ok = if after { v[TCR + SID] == 0 } else { matches!(v[TCR + SID], 0x006 | 0x106) };
    if !valid_guards(&v[..10])
        || v[10..14] != PARAMS
        || v[TLB] & (1 << 31) != 0
        || v[15] & (1 << 31) != 0
        || v[16] != 0
        || (v[19] | v[20]) & 1 != 0
        || v[ENABLE] != if after { 4 } else { 0 }
        || !sid2_tcr_ok
        || v[TTBR + SID] != 0
        || v[TTBR..].iter().any(|raw| raw & 1 != 0)
    {
        return Err(Fault::Admission);
    }
    Ok(())
}

fn io_fault(latch: &FaultLatch) -> Fault {
    if latch.closed() {
        Fault::OwnerLost
    } else if latch.pending() {
        Fault::Irq
    } else {
        Fault::Io
    }
}

// Test-only comparison against the actual unchanged validator, not a second
// admission implementation. No native runtime symbol or operation is added.
#[cfg(test)]
pub(crate) fn fixture_validate(v:&[u32;WORDS],after:bool)->Result<(),Fault>{validate(v,after)}
