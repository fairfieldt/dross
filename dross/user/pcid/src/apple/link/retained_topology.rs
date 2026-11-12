// SPDX-License-Identifier: GPL-2.0-or-later
//! One fresh EROM inventory after this Engine's successful retained MAP.
//! Diagnostic data only: no passive, RAM, DMA or kernel fault-state authority.
use super::*;
use alloc::vec::Vec;

const CHIPCOMMON: u32 = 0x18000000;
// Captured pointer, not a caller-selected backplane aperture. Source/capture:
// results/apple-m2/20261110-preflight/wifi-otp/native-3/acceptance.json.
const EROM_PAGE: u32 = 0x18105000;

/// Opaque fixed read selected by Engine. No public address constructor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TopologyRead {
    page: u32,
    offset: u16,
}
impl TopologyRead {
    pub const fn page(self) -> u32 {
        self.page
    }
    pub const fn offset(self) -> u16 {
        self.offset
    }
    fn chip(offset: u16) -> Self {
        Self {
            page: CHIPCOMMON,
            offset,
        }
    }
    fn word(index: usize) -> Self {
        Self {
            page: EROM_PAGE,
            offset: (index * 4) as u16,
        }
    }
}
pub trait RetainedTopologyHardware: retained_map::MappingHardware {
    fn topology_select(
        &mut self,
        action: WindowSelect,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Result<(), Fault>;
    fn topology_read(
        &mut self,
        read: TopologyRead,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Sample<u32>;
}

/// Source-selected register/first-master-wrapper identity. An address inventory,
/// not permission to access a core or a report about its reset/clock state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoreInventory {
    pub cia: u32,
    pub cib: u32,
    pub source_index: usize,
    pub register: EromRegion,
    pub wrapper: EromRegion,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetainedCores {
    pub cr4: CoreInventory,
    pub d11: [CoreInventory; 3],
}
fn core(
    component: &EromComponent,
    cia: u32,
    cib: u32,
    base: u64,
    wrap: u64,
) -> Result<CoreInventory, Fault> {
    if component.cia != cia || component.cib != cib {
        return Err(Fault::Unsupported);
    }
    for (index, region) in component.regions.iter().enumerate().filter(|(_, r)| {
        matches!(
            r.kind,
            EromRegionKind::MasterWrapper | EromRegionKind::SlaveWrapper
        )
    }) {
        if region.bytes != 4096
            || region.size_kind != EromSizeKind::Inline4K
            || component.regions[..index].iter().any(|other| {
                matches!(
                    other.kind,
                    EromRegionKind::MasterWrapper | EromRegionKind::SlaveWrapper
                ) && (other.base == region.base
                    || (other.kind == region.kind && other.port == region.port))
            })
        {
            return Err(Fault::Topology);
        }
    }
    for (kind, count) in [
        (EromRegionKind::MasterWrapper, component.master_wrappers),
        (EromRegionKind::SlaveWrapper, component.slave_wrappers),
    ] {
        if component.regions.iter().filter(|r| r.kind == kind).count() != count as usize {
            return Err(Fault::Topology);
        }
    }
    let mut registers = component.regions.iter().copied().filter(|r| {
        r.kind == EromRegionKind::Slave
            && r.port == 0
            && matches!(r.size_kind, EromSizeKind::Inline4K | EromSizeKind::Inline8K)
    });
    let register = registers.next().ok_or(Fault::Topology)?;
    if registers.next().is_some() {
        return Err(Fault::Topology);
    }
    // Pinned brcmfmac get_regaddr selects a master wrapper after its master
    // descriptor. All four supported components have that descriptor.
    let mut wrappers = component.regions.iter().copied().filter(|r| {
        r.kind == EromRegionKind::MasterWrapper
            && matches!(r.size_kind, EromSizeKind::Inline4K | EromSizeKind::Inline8K)
    });
    let wrapper = wrappers.next().ok_or(Fault::Topology)?;
    if wrappers.any(|r| r.port == wrapper.port || r.base == wrapper.base)
        || register.base != base
        || register.bytes != 4096
        || wrapper.base != wrap
        || wrapper.bytes != 4096
        || wrapper.port != 0
    {
        return Err(Fault::Topology);
    }
    Ok(CoreInventory {
        cia,
        cib,
        source_index: component.source_index,
        register,
        wrapper,
    })
}
fn select_cores(topology: &EromTopology) -> Result<RetainedCores, Fault> {
    let mut cpus = topology.components.iter().filter(|c| c.id == 0x83e);
    let cr4 = cpus.next().ok_or(Fault::Topology)?;
    if cpus.next().is_some() {
        return Err(Fault::Topology);
    }
    // Do not silently select CR4 in a topology containing another CPU kind.
    if topology
        .components
        .iter()
        .any(|c| matches!(c.id, 0x82a | 0x847))
    {
        return Err(Fault::Unsupported);
    }
    let cr4 = core(cr4, 0x4bf83e01, 0x12084411, 0x18030000, 0x18130000)?;
    let mut d11 = topology.components.iter().filter(|c| c.id == 0x812);
    let mut next = |cib, base, wrap| {
        core(
            d11.next().ok_or(Fault::Topology)?,
            0x4bf81201,
            cib,
            base,
            wrap,
        )
    };
    let d11 = [
        next(0x5508c431, 0x18031000, 0x18131000)?,
        next(0x5508c431, 0x18032000, 0x18132000)?,
        next(0x55084411, 0x18033000, 0x18133000)?,
    ];
    if topology.components.iter().filter(|c| c.id == 0x812).count() != 3 {
        return Err(Fault::Topology);
    }
    Ok(RetainedCores { cr4, d11 })
}

/// A diagnostic record, including failed/late raw samples. No loader or
/// passive executor consumes this type. Public data cannot import call history.
///
/// ```compile_fail
/// use pcid::apple::link::{Engine, RetainedTopologyHardware, RetainedTopologyCapture};
/// fn import<H: RetainedTopologyHardware>(e: &mut Engine<H>, c: RetainedTopologyCapture) {
///     e.retained_topology = Some(c); // private; no receipt-import API
/// }
/// ```
#[derive(Debug)]
pub struct RetainedTopologyCapture {
    pub chip_raw: u32,
    pub chip_finished_ns: u64,
    pub mapping: retained_map::Proof,
    pub deadline: u64,
    pub started_ns: u64,
    pub finished_ns: u64,
    pub before: Option<BarSnapshot>,
    pub after: Option<BarSnapshot>,
    pub erom_pointer: Option<u32>,
    pub chip_after: Option<u32>,
    pub erom_pointer_after: Option<u32>,
    pub raw: Vec<u32>,
    pub audit: Vec<u32>,
    pub topology: Option<EromTopology>,
    pub cores: Option<RetainedCores>,
    pub parser_error: Option<EromError>,
    pub complete: bool,
    pub fault: Option<Fault>,
}
impl<H: RetainedTopologyHardware> Engine<H> {
    pub fn retained_topology_capture(&self) -> Option<&RetainedTopologyCapture> {
        self.retained_topology.as_ref()
    }
    /// One attempt from this Engine's successful MAP; no public proof argument,
    /// deadline replacement, reset, core store, CREATE/MAP replay or failure IO.
    /// Completion establishes diagnostic inventory consistency only.
    pub fn inventory_retained_topology(&mut self, deadline: u64) -> Result<(), Failure> {
        if self.phase != Phase::DmaMapped {
            return Err(self.failure(Fault::Reused));
        }
        self.phase = Phase::RetainedTopologyReading;
        let result = self.retained_topology_inner(deadline);
        if let Err(fault) = result {
            if let Some(capture) = &mut self.retained_topology {
                capture.fault = Some(fault);
            }
        }
        result.map_err(|fault| self.failure(fault))
    }
    fn topology_sample(&mut self, read: TopologyRead, deadline: u64) -> Sample<u32> {
        if let Err(fault) = self.time(deadline) {
            return Sample::failed(fault);
        }
        let mut sample = self.hardware.topology_read(read, deadline, &mut self.clock);
        if let Err(fault) = self.time(deadline) {
            sample.outcome = Err(fault);
        }
        sample
    }
    fn topology_word(&mut self, offset: u16, deadline: u64) -> Sample<u32> {
        self.topology_sample(TopologyRead::chip(offset), deadline)
    }
    fn topology_window(&mut self, before: u32, page: u32, deadline: u64) -> Result<(), Fault> {
        self.time(deadline)?;
        let action = WindowSelect::new(before, page)?;
        self.retained = true;
        let result = self
            .hardware
            .topology_select(action, deadline, &mut self.clock);
        self.time(deadline)?;
        result
    }
    fn retained_topology_inner(&mut self, deadline: u64) -> Result<(), Fault> {
        if self.deadline != Some(deadline) {
            return Err(Fault::Deadline);
        }
        let chip = self.identified.ok_or(Fault::Reused)?;
        let mapping = self
            .mapped
            .as_ref()
            .and_then(|receipt| receipt.binding(self.mapping_session.as_ref()?, chip, deadline))
            .ok_or(Fault::Reused)?;
        let started_ns = self.time(deadline)?;
        if chip.finished_ns > mapping.started_ns
            || mapping.started_ns > mapping.finished_ns
            || mapping.finished_ns > started_ns
            || chip.identity.raw != 0x10074387
            || chip.selector != CHIPCOMMON
            || !self.retained
        {
            return Err(Fault::Reused);
        }
        self.retained_topology = Some(RetainedTopologyCapture {
            chip_raw: chip.identity.raw,
            chip_finished_ns: chip.finished_ns,
            mapping,
            deadline,
            started_ns,
            finished_ns: 0,
            before: None,
            after: None,
            erom_pointer: None,
            chip_after: None,
            erom_pointer_after: None,
            raw: Vec::new(),
            audit: Vec::new(),
            topology: None,
            cores: None,
            parser_error: None,
            complete: false,
            fault: None,
        });
        // Reserves are bounded and precede any selector change. This receipt is
        // only call history: the guards below observe power/config, not DART.
        let capture = self.retained_topology.as_mut().unwrap();
        capture
            .raw
            .try_reserve_exact(EROM_MAX_WORDS)
            .map_err(|_| Fault::Snapshot)?;
        capture
            .audit
            .try_reserve_exact(EROM_MAX_WORDS)
            .map_err(|_| Fault::Snapshot)?;
        let before = self.mapping_guard(chip.snapshot, deadline)?;
        self.retained_topology.as_mut().unwrap().before = Some(before);
        let pointer = self.topology_word(0xfc, deadline);
        self.retained_topology.as_mut().unwrap().erom_pointer = pointer.raw;
        pointer.outcome?;
        if pointer.raw != Some(EROM_PAGE) {
            return Err(Fault::Topology);
        }
        self.topology_window(CHIPCOMMON, EROM_PAGE, deadline)?;
        let mut io_fault = None;
        let topology = erom::scan(|index| {
            let sample = self.topology_sample(TopologyRead::word(index), deadline);
            if let Some(raw) = sample.raw {
                self.retained_topology.as_mut().unwrap().raw.push(raw);
            }
            if let Err(fault) = sample.outcome {
                io_fault = Some(fault);
                return Err(EromErrorKind::Io);
            }
            sample.raw.ok_or_else(|| {
                io_fault = Some(Fault::Hardware);
                EromErrorKind::Io
            })
        });
        let topology = topology.map_err(|error| {
            self.retained_topology.as_mut().unwrap().parser_error = Some(error);
            io_fault.unwrap_or(Fault::Topology)
        })?;
        self.time(deadline)?;
        let cores = select_cores(&topology);
        self.retained_topology.as_mut().unwrap().topology = Some(topology);
        self.retained_topology.as_mut().unwrap().cores = Some(cores?);
        self.phase = Phase::RetainedTopologyAudit;
        let words = self.retained_topology.as_ref().unwrap().raw.len();
        for index in 0..words {
            let sample = self.topology_sample(TopologyRead::word(index), deadline);
            if let Some(raw) = sample.raw {
                self.retained_topology.as_mut().unwrap().audit.push(raw);
            }
            sample.outcome?;
            let raw = sample.raw.ok_or(Fault::Hardware)?;
            if raw != self.retained_topology.as_ref().unwrap().raw[index] {
                return Err(Fault::Topology);
            }
        }
        // Normal-path restoration only. Every earlier failure leaves the
        // selector/resources retained exactly where uncertainty arose.
        self.topology_window(EROM_PAGE, CHIPCOMMON, deadline)?;
        let after = self.topology_word(0, deadline);
        self.retained_topology.as_mut().unwrap().chip_after = after.raw;
        after.outcome?;
        if after.raw != Some(chip.identity.raw) {
            return Err(Fault::Chip);
        }
        let pointer = self.topology_word(0xfc, deadline);
        self.retained_topology.as_mut().unwrap().erom_pointer_after = pointer.raw;
        pointer.outcome?;
        if pointer.raw != Some(EROM_PAGE) {
            return Err(Fault::Topology);
        }
        let after = self.mapping_guard(chip.snapshot, deadline)?;
        self.retained_topology.as_mut().unwrap().after = Some(after);
        let finished_ns = self.time(deadline)?;
        let capture = self.retained_topology.as_mut().unwrap();
        capture.finished_ns = finished_ns;
        capture.complete = true;
        self.phase = Phase::RetainedTopologyComplete;
        Ok(())
    }
}
