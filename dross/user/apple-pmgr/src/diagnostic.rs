// SPDX-License-Identifier: GPL-2.0-only
//! Bounded private diagnostics. Cached kernel fields are not fresh MMIO proof.
use dross_abi::sio_admac_deny::Snapshot;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u64)]
pub enum Site {
    #[default]
    None = 0,
    Capsules,
    DenyDescriptor,
    DenyMetadata,
    DenyInfo,
    RoDescriptor,
    RoOpen,
    ClaimDeadline,
    Claim,
    ClaimedInfo,
    AdvanceDeadline,
    DenyAdvance,
    DenyQuery,
    DenyMetadataReply,
    DenyAudit,
    DenyPhase,
    OpenComplete,
    ArmChannel,
    ArmQueue,
    ArmSubscribe,
    ArmDeadline,
    Policy,
    Clock,
    Peer,
    StatusQuery,
    StatusMetadata,
    StatusAudit,
    HeaderLoad,
    HeaderCompare,
    LeafGuard,
    DartLoad,
    HeaderChanged,
    FreshAudit,
    Sequence,
    GuardComplete,
    StorePrepare,
    SizeGuard,
    SizeLoad,
}
impl Site {
    fn decode(v: u64) -> Option<Self> {
        const SITES: &[Site] = &[
            Site::None,
            Site::Capsules,
            Site::DenyDescriptor,
            Site::DenyMetadata,
            Site::DenyInfo,
            Site::RoDescriptor,
            Site::RoOpen,
            Site::ClaimDeadline,
            Site::Claim,
            Site::ClaimedInfo,
            Site::AdvanceDeadline,
            Site::DenyAdvance,
            Site::DenyQuery,
            Site::DenyMetadataReply,
            Site::DenyAudit,
            Site::DenyPhase,
            Site::OpenComplete,
            Site::ArmChannel,
            Site::ArmQueue,
            Site::ArmSubscribe,
            Site::ArmDeadline,
            Site::Policy,
            Site::Clock,
            Site::Peer,
            Site::StatusQuery,
            Site::StatusMetadata,
            Site::StatusAudit,
            Site::HeaderLoad,
            Site::HeaderCompare,
            Site::LeafGuard,
            Site::DartLoad,
            Site::HeaderChanged,
            Site::FreshAudit,
            Site::Sequence,
            Site::GuardComplete,
            Site::StorePrepare,
            Site::SizeGuard,
            Site::SizeLoad,
        ];
        SITES.get(usize::try_from(v).ok()?).copied()
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Diagnostic {
    pub site: Site,
    pub policy: u64,
    pub flags: u64,
    pub call_error: u64,
    pub query_error: u64,
    pub epoch: u64,
    pub phase: u64,
    pub error: u64,
    pub irq_seen: u64,
    pub irq_at: u64,
    pub irq_duplicate: u64,
    pub irq_source: u64,
    pub attempted_store: u64,
    /// One-based54-word index; zero means no register location. flags bit1 means
    /// reference/raw values are present; otherwise this is only the load location.
    pub word: u64,
    pub reference: u64,
    pub raw: u64,
    pub advances: u64,
    pub advance_phase: u64,
}
impl Diagnostic {
    pub const BYTES: usize = 152;
    pub fn enter(&mut self, site: Site) {
        self.site = site;
        self.flags &= !2;
        self.word = 0;
        self.reference = 0;
        self.raw = 0;
    }
    pub fn cache(&mut self, s: &Snapshot) {
        self.flags |= 1;
        self.epoch = s.epoch;
        self.phase = s.phase;
        self.error = s.error;
        self.irq_seen = s.irq_seen;
        self.irq_at = s.irq_at_ns;
        self.irq_duplicate = s.irq_duplicate;
        self.irq_source = s.irq_source;
        self.attempted_store = s.attempted_store;
    }
    /// Only a failed ADVANCE with a full-frame Admission refusal is decoded.
    /// This is the retained kernel observed[] array, never fresh hardware.
    pub fn cache_failed_advance(&mut self, s: &Snapshot) {
        self.flags &= !2;
        self.word = 0;
        self.reference = 0;
        self.raw = 0;
        self.cache(s);
        if self.site != Site::DenyAdvance
            || self.call_error != dross_abi::Error::Busy as u64
            || self.query_error != 0
            || s.version != 1
            || s.scope != dross_abi::sio_admac_deny::SCOPE
            || s.epoch != 1
            || s.phase != 12
            || s.error != 5
            || !matches!(self.advance_phase, 1 | 2 | 10)
        {
            return;
        }
        let Some(after) = self.admission_scan() else {
            return;
        };
        if let Some(m) = crate::deny_admission::first(&s.observed, after) {
            self.mismatch(m.word, m.expected, m.raw);
        }
    }
    pub fn cached_admission(&self) -> Option<crate::deny_admission::Mismatch> {
        if self.site != Site::DenyAdvance
            || self.call_error != dross_abi::Error::Busy as u64
            || self.flags & 3 != 3
            || self.phase != 12
            || self.error != 5
            || self.epoch != 1
            || self.query_error != 0
            || !matches!(self.advance_phase, 1 | 2 | 10)
        {
            return None;
        }
        let word = usize::try_from(self.word.checked_sub(1)?).ok()?;
        let m =
            crate::deny_admission::at(word, self.admission_scan()?, u32::try_from(self.raw).ok()?)?;
        (self.reference == m.expected as u64).then_some(m)
    }
    fn admission_scan(&self) -> Option<bool> {
        match (self.advance_phase, self.advances, self.attempted_store) {
            (1, 54, 0) | (2, 108, 0) => Some(false),
            (10, 169..=4096, 1) => Some(true),
            _ => None,
        }
    }
    pub fn location(&mut self, i: usize) {
        self.word = i as u64 + 1;
        self.reference = 0;
        self.raw = 0;
        self.flags &= !2;
    }
    pub fn mismatch(&mut self, i: usize, reference: u32, raw: u32) {
        self.location(i);
        self.flags |= 2;
        self.reference = reference as u64;
        self.raw = raw as u64;
    }
    pub fn audit(
        &mut self,
        before: &[u32; 54],
        after: &[u32; 54],
    ) -> Result<(), admac_muted_plan::Fault> {
        let result = apple_sio_admac_deny_probe::audit(before, after)
            .map_err(|_| admac_muted_plan::Fault::Guard);
        if result.is_err() {
            for i in 0..54 {
                let expected = match i {
                    14 => 0x102,
                    21 => 4,
                    24 => 0,
                    _ => before[i],
                };
                if after[i] != expected {
                    self.mismatch(i, expected, after[i]);
                    break;
                }
            }
        }
        result
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        b[..8].copy_from_slice(b"AMD1\x01\0\0\0");
        for (i, v) in [
            self.site as u64,
            self.policy,
            self.flags,
            self.call_error,
            self.query_error,
            self.epoch,
            self.phase,
            self.error,
            self.irq_seen,
            self.irq_at,
            self.irq_duplicate,
            self.irq_source,
            self.attempted_store,
            self.word,
            self.reference,
            self.raw,
            self.advances,
            self.advance_phase,
        ]
        .iter()
        .enumerate()
        {
            b[8 + i * 8..16 + i * 8].copy_from_slice(&v.to_le_bytes());
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES || b[..8] != *b"AMD1\x01\0\0\0" {
            return None;
        }
        let w = |i: usize| u64::from_le_bytes(b[8 + i * 8..16 + i * 8].try_into().unwrap());
        let d = Self {
            site: Site::decode(w(0))?,
            policy: w(1),
            flags: w(2),
            call_error: w(3),
            query_error: w(4),
            epoch: w(5),
            phase: w(6),
            error: w(7),
            irq_seen: w(8),
            irq_at: w(9),
            irq_duplicate: w(10),
            irq_source: w(11),
            attempted_store: w(12),
            word: w(13),
            reference: w(14),
            raw: w(15),
            advances: w(16),
            advance_phase: w(17),
        };
        if d.advances > 4096
            || d.policy > 13
            || d.flags & !3 != 0
            || d.word > 54
            || d.reference > u32::MAX as u64
            || d.raw > u32::MAX as u64
            || d.flags & 2 == 0 && (d.reference != 0 || d.raw != 0)
            || d.flags & 2 != 0 && d.word == 0
            || d.flags & 1 == 0
                && [
                    d.epoch,
                    d.phase,
                    d.error,
                    d.irq_seen,
                    d.irq_at,
                    d.irq_duplicate,
                    d.irq_source,
                    d.attempted_store,
                ]
                .iter()
                .any(|v| *v != 0)
        {
            return None;
        }
        Some(d)
    }
}

#[cfg(test)]
mod tests;
