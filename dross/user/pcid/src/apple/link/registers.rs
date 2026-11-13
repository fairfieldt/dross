// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed plan for same-epoch measured64KiB/16MiB BARs; no bus mastering.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub bar0_bus: u64,
    pub bar0_cpu: u64,
    pub bar2_bus: u64,
    pub memory_window: u32,
    pub disabled_prefetch: u32,
}
pub fn measured_placement(sizes: [BarSize; 2]) -> Result<Placement, Fault> {
    if sizes[0]
        != (BarSize {
            offset: 0x10,
            mask_low: 0xffff0004,
            mask_high: u32::MAX,
            bytes: 0x10000,
        })
        || sizes[1]
            != (BarSize {
                offset: 0x18,
                mask_low: 0xff000004,
                mask_high: u32::MAX,
                bytes: 0x1000000,
            })
    {
        return Err(Fault::Bar);
    }
    // The actual DT validator admits exactly this PCI-bus/CPU-physical range.
    let bar2_bus = 0xc0000000u64;
    let bar0_bus = bar2_bus.checked_add(sizes[1].bytes).ok_or(Fault::Config)?;
    let end = bar0_bus.checked_add(sizes[0].bytes).ok_or(Fault::Config)?;
    let window_end = end.checked_add(0xfffff).ok_or(Fault::Config)? & !0xfffff;
    let bar0_cpu = bar0_bus.checked_add(0x600000000).ok_or(Fault::Config)?;
    if bar0_bus % sizes[0].bytes != 0
        || bar2_bus % sizes[1].bytes != 0
        || window_end > 0x100000000
        || bar0_cpu != WINDOWS[5].base
    {
        return Err(Fault::Config);
    }
    Ok(Placement {
        bar0_bus,
        bar0_cpu,
        bar2_bus,
        memory_window: ((bar2_bus >> 16) as u32 & 0xfff0) | ((window_end - 1) as u32 & 0xfff00000),
        disabled_prefetch: 0x0001fff1,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessWidth {
    Word16,
    Dword32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigAction {
    Bar2Low,
    Bar2High,
    Bar0Low,
    Bar0High,
    MemoryWindow,
    DisablePrefetch,
    SelectChipCommon { before: u32 },
    RootMemory,
    WifiMemory,
}
impl ConfigAction {
    /// Only these exact function/register/width tuples may reach native stores.
    pub const fn location(self) -> (u16, u16, AccessWidth) {
        use crate::apple::{ROOT_BDF, WIFI_BDF};
        match self {
            Self::Bar2Low => (WIFI_BDF, 0x18, AccessWidth::Dword32),
            Self::Bar2High => (WIFI_BDF, 0x1c, AccessWidth::Dword32),
            Self::Bar0Low => (WIFI_BDF, 0x10, AccessWidth::Dword32),
            Self::Bar0High => (WIFI_BDF, 0x14, AccessWidth::Dword32),
            Self::MemoryWindow => (ROOT_BDF, 0x20, AccessWidth::Dword32),
            Self::DisablePrefetch => (ROOT_BDF, 0x24, AccessWidth::Dword32),
            Self::SelectChipCommon { .. } => (WIFI_BDF, 0x80, AccessWidth::Dword32),
            Self::RootMemory => (ROOT_BDF, 4, AccessWidth::Word16),
            Self::WifiMemory => (WIFI_BDF, 4, AccessWidth::Word16),
        }
    }
    pub const fn expected_commands(self) -> [u16; 3] {
        if matches!(self, Self::WifiMemory) {
            [2, 0, 0]
        } else {
            [0, 0, 0]
        }
    }
    pub const fn before(self) -> u32 {
        match self {
            Self::Bar2Low | Self::Bar0Low => 4,
            Self::DisablePrefetch => 0x00010001,
            Self::SelectChipCommon { before } => before,
            _ => 0,
        }
    }
    pub const fn written(self) -> u32 {
        match self {
            Self::Bar2Low => 0xc0000004,
            Self::Bar0Low => 0xc1000004,
            Self::MemoryWindow => 0xc100c000,
            Self::DisablePrefetch => 0x0001fff1,
            Self::SelectChipCommon { .. } => 0x18000000,
            Self::RootMemory | Self::WifiMemory => 2,
            Self::Bar2High | Self::Bar0High => 0,
        }
    }
    pub const fn compare_mask(self) -> u32 {
        if matches!(self.location().2, AccessWidth::Word16) {
            0xffff
        } else {
            u32::MAX
        }
    }
}
pub trait ConfigIo {
    fn now(&mut self) -> u64;
    fn read(&mut self, deadline: u64, clock: &mut ClockGuard) -> Result<u32, Fault>;
    fn prepare_store(&mut self, deadline: u64, clock: &mut ClockGuard) -> Result<(), Fault>;
    fn write(&mut self, value: u32) -> Result<(), Fault>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConfigReadback {
    pub before: u32,
    pub written: u32,
    pub actual: u32,
    pub measured_ns: u64,
}
pub fn execute_config_action(
    io: &mut impl ConfigIo,
    action: ConfigAction,
    deadline: u64,
    clock: &mut ClockGuard,
) -> Result<ConfigReadback, Fault> {
    let now = clock.observe(io.now(), deadline)?;
    if deadline == u64::MAX || deadline - now > MAX_RUN_NS {
        return Err(Fault::Deadline);
    }
    let before = io.read(deadline, clock);
    clock.observe(io.now(), deadline)?;
    let before = before?;
    if before & action.compare_mask() != action.before() {
        return Err(Fault::Config);
    }
    let fence = io.prepare_store(deadline, clock);
    clock.observe(io.now(), deadline)?;
    fence?;
    clock.observe(io.now(), deadline)?;
    let store = io.write(action.written());
    clock.observe(io.now(), deadline)?;
    store?;
    let actual = io.read(deadline, clock);
    let measured_ns = clock.observe(io.now(), deadline)?;
    let actual = actual?;
    if actual & action.compare_mask() != action.written() {
        return Err(Fault::Readback);
    }
    Ok(ConfigReadback {
        before,
        written: action.written(),
        actual,
        measured_ns,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChipIdentity {
    pub raw: u32,
    pub chip: u16,
    pub revision: u8,
    pub package: u8,
    pub core_count_field: u8,
    pub soc_type: u8,
}
impl ChipIdentity {
    pub fn parse(raw: u32) -> Result<Self, Fault> {
        let result = Self {
            raw,
            chip: raw as u16,
            revision: ((raw >> 16) & 15) as u8,
            package: ((raw >> 20) & 15) as u8,
            core_count_field: ((raw >> 24) & 15) as u8,
            soc_type: (raw >> 28) as u8,
        };
        if result.chip != 0x4387 || result.soc_type != 1 {
            return Err(Fault::Chip);
        }
        Ok(result)
    }
}
pub trait RegisterHardware: BarHardware {
    fn configure(
        &mut self,
        action: ConfigAction,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Result<(), Fault>;
    fn chip_id(&mut self, deadline: u64, clock: &mut ClockGuard) -> Result<u32, Fault>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegisterProof {
    pub placement: Placement,
    pub before: BarSnapshot,
    pub after: BarSnapshot,
    pub selector_before: u32,
    pub selector_after: u32,
    pub identity: ChipIdentity,
    pub started_ns: u64,
    pub finished_ns: u64,
}
#[derive(Clone, Copy)]
pub(super) struct RegisterReceipt {
    pub snapshot: BarSnapshot,
    pub selector: u32,
    pub identity: ChipIdentity,
    pub finished_ns: u64,
}
impl<H: RegisterHardware> Engine<H> {
    pub fn identify_chip(&mut self, deadline: u64) -> Result<RegisterProof, Failure> {
        if self.phase != Phase::Sized {
            return Err(self.failure(Fault::Reused));
        }
        if self.deadline != Some(deadline) {
            return Err(self.failure(Fault::Deadline));
        }
        self.phase = Phase::Configuring;
        self.identify_inner(deadline)
            .map_err(|fault| self.failure(fault))
    }
    fn config_apply(&mut self, action: ConfigAction, deadline: u64) -> Result<(), Fault> {
        self.time(deadline)?;
        self.retained = true;
        let result = self.hardware.configure(action, deadline, &mut self.clock);
        self.time(deadline)?;
        result
    }
    fn identify_inner(&mut self, deadline: u64) -> Result<RegisterProof, Fault> {
        let started_ns = self.time(deadline)?;
        let receipt = self.sized.ok_or(Fault::Reused)?;
        if receipt.finished_ns > started_ns {
            return Err(Fault::Clock);
        }
        let placement = measured_placement(receipt.sizes)?;
        let before = self.sizing_snapshot(deadline)?;
        if !receipt.snapshot.stable_eq(before)
            || before.root.words[8] != 0
            || before.root.words[9] != 0x00010001
            || before.root.words[10..12] != [0, 0]
        {
            return Err(Fault::Config);
        }
        let selector_before = self.checked(deadline, |h| {
            h.config32(crate::apple::WIFI_BDF, 0x80)
                .map_err(|_| Fault::Config)
        })?;
        if selector_before == u32::MAX || selector_before & 0xfff != 0 {
            return Err(Fault::Config);
        }
        for action in [
            ConfigAction::Bar2Low,
            ConfigAction::Bar2High,
            ConfigAction::Bar0Low,
            ConfigAction::Bar0High,
            ConfigAction::MemoryWindow,
            ConfigAction::DisablePrefetch,
            ConfigAction::SelectChipCommon {
                before: selector_before,
            },
        ] {
            self.config_apply(action, deadline)?;
        }
        let mut expected = before;
        expected.wifi.words[4..8].copy_from_slice(&[0xc1000004, 0, 0xc0000004, 0]);
        expected.root.words[8] = placement.memory_window;
        expected.root.words[9] = placement.disabled_prefetch;
        let assigned = self.sizing_snapshot(deadline)?;
        if !expected.stable_eq(assigned) {
            return Err(Fault::Config);
        }
        let selector_after = self.checked(deadline, |h| {
            h.config32(crate::apple::WIFI_BDF, 0x80)
                .map_err(|_| Fault::Config)
        })?;
        if selector_after != 0x18000000 {
            return Err(Fault::Readback);
        }
        self.config_apply(ConfigAction::RootMemory, deadline)?;
        self.config_apply(ConfigAction::WifiMemory, deadline)?;
        expected.root.words[1] = (expected.root.words[1] & 0xffff0000) | 2;
        expected.wifi.words[1] = (expected.wifi.words[1] & 0xffff0000) | 2;
        let decoded = self.sizing_snapshot(deadline)?;
        if !expected.stable_eq(decoded) {
            return Err(Fault::Config);
        }
        self.time(deadline)?;
        let raw = self.hardware.chip_id(deadline, &mut self.clock);
        self.time(deadline)?;
        let identity = ChipIdentity::parse(raw?)?;
        let after = self.sizing_snapshot(deadline)?;
        if !expected.stable_eq(after) {
            return Err(Fault::Config);
        }
        if self.checked(deadline, |h| {
            h.config32(crate::apple::WIFI_BDF, 0x80)
                .map_err(|_| Fault::Config)
        })? != selector_after
        {
            return Err(Fault::Readback);
        }
        let finished_ns = self.time(deadline)?;
        self.identified = Some(RegisterReceipt {
            snapshot: after,
            selector: selector_after,
            identity,
            finished_ns,
        });
        self.phase = Phase::ChipIdentified;
        Ok(RegisterProof {
            placement,
            before,
            after,
            selector_before,
            selector_after,
            identity,
            started_ns,
            finished_ns,
        })
    }
}
