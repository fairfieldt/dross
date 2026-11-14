// SPDX-License-Identifier: GPL-2.0-or-later
//! Initial, retained PCIe table ownership. Same policy runs over CPU backends.
//! No BME, reset, RID, MSI, IRQ-unmask, unmap or reclaim operation exists here.
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::{Error, dma};
use super::{config,trace::{Trace,Stage,Rule}};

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
/// Sealed policy-to-native context after the complete inactive snapshot.
/// The supplied absolute deadline originates with the trusted native owner.
#[derive(Clone)]
pub struct ColdContext { owner:u64, epoch:u64, deadline:u64, routes:[u32;64] }
impl ColdContext {
    pub fn owner(&self)->u64{self.owner}
    pub fn epoch(&self)->u64{self.epoch}
    pub fn deadline(&self)->u64{self.deadline}
    pub fn routes(&self)->&[u32;64]{&self.routes}
}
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
    /// Successful cold hooks return their latest checked clock watermark; the
    /// policy must merge it before any subsequent access or success.
    fn cold_prepare(&mut self,_context:&ColdContext,_not_before:u64)->Result<u64,Error>{Err(Error::NotSupported)}
    fn cold_store(&mut self,_context:&ColdContext,_register:Register,_value:u32,_not_before:u64)->Result<u64,Error>{Err(Error::NotSupported)}
    fn cold_finish(&mut self,_context:&ColdContext,_not_before:u64)->Result<u64,Error>{Err(Error::NotSupported)}
    fn cold_topology(&mut self,_context:&ColdContext,_not_before:u64)->Result<(super::cold_boundary::TopologyEvidence,u64),Error>{Err(Error::NotSupported)}
    fn cold_passive1(&mut self,_context:&ColdContext,_not_before:u64)->Result<(super::cold_boundary::PassiveEvidence,u64),Error>{Err(Error::NotSupported)}
    fn cold_blocked(&self)->bool{self.externally_blocked()}
    /// A proven release's stores (`Engine::release`): root-port COMMAND, the port's MSI and RID2SID registers and
    /// the owned SID's DART controls, after the owner is gone and its stream is blocked.
    fn released_store(&mut self,_register:Register,_value:u32)->Result<(),Error>{Err(Error::NotSupported)}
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
/// `held`: inside `block`, the power words its opening check read. Each read in a block checks only what keeps
/// the read safe (power, clocks, reset, link: `live`); function identity, command and bus numbers are checked at
/// the block's start and end. One full check per read cost 15 MMIO reads, 8 of them PCIe config reads, and made a
/// DMA CREATE hold its CPU for 64 ms on hallow.
struct Access<'a, B> { io: &'a mut B, lease: &'a Lease, last: u64, until: u64, closing_ok: bool, cold_only: bool, trace: &'a mut Trace, held: Option<[u32; 4]> }
impl<'a, B: Backend> Access<'a, B> {
    fn new(io: &'a mut B, lease: &'a Lease, closing_ok: bool, trace: &'a mut Trace) -> Result<Self, Error> {
        let now = io.now();
        Ok(Self { io, lease, last: now, until: now.checked_add(LIMIT_NS).ok_or(Error::TimedOut)?, closing_ok, cold_only:false, trace, held: None })
    }
    fn tick(&mut self) -> Result<(), Error> {
        if self.cold_only && self.io.cold_blocked() { return Err(Error::AccessDenied); }
        if !self.closing_ok && !self.lease.live() { return Err(Error::AccessDenied); }
        let now = self.io.now();
        if now < self.last || now >= self.until { self.trace.fail(Rule::Clock,None,self.until,u64::MAX,now,true);return Err(Error::TimedOut); }
        self.last = now;
        Ok(())
    }
    fn raw(&mut self, r: Register) -> Result<u32, Error> {
        self.tick()?;
        let value = match self.io.read(r){Ok(value)=>value,Err(error)=>{self.trace.fail(Rule::Read,Some(r),0,0,0,false);return Err(error)}};
        self.trace.observe(r,value);
        self.tick()?;
        Ok(value)
    }
    fn power(&mut self) -> Result<[u32; 4], Error> {
        let mut words = [0; 4];
        for (word, offset) in words.iter_mut().zip(POWER) {
            *word = self.raw(Register::Power(offset))?;
            if *word & 255 != 255 || *word & ((1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) != 0 {
                self.trace.fail(Rule::Masked,Some(Register::Power(offset)),255,255|((1<<31)|(1<<28)|(1<<11)|(1<<10)),*word as u64,true);
                return Err(Error::NotSupported);
            }
        }
        Ok(words)
    }
    /// Power on, clocks running, out of reset, link up: what a read needs to be safe.
    fn live(&mut self) -> Result<[u32; 4], Error> {
        let power = self.power()?;
        for (offset, set, clear) in [(0x800, 1, 0), (0x804, 1, 0), (0x814, 1, 0), (0x208, 1, 4)] {
            let value = self.raw(Register::Port(offset))?;
            if value == u32::MAX || value & set != set || value & clear != 0 {
                self.trace.fail(if value==u32::MAX{Rule::NotAllOnes}else{Rule::Masked},Some(Register::Port(offset)),if value==u32::MAX{u32::MAX as u64}else{set as u64},(set|clear)as u64,value as u64,true);return Err(Error::Busy);
            }
        }
        Ok(power)
    }
    fn fixed(&mut self) -> Result<[u32; 4], Error> {
        let power = self.live()?;
        for (rid, id, command) in [(0, 0x100c106b, 2), (0x100, 0x443314e4, 2), (0x101, 0x5f7114e4, 0)] {
            let found=self.raw(Register::Config(rid,0))?;
            if found!=id{self.trace.fail(Rule::Equal,Some(Register::Config(rid,0)),id as u64,u32::MAX as u64,found as u64,true);return Err(Error::Busy)}
            let found=self.raw(Register::Config(rid,4))?;
            if found&0xffff!=command{self.trace.fail(Rule::Masked,Some(Register::Config(rid,4)),command as u64,0xffff,found as u64,true);return Err(Error::Busy)}
        }
        let found=self.raw(Register::Config(0,0x18))?;
        if found&0xff_ffff!=0x010100{self.trace.fail(Rule::Masked,Some(Register::Config(0,0x18)),0x010100,0xff_ffff,found as u64,true);return Err(Error::Busy)}
        Ok(power)
    }
    fn read(&mut self, r: Register) -> Result<u32, Error> {
        if let Some(held) = self.held {
            let now = self.live()?;
            if now != held {for(i,(a,b))in held.iter().zip(now).enumerate(){if *a!=b{self.trace.fail(Rule::Equal,Some(Register::Power(POWER[i])),*a as u64,u32::MAX as u64,b as u64,true);break}}return Err(Error::Busy)}
            let value = self.raw(r)?;
            self.trace.observe(r,value);
            return Ok(value);
        }
        let before = self.fixed()?;
        let value = self.raw(r)?;
        let after=self.fixed()?;
        if before!=after{for(i,(a,b))in before.iter().zip(after).enumerate(){if *a!=b{self.trace.fail(Rule::Equal,Some(Register::Power(POWER[i])),*a as u64,u32::MAX as u64,b as u64,true);break}}return Err(Error::Busy)}
        self.trace.observe(r,value);
        Ok(value)
    }
    fn write_dart(&mut self, offset: u16, value: u32) -> Result<(), Error> {
        if !matches!(offset, 0x80 | 0xc00 | 0xc20 | 0x1000 | 0x1400) { return Err(Error::AccessDenied); }
        if self.held.is_some() { return Err(Error::AccessDenied); }
        let before = self.fixed()?;
        self.tick()?;
        self.io.barrier();
        self.trace.attempted();
        if let Err(error)=self.io.store(Register::Dart(offset),value){self.trace.fail(Rule::Write,Some(Register::Dart(offset)),value as u64,u32::MAX as u64,0,false);return Err(error)}
        self.tick()?;
        let after=self.fixed()?;
        if before!=after{for(i,(a,b))in before.iter().zip(after).enumerate(){if *a!=b{self.trace.fail(Rule::Equal,Some(Register::Power(POWER[i])),*a as u64,u32::MAX as u64,b as u64,true);break}}return Err(Error::Busy)}
        Ok(())
    }
    /// Reads with the full check at the start and the end only (see `held`). Writes never go in a block.
    fn block<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T, Error>) -> Result<T, Error> {
        if self.held.is_some() { return f(self); }
        let before = self.fixed()?;
        self.held = Some(before);
        let result = f(self);
        self.held = None;
        let result = result?;
        let after = self.fixed()?;
        if before!=after{for(i,(a,b))in before.iter().zip(after).enumerate(){if *a!=b{self.trace.fail(Rule::Equal,Some(Register::Power(POWER[i])),*a as u64,u32::MAX as u64,b as u64,true);break}}return Err(Error::Busy)}
        Ok(result)
    }
    fn expect_raw(&mut self,r:Register,expected:u32,mask:u32,error:Error)->Result<u32,Error>{let found=self.read(r)?;if found&mask!=expected{self.trace.fail(if mask==u32::MAX{Rule::Equal}else{Rule::Masked},Some(r),expected as u64,mask as u64,found as u64,true);return Err(error)}Ok(found)}
    fn expect(&mut self,r:Register,expected:u32,mask:u32,error:Error)->Result<(),Error>{self.expect_raw(r,expected,mask,error).map(|_|())}
    fn flush(&mut self) -> Result<(), Error> {
        self.write_dart(0x80, 0x100)?; // FLUSH_SID, exact owned SID0.
        while self.read(Register::Dart(0x80))? & (1 << 31) != 0 {}
        self.io.barrier();
        Ok(())
    }
}
impl<B: Backend> config::Read for Access<'_, B> {
    fn refused(&mut self,rid:u16,offset:u16,expected:u32,mask:u32,observed:u32){self.trace.fail(if mask==u32::MAX{Rule::Equal}else{Rule::Masked},Some(Register::Config(rid,offset)),expected as u64,mask as u64,observed as u64,true)}
    fn config32(&mut self, rid: u16, offset: u16) -> Result<u32, Error> {
        if (rid != 0 && !(0x100..=0x1ff).contains(&rid)) || offset > 0xffc || offset % 4 != 0 {
            return Err(Error::AccessDenied);
        }
        self.read(Register::Config(rid, offset))
    }
}
const SNAPSHOT_DART:[u16;9]=[0,4,8,12,0x200,0x208,0x104,0x80,0x100];
#[derive(Debug)]
struct Snapshot { fixed:[u32;12], config: config::Manifest, enables: Vec<u32>, tcr: Vec<u32>, ttbr: Vec<u32>, routes: [u32; 64] }
impl Snapshot {
    fn read<B: Backend>(a: &mut Access<'_, B>, profile: Profile, geometry: Geometry) -> Result<Self, Error> {
        // Reads only, so one block: the full check before and after, the live check before each read.
        a.block(|a| Self::read_block(a, profile, geometry))
    }
    fn read_block<B: Backend>(a: &mut Access<'_, B>, profile: Profile, geometry: Geometry) -> Result<Self, Error> {
        a.trace.snapshot();a.trace.stage(Stage::ConfigFirst);
        let config = config::inspect(a)?;a.trace.stage(Stage::Parameters);
        let mut fixed=[0;12];
        for (i, value) in profile.params.into_iter().enumerate() {
            fixed[i]=a.expect_raw(Register::Dart(i as u16*4),value,u32::MAX,Error::NotSupported)?;
        }
        a.trace.stage(Stage::Protection);
        for (i,offset) in SNAPSHOT_DART.into_iter().enumerate().skip(4){fixed[i]=a.expect_raw(Register::Dart(offset),0,if i>=7{1<<31}else{u32::MAX},Error::Busy)?;}
        // Stale invalid error/FAR and completed TLB opcode residues are not
        // normalized to zero, acknowledged, or promoted into a drain receipt.
        a.trace.stage(Stage::Routes);
        for (i,offset) in [0x124,0x128,0x168].into_iter().enumerate(){fixed[9+i]=a.expect_raw(Register::Port(offset),0,u32::MAX,Error::Busy)?;}
        let mut routes = [0; 64];
        for (i, value) in routes.iter_mut().enumerate() {
            *value = a.read(Register::Port(0x828 + i as u16 * 4))?;
            if *value&(1<<31)!=0{a.trace.fail(Rule::Masked,Some(Register::Port(0x828+i as u16*4)),0,1<<31,*value as u64,true);return Err(Error::Busy)}
        }
        let (mut enables, mut tcr, mut ttbr) = (Vec::new(), Vec::new(), Vec::new());
        enables.try_reserve_exact(geometry.sids.div_ceil(32)).map_err(|_| Error::NoMemory)?;
        tcr.try_reserve_exact(geometry.sids).map_err(|_| Error::NoMemory)?;
        ttbr.try_reserve_exact(geometry.sids).map_err(|_| Error::NoMemory)?;
        a.trace.stage(Stage::Streams);
        for i in 0..geometry.sids.div_ceil(32) { enables.push(a.read(Register::Dart(0xc00 + i as u16 * 4))?); }
        for i in 0..geometry.sids {
            tcr.push(a.read(Register::Dart(0x1000 + i as u16 * 4))?);
            ttbr.push(a.read(Register::Dart(0x1400 + i as u16 * 4))?);
        }
        a.trace.stage(Stage::ConfigRepeat);let repeated=config::inspect(a)?;
        if config!=repeated{a.trace.manifests(&config,&repeated);return Err(Error::Busy)}
        Ok(Self { fixed, config, enables, tcr, ttbr, routes })
    }
    fn inactive(&self) -> bool {
        self.enables.iter().all(|v| *v == 0) && self.tcr.iter().all(|v| *v == 1)
            && self.ttbr.iter().all(|v| *v == 0)
    }
    fn inactive_refusal(&self,t:&mut Trace){
        for(values,base,expected)in[(&self.enables,0xc00,0),(&self.tcr,0x1000,1),(&self.ttbr,0x1400,0)]{
            for(i,&value)in values.iter().enumerate(){if value!=expected{t.fail(Rule::Equal,Some(Register::Dart(base+i as u16*4)),expected as u64,u32::MAX as u64,value as u64,true);return}}
        }
    }
    fn owned_refusal(&self,old:&Self,root:u32,t:&mut Trace){
        if self.config!=old.config{t.manifests(&old.config,&self.config);return}
        for(i,(&expected,&value))in old.routes.iter().zip(&self.routes).enumerate(){if value!=expected{t.fail(Rule::Equal,Some(Register::Port(0x828+i as u16*4)),expected as u64,u32::MAX as u64,value as u64,true);return}}
        for(i,&value)in self.tcr.iter().enumerate(){if value!=1{t.fail(Rule::Equal,Some(Register::Dart(0x1000+i as u16*4)),1,u32::MAX as u64,value as u64,true);return}}
        for(i,&value)in self.enables.iter().enumerate(){let expected=u32::from(i==0);if value!=expected{t.fail(Rule::Equal,Some(Register::Dart(0xc00+i as u16*4)),expected as u64,u32::MAX as u64,value as u64,true);return}}
        for(i,&value)in self.ttbr.iter().enumerate(){let expected=if i==0{root}else{0};if value!=expected{t.fail(Rule::Equal,Some(Register::Dart(0x1400+i as u16*4)),expected as u64,u32::MAX as u64,value as u64,true);return}}
    }
    fn owned(&self, old: &Self, root: u32) -> bool {
        self.config == old.config && self.routes == old.routes && self.tcr.iter().all(|v| *v == 1)
            && self.enables[0] == 1 && self.enables[1..].iter().all(|v| *v == 0)
            && self.ttbr[0] == root && self.ttbr[1..].iter().all(|v| *v == 0)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase { Fresh, Preparing, Active, Sealed, DenyOnly, TopologyQualified, Passive1 }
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
/// The release's endpoint-reset steps (`Engine::reset_endpoint`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResetStep { #[default] Before, SecondaryBusReset, PortInReset, After }
/// Per step: LTSSM control, link status, PORT_INTSTAT and PORT_PERST_OFF, as read then.
#[derive(Clone, Copy, Debug, Default)]
pub struct ResetLog { pub steps: [(ResetStep, [u32; 4]); 4], pub count: usize }
impl ResetLog {
    fn sample<B: Backend>(&mut self, r: &mut Released<'_, B>, step: ResetStep) -> Result<(), Error> {
        let mut words = [0; 4];
        for (word, offset) in words.iter_mut().zip([LTSSM, LINK_STATUS, PORT_EVENTS, PORT_PERST]) { *word = r.read(Register::Port(offset))?; }
        if self.count < self.steps.len() { self.steps[self.count] = (step, words); self.count += 1; }
        Ok(())
    }
}
/// `generation`: the lease epoch the next claim must carry; a proven release moves it on. `stopped`: a release has
/// done its first half (`release_stop`) and waits to finish.
pub struct Engine<B: Backend> { backend: B, profile: Profile, phase: Phase, owner: u64, epoch: u64, generation: u64, stopped: bool, reset_log: ResetLog, root_baseline: Option<[u32; 2]>, state: Option<State<B>>, trace:Trace, cold: Option<(u64,u64)>, cold_after:Option<Snapshot>, cold_topology:Option<super::cold_boundary::TopologyEvidence>, cold_passive1:Option<super::cold_boundary::PassiveEvidence> }
impl<B: Backend> Engine<B> {
    pub fn new(backend: B, profile: Profile) -> Self { Self { backend, profile, phase: Phase::Fresh, owner: 0, epoch: 0, generation: 1, stopped: false, reset_log: ResetLog { steps: [(ResetStep::Before, [0; 4]); 4], count: 0 }, root_baseline: None, state: None, trace:Trace::new(), cold:None, cold_after:None, cold_topology:None, cold_passive1:None } }
    pub fn diagnostic(&self)->Trace{self.trace}
    pub fn phase(&self) -> Phase { self.phase }
    pub fn generation(&self) -> u64 { self.generation }
    pub fn counts(&self) -> (usize, usize, u64) { self.state.as_ref().map_or((0, 0, 0), |s| (s.tables.len(), s.mappings.len(), s.bytes)) }
    fn authorize(&self, lease: &Lease) -> Result<(), Error> {
        if !lease.live() || self.owner != lease.owner || self.epoch != lease.epoch { Err(Error::AccessDenied) } else { Ok(()) }
    }
    pub fn claim(&mut self, lease: &Lease) -> Result<(), Error> {
        self.trace.begin(Stage::Claim);
        if self.phase!=Phase::Fresh{self.trace.fail(Rule::Phase,None,Phase::Fresh as u64,u64::MAX,self.phase as u64,true);return Err(Error::Busy)}
        if lease.owner == 0 || lease.epoch != self.generation || !lease.live() { return Err(Error::AccessDenied); }
        self.owner = lease.owner; self.epoch = lease.epoch; self.phase = Phase::Preparing;
        let result = self.claim_inner(lease);
        if result.is_err() || !lease.live() {
            self.trace.returned();self.seal(lease);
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
        let mut a = Access::new(&mut self.backend, lease, false,&mut self.trace)?;
        a.trace.stage(Stage::Discovery);a.block(|a|config::discover(a))?;
        let baseline = Snapshot::read(&mut a, self.profile, geometry)?;
        // The root port's memory windows as the owner's cold path left them, from the snapshot: a release returns
        // them, since a running owner widens the window for Bluetooth (run 280: c300c000) and the next cold path
        // expects these. Bus numbers need no record: every access checks them (`Access::fixed`).
        let word = |offset| baseline.config.words.iter().find(|w| w.rid == 0 && w.offset == offset).map(|w| w.value);
        self.root_baseline = word(0x20).zip(word(0x24)).map(|(memory, prefetch)| [memory, prefetch]);
        a.trace.stage(Stage::Inactive);
        if !baseline.inactive(){baseline.inactive_refusal(a.trace);return Err(Error::Busy)}
        state.baseline = Some(baseline);
        let table = a.io.table(usize::MAX, 1 << geometry.pa)?;
        let physical = B::table_physical(&table);
        if physical % GRANULE != 0 || physical.checked_add(GRANULE).is_none_or(|v| v > 1 << geometry.pa) {
            return Err(Error::OutOfRange);
        }
        let root = u32::try_from(physical >> 12).map_err(|_| Error::OutOfRange)? | 1;
        state.tables.push(table);
        // Custody and full reservation precede the first attempted store.
        state.published = true;a.trace.stage(Stage::Install);
        a.write_dart(0xc20, 1)?;
        a.write_dart(0x1000, 0)?;
        a.flush()?;
        a.write_dart(0x1400, root)?;
        a.write_dart(0x1000, 1)?;
        a.write_dart(0xc00, 1)?;
        a.flush()?;
        let after = Snapshot::read(&mut a, self.profile, geometry)?;
        a.trace.stage(Stage::Owned);
        if !after.owned(state.baseline.as_ref().unwrap(),root){after.owned_refusal(state.baseline.as_ref().unwrap(),root,a.trace);return Err(Error::Busy)}
        a.tick()
    }
    pub fn map(&mut self, lease: &Lease, memory: B::Memory, offset: u64, length: u64, iova: u64, flags: u64) -> Result<(), Error> {
        self.trace.begin(Stage::Map);self.authorize(lease)?;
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
            let mut a = Access::new(&mut self.backend, lease, false,&mut self.trace)?;
            let before = Snapshot::read(&mut a, self.profile, geometry)?;
            let root = u32::try_from(B::table_physical(&state.tables[0]) >> 12).map_err(|_| Error::OutOfRange)? | 1;
            a.trace.stage(Stage::Owned);
            if !before.owned(state.baseline.as_ref().unwrap(),root){before.owned_refusal(state.baseline.as_ref().unwrap(),root,a.trace);return Err(Error::Busy)}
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
            a.trace.stage(Stage::Owned);
        if !after.owned(state.baseline.as_ref().unwrap(),root){after.owned_refusal(state.baseline.as_ref().unwrap(),root,a.trace);return Err(Error::Busy)}
            a.tick()
        })();
        if result.is_err() || !lease.live() { self.trace.returned();self.seal(lease); return result.and(Err(Error::AccessDenied)); }
        Ok(())
    }
    pub fn unmap(&self, lease: &Lease) -> Result<(), Error> { self.authorize(lease)?; Err(Error::NotSupported) }
    pub fn seal(&mut self, lease: &Lease) {
        if self.owner != lease.owner || self.epoch != lease.epoch { return; }
        if self.phase == Phase::Sealed { return; }
        self.phase = Phase::Sealed;self.trace.stage(Stage::Seal);
        // Cold operations never publish translation/bypass or a valid root.
        // Closing preserves enabled blocked streams; SID disable is not deny.
        if self.cold.is_some() { lease.close(); return; }
        if !self.state.as_ref().is_some_and(|s| s.published) || self.backend.externally_blocked() { return; }
        // No translation flush, endpoint/host command, IRQ ACK or reclamation.
        // If power/clock is uncertain, keep all custody without speculative I/O.
        // Blocking is safe whatever the endpoint did, so these stores check only power and clocks, as the fault
        // boundary's block does (fault.rs): the owner may have left bus mastering on, which the full check refuses.
        let trace = &mut self.trace;
        let _ = (|| {
            let mut r = Released::new(&mut self.backend)?;
            trace.attempted();
            r.block_store(0xc20, 1)?;
            trace.attempted();
            r.block_store(0x1000, 0)?;
            Ok::<(), Error>(())
        })();
    }
    /// Proven release (DRIVER-RESTART.md section 3), for a sealed map-capable owner whose View is gone. It reads
    /// only the PCIe power, clock and port registers the kernel trusts, never the endpoint (it may be unpowered):
    /// 1. the owned stream reads blocked (the seal's DART stores took effect);
    /// 2. bus mastering stops at the root port: COMMAND back to its boot value 0, read back, which is what the next
    ///    owner's cold path admits before it sizes the BARs (run 280 refused 2, the claim-time value).
    ///    A bridge without BME forwards no request from bus 1 upstream, so no DMA or MSI reaches the DART;
    /// 3. the SID is flushed, then its TTBR and TCR return to the boot values, flushed again;
    /// 4. the endpoint is reset, so a chip that kept its old ring addresses cannot resume DMA when the next owner
    ///    turns bus mastering back on, whatever that owner does. A link that goes down resets every function on it
    ///    (PCIe DL_Down). Stopping training alone does not take a trained link down on this controller
    ///    (results/apple-m2/wifi-pcie/restart-tests/run-277-slot), and neither way below is proven here yet, so
    ///    each step is logged (`ResetLog`): (a) a secondary bus reset from the root port (Bridge Control bit 6, held
    ///    2 ms), proven by the port's link-down event within 50 ms; else (b) the root port itself held in reset
    ///    (PORT_PERST_OFF cleared and read back), proven by a link-down event or the link-status bit clearing
    ///    within 50 ms (the register taking the write is not the chip's reset), then out of reset with its bus
    ///    numbers and windows restored, since that reset clears them (run 22). Training is then stopped so the link
    ///    stays down for the next owner's cold path. Neither proven: kept sealed;
    /// 5. the port's MSI and RID2SID registers return to the claim's baseline, read back;
    /// 6. only then are the tables, maps and metadata freed and the phase made Fresh for the next generation.
    /// Any failure keeps the seal and everything it retains, as before.
    pub fn release(&mut self, lease: &Lease) -> Result<(), Error> {
        self.release_stop(lease)?;
        self.release_finish(lease)
    }
    /// Steps 1-3: DMA stopped at the bridge and the DART back at its boot values. The link and its config space
    /// still answer, so a function owned by another process (Bluetooth, owner.rs `release`) can stop touching its
    /// BARs before `release_finish` takes the link down.
    pub fn release_stop(&mut self, lease: &Lease) -> Result<(), Error> {
        self.releasable(lease)?;
        if self.stopped { return Err(Error::InvalidArgs); }
        self.generation.checked_add(1).ok_or(Error::NoResources)?;
        let mut r = Released::new(&mut self.backend)?;
        if r.read(Register::Dart(0x1000))? != 0 || r.read(Register::Dart(0xc00))? & 1 != 0 { return Err(Error::Busy); }
        r.store(Register::Config(0, 4), 0)?;
        if r.read(Register::Config(0, 4))? & 0xffff != 0 { return Err(Error::Busy); }
        r.flush()?;
        r.store(Register::Dart(0x1400), 0)?;
        r.store(Register::Dart(0x1000), 1)?;
        r.flush()?;
        if r.read(Register::Dart(0x1400))? != 0 || r.read(Register::Dart(0x1000))? != 1 || r.read(Register::Dart(0xc00))? & 1 != 0 { return Err(Error::Busy); }
        self.stopped = true;
        Ok(())
    }
    /// Steps 4-6, after `release_stop`.
    pub fn release_finish(&mut self, lease: &Lease) -> Result<(), Error> {
        self.releasable(lease)?;
        if !self.stopped { return Err(Error::InvalidArgs); }
        let routes = self.state.as_ref().and_then(|s| s.baseline.as_ref()).ok_or(Error::NotFound)?.routes;
        // Fails before anything is torn down if no generation is left.
        let next = self.generation.checked_add(1).ok_or(Error::NoResources)?;
        let mut r = Released::new(&mut self.backend)?;
        let mut log = ResetLog::default();
        let windows = self.root_baseline.ok_or(Error::NotFound)?;
        let reset = Self::reset_endpoint(&mut r, &mut log, windows);
        self.reset_log = log;
        reset?;
        for offset in [0x124, 0x128, 0x168] {
            if r.read(Register::Port(offset))? != 0 { r.store(Register::Port(offset), 0)?; }
            if r.read(Register::Port(offset))? != 0 { return Err(Error::Busy); }
        }
        for (i, &route) in routes.iter().enumerate() {
            let at = Register::Port(0x828 + i as u16 * 4);
            if r.read(at)? != route { r.store(at, route)?; }
            if r.read(at)? != route { return Err(Error::Busy); }
        }
        // Nothing can reach these tables now: free them, the maps' memory and the metadata charge.
        let mut state = self.state.take().unwrap();
        state.published = false;
        drop(state);
        self.phase = Phase::Fresh; self.owner = 0; self.epoch = 0; self.generation = next; self.stopped = false;
        Ok(())
    }
    /// Step 4 (see `release`). Ok once one of the two resets is proven.
    fn reset_endpoint(r: &mut Released<'_, B>, log: &mut ResetLog, windows: [u32; 2]) -> Result<(), Error> {
        let root = [r.read(Register::Config(0, 0x18))?, windows[0], windows[1]];
        log.sample(r, ResetStep::Before)?;
        r.store(Register::Port(PORT_EVENTS), LINK_DOWN)?;
        let bridge = r.read(Register::Config(0, BRIDGE))?;
        r.store(Register::Config(0, BRIDGE), bridge | SECONDARY_RESET)?;
        r.hold(RESET_HOLD_NS)?;
        r.store(Register::Config(0, BRIDGE), bridge & !SECONDARY_RESET)?;
        let mut proven = r.wait(Register::Port(PORT_EVENTS), LINK_DOWN, LINK_DOWN_NS)?;
        log.sample(r, ResetStep::SecondaryBusReset)?;
        if !proven {
            // The root port in reset: its own power and clock checks only, since PORT_PERST_OFF and STATUS read
            // reset while it lasts.
            r.port_reset = true;
            let result = (|| {
                r.store(Register::Port(PORT_PERST), 0)?;
                let held = r.read(Register::Port(PORT_PERST))? & 1 == 0;
                r.hold(RESET_HOLD_NS)?;
                // The register taking the write is not the chip's reset: the link must be seen to go, as a
                // link-down event or the link-status bit clear, within 50 ms.
                let gone = r.until(LINK_DOWN_NS, |r| Ok(r.read(Register::Port(PORT_EVENTS))? & LINK_DOWN != 0
                    || r.read(Register::Port(LINK_STATUS))? & 1 == 0))?;
                let still = r.read(Register::Port(PORT_PERST))? & 1 == 0;
                log.sample(r, ResetStep::PortInReset)?;
                r.store(Register::Port(PORT_PERST), 1)?;
                r.hold(RESET_HOLD_NS)?;
                Ok::<bool, Error>(held && still && gone)
            })();
            r.port_reset = false;
            proven = result?;
            r.store(Register::Config(0, 4), 0)?;
            if r.read(Register::Config(0, 4))? & 0xffff != 0 { return Err(Error::Busy); }
        }
        // Either way, the root port's bus numbers and windows as at the claim (the port reset clears them; a running
        // owner may have widened the window).
        for (offset, value) in [0x18u16, 0x20, 0x24].into_iter().zip(root) {
            if r.read(Register::Config(0, offset))? != value { r.store(Register::Config(0, offset), value)?; }
            if r.read(Register::Config(0, offset))? != value { return Err(Error::Busy); }
        }
        r.store(Register::Port(LTSSM), 0)?;
        r.store(Register::Port(PORT_EVENTS), LINK_DOWN)?;
        log.sample(r, ResetStep::After)?;
        if proven { Ok(()) } else { Err(Error::TimedOut) }
    }
    /// What the last release's endpoint reset saw, step by step.
    pub fn reset_log(&self) -> ResetLog { self.reset_log }
    fn releasable(&self, lease: &Lease) -> Result<(), Error> {
        if self.owner != lease.owner || self.epoch != lease.epoch || self.phase != Phase::Sealed || self.cold.is_some() || lease.live() {
            return Err(Error::AccessDenied);
        }
        self.state.as_ref().filter(|s| s.published).map(|_| ()).ok_or(Error::NotFound)
    }
}

/// Port LTSSM control (bit 0 runs link training), PORT_INTSTAT and its write-one-to-clear link-down event.
const LTSSM: u16 = 0x80;
const PORT_EVENTS: u16 = 0x100;
const LINK_DOWN: u32 = 1 << 14;
/// How long the release waits for the link-down event after the secondary bus reset.
const LINK_DOWN_NS: u64 = 50_000_000;
/// The root port's Interrupt Line/Pin and Bridge Control dword, and Bridge Control's Secondary Bus Reset bit in it.
const BRIDGE: u16 = 0x3c;
const SECONDARY_RESET: u32 = 1 << 22;
/// LINKSTS: bit 0 reads 1 while the link is up (it can stay 1 after a power-off, so 0 is evidence and 1 is not).
const LINK_STATUS: u16 = 0x208;
/// PORT_PERST_OFF: bit 0 holds the root port out of reset.
const PORT_PERST: u16 = 0x814;
/// How long each reset is held (PCIe asks for at least 1 ms).
const RESET_HOLD_NS: u64 = 2_000_000;
/// The release's register access: before and after every read or store, PCIe power on, clocks running, port
/// out of reset; nothing about the link or the endpoint. One fixed 2 s budget.
/// `port_reset`: the root port is held in reset, so PORT_PERST_OFF and STATUS are not checked.
struct Released<'a, B> { io: &'a mut B, last: u64, until: u64, port_reset: bool }
impl<'a, B: Backend> Released<'a, B> {
    fn new(io: &'a mut B) -> Result<Self, Error> {
        let now = io.now();
        Ok(Self { io, last: now, until: now.checked_add(LIMIT_NS).ok_or(Error::TimedOut)?, port_reset: false })
    }
    fn guard(&mut self) -> Result<[u32; 7], Error> {
        let now = self.io.now();
        if now < self.last || now >= self.until { return Err(Error::TimedOut); }
        self.last = now;
        let mut words = [0; 7];
        for (i, offset) in POWER.into_iter().enumerate() {
            words[i] = self.io.read(Register::Power(offset))?;
            if words[i] & 255 != 255 || words[i] & ((1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) != 0 { return Err(Error::Busy); }
        }
        for (i, offset) in [0x800, 0x804, 0x814].into_iter().enumerate() {
            words[4 + i] = self.io.read(Register::Port(offset))?;
            let checked = i == 0 || !self.port_reset;
            if words[4 + i] == u32::MAX || (checked && words[4 + i] & 1 == 0) { return Err(Error::Busy); }
            // In the port's reset these change by design: not part of the before/after comparison.
            if !checked { words[4 + i] = 0; }
        }
        Ok(words)
    }
    fn read(&mut self, r: Register) -> Result<u32, Error> {
        let before = self.guard()?;
        let value = self.io.read(r)?;
        if self.guard()? != before { return Err(Error::Busy); }
        Ok(value)
    }
    fn store(&mut self, r: Register, value: u32) -> Result<(), Error> {
        let before = self.guard()?;
        self.io.barrier();
        self.io.released_store(r, value)?;
        if self.guard()? != before { return Err(Error::Busy); }
        Ok(())
    }
    /// The seal's stream block, through the ordinary DART store.
    fn block_store(&mut self, offset: u16, value: u32) -> Result<(), Error> {
        let before = self.guard()?;
        self.io.barrier();
        self.io.store(Register::Dart(offset), value)?;
        if self.guard()? != before { return Err(Error::Busy); }
        Ok(())
    }
    /// Spin `ns` on the clock alone, no register access.
    fn hold(&mut self, ns: u64) -> Result<(), Error> {
        let until = self.io.now().saturating_add(ns);
        while self.io.now() < until {}
        if self.io.now() >= self.until { return Err(Error::TimedOut); }
        Ok(())
    }
    /// Whether `seen` holds within `ns`.
    fn until(&mut self, ns: u64, mut seen: impl FnMut(&mut Self) -> Result<bool, Error>) -> Result<bool, Error> {
        let until = self.io.now().saturating_add(ns);
        loop {
            if seen(self)? { return Ok(true); }
            if self.io.now() >= until { return Ok(false); }
        }
    }
    /// Whether `bits` read set in `r` within `ns`.
    fn wait(&mut self, r: Register, bits: u32, ns: u64) -> Result<bool, Error> {
        let until = self.io.now().saturating_add(ns);
        loop {
            if self.read(r)? & bits == bits { return Ok(true); }
            if self.io.now() >= until { return Ok(false); }
        }
    }
    fn flush(&mut self) -> Result<(), Error> {
        self.store(Register::Dart(0x80), 0x100)?;
        while self.read(Register::Dart(0x80))? & (1 << 31) != 0 {}
        self.io.barrier();
        Ok(())
    }
}

#[path="cold.rs"]
mod cold;
