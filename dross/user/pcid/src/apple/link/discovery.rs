// SPDX-License-Identifier: GPL-2.0-or-later
//! Read-only EROM/OTP discovery after this same Engine's actual chip receipt.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowSelect {
    before: u32,
    page: u32,
}
impl WindowSelect {
    pub(super) fn new(before: u32, page: u32) -> Result<Self, Fault> {
        if before & 0xfff != 0 || page == 0 || page & 0xfff != 0 {
            return Err(Fault::Config);
        }
        Ok(Self { before, page })
    }
    pub const fn before(self) -> u32 {
        self.before
    }
    pub const fn page(self) -> u32 {
        self.page
    }
}
pub trait WindowIo {
    fn now(&mut self) -> u64;
    fn read(&mut self, deadline: u64, clock: &mut ClockGuard) -> Result<u32, Fault>;
    fn prepare_store(&mut self, deadline: u64, clock: &mut ClockGuard) -> Result<(), Fault>;
    fn write(&mut self, value: u32) -> Result<(), Fault>;
}
pub fn execute_window(
    io: &mut impl WindowIo,
    action: WindowSelect,
    deadline: u64,
    clock: &mut ClockGuard,
) -> Result<(), Fault> {
    let now = clock.observe(io.now(), deadline)?;
    if deadline == u64::MAX || deadline - now > MAX_RUN_NS {
        return Err(Fault::Deadline);
    }
    let before = io.read(deadline, clock);
    clock.observe(io.now(), deadline)?;
    if before? != action.before {
        return Err(Fault::Readback);
    }
    if action.before == action.page {
        return Ok(());
    }
    let fence = io.prepare_store(deadline, clock);
    clock.observe(io.now(), deadline)?;
    fence?;
    clock.observe(io.now(), deadline)?;
    let result = io.write(action.page);
    clock.observe(io.now(), deadline)?;
    result?;
    let after = io.read(deadline, clock);
    clock.observe(io.now(), deadline)?;
    if after? != action.page {
        return Err(Fault::Readback);
    }
    Ok(())
}

