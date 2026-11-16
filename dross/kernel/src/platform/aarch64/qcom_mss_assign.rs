// SPDX-License-Identifier: GPL-2.0-only
//! Fixed HLOS/MSS_MSA assignment backend. Never an arbitrary secure-call API.
use super::{qcom_power::LeaseArc, qcom_scm::Serialization};
use crate::memory::Memory;
use alloc::sync::Arc;
use core::mem::ManuallyDrop;
use qcom_mss::{
    self as mss,
    assign::{Assignment, Kind, Owners, Range},
};
/// All DMA-visible descriptors and actual lease remain pinned after first call.
pub(super) struct Assignments {
    descriptor: ManuallyDrop<Arc<Memory>>,
    metadata: ManuallyDrop<Arc<Memory>>,
    _power: ManuallyDrop<LeaseArc>,
    owners: [Owners; 3],
    issued: bool,
    uncertain: bool,
    confirmation_started: bool,
    confirmation_at_q6: bool,
    mba_receipt: Option<MbaWriteReceipt>,
    /// WLFW MSA subregions given to MSS_MSA/WLAN; never returned to HLOS here.
    wlan_msa: [Option<Range>; 2],
}
/// Private non-forgeable-by-wire receipt from the two definitive fixed MBA
/// transfers. Expected Owners::Hlos is deliberately not this write authority.
pub(super) struct MbaWriteReceipt {
    _descriptor: u64,
}

