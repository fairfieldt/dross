// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed mapping-only contract. PCIe DART ownership remains in the kernel.
use super::*;
use dross_rt::bootstrap::Bootstrap;

pub const GROUP: u64 = 0x81120001;
pub const GRANULE: u64 = 16384;
pub const IOVA: u64 = GRANULE;
pub const IOVA_END: u64 = 0xffffc000;
pub const VALUES: [(&str, &str); 13] = [
    ("chip", "33042"),
    ("board", "apple,j413"),
    ("profile", "j413-pcie-retained-map-v1"),
    ("version", "1"),
    ("group", "2165440513"),
    ("granule", "16384"),
    ("iova-min", "16384"),
    ("iova-end", "4294950912"),
    ("mapped-byte-limit", "16777216"),
    ("mapping-limit", "256"),
    ("initial-boot", "trusted-m1n1-native"),
    ("unmap", "unavailable"),
    ("data-irq", "unavailable"),
];
pub fn authority(info: &[u64; 6]) -> bool {
    // Exact SocDma scope: no Physical, Iommu, IRQ or private-DMA substitute.
    *info == [8, 0x13, 1, 7, 0, GROUP]
}
pub fn descriptor(meta: &Bootstrap) -> bool {
    meta.values.len() == VALUES.len()
        && meta.handles.len() == 1
        && meta.handles[0].0 == "dma"
        && VALUES
            .iter()
            .all(|(name, value)| meta.value(name) == Some(*value))
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Proof {
    pub group: u64,
    pub iova: u64,
    pub bytes: u64,
    pub started_ns: u64,
    pub finished_ns: u64,
}
/// Private same-Engine call history. Neither this nor public Proof describes
/// the current kernel lease/fault state or authorizes device activity.
pub(super) struct Receipt {
    session: alloc::sync::Arc<()>,
    chip: registers::RegisterReceipt,
    deadline: u64,
    proof: Proof,
}
impl Receipt {
    pub(super) fn binding(
        &self,
        session: &alloc::sync::Arc<()>,
        chip: registers::RegisterReceipt,
        deadline: u64,
    ) -> Option<Proof> {
        (alloc::sync::Arc::ptr_eq(&self.session, session)
            && self.deadline == deadline
            && self.chip.identity == chip.identity
            && self.chip.selector == chip.selector
            && self.chip.finished_ns == chip.finished_ns
            && self.chip.snapshot == chip.snapshot)
            .then_some(self.proof)
    }
}
pub trait MappingHardware: RegisterHardware {
    fn mapping_power(&mut self, deadline: u64) -> Result<DartPower, Fault>;
    fn mapping_group(
        &mut self,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Result<(BarSnapshot, u32, u32), Fault>;
    fn prepare_owned_memory(&mut self) -> Result<(), Fault>;
    fn create_retained_domain(&mut self) -> Result<(), Fault>;
    fn map_owned_memory(&mut self) -> Result<(), Fault>;
}
impl<H: MappingHardware> Engine<H> {
    pub(super) fn mapping_guard(
        &mut self,
        expected: BarSnapshot,
        deadline: u64,
    ) -> Result<BarSnapshot, Fault> {
        cold_progress::note(cold_progress::Stage::MappingGuardEntry, 0, 0);
        let result = (|| {
        let before = self.time(deadline)?;
        let power = self.hardware.mapping_power(deadline);
        let after = self.time(deadline)?;
        let power = power?;
        if !power.active() || !(before..=after).contains(&power.measured_ns) {
            return Err(Fault::Hardware);
        }
        let group = self.hardware.mapping_group(deadline, &mut self.clock);
        self.time(deadline)?;
        let (observed, selector, chip) = group?;
        if !snapshot::active_group(observed) || !expected.stable_eq(observed) {
            return Err(Fault::Config);
        }
        if selector != 0x18000000 || chip != 0x10074387 {
            return Err(Fault::Chip);
        }
        Ok(observed)
        })();
        cold_progress::note(cold_progress::Stage::MappingGuardReturn, 0,
            if result.is_ok() { 1 } else { 2 });
        result
    }
    /// One attempt on this Engine's actual private chip receipt and original
    /// sticky deadline. No restart, unmap, relinquish or reclamation operation.
    pub fn map_retained_probe(&mut self, deadline: u64) -> Result<Proof, Failure> {
        if self.phase != Phase::ChipIdentified {
            return Err(self.failure(Fault::Reused));
        }
        self.phase = Phase::DmaPreparing;
        let result = self.map_retained_inner(deadline);
        result.map_err(|fault| self.failure(fault))
    }
    fn map_retained_inner(&mut self, deadline: u64) -> Result<Proof, Fault> {
        if self.deadline != Some(deadline) {
            return Err(Fault::Deadline);
        }
        let receipt = self.identified.ok_or(Fault::Reused)?;
        let started_ns = self.time(deadline)?;
        if receipt.finished_ns > started_ns
            || receipt.identity.raw != 0x10074387
            || receipt.selector != 0x18000000
        {
            return Err(Fault::Chip);
        }
        let expected = receipt.snapshot;
        // Allocate before any CREATE/MAP. A unique retained object tag prevents
        // accidental cross-Engine receipt substitution, even with equal clocks.
        self.mapping_session = Some(alloc::sync::Arc::new(()));
        self.mapping_guard(expected, deadline)?;
        self.checked(deadline, |hardware| hardware.prepare_owned_memory())?;
        self.mapping_guard(expected, deadline)?;
        self.phase = Phase::DmaCreating;
        self.retained = true; // Set before a possibly effective CREATE.
        self.checked(deadline, |hardware| hardware.create_retained_domain())?;
        self.mapping_guard(expected, deadline)?;
        self.phase = Phase::DmaMapping;
        self.checked(deadline, |hardware| hardware.map_owned_memory())?;
        self.mapping_guard(expected, deadline)?;
        let finished_ns = self.time(deadline)?;
        let proof = Proof {
            group: GROUP,
            iova: IOVA,
            bytes: GRANULE,
            started_ns,
            finished_ns,
        };
        self.mapped = Some(Receipt {
            session: self.mapping_session.as_ref().unwrap().clone(),
            chip: receipt,
            deadline,
            proof,
        });
        self.phase = Phase::DmaMapped;
        Ok(proof)
    }
}