/// Preserve any returned raw value even if its post-load clock check fails.
/// A failed/late sample is diagnostic data only and never enters the parser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample<T> {
    pub raw: Option<T>,
    pub outcome: Result<(), Fault>,
}
impl<T> Sample<T> {
    pub fn failed(fault: Fault) -> Self {
        Self {
            raw: None,
            outcome: Err(fault),
        }
    }
}
pub trait DiscoveryHardware: RegisterHardware {
    fn select_window(
        &mut self,
        action: WindowSelect,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Result<(), Fault>;
    fn backplane32(
        &mut self,
        page: u32,
        offset: u16,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Sample<u32>;
    fn backplane16(
        &mut self,
        page: u32,
        offset: u16,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Sample<u16>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiscoveryProof {
    pub components: usize,
    pub erom_words: usize,
    pub gci_base: u32,
    pub otp_words: usize,
    pub started_ns: u64,
    pub finished_ns: u64,
}
impl<H: DiscoveryHardware> Engine<H> {
    pub fn discovery_capture(&self) -> Option<&DiscoveryCapture> {
        self.discovery.as_ref()
    }
    fn discovery_read32(&mut self, page: u32, offset: u16, deadline: u64) -> Sample<u32> {
        if let Err(fault) = self.time(deadline) {
            return Sample::failed(fault);
        }
        let mut sample = self
            .hardware
            .backplane32(page, offset, deadline, &mut self.clock);
        if let Err(fault) = self.time(deadline) {
            sample.outcome = Err(fault)
        }
        sample
    }
    fn discovery_read16(&mut self, page: u32, offset: u16, deadline: u64) -> Sample<u16> {
        if let Err(fault) = self.time(deadline) {
            return Sample::failed(fault);
        }
        let mut sample = self
            .hardware
            .backplane16(page, offset, deadline, &mut self.clock);
        if let Err(fault) = self.time(deadline) {
            sample.outcome = Err(fault)
        }
        sample
    }
    fn discovery_word(&mut self, page: u32, offset: u16, deadline: u64) -> Result<u32, Fault> {
        let sample = self.discovery_read32(page, offset, deadline);
        sample.outcome?;
        sample.raw.ok_or(Fault::Hardware)
    }
    fn discovery_window(
        &mut self,
        current: &mut u32,
        page: u32,
        deadline: u64,
    ) -> Result<(), Fault> {
        self.time(deadline)?;
        let action = WindowSelect::new(*current, page)?;
        self.retained = true;
        let result = self
            .hardware
            .select_window(action, deadline, &mut self.clock);
        self.time(deadline)?;
        result?;
        *current = page;
        Ok(())
    }
    pub fn discover(&mut self, deadline: u64) -> Result<DiscoveryProof, Failure> {
        if self.phase != Phase::ChipIdentified {
            if let Some(capture) = self.discovery.as_mut() {
                capture.hardware_complete = false;
                capture.fault = Some(Fault::Reused);
            }
            return Err(self.failure(Fault::Reused));
        }
        self.phase = Phase::Discovering;
        let receipt = self.identified.ok_or_else(|| self.failure(Fault::Reused))?;
        self.discovery = Some(DiscoveryCapture::new(
            receipt.identity.raw,
            receipt.finished_ns,
            self.deadline.unwrap_or(0),
        ));
        if self.deadline != Some(deadline) {
            self.discovery.as_mut().unwrap().fault = Some(Fault::Deadline);
            return Err(self.failure(Fault::Deadline));
        }
        let result = self.discover_inner(receipt, deadline);
        if let Err(fault) = result {
            self.discovery.as_mut().unwrap().fault = Some(fault);
            return Err(self.failure(fault));
        }
        result.map_err(|fault| self.failure(fault))
    }
    fn discover_inner(
        &mut self,
        receipt: registers::RegisterReceipt,
        deadline: u64,
    ) -> Result<DiscoveryProof, Fault> {
        let started_ns = self.time(deadline)?;
        self.discovery.as_mut().unwrap().started_ns = started_ns;
        if receipt.finished_ns > started_ns {
            return Err(Fault::Clock);
        }
        if receipt.identity.raw != 0x10074387 || receipt.selector != 0x18000000 {
            return Err(Fault::Chip);
        }
        let before = self.sizing_snapshot(deadline)?;
        if !receipt.snapshot.stable_eq(before) || !snapshot::active_group(before) {
            return Err(Fault::Config);
        }
        self.discovery.as_mut().unwrap().before = Some(before);
        let selector = self.checked(deadline, |h| {
            h.config32(crate::apple::WIFI_BDF, 0x80)
                .map_err(|_| Fault::Config)
        })?;
        self.discovery.as_mut().unwrap().selector_before = selector;
        if selector != receipt.selector {
            return Err(Fault::Readback);
        }
        let mut current = selector;
        if self.discovery_word(current, 0, deadline)? != receipt.identity.raw {
            return Err(Fault::Chip);
        }
        let erom_pointer = self.discovery_word(current, 0xfc, deadline)?;
        self.discovery.as_mut().unwrap().erom_pointer = erom_pointer;
        // The BCMA scanner maps one aligned4KiB EROM window. This is a chip
        // backplane address read from ChipCommon, never a guessed CPU address.
        if erom_pointer == 0 || erom_pointer & 0xfff != 0 {
            return Err(Fault::Topology);
        }
        self.discovery
            .as_mut()
            .unwrap()
            .erom
            .try_reserve_exact(EROM_MAX_WORDS)
            .map_err(|_| Fault::Snapshot)?;
        self.discovery_window(&mut current, erom_pointer, deadline)?;
        let mut io_fault = None;
        let topology = erom::scan(|index| {
            if index != self.discovery.as_ref().unwrap().erom.len() {
                return Err(EromErrorKind::Descriptor);
            }
            let sample = self.discovery_read32(current, (index * 4) as u16, deadline);
            if let Some(raw) = sample.raw {
                self.discovery.as_mut().unwrap().erom.push(raw);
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
        let topology = match topology {
            Ok(value) => value,
            Err(error) => {
                self.discovery.as_mut().unwrap().erom_error = Some(error);
                return Err(io_fault.unwrap_or(Fault::Topology));
            }
        };
        self.time(deadline)?;
        let capture = self.discovery.as_mut().unwrap();
        capture.topology_complete = true;
        capture.component_count = topology.components.len();
        let region = match topology.otp_region() {
            Ok(value) => value,
            Err(error) => {
                self.discovery.as_mut().unwrap().erom_error = Some(error);
                return Err(Fault::Otp);
            }
        };
        self.time(deadline)?;
        self.discovery.as_mut().unwrap().gci_base = region.gci_base;
        let middle = self.sizing_snapshot(deadline)?;
        if !before.stable_eq(middle) || !snapshot::active_group(middle) {
            return Err(Fault::Config);
        }
        self.discovery
            .as_mut()
            .unwrap()
            .otp
            .try_reserve_exact(OTP_WORDS)
            .map_err(|_| Fault::Snapshot)?;
        self.phase = Phase::OtpCapture;
        self.discovery_window(&mut current, region.page, deadline)?;
        for index in 0..OTP_WORDS {
            let offset = region
                .offset
                .checked_add((index * 2) as u16)
                .ok_or(Fault::Otp)?;
            let sample = self.discovery_read16(current, offset, deadline);
            if let Some(raw) = sample.raw {
                self.discovery.as_mut().unwrap().otp.push(raw);
            }
            sample.outcome?;
            if sample.raw.is_none() {
                return Err(Fault::Hardware);
            }
        }
        self.discovery.as_mut().unwrap().otp_complete = true;
        self.phase = Phase::RestoreWindow;
        self.discovery_window(&mut current, selector, deadline)?;
        let chip_after = self.discovery_word(current, 0, deadline)?;
        self.discovery.as_mut().unwrap().chip_after = chip_after;
        if chip_after != receipt.identity.raw {
            return Err(Fault::Chip);
        }
        let erom_after = self.discovery_word(current, 0xfc, deadline)?;
        self.discovery.as_mut().unwrap().erom_pointer_after = erom_after;
        if erom_after != erom_pointer {
            return Err(Fault::Topology);
        }
        self.phase = Phase::DiscoveryAudit;
        let after = self.sizing_snapshot(deadline)?;
        self.discovery.as_mut().unwrap().after = Some(after);
        if !before.stable_eq(after) || !snapshot::active_group(after) {
            return Err(Fault::Config);
        }
        let selector_after = self.checked(deadline, |h| {
            h.config32(crate::apple::WIFI_BDF, 0x80)
                .map_err(|_| Fault::Config)
        })?;
        self.discovery.as_mut().unwrap().selector_after = selector_after;
        if selector_after != selector {
            return Err(Fault::Readback);
        }
        let finished_ns = self.time(deadline)?;
        let capture = self.discovery.as_mut().unwrap();
        capture.finished_ns = finished_ns;
        capture.hardware_complete = true;
        capture.qualified_data().map_err(|_| Fault::Snapshot)?;
        self.phase = Phase::Discovered;
        Ok(DiscoveryProof {
            components: topology.components.len(),
            erom_words: topology.words,
            gci_base: region.gci_base,
            otp_words: OTP_WORDS,
            started_ns,
            finished_ns,
        })
    }
}