fn index(kind: Kind) -> Option<usize> {
    match kind {
        Kind::Mba => Some(0),
        Kind::Mpss => Some(1),
        Kind::Metadata => Some(2),
        Kind::WlanMsa => None,
    }
}
impl Assignments {
    /// # Safety
    /// Actual exclusive lifecycle/reset ownership and accepted live whole
    /// BootGuard+OEM SCM64 convention are required. Initial HLOS masks are source
    /// expectations used by secure requests, never permission for a CPU copy.
    /// The private MBA roundtrip receipt and actual MPSS shared transfer gate
    /// must be obtained before their corresponding image writes.
    pub(super) unsafe fn new(metadata: Arc<Memory>, power: LeaseArc) -> mss::Result<Self> {
        if !metadata.is_dma_noncached() {
            return Err(mss::Error::Range);
        }
        unsafe {
            Range::private_metadata(
                metadata.dma_noncached_physical().ok_or(mss::Error::Range)?,
                metadata.size(),
            )
        }?;
        let descriptor = Arc::new(Memory::dma_noncached(4096).map_err(|_| mss::Error::Backend)?);
        Ok(Self {
            descriptor: ManuallyDrop::new(descriptor),
            metadata: ManuallyDrop::new(metadata),
            _power: ManuallyDrop::new(power),
            owners: [Owners::Hlos; 3],
            issued: false,
            uncertain: false,
            confirmation_started: false,
            confirmation_at_q6: false,
            mba_receipt: None,
            wlan_msa: [None; 2],
        })
    }
    /// # Safety
    /// Actual source reset receipt, checked CORE_START not-issued, retained MSS
    /// power and live finite guard prove Q6 quiescence throughout this roundtrip.
    pub(super) unsafe fn confirm_mba_to_q6(&mut self, deadline: u64) -> mss::Result<()> {
        if self.confirmation_started || self.issued {
            return Err(mss::Error::State);
        }
        self.confirmation_started = true;
        let plan = Assignment::new(Range::MBA, Owners::Hlos, Owners::Q6)?;
        self.apply(&plan, deadline)?;
        self.confirmation_at_q6 = true;
        Ok(())
    }
    /// # Safety
    /// Same real quiescence/power/guard remains held and rechecked after the
    /// first transfer. A failed second transfer can never be retried or copied.
    pub(super) unsafe fn confirm_mba_to_hlos(&mut self, deadline: u64) -> mss::Result<()> {
        if !self.confirmation_at_q6 || self.mba_receipt.is_some() {
            return Err(mss::Error::State);
        }
        self.confirmation_at_q6 = false;
        let plan = Assignment::new(Range::MBA, Owners::Q6, Owners::Hlos)?;
        self.apply(&plan, deadline)?;
        self.mba_receipt = Some(MbaWriteReceipt {
            _descriptor: self
                .descriptor
                .dma_noncached_physical()
                .ok_or(mss::Error::Range)?,
        });
        Ok(())
    }
    pub(super) fn mba_write_receipt(&self) -> mss::Result<&MbaWriteReceipt> {
        if self.uncertain || self.owners[0] != Owners::Hlos {
            return Err(mss::Error::State);
        }
        self.mba_receipt.as_ref().ok_or(mss::Error::State)
    }
    pub(super) fn metadata_range(&self) -> mss::Result<Range> {
        unsafe {
            Range::private_metadata(
                self.metadata
                    .dma_noncached_physical()
                    .ok_or(mss::Error::Range)?,
                self.metadata.size(),
            )
        }
    }
    pub(super) fn stage_metadata(&self, range: Range, bytes: &[u8]) -> mss::Result<()> {
        if self.uncertain
            || range != self.metadata_range()?
            || self.owners[2] != Owners::Hlos
            || bytes.len() as u64 > range.bytes()
        {
            return Err(mss::Error::State);
        }
        self.metadata
            .write(0, bytes)
            .map_err(|_| mss::Error::Backend)
    }
    /// Caller verifies actual power epoch and finite BootGuard before this call.
    /// deadline is bounded by that actual guard; no background pet or busy retry.
    pub(super) fn apply(&mut self, request: &Assignment, deadline_ns: u64) -> mss::Result<()> {
        if self.uncertain {
            return Err(mss::Error::Uncertain);
        }
        let i = index(request.range.kind).ok_or(mss::Error::State)?;
        let allowed = match request.range.kind {
            Kind::Mba => Range::MBA,
            Kind::Mpss => Range::MPSS,
            Kind::Metadata => self.metadata_range()?,
            Kind::WlanMsa => return Err(mss::Error::State),
        };
        if request.range != allowed || request.from != self.owners[i] {
            return Err(mss::Error::State);
        }
        // Rebuild rather than trusting caller-editable serialized bytes/pointers.
        let exact = Assignment::new(allowed, self.owners[i], request.to)?;
        self.issue(&exact, deadline_ns)?;
        self.owners[i] = request.to;
        Ok(())
    }
    /// One WLFW-returned MSA subregion, HLOS -> MSS_MSA+WLAN(+WLAN_CE), as
    /// ath10k_qmi_map_msa_permission. Each nonoverlapping region is given once;
    /// the same quarantine applies to any uncertain or failed call.
    /// Caller verifies the live MSS epoch, power and finite guard first.
    pub(super) fn apply_wlan_msa(&mut self, request: &Assignment, deadline_ns: u64) -> mss::Result<()> {
        if self.uncertain {
            return Err(mss::Error::Uncertain);
        }
        let range = request.range;
        if range.kind != Kind::WlanMsa
            || request.from != Owners::Hlos
            || !matches!(request.to, Owners::Wlan | Owners::WlanCe)
            || self.wlan_msa.iter().flatten().any(|r| {
                range.base() < r.base() + r.bytes() && r.base() < range.base() + range.bytes()
            })
        {
            return Err(mss::Error::State);
        }
        let slot = self
            .wlan_msa
            .iter()
            .position(Option::is_none)
            .ok_or(mss::Error::State)?;
        let exact = Assignment::new(Range::wlan_msa(range.base(), range.bytes())?, Owners::Hlos, request.to)?;
        self.issue(&exact, deadline_ns)?;
        self.wlan_msa[slot] = Some(range);
        Ok(())
    }
    /// Whether exactly this MSA subregion was given already (a restarted Wi-Fi service asks again).
    pub(super) fn wlan_msa_given(&self, base: u64, bytes: u64) -> bool {
        self.wlan_msa.iter().flatten().any(|r| r.base() == base && r.bytes() == bytes)
    }
    /// The fixed MP/ASSIGN SMC for an already validated plan. Only a definitive
    /// zero transport and secure result clears the uncertainty set here.
    fn issue(&mut self, exact: &Assignment, deadline_ns: u64) -> mss::Result<()> {
        let now = crate::time::now_ns();
        if now >= deadline_ns {
            return Err(mss::Error::Deadline);
        }
        let request = exact;
        let sealed = unsafe {
            exact.clone().seal(
                self.descriptor
                    .dma_noncached_physical()
                    .ok_or(mss::Error::Range)?,
            )
        }?;
        let lane = Serialization::acquire().map_err(|_| mss::Error::Backend)?;
        if self.descriptor.write(0, &sealed.plan.bytes).is_err() {
            unsafe { lane.release_definitive() };
            return Err(mss::Error::Backend);
        }
        let original = sealed.frame;
        let mut frame = original;
        let end = now.saturating_add(250_000_000).min(deadline_ns);
        self.issued = true;
        self.uncertain = true;
        for _ in 0..16 {
            if crate::time::now_ns() >= end {
                return Err(mss::Error::Deadline);
            }
            unsafe {
                core::arch::asm!("smc #0",inlateout("x0")frame[0],inlateout("x1")frame[1],inlateout("x2")frame[2],inlateout("x3")frame[3],inlateout("x4")frame[4],inlateout("x5")frame[5],inlateout("x6")frame[6],inlateout("x7")frame[7],clobber_abi("C"),options(nostack))
            }
            if frame[0] == 1 {
                let resume = frame[6];
                frame = original;
                frame[0] = 1;
                frame[6] = resume;
                continue;
            }
            crate::println!(
                "qcom-mss-assign: {:?} {:?}->{:?} a0={:016x} a1={:016x} a2={:016x}",
                request.range.kind,
                request.from,
                request.to,
                frame[0],
                frame[1],
                frame[2]
            );
            // Every nonzero/unknown transport remains conservatively quarantined. A
            // definitive response releases the common call lane, never its DMA owners.
            if frame[0] == 0 {
                unsafe { lane.release_definitive() };
                if crate::time::now_ns() >= end {
                    return Err(mss::Error::Deadline);
                }
                if frame[1] != 0 {
                    return Err(mss::Error::Remote(frame[1] as i32));
                }
                self.uncertain = false;
                return Ok(());
            }
            if matches!(frame[0] as i64, -5..=-1 | -12) {
                unsafe { lane.release_definitive() };
                return Err(mss::Error::Remote(frame[0] as i32));
            }
            return Err(mss::Error::Uncertain);
        }
        Err(mss::Error::Uncertain)
    }
    pub(super) fn quarantine(&mut self) {
        self.uncertain = true;
    }
    pub(super) fn owners(&self, kind: Kind) -> Owners {
        match index(kind) {
            Some(i) if !self.uncertain => self.owners[i],
            _ => Owners::Quarantined,
        }
    }
}
impl Drop for Assignments {
    fn drop(&mut self) {
        if !self.issued {
            unsafe {
                ManuallyDrop::drop(&mut self.descriptor);
                ManuallyDrop::drop(&mut self.metadata);
                ManuallyDrop::drop(&mut self._power)
            }
        }
    }
}
