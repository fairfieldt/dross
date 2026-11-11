// SPDX-License-Identifier: GPL-2.0-or-later
//! Initial, retained PCIe table ownership. Same policy runs over CPU backends.
//! No BME, reset, RID, MSI, IRQ-unmask, unmap or reclaim operation exists here.
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::{Error, dma};
use super::config;

pub const GRANULE: u64 = 16 << 10;
pub const SCOPE: u64 = 0x8112_0001;
pub const MSI_START: u64 = 0xffff_c000;
pub const MAX_MAPPED: u64 = 16 << 20;
pub const MAX_MAPS: usize = 256;
// Four bounded 4096-word manifests can coexist at a map recheck, plus
// retained map/table vectors and snapshot/scratch storage. Charge before I/O.
pub const METADATA_BYTES: u64 = 256 << 10;
pub const LIMIT_NS: u64 = 2_000_000_000;
const LEAF_END: u64 = 0xfff << 40;
const POWER: [u16; 4] = [0x198, 0x1a8, 0x348, 0x400];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Register { Power(u16), Port(u16), Config(u16, u16), Dart(u16) }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile { pub params: [u32; 4] }
// Actual45: raw parameters and inactive TCR1/TTBR0. This is source/observation
// binding, not a receipt that transactions drained. Initial boot is trusted.
pub const J413: Profile = Profile { params: [0x9ed83020, 0x30110002, 0x24200101, 0x00100010] };
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry { pub pa: u8, pub va: u8, pub sids: usize, pub ports: usize }
impl Profile {
    pub fn geometry(self) -> Result<Geometry, Error> {
        let p = self.params;
        let version = p[2] & 0xffff;
        let pa = (p[2] >> 24 & 63) as u8;
        let va = (p[2] >> 16 & 63) as u8;
        let sids = (p[3] & 0x1ff) as usize;
        let ports = (p[1] >> 16 & 7).max(p[1] >> 20 & 7) as usize;
        if p.iter().any(|v| *v == u32::MAX) || p[0] >> 24 & 15 != 14
            || !(0x100..0x202).contains(&version) || !(32..=42).contains(&pa)
            || !(32..=36).contains(&va) || !(1..=256).contains(&sids)
            || !(1..=4).contains(&ports) || p[0] & (1 << 29) != 0 {
            return Err(Error::NotSupported);
        }
        Ok(Geometry { pa, va, sids, ports })
    }
}
pub struct Lease { pub owner: u64, pub epoch: u64, pub closing: AtomicBool }
impl Lease {
    pub const fn new(owner: u64, epoch: u64) -> Self { Self { owner, epoch, closing: AtomicBool::new(false) } }
    pub fn close(&self) { self.closing.store(true, Ordering::Release); }
    fn live(&self) -> bool { !self.closing.load(Ordering::Acquire) }
}
pub trait Backend {
    type Memory;
    type Table;
    type Charge;
    fn now(&mut self) -> u64;
    fn read(&mut self, register: Register) -> Result<u32, Error>;
    /// Only the five fixed DART control addresses can be stored by policy.
    fn store(&mut self, register: Register, value: u32) -> Result<(), Error>;
    fn metadata(&mut self, bytes: u64) -> Result<Self::Charge, Error>;
    fn table(&mut self, index: usize, ceiling: u64) -> Result<Self::Table, Error>;
    fn table_index(table: &Self::Table) -> usize;
    fn table_physical(table: &Self::Table) -> u64;
    fn pte(&mut self, table: &Self::Table, index: usize, value: u64);
    fn barrier(&mut self);
    /// Only charged, exclusively owned contiguous RAM; never views/pagers/MMIO.
    /// A dedicated serialized fault boundary already attempted containment.
    fn externally_blocked(&self)->bool{false}
    fn contiguous(memory: &Self::Memory, offset: u64, length: u64) -> Option<u64>;
}
struct Access<'a, B> { io: &'a mut B, lease: &'a Lease, last: u64, until: u64, closing_ok: bool }
impl<'a, B: Backend> Access<'a, B> {
    fn new(io: &'a mut B, lease: &'a Lease, closing_ok: bool) -> Result<Self, Error> {
        let now = io.now();
        Ok(Self { io, lease, last: now, until: now.checked_add(LIMIT_NS).ok_or(Error::TimedOut)?, closing_ok })
    }
    fn tick(&mut self) -> Result<(), Error> {
        if !self.closing_ok && !self.lease.live() { return Err(Error::AccessDenied); }
        let now = self.io.now();
        if now < self.last || now >= self.until { return Err(Error::TimedOut); }
        self.last = now;
        Ok(())
    }
    fn raw(&mut self, r: Register) -> Result<u32, Error> {
        self.tick()?;
        let value = self.io.read(r)?;
        self.tick()?;
        Ok(value)
    }
    fn power(&mut self) -> Result<[u32; 4], Error> {
        let mut words = [0; 4];
        for (word, offset) in words.iter_mut().zip(POWER) {
            *word = self.raw(Register::Power(offset))?;
            if *word & 255 != 255 || *word & ((1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) != 0 {
                return Err(Error::NotSupported);
            }
        }
        Ok(words)
    }
    fn fixed(&mut self) -> Result<[u32; 4], Error> {
        let power = self.power()?;
        for (offset, set, clear) in [(0x800, 1, 0), (0x804, 1, 0), (0x814, 1, 0), (0x208, 1, 4)] {
            let value = self.raw(Register::Port(offset))?;
            if value == u32::MAX || value & set != set || value & clear != 0 { return Err(Error::Busy); }
        }
        for (rid, id, command) in [(0, 0x100c106b, 2), (0x100, 0x443314e4, 2), (0x101, 0x5f7114e4, 0)] {
            if self.raw(Register::Config(rid, 0))? != id || self.raw(Register::Config(rid, 4))? & 0xffff != command {
                return Err(Error::Busy);
            }
        }
        if self.raw(Register::Config(0, 0x18))? & 0xff_ffff != 0x010100 { return Err(Error::Busy); }
        Ok(power)
    }
    fn read(&mut self, r: Register) -> Result<u32, Error> {
        let before = self.fixed()?;
        let value = self.raw(r)?;
        if before != self.fixed()? { return Err(Error::Busy); }
        Ok(value)
    }
    fn write_dart(&mut self, offset: u16, value: u32) -> Result<(), Error> {
        if !matches!(offset, 0x80 | 0xc00 | 0xc20 | 0x1000 | 0x1400) { return Err(Error::AccessDenied); }
        let before = self.fixed()?;
        self.tick()?;
        self.io.barrier();
        self.io.store(Register::Dart(offset), value)?;
        self.tick()?;
        if before != self.fixed()? { return Err(Error::Busy); }
        Ok(())
    }
    fn flush(&mut self) -> Result<(), Error> {
        self.write_dart(0x80, 0x100)?; // FLUSH_SID, exact owned SID0.
        while self.read(Register::Dart(0x80))? & (1 << 31) != 0 {}
        self.io.barrier();
        Ok(())
    }
}
impl<B: Backend> config::Read for Access<'_, B> {
    fn config32(&mut self, rid: u16, offset: u16) -> Result<u32, Error> {
        if (rid != 0 && !(0x100..=0x1ff).contains(&rid)) || offset > 0xffc || offset % 4 != 0 {
            return Err(Error::AccessDenied);
        }
        self.read(Register::Config(rid, offset))
    }
}
#[derive(Debug)]
struct Snapshot { config: config::Manifest, enables: Vec<u32>, tcr: Vec<u32>, ttbr: Vec<u32>, routes: [u32; 64] }
impl Snapshot {
    fn read<B: Backend>(a: &mut Access<'_, B>, profile: Profile, geometry: Geometry) -> Result<Self, Error> {
        let config = config::inspect(a)?;
        for (i, value) in profile.params.into_iter().enumerate() {
            if a.read(Register::Dart(i as u16 * 4))? != value { return Err(Error::NotSupported); }
        }
        if a.read(Register::Dart(0x200))? != 0 || a.read(Register::Dart(0x208))? != 0
            || a.read(Register::Dart(0x80))? & (1 << 31) != 0
            || a.read(Register::Dart(0x100))? & (1 << 31) != 0 { return Err(Error::Busy); }
        // Stale invalid error/FAR and completed TLB opcode residues are not
        // normalized to zero, acknowledged, or promoted into a drain receipt.
        for offset in [0x124, 0x128, 0x168] {
            if a.read(Register::Port(offset))? != 0 { return Err(Error::Busy); }
        }
        let mut routes = [0; 64];
        for (i, value) in routes.iter_mut().enumerate() {
            *value = a.read(Register::Port(0x828 + i as u16 * 4))?;
            if *value & (1 << 31) != 0 { return Err(Error::Busy); }
        }
        let (mut enables, mut tcr, mut ttbr) = (Vec::new(), Vec::new(), Vec::new());
        enables.try_reserve_exact(geometry.sids.div_ceil(32)).map_err(|_| Error::NoMemory)?;
        tcr.try_reserve_exact(geometry.sids).map_err(|_| Error::NoMemory)?;
        ttbr.try_reserve_exact(geometry.sids).map_err(|_| Error::NoMemory)?;
        for i in 0..geometry.sids.div_ceil(32) { enables.push(a.read(Register::Dart(0xc00 + i as u16 * 4))?); }
        for i in 0..geometry.sids {
            tcr.push(a.read(Register::Dart(0x1000 + i as u16 * 4))?);
            ttbr.push(a.read(Register::Dart(0x1400 + i as u16 * 4))?);
        }
        if config != config::inspect(a)? { return Err(Error::Busy); }
        Ok(Self { config, enables, tcr, ttbr, routes })
    }
    fn inactive(&self) -> bool {
        self.enables.iter().all(|v| *v == 0) && self.tcr.iter().all(|v| *v == 1)
            && self.ttbr.iter().all(|v| *v == 0)
    }
    fn owned(&self, old: &Self, root: u32) -> bool {
        self.config == old.config && self.routes == old.routes && self.tcr.iter().all(|v| *v == 1)
            && self.enables[0] == 1 && self.enables[1..].iter().all(|v| *v == 0)
            && self.ttbr[0] == root && self.ttbr[1..].iter().all(|v| *v == 0)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase { Fresh, Preparing, Active, Sealed }
struct Mapping<M> { _memory: M, iova: u64, length: u64 }
struct State<B: Backend> {
    published: bool,
    tables: Vec<B::Table>,
    mappings: Vec<Mapping<B::Memory>>,
    baseline: Option<Snapshot>,
    metadata: Option<B::Charge>,
    bytes: u64,
}
impl<B: Backend> Drop for State<B> {
    fn drop(&mut self) {
        // The native static group owns this state until reset. This fail-safe
        // also prevents a last wrapper/error drop from releasing published RAM.
        // No allocation, frame scan, or arbitrary metadata destruction occurs.
        if self.published {
            core::mem::forget(core::mem::take(&mut self.tables));
            core::mem::forget(core::mem::take(&mut self.mappings));
            core::mem::forget(self.baseline.take());
            core::mem::forget(self.metadata.take());
        }
    }
}
pub struct Engine<B: Backend> { backend: B, profile: Profile, phase: Phase, owner: u64, epoch: u64, state: Option<State<B>> }
impl<B: Backend> Engine<B> {
    pub fn new(backend: B, profile: Profile) -> Self { Self { backend, profile, phase: Phase::Fresh, owner: 0, epoch: 0, state: None } }
    pub fn phase(&self) -> Phase { self.phase }
    pub fn counts(&self) -> (usize, usize, u64) { self.state.as_ref().map_or((0, 0, 0), |s| (s.tables.len(), s.mappings.len(), s.bytes)) }
    fn authorize(&self, lease: &Lease) -> Result<(), Error> {
        if !lease.live() || self.owner != lease.owner || self.epoch != lease.epoch { Err(Error::AccessDenied) } else { Ok(()) }
    }
    pub fn claim(&mut self, lease: &Lease) -> Result<(), Error> {
        if self.phase != Phase::Fresh { return Err(Error::Busy); }
        if lease.owner == 0 || lease.epoch != 1 || !lease.live() { return Err(Error::AccessDenied); }
        self.owner = lease.owner; self.epoch = lease.epoch; self.phase = Phase::Preparing;
        let result = self.claim_inner(lease);
        if result.is_err() || !lease.live() {
            self.seal(lease);
            if self.state.as_ref().is_some_and(|s| !s.published) { self.state.take(); }
            return result.and(Err(Error::AccessDenied));
        }
        self.phase = Phase::Active;
        Ok(())
    }
    fn claim_inner(&mut self, lease: &Lease) -> Result<(), Error> {
        let geometry = self.profile.geometry()?;
        let metadata = self.backend.metadata(METADATA_BYTES)?;
        let mut state = State::<B> { published: false, tables: Vec::new(), mappings: Vec::new(), baseline: None, metadata: Some(metadata), bytes: 0 };
        state.tables.try_reserve_exact(129).map_err(|_| Error::NoMemory)?;
        state.mappings.try_reserve_exact(MAX_MAPS).map_err(|_| Error::NoMemory)?;
        self.state = Some(state);
        let state = self.state.as_mut().unwrap();
        let mut a = Access::new(&mut self.backend, lease, false)?;
        let baseline = Snapshot::read(&mut a, self.profile, geometry)?;
        if !baseline.inactive() { return Err(Error::Busy); }
        state.baseline = Some(baseline);
        let table = a.io.table(usize::MAX, 1 << geometry.pa)?;
        let physical = B::table_physical(&table);
        if physical % GRANULE != 0 || physical.checked_add(GRANULE).is_none_or(|v| v > 1 << geometry.pa) {
            return Err(Error::OutOfRange);
        }
        let root = u32::try_from(physical >> 12).map_err(|_| Error::OutOfRange)? | 1;
        state.tables.push(table);
        // Custody and full reservation precede the first attempted store.
        state.published = true;
        a.write_dart(0xc20, 1)?;
        a.write_dart(0x1000, 0)?;
        a.flush()?;
        a.write_dart(0x1400, root)?;
        a.write_dart(0x1000, 1)?;
        a.write_dart(0xc00, 1)?;
        a.flush()?;
        let after = Snapshot::read(&mut a, self.profile, geometry)?;
        if !after.owned(state.baseline.as_ref().unwrap(), root) { return Err(Error::Busy); }
        a.tick()
    }
    pub fn map(&mut self, lease: &Lease, memory: B::Memory, offset: u64, length: u64, iova: u64, flags: u64) -> Result<(), Error> {
        self.authorize(lease)?;
        if self.phase != Phase::Active { return Err(Error::AccessDenied); }
        if length == 0 || (offset | length | iova) % GRANULE != 0 || iova < GRANULE
            || iova.checked_add(length).is_none_or(|v| v > MSI_START)
            || flags == 0 || flags & !(dma::READ | dma::WRITE) != 0 { return Err(Error::InvalidArgs); }
        let physical = B::contiguous(&memory, offset, length).ok_or(Error::InvalidArgs)?;
        let geometry = self.profile.geometry()?;
        if physical % GRANULE != 0 || physical.checked_add(length).is_none_or(|v| v > 1 << geometry.pa || v > 1 << 42) { return Err(Error::InvalidArgs); }
        let state = self.state.as_mut().unwrap();
        if state.bytes.checked_add(length).is_none_or(|v| v > MAX_MAPPED) || state.mappings.len() == MAX_MAPS { return Err(Error::NoResources); }
        if state.mappings.iter().any(|m| iova < m.iova + m.length && iova + length > m.iova) { return Err(Error::Busy); }
        let mut added = Vec::new();
        let first = (iova >> 25) as usize;
        let last = ((iova + length - 1) >> 25) as usize;
        added.try_reserve_exact(last - first + 1).map_err(|_| Error::NoMemory)?;
        for index in first..=last {
            if !state.tables.iter().any(|t| B::table_index(t) == index) { added.push(self.backend.table(index, 1 << geometry.pa)?); }
        }
        // Every allocation above is unpublished and can still unwind. From
        // here the retained map record precedes every visible PTE/link update.
        state.mappings.push(Mapping { _memory: memory, iova, length });
        state.bytes += length;
        let result = (|| {
            let mut a = Access::new(&mut self.backend, lease, false)?;
            let before = Snapshot::read(&mut a, self.profile, geometry)?;
            let root = u32::try_from(B::table_physical(&state.tables[0]) >> 12).map_err(|_| Error::OutOfRange)? | 1;
            if !before.owned(state.baseline.as_ref().unwrap(), root) { return Err(Error::Busy); }
            for table in added {
                let physical = B::table_physical(&table);
                if physical % GRANULE != 0 || physical.checked_add(GRANULE).is_none_or(|v| v > 1 << geometry.pa) { return Err(Error::OutOfRange); }
                let index = B::table_index(&table);
                state.tables.push(table); // Retained before publishing its root link.
                a.tick()?;
                a.io.barrier();
                a.io.pte(&state.tables[0], index, (physical >> 4) | 1);
            }
            for at in (0..length).step_by(GRANULE as usize) {
                let address = iova + at;
                let table = state.tables.iter().find(|t| B::table_index(t) == (address >> 25) as usize).unwrap();
                let value = ((physical + at) >> 4) | LEAF_END | 1
                    | if flags & dma::READ == 0 { 8 } else { 0 }
                    | if flags & dma::WRITE == 0 { 4 } else { 0 };
                a.tick()?;
                a.io.pte(table, (address >> 14 & 2047) as usize, value);
            }
            a.flush()?;
            let after = Snapshot::read(&mut a, self.profile, geometry)?;
            if !after.owned(state.baseline.as_ref().unwrap(), root) { return Err(Error::Busy); }
            a.tick()
        })();
        if result.is_err() || !lease.live() { self.seal(lease); return result.and(Err(Error::AccessDenied)); }
        Ok(())
    }
    pub fn unmap(&self, lease: &Lease) -> Result<(), Error> { self.authorize(lease)?; Err(Error::NotSupported) }
    pub fn seal(&mut self, lease: &Lease) {
        if self.owner != lease.owner || self.epoch != lease.epoch { return; }
        if self.phase == Phase::Sealed { return; }
        self.phase = Phase::Sealed;
        if !self.state.as_ref().is_some_and(|s| s.published) || self.backend.externally_blocked() { return; }
        // No translation flush, endpoint/host command, IRQ ACK or reclamation.
        // If power/clock is uncertain, keep all custody without speculative I/O.
        let _ = (|| {
            let mut a = Access::new(&mut self.backend, lease, true)?;
            a.write_dart(0xc20, 1)?;
            a.write_dart(0x1000, 0)?;
            Ok::<(), Error>(())
        })();
    }
}
