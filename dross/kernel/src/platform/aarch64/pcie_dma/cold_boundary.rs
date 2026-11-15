// SPDX-License-Identifier: GPL-2.0-or-later
//! Separate all-stream cold commit/closure gate. Never disables a stream,
//! publishes a root, acknowledges an error or returns a map-capable object.
use super::core::{ColdContext, J413, LIMIT_NS, Register};
use crate::{
    board::{aic_bindings::Scope, irqsave::IrqMutex},
    process::Process,
};
use alloc::sync::Arc;
use dross_abi::Error;
/// Only the fixed inventory pages can be selected; no raw selector operand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page { Chip, Erom, Cr4, D11_0, D11_1, D11_2 }
impl Page {
    pub fn address(self) -> u32 { match self { Self::Chip=>0x18000000, Self::Erom=>0x18105000,
        Self::Cr4=>0x18130000, Self::D11_0=>0x18131000, Self::D11_1=>0x18132000, Self::D11_2=>0x18133000 } }
}
#[derive(Clone, Copy, Debug)]
pub struct TopologyRead { page:Page, offset:u16 }
impl TopologyRead {
    pub fn page(self)->Page { self.page }
    pub fn offset(self)->u16 { self.offset }
}
use super::cold_passive::{Core, Word, Write, Delay};
fn passive_page(core:Core)->Page{match core{Core::Cr4=>Page::Cr4,Core::D11_0=>Page::D11_0,Core::D11_1=>Page::D11_1,Core::D11_2=>Page::D11_2}}
fn core_index(core:Core)->usize{match core{Core::Cr4=>0,Core::D11_0=>1,Core::D11_1=>2,Core::D11_2=>3}}
fn word_offset(word:Word)->u16{match word{Word::Ioctl=>0x408,Word::Reset=>0x800}}
/// Source-created wrapper store. No caller-selected address or value.
#[derive(Clone,Copy,Debug)]
pub struct PassiveStore{core:Core,write:Write,halt:u32}
impl PassiveStore{
    pub fn core(self)->Core{self.core}
    pub fn write(self)->Write{self.write}
    pub fn page(self)->Page{passive_page(self.core)}
    pub fn offset(self)->u16{match self.write{Write::AssertReset|Write::ReleaseReset=>0x800,_=>0x408}}
    pub fn value(self)->u32{self.write.value(self.core,self.halt).unwrap_or(u32::MAX)}
    pub fn valid(self)->bool{matches!(self.halt,0|0x20)&&self.write.value(self.core,self.halt).is_some()}
}
const PASSIVE_EVENTS:usize=512;
#[derive(Clone,Copy,Debug)]
struct PassiveEvent{packed:u64,clock:u64}
#[derive(Clone,Copy,Debug)]
pub struct PassiveEvidence{complete:bool,events:usize,audit:usize,attempts:usize,deadline:u64,watermark:u64,error:i64,wrappers:[u32;8],valid:u8}
impl PassiveEvidence{
    fn new(deadline:u64)->Self{Self{complete:false,events:0,audit:0,attempts:0,deadline,watermark:0,error:0,wrappers:[0;8],valid:0}}
    pub fn word(&self,index:u64)->Result<u64,Error>{Ok(match index{0=>self.complete as u64,1=>self.events as u64,2=>self.audit as u64,3=>self.attempts as u64,4=>self.deadline,5=>self.watermark,6=>self.error as u64,7=>PASSIVE_EVENTS as u64,8..=15=>self.wrappers[(index-8)as usize]as u64,16=>self.valid as u64,_=>return Err(Error::OutOfRange)})}
}
struct PassiveCapture{summary:PassiveEvidence,events:alloc::vec::Vec<PassiveEvent>,audit:alloc::vec::Vec<u32>}
pub trait Io: Send {
    fn passive_store(&mut self,_store:PassiveStore)->Result<(),Error>{Err(Error::NotSupported)}
    fn topology_select(&mut self, _page:Page)->Result<(),Error>{Err(Error::NotSupported)}
    fn topology_read(&mut self, _read:TopologyRead)->Result<u32,Error>{Err(Error::NotSupported)}
    fn now(&mut self) -> u64;
    /// Nondestructive masked source levels; not an edge-history guarantee.
    fn pending(&mut self) -> Option<u32>;
    fn read(&mut self, register: Register) -> Result<u32, Error>;
    fn store(&mut self, offset: u16, value: u32) -> Result<(), Error>;
}
const WORDS: [u16; 40] = {
    let mut a = [0; 40];
    a[0] = 0x100;
    a[1] = 0x104;
    a[2] = 0x170;
    a[3] = 0x174;
    a[4] = 0x200;
    a[5] = 0x208;
    a[6] = 0xc00;
    a[7] = 0x80;
    let mut i = 0;
    while i < 16 {
        a[8 + i] = 0x1000 + i as u16 * 4;
        a[24 + i] = 0x1400 + i as u16 * 4;
        i += 1;
    }
    a
};
#[derive(Clone, Copy, Debug)]
pub struct Evidence {
    pub source: u32,
    pub event_ns: u64,
    pub sampled_ns: u64,
    /// Cached prefix from the last normal guard, NOT reads performed at fault.
    pub valid: u64,
    pub raw: [u32; 40],
    pub attempted: usize,
}
/// A loaded BAR word is diagnostic before its post-access guards succeed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleValidation { Pending, Valid, Failed(Error) }
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub read: TopologyRead,
    pub raw: Option<u32>,
    pub validation: SampleValidation,
}
impl Sample {
    fn word(&self,index:u64)->Result<u64,Error>{
        Ok(match index {
            0x10000=>self.read.page.address() as u64,
            0x10001=>self.read.offset as u64,
            0x10002=>u64::from(self.raw.is_some()),
            0x10003=>self.raw.unwrap_or(0) as u64,
            0x10004=>match self.validation{SampleValidation::Pending=>0,SampleValidation::Valid=>1,SampleValidation::Failed(_)=>2},
            0x10005=>match self.validation{SampleValidation::Failed(e)=>e as u64,_=>0},
            _=>return Err(Error::OutOfRange),
        })
    }
}
/// Cached observations, including a failed prefix. No passive-state inference.
#[derive(Debug)]
pub struct TopologyEvidence {
    pub chip:u32, pub pointer:u32,
    pub raw:alloc::vec::Vec<u32>, pub audit:alloc::vec::Vec<u32>,
    pub qualified:Option<super::cold_topology::Qualified>,
    pub wrappers:[(u32,u32);4], pub wrapper_valid:u8, pub complete:bool,
    pub sample:Option<Sample>,
}
impl TopologyEvidence {
    fn new()->Self{Self{chip:0,pointer:0,raw:alloc::vec::Vec::new(),audit:alloc::vec::Vec::new(),qualified:None,wrappers:[(0,0);4],wrapper_valid:0,complete:false,sample:None}}
    pub fn word(&self,index:u64)->Result<u64,Error>{
        if (0x10000..=0x10005).contains(&index) {
            return self.sample.ok_or(Error::NotFound)?.word(index);
        }
        match index {
            0=>Ok(self.chip as u64),1=>Ok(self.pointer as u64),2=>Ok(self.raw.len()as u64),
            3=>Ok(self.audit.len()as u64),4=>Ok(self.wrapper_valid as u64),5=>Ok(self.complete as u64),
            6..=13=>{let i=(index-6)as usize;Ok(if i%2==0{self.wrappers[i/2].0}else{self.wrappers[i/2].1}as u64)},
            14.. =>{let i=usize::try_from(index-14).map_err(|_|Error::OutOfRange)?;
                self.raw.get(i).or_else(||i.checked_sub(self.raw.len()).and_then(|n|self.audit.get(n))).map(|v|*v as u64).ok_or(Error::OutOfRange)}
        }
    }
}
struct Binding {
    process: Arc<Process>,
    epoch: u64,
    deadline: u64,
    routes: [u32; 64],
}
struct State<I> {
    io: I,
    binding: Option<Binding>,
    closed: bool,
    last: Option<u64>,
    step: usize,
    attempted: usize,
    valid: u64,
    raw: [u32; 40],
    event: Option<Evidence>,
    finished: bool,
    topology_started: bool,
    topology_capture: Option<TopologyEvidence>,
    topology_sample: Option<Sample>,
    passive_started:bool,
    passive_capture:Option<PassiveCapture>,
    passive_halt:Option<u32>,
    passive_page:Option<Page>,
}
pub struct Controller<I> {
    state: IrqMutex<State<I>>,
    scope: &'static Scope,
}
impl<I: Io> Controller<I> {
    pub fn new(io: I, scope: &'static Scope) -> Self {
        Self {
            state: IrqMutex::new(State {
                io,
                binding: None,
                closed: false,
                last: None,
                step: 0,
                attempted: 0,
                valid: 0,
                raw: [0; 40],
                event: None,
                finished: false,
                topology_started: false,
                topology_capture: None,
                topology_sample: None,
                passive_started:false,
                passive_capture:None,
                passive_halt:None,
                passive_page:None,
            }),
            scope,
        }
    }
    pub fn closed(&self) -> bool {
        self.state.lock().closed
    }
    /// Cold-only polling, including before bind. No DART/config access. Legacy
    /// CREATE/MAP does not call this observer or change its existing policy.
    pub fn blocked(&self) -> bool {
        let mut s = self.state.lock();
        if s.closed {
            return true;
        }
        if self.scope.poisoned() || s.binding.as_ref().is_some_and(|b| b.process.is_dying()) {
            s.closed = true;
            return true;
        }
        if let Some(source) = s.io.pending() {
            let at = s.io.now();
            Self::fault(&mut s, source, at);
            return true;
        }
        false
    }
    pub fn topology_word(&self,index:u64)->Result<u64,Error>{
        let s=self.state.lock();
        if (0x10000..=0x10005).contains(&index){
            // The last load is cached before post-validation, independently
            // of normal capture completion. Pending is diagnostic only.
            return s.topology_sample.ok_or(Error::NotFound)?.word(index);
        }
        s.topology_capture.as_ref().ok_or(Error::NotFound)?.word(index)
    }
    pub fn evidence(&self) -> Option<Evidence> {
        self.state.lock().event
    }
    pub fn cached_fault_word(&self, index: u64) -> Result<u64, Error> {
        let e = self.evidence().ok_or(Error::NotFound)?;
        match index {
            0 => Ok(e.source as u64),
            1 => Ok(e.event_ns),
            2 => Ok(e.sampled_ns),
            3 => Ok(e.valid),
            4 => Ok(e.attempted as u64),
            5..=44 => Ok(e.raw[index as usize - 5] as u64),
            _ => Err(Error::OutOfRange),
        }
    }
    /// No MMIO or cleanup. Caller poisons the reserved AIC scope first.
    pub fn close(&self) {
        self.state.lock().closed = true;
    }
    pub fn event(&self, source: u32, at: u64) {
        let mut s = self.state.lock();
        Self::fault(&mut s, source, at);
    }
    fn fault(s: &mut State<I>, source: u32, at: u64) {
        s.closed = true;
        if s.event.is_none() {
            s.event = Some(Evidence {
                source,
                event_ns: at,
                sampled_ns: s.last.unwrap_or(0),
                valid: s.valid,
                raw: s.raw,
                attempted: s.attempted,
            });
        }
    }
    fn matches(s: &State<I>, c: &ColdContext) -> bool {
        s.binding.as_ref().is_some_and(|b| {
            Arc::as_ptr(&b.process) as u64 == c.owner()
                && b.epoch == c.epoch()
                && b.deadline == c.deadline()
                && b.routes == *c.routes()
        })
    }
    fn tick(s: &mut State<I>, scope: &Scope) -> Result<(), Error> {
        if s.closed {
            return Err(Error::AccessDenied);
        }
        let b = s.binding.as_ref().ok_or(Error::AccessDenied)?;
        if b.process.is_dying() || scope.poisoned() {
            s.closed = true;
            return Err(Error::AccessDenied);
        }
        let deadline = b.deadline;
        let now = s.io.now();
        if s.last.is_some_and(|last| now < last) || now >= deadline {
            s.closed = true;
            return Err(Error::TimedOut);
        }
        s.last = Some(now);
        if let Some(source) = s.io.pending() {
            Self::fault(s, source, now);
            return Err(Error::AccessDenied);
        }
        // A pending-level load can itself consume the remaining caller budget.
        let after = s.io.now();
        if after < now || after >= deadline {
            s.closed = true;
            return Err(Error::TimedOut);
        }
        s.last = Some(after);
        Ok(())
    }
    fn read(s: &mut State<I>, scope: &Scope, r: Register) -> Result<u32, Error> {
        Self::tick(s, scope)?;
        let v = match s.io.read(r) {
            Ok(v) => v,
            Err(e) => {
                s.closed = true;
                return Err(e);
            }
        };
        if let Register::Dart(o) = r {
            if let Some(i) = WORDS.iter().position(|x| *x == o) {
                s.raw[i] = v;
                s.valid |= 1 << i;
            }
        }
        Self::tick(s, scope)?;
        Ok(v)
    }
    fn expect(
        s: &mut State<I>,
        scope: &Scope,
        r: Register,
        value: u32,
        mask: u32,
    ) -> Result<(), Error> {
        let v = Self::read(s, scope, r)?;
        if v & mask != value {
            s.closed = true;
            return Err(Error::Busy);
        }
        Ok(())
    }
    fn guard(s: &mut State<I>, scope: &Scope, denied: bool) -> Result<(), Error> {
        s.valid = 0;
        for o in [0x198, 0x1a8, 0x348, 0x400] {
            Self::expect(
                s,
                scope,
                Register::Power(o),
                255,
                255 | ((1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)),
            )?;
        }
        for (o, set, clear) in [(0x800, 1, 0), (0x804, 1, 0), (0x814, 1, 0), (0x208, 1, 4)] {
            let v = Self::read(s, scope, Register::Port(o))?;
            if v == u32::MAX || v & set != set || v & clear != 0 {
                s.closed = true;
                return Err(Error::Busy);
            }
        }
        for (rid, id, command) in [
            (0, 0x100c106b, 2),
            (0x100, 0x443314e4, 2),
            (0x101, 0x5f7114e4, 0),
        ] {
            Self::expect(s, scope, Register::Config(rid, 0), id, u32::MAX)?;
            Self::expect(s, scope, Register::Config(rid, 4), command, 0xffff)?;
        }
        for (o, v, mask) in [
            (0x18, 0x010100, 0xff_ffff),
            (0x20, 0xc100c000, u32::MAX),
            (0x24, 0x1fff1, u32::MAX),
            (0x28, 0, u32::MAX),
            (0x2c, 0, u32::MAX),
        ] {
            Self::expect(s, scope, Register::Config(0, o), v, mask)?;
        }
        for (o, v) in [(0x10, 0xc1000004), (0x14, 0), (0x18, 0xc0000004), (0x1c, 0)] {
            Self::expect(s, scope, Register::Config(0x100, o), v, u32::MAX)?;
        }
        for o in [0x124, 0x128, 0x168] {
            Self::expect(s, scope, Register::Port(o), 0, u32::MAX)?;
        }
        for i in 0..64 {
            let v = s.binding.as_ref().unwrap().routes[i];
            Self::expect(s, scope, Register::Port(0x828 + i as u16 * 4), v, u32::MAX)?;
        }
        for (i, v) in J413.params.into_iter().enumerate() {
            Self::expect(s, scope, Register::Dart(i as u16 * 4), v, u32::MAX)?;
        }
        for o in [0x200, 0x208, 0x104] {
            Self::expect(s, scope, Register::Dart(o), 0, u32::MAX)?;
        }
        let error = Self::read(s, scope, Register::Dart(0x100))?;
        if error & (1 << 31) != 0 {
            let at = s.last.unwrap();
            // Evidence names the DART's interrupt, the source that reports this error.
            Self::fault(s, crate::iommu::pcie_geometry().map_or(0, |g| g.dart_irq), at);
            return Err(Error::AccessDenied);
        }
        Self::expect(s, scope, Register::Dart(0x80), 0, 1 << 31)?;
        // FAR words are captured without clearing stale invalid error residue.
        for o in [0x170, 0x174] {
            let _ = Self::read(s, scope, Register::Dart(o))?;
        }
        let enables = Self::read(s, scope, Register::Dart(0xc00))?;
        if !matches!(enables, 0 | 0xffff) || (denied && enables != 0xffff) {
            s.closed = true;
            return Err(Error::Busy);
        }
        for sid in 0..16 {
            let tcr = Self::read(s, scope, Register::Dart(0x1000 + sid * 4))?;
            if tcr > 1 || ((denied || enables != 0) && tcr != 0) {
                s.closed = true;
                return Err(Error::Busy);
            }
            Self::expect(s, scope, Register::Dart(0x1400 + sid * 4), 0, u32::MAX)?;
        }
        Self::tick(s, scope)
    }
    /// Invoked only by the native cold hook after the complete policy snapshot.
    /// Registry exclusivity is checked by that wrapper before entering this gate.
    pub fn prepare(
        &self,
        p: &Arc<Process>,
        c: &ColdContext,
        not_before: u64,
    ) -> Result<u64, Error> {
        if Arc::as_ptr(p) as u64 != c.owner() || c.epoch() != 1 || p.is_dying() {
            return Err(Error::AccessDenied);
        }
        let binding = Binding {
            process: p.clone(),
            epoch: c.epoch(),
            deadline: c.deadline(),
            routes: *c.routes(),
        };
        let mut s = self.state.lock();
        if s.closed || s.binding.is_some() || self.scope.poisoned() {
            return Err(Error::AccessDenied);
        }
        let now = s.io.now();
        if now < not_before || c.deadline() <= now || c.deadline() - now > LIMIT_NS {
            s.closed = true;
            return Err(Error::TimedOut);
        }
        s.last = Some(now);
        s.binding = Some(binding);
        let result = Self::guard(&mut s, self.scope, false);
        if result.is_err() {
            s.closed = true;
        }
        result?;
        Ok(s.last.unwrap())
    }
    pub fn commit(
        &self,
        c: &ColdContext,
        register: Register,
        value: u32,
        not_before: u64,
    ) -> Result<u64, Error> {
        let mut s = self.state.lock();
        if !Self::matches(&s, c) {
            return Err(Error::AccessDenied);
        }
        let expected = match s.step {
            n @ 0..32 => {
                if n % 2 == 0 {
                    (0x1000 + (n / 2) as u16 * 4, 0)
                } else {
                    (0x80, 0x100 + (n / 2) as u32)
                }
            }
            32 => (0xc00, 0xffff),
            n @ 33..49 => (0x80, 0x100 + (n - 33) as u32),
            _ => return Err(Error::AccessDenied),
        };
        if register != Register::Dart(expected.0) || value != expected.1 {
            s.closed = true;
            return Err(Error::AccessDenied);
        }
        s.last = Some(s.last.unwrap_or(0).max(not_before));
        Self::guard(&mut s, self.scope, false)?;
        Self::tick(&mut s, self.scope)?;
        // An admitted commit may issue or complete its stronger deny store
        // before another CPU obtains this gate and linearizes closure. AIC
        // scope poison is not that controller-close linearization point.
        s.attempted += 1;
        let result = s.io.store(expected.0, value);
        if let Err(error) = result {
            s.closed = true;
            return Err(error);
        }
        Self::tick(&mut s, self.scope)?;
        s.step += 1;
        Ok(s.last.unwrap())
    }
    pub fn finish(&self, c: &ColdContext, not_before: u64) -> Result<u64, Error> {
        let mut s = self.state.lock();
        if !Self::matches(&s, c) || s.step != 49 {
            return Err(Error::AccessDenied);
        }
        s.last = Some(s.last.unwrap_or(0).max(not_before));
        let result = Self::guard(&mut s, self.scope, true);
        if result.is_err() {
            s.closed = true;
        }
        result?;
        s.finished = true;
        Ok(s.last.unwrap())
    }

