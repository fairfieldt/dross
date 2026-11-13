// SPDX-License-Identifier: GPL-2.0-or-later
//! Private trusted Engine caller. Cached evidence is never live fault proof.
use super::{Engine, Failure, Fault, MAX_RUN_NS, Phase};
use dross_abi::{Error, pcie_cold_deny as abi};
use super::cold_progress::{self as progress, Stage};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    RetainedMap,
    /// Retained mapping followed by the BCM4387 firmware bring-up.
    Wifi,
    ColdDeny,
    ColdDenyProgress,
    ColdTopology,
    ColdTopologyProgress,
    ColdPassive1,
    ColdPassive1Progress,
}
impl Mode {
    pub fn cold(self) -> bool { !matches!(self, Self::RetainedMap | Self::Wifi) }
    pub fn topology(self) -> bool {
        matches!(self, Self::ColdTopology | Self::ColdTopologyProgress | Self::ColdPassive1 | Self::ColdPassive1Progress)
    }
    pub fn passive1(self) -> bool {
        matches!(self, Self::ColdPassive1 | Self::ColdPassive1Progress)
    }
    pub fn progress(self) -> bool {
        matches!(self, Self::ColdDenyProgress | Self::ColdTopologyProgress | Self::ColdPassive1Progress)
    }
    pub fn diagnostic_name(self) -> Option<&'static str> {
        match self {
            Self::ColdDenyProgress => Some("cold-deny-progress"),
            Self::ColdTopologyProgress => Some("cold-topology-progress"),
            Self::ColdPassive1Progress => Some("cold-passive1-progress"),
            _ => None,
        }
    }
}
pub fn mode(value: Option<&str>, dma: usize, deny: usize) -> Option<Mode> {
    match (value, dma, deny) {
        (None, 1, 0) => Some(Mode::RetainedMap),
        (Some("wifi"), 1, 0) => Some(Mode::Wifi),
        (Some("cold-deny"), 0, 1) => Some(Mode::ColdDeny),
        (Some("cold-deny-progress"), 0, 1) => Some(Mode::ColdDenyProgress),
        (Some("cold-topology"), 0, 1) => Some(Mode::ColdTopology),
        (Some("cold-topology-progress"), 0, 1) => Some(Mode::ColdTopologyProgress),
        (Some("cold-passive1"), 0, 1) => Some(Mode::ColdPassive1),
        (Some("cold-passive1-progress"), 0, 1) => Some(Mode::ColdPassive1Progress),
        _ => None,
    }
}
pub fn authority(info: &[u64; 6]) -> bool {
    *info == [8, 0x13, 1, 13, 0, abi::SCOPE]
}
/// Exact static-init bootstrap: one consumed factory, no app/hardware channels.
pub fn seed(bytes: &[u8], handles: usize) -> bool {
    let Ok(text) = core::str::from_utf8(bytes) else {
        return false;
    };
    let mut count = [0; 3];
    for line in text.lines() {
        if line == "@deny" {
            count[0] += 1
        } else if line == "program apple-pcie-deny" {
            count[1] += 1
        } else if line
            .strip_prefix("boot-epoch ")
            .is_some_and(|v| v.parse::<u64>().is_ok())
        {
            count[2] += 1
        } else {
            return false;
        }
    }
    handles == 1 && count == [1, 1, 1]
}
pub trait Calls {
    type Factory;
    fn info(&mut self, factory: &Self::Factory) -> Result<[u64; 6], Error>;
    fn call(
        &mut self,
        factory: &Self::Factory,
        op: u64,
        epoch: u64,
        arg: u64,
        index: u64,
        floor: u64,
    ) -> Result<u64, Error>;
}
pub struct Syscalls;
impl Calls for Syscalls {
    type Factory = dross_rt::owned::OwnedHandle;
    fn info(&mut self, factory: &Self::Factory) -> Result<[u64; 6], Error> {
        let mut words = [0u64; 6];
        dross_rt::sys::raw(
            dross_abi::sys::OBJECT_INFO,
            [
                factory.as_handle().as_raw().0 as u64,
                words.as_mut_ptr() as u64,
                0,
                0,
                0,
                0,
            ],
        )?;
        Ok(words)
    }
    fn call(
        &mut self,
        factory: &Self::Factory,
        op: u64,
        epoch: u64,
        arg: u64,
        index: u64,
        floor: u64,
    ) -> Result<u64, Error> {
        dross_rt::sys::raw(
            dross_abi::sys::PCIE_COLD_DENY,
            abi::arguments(
                factory.as_handle().as_raw().0 as u64,
                op,
                epoch,
                arg,
                index,
                floor,
            ),
        )
    }
}
pub struct Caller<C: Calls> {
    factory: C::Factory,
    calls: C,
    attempted: bool,
    epoch: Option<u64>,
    deadline: Option<u64>,
    topology_attempted: bool,
    topology_succeeded: bool,
    passive1_attempted: bool,
}
impl<C: Calls> Caller<C> {
    pub fn new(factory: C::Factory, mut calls: C) -> Result<Self, Error> {
        if !authority(&calls.info(&factory)?) {
            return Err(Error::AccessDenied);
        }
        Ok(Self {
            factory,
            calls,
            attempted: false,
            epoch: None,
            deadline: None,
            topology_attempted: false,
            topology_succeeded: false,
            passive1_attempted: false,
        })
    }
    fn request(
        &mut self,
        op: u64,
        epoch: u64,
        arg: u64,
        index: u64,
        floor: u64,
    ) -> Result<u64, Error> {
        let bounded = matches!(op, abi::BEGIN | abi::CHECK | abi::TOPOLOGY | abi::PASSIVE1);
        if bounded { progress::note(Stage::SyscallRequest, op, 0); }
        let result = self.calls.call(&self.factory, op, epoch, arg, index, floor);
        if bounded { progress::note(Stage::SyscallReturn, op, progress::outcome(&result)); }
        result
    }
    pub fn begin(&mut self, deadline: u64, floor: u64) -> Result<u64, Error> {
        if self.attempted {
            return Err(Error::Busy);
        }
        self.attempted = true;
        self.deadline = Some(deadline);
        // Even failed BEGIN is one-use. Epoch1 permits cached diagnostics only.
        self.epoch = Some(abi::EPOCH);
        let watermark = self.request(abi::BEGIN, 0, deadline, 0, floor)?;
        if watermark < floor || watermark >= deadline {
            return Err(Error::AccessDenied);
        }
        Ok(watermark)
    }
    pub fn check(&mut self) -> Result<u64, Error> {
        self.request(abi::CHECK, self.epoch.ok_or(Error::AccessDenied)?, 0, 0, 0)
    }
    /// One fixed continuation, retaining the original epoch and deadline.
    /// Merge the returned watermark before any clock read or publication.
    pub fn topology(&mut self, floor:u64, deadline:u64)->Result<u64,Error>{
        let epoch=self.epoch.ok_or(Error::AccessDenied)?;
        if self.deadline!=Some(deadline) || floor>=deadline { return Err(Error::AccessDenied); }
        if self.topology_attempted { return Err(Error::Busy); }
        self.topology_attempted=true;
        let watermark=self.request(abi::TOPOLOGY,epoch,0,0,floor)?;
        if watermark<floor || watermark>=deadline { return Err(Error::AccessDenied); }
        self.topology_succeeded=true;
        Ok(watermark)
    }
    /// One-way wrapper prefix on the same factory, epoch and original budget.
    pub fn passive1(&mut self,floor:u64,deadline:u64)->Result<u64,Error>{
        let epoch=self.epoch.ok_or(Error::AccessDenied)?;
        if !self.topology_succeeded || self.deadline!=Some(deadline) || floor>=deadline{return Err(Error::AccessDenied)}
        if self.passive1_attempted{return Err(Error::Busy)}
        self.passive1_attempted=true;
        let watermark=self.request(abi::PASSIVE1,epoch,0,0,floor)?;
        if watermark<floor || watermark>=deadline{return Err(Error::AccessDenied)}
        Ok(watermark)
    }
    pub fn passive_word(&mut self,index:u64)->Result<u64,Error>{
        self.request(abi::PASSIVE_WORD,self.epoch.ok_or(Error::AccessDenied)?,0,index,0)
    }
    pub fn topology_word(&mut self,index:u64)->Result<u64,Error>{
        self.request(abi::TOPOLOGY_WORD,self.epoch.ok_or(Error::AccessDenied)?,0,index,0)
    }
    pub fn info(&mut self, index: u64) -> Result<u64, Error> {
        self.request(
            abi::INFO,
            self.epoch.ok_or(Error::AccessDenied)?,
            0,
            index,
            0,
        )
    }
    pub fn fault(&mut self, index: u64) -> Result<u64, Error> {
        self.request(
            abi::FAULT,
            self.epoch.ok_or(Error::AccessDenied)?,
            0,
            index,
            0,
        )
    }
    pub fn word(&mut self, which: u64, index: u64) -> Result<u64, Error> {
        self.request(
            abi::WORD,
            self.epoch.ok_or(Error::AccessDenied)?,
            which,
            index,
            0,
        )
    }
}
pub trait Hardware {
    fn cold_now(&mut self) -> u64;
    fn begin(&mut self, deadline: u64, floor: u64) -> Result<u64, Error>;
    fn check(&mut self) -> Result<u64, Error>;
    fn topology(&mut self, _deadline:u64, _floor:u64)->Result<u64,Error>{Err(Error::NotSupported)}
    fn passive1(&mut self,_deadline:u64,_floor:u64)->Result<u64,Error>{Err(Error::NotSupported)}
}
impl<C: Calls> Hardware for Caller<C> {
    fn cold_now(&mut self) -> u64 {
        dross_rt::sys::clock()
    }
    fn begin(&mut self, d: u64, floor: u64) -> Result<u64, Error> {
        self.begin(d, floor)
    }
    fn check(&mut self) -> Result<u64, Error> {
        self.check()
    }
    fn topology(&mut self, deadline:u64, floor:u64)->Result<u64,Error>{
        self.topology(floor,deadline)
    }
    fn passive1(&mut self,deadline:u64,floor:u64)->Result<u64,Error>{self.passive1(floor,deadline)}
}
impl<H: Hardware> Engine<H> {
    /// Source-selected continuation policy. Deny diagnostics stop after the
    /// existing BEGIN/CHECK prefix, regardless of the Engine's current phase.
    pub fn continue_cold_mode(&mut self, mode: Mode, deadline: u64)
        -> (Option<Result<u64, Failure>>, Option<Result<u64, Failure>>)
    {
        let topology = if mode.topology() {
            Some(self.qualify_cold_topology(deadline))
        } else { None };
        let passive = if topology.as_ref().is_some_and(|r| r.is_ok()) && mode.passive1() {
            Some(self.qualify_cold_passive1(deadline))
        } else { None };
        (topology, passive)
    }
    fn cold_begin_checked(&mut self, deadline: u64, floor: u64) -> Result<(), Fault> {
        let watermark = self
            .hardware
            .begin(deadline, floor)
            .map_err(|_| Fault::Transport)?;
        self.clock.observe(watermark, deadline)?;
        progress::note(Stage::WatermarkMerged, abi::BEGIN, 1);
        Ok(())
    }
    /// Explicit alternative to bring_up; no link/core/reset/MMIO operation.
    pub fn begin_cold_deny(&mut self, original_deadline: u64) -> Result<u64, Failure> {
        let result = (|| {
            if self.used {
                return Err(Fault::Reused);
            }
            self.used = true;
            self.deadline = Some(original_deadline);
            self.phase = Phase::ColdBeginning;
            let start = self
                .clock
                .observe(self.hardware.cold_now(), original_deadline)?;
            if original_deadline - start > MAX_RUN_NS {
                return Err(Fault::Deadline);
            }
            self.retained = true; // Before a possibly effective kernel admission.
            self.cold_begin_checked(original_deadline, start)?;
            self.clock
                .observe(self.hardware.cold_now(), original_deadline)?;
            let checked = self.hardware.check();
            self.clock
                .observe(checked.map_err(|_| Fault::Transport)?, original_deadline)?;
            progress::note(Stage::WatermarkMerged, abi::CHECK, 1);
            self.clock
                .observe(self.hardware.cold_now(), original_deadline)?;
            self.phase = Phase::ColdDenyRetained;
            Ok(abi::EPOCH)
        })();
        progress::note(Stage::UserPhaseReturn, abi::CHECK, if result.is_ok() { 1 } else { 2 });
        result.map_err(|fault| Failure {
            phase: self.phase,
            fault,
            retained: self.retained,
            last_port: self.last_port,
        })
    }
    /// Continue immediately after BEGIN/CHECK, before cached diagnostics.
    /// Failed attempts remain retained and cannot retry or renew the budget.
    pub fn qualify_cold_topology(&mut self, original_deadline:u64)->Result<u64,Failure>{
        let result=(||{
            if self.phase!=Phase::ColdDenyRetained { return Err(Fault::Reused); }
            self.phase=Phase::ColdTopologyObserving;
            if self.deadline!=Some(original_deadline){return Err(Fault::Deadline)}
            let floor=self.clock.observe(self.hardware.cold_now(),original_deadline)?;
            let watermark=self.hardware.topology(original_deadline,floor).map_err(|_|Fault::Transport)?;
            self.clock.observe(watermark,original_deadline)?;
            progress::note(Stage::WatermarkMerged, abi::TOPOLOGY, 1);
            self.clock.observe(self.hardware.cold_now(),original_deadline)?;
            self.phase=Phase::ColdTopologyQualified;
            Ok(abi::EPOCH)
        })();
        progress::note(Stage::UserPhaseReturn, abi::TOPOLOGY, if result.is_ok() { 1 } else { 2 });
        result.map_err(|fault|Failure{phase:self.phase,fault,retained:self.retained,last_port:self.last_port})
    }
    /// Immediate fixed prefix. Endpoint-local wrapper operations are assumed
    /// to preserve upstream isolation; this is not all-requester/reset proof.
    pub fn qualify_cold_passive1(&mut self,original_deadline:u64)->Result<u64,Failure>{
        let result=(||{
            if self.phase!=Phase::ColdTopologyQualified{return Err(Fault::Reused)}
            self.phase=Phase::ColdPassive1Observing;
            if self.deadline!=Some(original_deadline){return Err(Fault::Deadline)}
            let floor=self.clock.observe(self.hardware.cold_now(),original_deadline)?;
            let watermark=self.hardware.passive1(original_deadline,floor).map_err(|_|Fault::Transport)?;
            self.clock.observe(watermark,original_deadline)?;
            progress::note(Stage::WatermarkMerged, abi::PASSIVE1, 1);
            self.clock.observe(self.hardware.cold_now(),original_deadline)?;
            self.phase=Phase::ColdPassive1;
            Ok(abi::EPOCH)
        })();
        progress::note(Stage::UserPhaseReturn, abi::PASSIVE1, if result.is_ok() { 1 } else { 2 });
        result.map_err(|fault|Failure{phase:self.phase,fault,retained:self.retained,last_port:self.last_port})
    }
    /// Mutable diagnostic custody; no method can convert this into a Domain.
    pub fn cold_custody(&mut self) -> &mut H {
        &mut self.hardware
    }
}

