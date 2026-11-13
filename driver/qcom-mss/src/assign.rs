//! Fixed HLOS/MSS_MSA assignment serialization and uncertainty ownership.
use crate::{Error, MBA_BASE, MBA_BYTES, MPSS_BASE, MPSS_BYTES, Result};
pub const HLOS: u32 = 3;
pub const MSS_MSA: u32 = 15;
/// QCOM_SCM_VMID_WLAN/WLAN_CE, Linux v6.12 include/linux/firmware/qcom/qcom_scm.h.
pub const WLAN: u32 = 0x18;
pub const WLAN_CE: u32 = 0x19;
/// SDM845 wlan_msa_mem (mainline sdm845.dtsi; stock wlan_fw_region): the only MSA grant.
pub const WLAN_MSA_BASE: u64 = 0x8df0_0000;
pub const WLAN_MSA_BYTES: u64 = 0x10_0000;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Owners {
    Hlos,
    Q6,
    Shared,
    /// MSS_MSA+WLAN RW: a secure MSA subregion (ath10k_qmi_map_msa_permission).
    Wlan,
    /// MSS_MSA+WLAN+WLAN_CE RW: a nonsecure MSA subregion.
    WlanCe,
    Quarantined,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Mba,
    Mpss,
    Metadata,
    WlanMsa,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Range {
    pub kind: Kind,
    base: u64,
    bytes: u64,
}
impl Range {
    pub const MBA: Self = Self { kind: Kind::Mba, base: MBA_BASE, bytes: MBA_BYTES };
    pub const MPSS: Self = Self { kind: Kind::Mpss, base: MPSS_BASE, bytes: MPSS_BYTES };
    /// # Safety
    /// Private owned contiguous NC pool memory,4KiB aligned, no WB alias, pinned
    /// through definitive reclaim/reset. Not SMEM, DMA buffers or allocatable RAM.
    /// The kernel must validate the backing kind; numeric bounds alone cannot.
    pub unsafe fn private_metadata(base: u64, bytes: u64) -> Result<Self> {
        let end = base.checked_add(bytes).ok_or(Error::Overflow)?;
        if base == 0
            || base & 4095 != 0
            || bytes == 0
            || bytes & 4095 != 0
            || bytes > 65536
            || end > 1u64 << 32
            || overlap(base, end, MBA_BASE, MBA_BASE + MBA_BYTES)
            || overlap(base, end, MPSS_BASE, MPSS_BASE + MPSS_BYTES)
        {
            return Err(Error::Range);
        }
        Ok(Self { kind: Kind::Metadata, base, bytes })
    }
    /// A WLFW-returned MSA subregion, inside the fixed grant and page aligned.
    pub fn wlan_msa(base: u64, bytes: u64) -> Result<Self> {
        let end = base.checked_add(bytes).ok_or(Error::Overflow)?;
        if bytes == 0
            || base & 4095 != 0
            || bytes & 4095 != 0
            || base < WLAN_MSA_BASE
            || end > WLAN_MSA_BASE + WLAN_MSA_BYTES
        {
            return Err(Error::Range);
        }
        Ok(Self { kind: Kind::WlanMsa, base, bytes })
    }
    pub fn base(self) -> u64 {
        self.base
    }
    pub fn bytes(self) -> u64 {
        self.bytes
    }
}
fn overlap(a: u64, b: u64, c: u64, d: u64) -> bool {
    a < d && c < b
}
/// Source list at 0, range at 64, destinations at 128 and the 32 extended
/// argument bytes at the next 64-byte boundary (192, or 256 for three WLAN
/// destinations). The kernel copies this to private contiguous NC memory.
pub const PLAN_BYTES: usize = 320;
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Assignment {
    pub bytes: [u8; PLAN_BYTES],
    pub range: Range,
    pub from: Owners,
    pub to: Owners,
    src_bytes: u64,
    dest_bytes: u64,
}
impl Assignment {
    pub fn new(range: Range, from: Owners, to: Owners) -> Result<Self> {
        if from == Owners::Quarantined || to == Owners::Quarantined || from == to {
            return Err(Error::State);
        }
        if range.kind != Kind::Mpss && (from == Owners::Shared || to == Owners::Shared) {
            return Err(Error::State);
        }
        // MSA is only ever given away from HLOS, as ath10k does before MSA_READY.
        let wlan = |o| matches!(o, Owners::Wlan | Owners::WlanCe);
        if (range.kind == Kind::WlanMsa) != (from == Owners::Hlos && wlan(to)) || wlan(from) {
            return Err(Error::State);
        }
        let mut bytes = [0; PLAN_BYTES];
        let mut src_bytes = 0;
        for vmid in VMIDS {
            if contains(from, vmid) {
                put32(&mut bytes, src_bytes as usize, vmid);
                src_bytes += 4;
            }
        }
        put64(&mut bytes, 64, range.base);
        put64(&mut bytes, 72, range.bytes);
        let mut dest_bytes = 0;
        for vmid in VMIDS {
            if contains(to, vmid) {
                let at = 128 + dest_bytes as usize;
                put32(&mut bytes, at, vmid);
                // Matching downstream: shared HLOS needs RW, exclusive HLOS reclaim RWX.
                put32(&mut bytes, at + 4, if vmid == HLOS && to == Owners::Hlos { 7 } else { 6 });
                dest_bytes += 24;
            }
        }
        Ok(Self { bytes, range, from, to, src_bytes, dest_bytes })
    }
    /// Seal pointer fields only after admission to a private256B-or-larger pinned
    /// NC allocation. Fixed MP/ASSIGN only; no raw function/VMID/range parameter.
    /// # Safety
    /// `backing` names that actual backing and remains pinned through completion.
    pub unsafe fn seal(mut self, backing: u64) -> Result<Sealed> {
        if backing == 0
            || backing & 63 != 0
            || backing.checked_add(PLAN_BYTES as u64).is_none_or(|v| v > 1u64 << 32)
        {
            return Err(Error::Range);
        }
        // Linux qcom_scm-smc uses the first three args in A2–A4 and args3..6 in A5.
        let ext = self.extended();
        put64(&mut self.bytes, ext, self.src_bytes);
        put64(&mut self.bytes, ext + 8, backing + 128);
        put64(&mut self.bytes, ext + 16, self.dest_bytes);
        put64(&mut self.bytes, ext + 24, 0);
        Ok(Sealed { frame: [0x42000c16, 0x1117, backing + 64, 16, backing, backing + ext as u64, 0, 0], plan: self })
    }
    fn extended(&self) -> usize {
        128 + (self.dest_bytes as usize).div_ceil(64) * 64
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sealed {
    pub frame: [u64; 8],
    pub plan: Assignment,
}
/// Destination order matches ath10k_qmi_map_msa_permission: MSS_MSA, WLAN, WLAN_CE.
const VMIDS: [u32; 4] = [HLOS, MSS_MSA, WLAN, WLAN_CE];
fn contains(owners: Owners, vmid: u32) -> bool {
    matches!(
        (owners, vmid),
        (Owners::Hlos, HLOS)
            | (Owners::Q6, MSS_MSA)
            | (Owners::Shared, HLOS)
            | (Owners::Shared, MSS_MSA)
            | (Owners::Wlan | Owners::WlanCe, MSS_MSA | WLAN)
            | (Owners::WlanCe, WLAN_CE)
    )
}
fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes())
}
fn put64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes())
}
#[derive(Debug)]
pub struct Protected {
    pub range: Range,
    owners: Owners,
    pending: Option<Owners>,
}
impl Protected {
    /// # Safety
    /// The actual platform selected this fixed range and exclusive fresh epoch
    /// under the source initial HLOS request-mask convention. This initial model
    /// state is not CPU write permission: backend image writes require private
    /// successful secure ownership receipts independently of this expected mask.
    pub unsafe fn fresh_hlos(range: Range) -> Self {
        Self { range, owners: Owners::Hlos, pending: None }
    }
    pub fn owners(&self) -> Owners {
        self.owners
    }
    pub fn begin(&mut self, to: Owners) -> Result<Assignment> {
        if self.pending.is_some() {
            return Err(Error::State);
        }
        let p = Assignment::new(self.range, self.owners, to)?;
        self.pending = Some(to);
        Ok(p)
    }
    /// Only definitive transport0 AND secure result0 can establish new owners.
    /// Every other outcome conservatively quarantines until platform reset.
    pub fn complete(&mut self, transport: i64, secure: i64) -> Result<()> {
        let to = self.pending.take().ok_or(Error::State)?;
        if transport != 0 || secure != 0 {
            self.owners = Owners::Quarantined;
            return Err(Error::Uncertain);
        }
        self.owners = to;
        Ok(())
    }
    pub fn quarantine(&mut self) {
        self.pending = None;
        self.owners = Owners::Quarantined;
    }
}