    fn topology_access(&self,c:&ColdContext,read:TopologyRead)->Result<u32,Error>{
        let mut s=self.state.lock();
        if !Self::matches(&s,c)||!s.topology_started {return Err(Error::AccessDenied)}
        s.topology_sample=Some(Sample{read,raw:None,validation:SampleValidation::Pending});
        let result=(||{
            // Time/closure alone cannot make ECAM/BAR loads safe. Recheck the
            // fixed power/link/BAR and all-stream deny policy for every access.
            Self::guard(&mut s,self.scope,true)?;
            Self::expect(&mut s,self.scope,Register::Config(0x100,0x80),read.page.address(),u32::MAX)?;
            Self::tick(&mut s,self.scope)?;
            let raw=s.io.topology_read(read)?;
            // Publish the returned raw value BEFORE any fallible post-check.
            // Only Ok below may feed the parser or qualified observations.
            s.topology_sample.as_mut().unwrap().raw=Some(raw);
            Self::guard(&mut s,self.scope,true)?;
            Self::expect(&mut s,self.scope,Register::Config(0x100,0x80),read.page.address(),u32::MAX)?;
            Ok(raw)
        })();
        s.topology_sample.as_mut().unwrap().validation=match result{
            Ok(_)=>SampleValidation::Valid,
            Err(e)=>{s.closed=true;SampleValidation::Failed(e)},
        };
        result
    }
    fn topology_select(&self,c:&ColdContext,page:Page)->Result<(),Error>{
        let mut s=self.state.lock();
        if !Self::matches(&s,c)||!s.topology_started{return Err(Error::AccessDenied)}
        let result=(||{
            Self::guard(&mut s,self.scope,true)?;
            Self::tick(&mut s,self.scope)?;
            // Passive continuation never repairs an unexpected selector.
            if s.passive_started{
                let expected=s.passive_page.ok_or(Error::AccessDenied)?;
                Self::expect(&mut s,self.scope,Register::Config(0x100,0x80),expected.address(),u32::MAX)?;
            }
            // Only selector configuration stores; no BAR/core store exists here.
            s.io.topology_select(page)?;
            Self::guard(&mut s,self.scope,true)?;
            Self::expect(&mut s,self.scope,Register::Config(0x100,0x80),page.address(),u32::MAX)
        })();
        if result.is_err(){s.closed=true;}else if s.passive_started{s.passive_page=Some(page);}
        result
    }
    /// Single fixed continuation. Every individual access reacquires the close
    /// gate; parsing and allocation run with IRQ/FIQ restored. Scope poison is
    /// observed by tick, whereas close linearizes when it obtains this gate.
    pub fn topology(&self,c:&ColdContext,not_before:u64)->Result<(TopologyEvidence,u64),Error>{
        use super::cold_topology as topology;
        let mut capture=TopologyEvidence::new();
        let mut retained=TopologyEvidence::new();
        // Reserve BOTH copies fallibly before collecting unique observations.
        // No allocation or cloning is permitted on the evidence-publication tail.
        for copy in [&mut capture,&mut retained]{
            copy.raw.try_reserve_exact(topology::MAX_WORDS).map_err(|_|Error::NoMemory)?;
            copy.audit.try_reserve_exact(topology::MAX_WORDS).map_err(|_|Error::NoMemory)?;
        }
        {
            let mut s=self.state.lock();
            if !Self::matches(&s,c)||s.step!=49||!s.finished||s.topology_started{return Err(Error::AccessDenied)}
            s.topology_started=true;
            s.last=Some(s.last.unwrap_or(0).max(not_before));
        }
        let result=(||{
            { let mut s=self.state.lock(); Self::guard(&mut s,self.scope,true)?; }
            self.topology_select(c,Page::Chip)?;
            capture.chip=self.topology_access(c,TopologyRead{page:Page::Chip,offset:0})?;
            if capture.chip!=0x10074387{return Err(Error::NotSupported)}
            capture.pointer=self.topology_access(c,TopologyRead{page:Page::Chip,offset:0xfc})?;
            if capture.pointer!=Page::Erom.address(){return Err(Error::NotSupported)}
            self.topology_select(c,Page::Erom)?;
            let mut io_error=None;
            let qualified=topology::scan(capture.chip,|index|{
                match self.topology_access(c,TopologyRead{page:Page::Erom,offset:(index*4)as u16}){
                    Ok(raw)=>{capture.raw.push(raw);Ok(raw)},
                    Err(e)=>{io_error=Some(e);Err(topology::Kind::Io)}
                }
            }).map_err(|_|io_error.unwrap_or(Error::NotSupported))?;
            capture.qualified=Some(qualified);
            for index in 0..capture.raw.len(){
                let raw=self.topology_access(c,TopologyRead{page:Page::Erom,offset:(index*4)as u16})?;
                capture.audit.push(raw);
                if raw!=capture.raw[index]{return Err(Error::Busy)}
            }
            for (index,page) in [Page::Cr4,Page::D11_0,Page::D11_1,Page::D11_2].into_iter().enumerate(){
                self.topology_select(c,page)?;
                let ioctl=self.topology_access(c,TopologyRead{page,offset:0x408})?;
                capture.wrappers[index].0=ioctl;
                capture.wrapper_valid|=1<<(index*2);
                let reset=self.topology_access(c,TopologyRead{page,offset:0x800})?;
                capture.wrappers[index].1=reset;
                capture.wrapper_valid|=1<<(index*2+1);
                if ioctl==u32::MAX||reset==u32::MAX{return Err(Error::Busy)}
            }
            self.topology_select(c,Page::Chip)?;
            if self.topology_access(c,TopologyRead{page:Page::Chip,offset:0})?!=capture.chip
                ||self.topology_access(c,TopologyRead{page:Page::Chip,offset:0xfc})?!=capture.pointer{return Err(Error::Busy)}
            let mut s=self.state.lock();
            Self::guard(&mut s,self.scope,true)?;
            capture.complete=true;
            Ok(s.last.unwrap())
        })();
        // All source vectors are bounded by MAX_WORDS and both destinations
        // were reserved before the first observation. Extend cannot allocate.
        retained.chip=capture.chip;
        retained.pointer=capture.pointer;
        retained.qualified=capture.qualified;
        retained.wrappers=capture.wrappers;
        retained.wrapper_valid=capture.wrapper_valid;
        retained.complete=capture.complete;
        retained.raw.extend_from_slice(&capture.raw);
        retained.audit.extend_from_slice(&capture.audit);
        let mut s=self.state.lock();
        capture.sample=s.topology_sample;
        retained.sample=s.topology_sample;
        if result.is_err(){s.closed=true;}
        s.topology_capture=Some(retained);
        result.map(|watermark|(capture,watermark))
    }
    pub fn passive_word(&self,index:u64)->Result<u64,Error>{
        let s=self.state.lock();let p=s.passive_capture.as_ref().ok_or(Error::NotFound)?;
        match index{
            32..=543=>p.events.get((index-32)as usize).map(|e|e.packed).ok_or(Error::OutOfRange),
            1024..=2047=>p.audit.get((index-1024)as usize).map(|v|*v as u64).ok_or(Error::OutOfRange),
            0x2000..=0x21ff=>p.events.get((index-0x2000)as usize).map(|e|e.clock).ok_or(Error::OutOfRange),
            0x10000..=0x10005=>s.topology_sample.ok_or(Error::NotFound)?.word(index),
            _=>p.summary.word(index),
        }
    }
    fn passive_now(&self,c:&ColdContext)->Result<u64,Error>{
        let mut s=self.state.lock();if !Self::matches(&s,c)||!s.passive_started{return Err(Error::AccessDenied)}
        Self::tick(&mut s,self.scope)?;Ok(s.last.unwrap())
    }
    fn passive_select(&self,c:&ColdContext,core:Core)->Result<(),Error>{
        let page=passive_page(core);
        let mut s=self.state.lock();
        if !Self::matches(&s,c)||!s.passive_started{return Err(Error::AccessDenied)}
        Self::guard(&mut s,self.scope,true)?;
        let expected=s.passive_page.ok_or(Error::AccessDenied)?;
        Self::expect(&mut s,self.scope,Register::Config(0x100,0x80),expected.address(),u32::MAX)?;
        if expected==page{return Ok(())}
        drop(s);self.topology_select(c,page)
    }
    fn passive_event(s:&mut State<I>,core:Core,kind:u16,operation:u16,raw:u32)->Result<usize,Error>{
        let clock=s.last.unwrap_or(0);let p=s.passive_capture.as_mut().ok_or(Error::AccessDenied)?;
        if p.events.len()>=PASSIVE_EVENTS{s.closed=true;return Err(Error::OutOfRange)}
        let index=p.events.len();let tag=kind|((core_index(core)as u16)<<4)|(operation<<8);
        p.events.push(PassiveEvent{packed:((tag as u64)<<48)|raw as u64,clock});p.summary.events=p.events.len();Ok(index)
    }
    fn passive_event_done(s:&mut State<I>,index:usize,result:Result<(),Error>){
        let watermark=s.last.unwrap_or(0);let p=s.passive_capture.as_mut().unwrap();
        let status=match result{Ok(())=>1i16,Err(e)=>e as i16};
        p.events[index].packed=(p.events[index].packed&!0xffff00000000)|((status as u16 as u64)<<32);
        p.summary.watermark=watermark;
        if let Err(e)=result{p.summary.error=e as i64;s.closed=true;}
    }
    fn passive_read(&self,c:&ColdContext,core:Core,word:Word)->Result<u32,Error>{
        self.passive_select(c,core)?;
        let mut s=self.state.lock();let index=Self::passive_event(&mut s,core,1,match word{Word::Ioctl=>0,Word::Reset=>1},0)?;
        let page=passive_page(core);
        let result=(||{
            Self::guard(&mut s,self.scope,true)?;
            Self::expect(&mut s,self.scope,Register::Config(0x100,0x80),page.address(),u32::MAX)?;
            Self::tick(&mut s,self.scope)?;
            let clock=s.last.unwrap();s.passive_capture.as_mut().unwrap().events[index].clock=clock;
            let raw=s.io.topology_read(TopologyRead{page,offset:word_offset(word)})?;
            s.passive_capture.as_mut().unwrap().events[index].packed|=(1u64<<62)|raw as u64;
            Self::guard(&mut s,self.scope,true)?;
            Self::expect(&mut s,self.scope,Register::Config(0x100,0x80),page.address(),u32::MAX)?;
            if raw==u32::MAX{return Err(Error::Busy)}
            if core==Core::Cr4&&word==Word::Ioctl&&s.passive_halt.is_none(){s.passive_halt=Some(raw&0x20);}
            let wi=core_index(core)*2+usize::from(word==Word::Reset);
            let p=s.passive_capture.as_mut().unwrap();p.summary.wrappers[wi]=raw;p.summary.valid|=1<<wi;
            Ok(raw)
        })();
        Self::passive_event_done(&mut s,index,result.map(|_|()));result
    }
    fn passive_write(&self,c:&ColdContext,core:Core,write:Write)->Result<(),Error>{
        self.passive_select(c,core)?;
        let mut s=self.state.lock();
        let halt=if core==Core::Cr4{s.passive_halt.ok_or(Error::AccessDenied)?}else{0};
        let store=PassiveStore{core,write,halt};
        if !store.valid(){s.closed=true;return Err(Error::AccessDenied)}
        let index=Self::passive_event(&mut s,core,2,write as u16,store.value())?;
        let result=(||{
            Self::guard(&mut s,self.scope,true)?;
            Self::expect(&mut s,self.scope,Register::Config(0x100,0x80),store.page().address(),u32::MAX)?;
            Self::tick(&mut s,self.scope)?;
            // Mark an uncertain store before calling the device adapter.
            let clock=s.last.unwrap();let p=s.passive_capture.as_mut().unwrap();
            p.events[index].packed|=1u64<<63;p.events[index].clock=clock;p.summary.attempts+=1;
            s.io.passive_store(store)?;
            Self::guard(&mut s,self.scope,true)?;
            Self::expect(&mut s,self.scope,Register::Config(0x100,0x80),store.page().address(),u32::MAX)
        })();Self::passive_event_done(&mut s,index,result);result
    }
    fn passive_wait(&self,c:&ColdContext,core:Core,delay:Delay)->Result<(),Error>{
        let index={let mut s=self.state.lock();Self::passive_event(&mut s,core,3,delay as u16,delay.ns()as u32)?};
        let result=(||{
            {let mut s=self.state.lock();Self::guard(&mut s,self.scope,true)?;
                Self::expect(&mut s,self.scope,Register::Config(0x100,0x80),passive_page(core).address(),u32::MAX)?;}
            let start=self.passive_now(c)?;let until=start.checked_add(delay.ns()).ok_or(Error::TimedOut)?;
            let mut complete=false;
            // Each clock check releases the IRQ/FIQ gate. No host event or
            // device polling occurs while the gate is held across a wait.
            for _ in 0..1_000_000{
                if self.passive_now(c)? >=until{complete=true;break}
                core::hint::spin_loop();
            }
            if !complete{return Err(Error::TimedOut)}
            let mut s=self.state.lock();Self::guard(&mut s,self.scope,true)?;
            Self::expect(&mut s,self.scope,Register::Config(0x100,0x80),passive_page(core).address(),u32::MAX)
        })();let mut s=self.state.lock();Self::passive_event_done(&mut s,index,result);result
    }
    /// Endpoint-local wrapper operations are assumed not to bypass retained
    /// upstream isolation. This architectural premise is not requester proof.
    pub fn passive1(&self,c:&ColdContext,not_before:u64)->Result<(PassiveEvidence,u64),Error>{
        let mut capture=PassiveCapture{summary:PassiveEvidence::new(c.deadline()),events:alloc::vec::Vec::new(),audit:alloc::vec::Vec::new()};
        capture.events.try_reserve_exact(PASSIVE_EVENTS).map_err(|_|Error::NoMemory)?;
        capture.audit.try_reserve_exact(super::cold_topology::MAX_WORDS).map_err(|_|Error::NoMemory)?;
        let qualified={
            let mut s=self.state.lock();
            if !Self::matches(&s,c)||!s.finished||s.step!=49||s.passive_started{return Err(Error::AccessDenied)}
            let t=s.topology_capture.as_ref().ok_or(Error::AccessDenied)?;
            if !t.complete||t.wrapper_valid!=0xff||t.raw!=t.audit{return Err(Error::AccessDenied)}
            let qualified=t.qualified.ok_or(Error::AccessDenied)?;
            s.passive_started=true;s.passive_page=Some(Page::Chip);s.passive_capture=Some(capture);
            s.last=Some(s.last.unwrap_or(0).max(not_before));qualified
        };
        let result=(||{
            {let mut s=self.state.lock();Self::guard(&mut s,self.scope,true)?;}
            self.topology_select(c,Page::Chip)?;
            if self.topology_access(c,TopologyRead{page:Page::Chip,offset:0})?!=super::cold_topology::CHIP
                ||self.topology_access(c,TopologyRead{page:Page::Chip,offset:0xfc})?!=Page::Erom.address(){return Err(Error::Busy)}
            self.topology_select(c,Page::Erom)?;
            let mut io_error=None;
            let fresh=super::cold_topology::scan(super::cold_topology::CHIP,|index|{
                let value=match self.topology_access(c,TopologyRead{page:Page::Erom,offset:(index*4)as u16}){Ok(v)=>v,Err(e)=>{io_error=Some(e);return Err(super::cold_topology::Kind::Io)}};
                let mut s=self.state.lock();let old=s.topology_capture.as_ref().unwrap().raw.get(index).copied();
                let p=s.passive_capture.as_mut().unwrap();p.audit.push(value);p.summary.audit=p.audit.len();
                if old!=Some(value){io_error=Some(Error::Busy);return Err(super::cold_topology::Kind::Io)}
                Ok(value)
            }).map_err(|_|io_error.unwrap_or(Error::NotSupported))?;
            if fresh!=qualified{return Err(Error::Busy)}
            struct Executor<'a,I>{controller:&'a Controller<I>,context:&'a ColdContext}
            impl<I:Io> super::cold_passive::Executor for Executor<'_,I>{
                fn now(&mut self)->Result<u64,Error>{self.controller.passive_now(self.context)}
                fn read(&mut self,c:Core,w:Word)->Result<u32,Error>{self.controller.passive_read(self.context,c,w)}
                fn write(&mut self,c:Core,w:Write)->Result<(),Error>{self.controller.passive_write(self.context,c,w)}
                fn wait(&mut self,c:Core,d:Delay)->Result<(),Error>{self.controller.passive_wait(self.context,c,d)}
            }
            let floor=self.passive_now(c)?;
            super::cold_passive::run(&mut Executor{controller:self,context:c},c.deadline(),floor)?;
            {let mut s=self.state.lock();Self::guard(&mut s,self.scope,true)?;}
            Ok(())
        })();
        let mut s=self.state.lock();let watermark=s.last.unwrap_or(0);
        let p=s.passive_capture.as_mut().unwrap();p.summary.watermark=watermark;
        match result{Ok(())=>p.summary.complete=true,Err(e)=>p.summary.error=e as i64}
        let summary=p.summary;if result.is_err(){s.closed=true;}
        result.map(|_|(summary,watermark))
    }

}