#[cfg(test)]
#[path = "cold_deny_tests.rs"]
mod tests;

impl<H: Hardware + super::retained_map::MappingHardware> Engine<H> {
    /// Same prepared-link Engine and original deadline, exactly before CREATE.
    /// No new config/core operation; the existing full group guard is repeated.
    pub fn establish_cold_deny(&mut self, deadline: u64) -> Result<u64, Failure> {
        let result = (|| {
            if self.phase != Phase::ChipIdentified
                || self.mapped.is_some()
                || self.mapping_session.is_some()
            {
                return Err(Fault::Reused);
            }
            self.phase = Phase::ColdBeginning;
            if self.deadline != Some(deadline) {
                return Err(Fault::Deadline);
            }
            let receipt = self.identified.ok_or(Fault::Reused)?;
            let now = self.time(deadline)?;
            if receipt.finished_ns > now
                || receipt.identity.raw != 0x10074387
                || receipt.selector != 0x18000000
            {
                return Err(Fault::Chip);
            }
            self.mapping_guard(receipt.snapshot, deadline)?;
            self.retained = true;
            let floor = self.clock.last.ok_or(Fault::Clock)?;
            self.cold_begin_checked(deadline, floor)?;
            self.time(deadline)?;
            let watermark = self.hardware.check().map_err(|_| Fault::Transport)?;
            self.clock.observe(watermark, deadline)?;
            progress::note(Stage::WatermarkMerged, abi::CHECK, 1);
            self.time(deadline)?;
            self.phase = Phase::ColdDenyRetained;
            Ok(abi::EPOCH)
        })();
        progress::note(Stage::UserPhaseReturn, abi::CHECK, if result.is_ok() { 1 } else { 2 });
        result.map_err(|fault| Failure {
            phase: self.phase,
            fault,
            retained: self.retained,
            last_port: self.last_port,
        })
    }
}

impl Caller<Syscalls> {
    /// Borrow the exact retained factory slot; the diagnostic thread never owns,
    /// duplicates, closes, replaces or reuses it. Native outlives that thread.
    pub fn diagnostic_factory_slot(&self) -> dross_rt::Handle {
        self.factory.as_handle().as_raw()
    }
}