#[cfg(test)]
mod passive_token_tests {
    use super::*;
    #[test]
    fn passive_token_exact_core_word_value_whitelist_and_small_summary() {
        assert!(core::mem::size_of::<PassiveEvidence>()<=128);
        for (core,page) in [(Core::Cr4,Page::Cr4),(Core::D11_0,Page::D11_0),
            (Core::D11_1,Page::D11_1),(Core::D11_2,Page::D11_2)] {
            for halt in [0,0x20] {
                for write in [Write::PreReset,Write::AssertReset,Write::InReset,Write::ReleaseReset,Write::FinalIoctl] {
                    let token=PassiveStore{core,write,halt};
                    let expected=match(core,write){
                        (Core::Cr4,Write::PreReset)=>Some((0x408,halt|3)),
                        (Core::Cr4,Write::AssertReset)=>Some((0x800,1)),
                        (Core::Cr4,Write::InReset)=>Some((0x408,0x23)),
                        (Core::Cr4,Write::ReleaseReset)=>Some((0x800,0)),
                        (Core::Cr4,Write::FinalIoctl)=>Some((0x408,0x21)),
                        (_,Write::PreReset)=>Some((0x408,0xf)),
                        (_,Write::AssertReset)=>Some((0x800,1)),
                        (_,Write::InReset)=>Some((0x408,7)),
                        _=>None,
                    };
                    assert_eq!(token.valid(),expected.is_some());
                    assert_eq!(token.page(),page);
                    if let Some((offset,value))=expected{assert_eq!(token.offset(),offset);assert_eq!(token.value(),value);}
                }
            }
            for halt in [1,2,0x21,0x40,0x80,u32::MAX] {
                for write in [Write::PreReset,Write::AssertReset,Write::InReset,Write::ReleaseReset,Write::FinalIoctl] {
                    assert!(!PassiveStore{core,write,halt}.valid());
                }
            }
        }
        for initial in [0,3,0x20,0x23,0xffff_ffdf,0xffff_fffe] {
            assert_eq!(Write::PreReset.value(Core::Cr4,initial),Some((initial&0x20)|3));
        }
    }
}
