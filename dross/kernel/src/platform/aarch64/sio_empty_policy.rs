// SPDX-License-Identifier: GPL-2.0-only
//! INERT source/CPU model, deliberately absent from the native module graph.
//! Inputs and intents are descriptions, never hardware witnesses/capabilities.
//! Scalar pin records model retention; they do not own or allocate real memory.
//! See tools/sio-empty-check/README.md for the missing kernel/service bridge.

pub const ROOT_BYTES: u64 = 16 * 1024;
pub const ROOT_WORDS: usize = ROOT_BYTES as usize / 8;
pub const ROOT_BUDGET: u64 = ROOT_BYTES;
pub const BACKING_BUDGET: u64 = 0;
pub const LEAF_BUDGET: usize = 0;
pub const LIMIT_NS: u64 = 100_000_000;
pub const FLUSH_NS: u64 = 10_000_000;
pub const MAX_POLLS: u32 = 4096;

/// Pinned Linux067c and m1n1cf379 register families, not PCIe policy imports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub tcr: u32,
    pub translate: u32,
    pub bypass: u32,
    pub ttbr: u32,
    pub ttbr_count: u32,
    pub ttbr_valid: u32,
    pub address_shift: u32,
    pub field_shift: u32,
    pub flush: u32,
    pub flush_sid2: u32,
    pub busy: u32,
    pub select: Option<(u32, u32)>,
}
pub const T8103: Layout = Layout {
    tcr: 0x100,
    translate: 1 << 7,
    bypass: (1 << 8) | (1 << 12),
    ttbr: 0x200,
    ttbr_count: 4,
    ttbr_valid: 1 << 31,
    address_shift: 12,
    field_shift: 0,
    flush: 0x20,
    flush_sid2: 1 << 20,
    busy: 1 << 2,
    select: Some((0x34, 1 << 2)),
};
pub const T8110: Layout = Layout {
    tcr: 0x1000,
    translate: 1,
    bypass: 6,
    ttbr: 0x1400,
    ttbr_count: 1,
    ttbr_valid: 1,
    address_shift: 14,
    field_shift: 2,
    flush: 0x80,
    flush_sid2: 0x102,
    busy: 1 << 31,
    select: None,
};
impl Layout {
    pub const fn sid2_tcr(self) -> u32 {
        self.tcr + 2 * 4
    }
    pub const fn sid2_ttbr(self) -> u32 {
        self.ttbr + self.ttbr_count * 2 * 4
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub principal: u64,
    pub resource: u64,
    pub slot: u32,
    pub deny_epoch: u64,
    pub session: u64,
    pub power_session: u64,
    pub deadline: u64,
    pub source: [u8; 32],
}
impl Binding {
    fn valid(self) -> bool {
        self.principal != 0
            && self.resource != 0
            && self.slot != 0
            && self.deny_epoch != 0
            && self.session != 0
            && self.power_session != 0
            && self.deadline != 0
            && self.source != [0; 32]
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DenyRecord {
    pub epoch: u64,
    pub phase: u64,
    pub error: u64,
    pub irq: u64,
}
/// A modeled observation, NOT a fresh-hardware claim. A future adapter must
/// acquire all values itself under the existing owner's Gate and live latches.
#[derive(Clone, Copy)]
pub struct Audit {
    pub binding: Binding,
    pub deny: DenyRecord,
    pub now: u64,
    pub generation: u64,
    pub closed: bool,
    pub fault: bool,
    pub words: [u32; 54],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Binding,
    Layout,
    Deadline,
    Clock,
    Stale,
    Closed,
    Irq,
    Guard,
    Sequence,
    Allocation,
    Zero,
    Publish,
    Io,
    Readback,
    PollLimit,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Allocate,
    VerifyZero,
    Publish,
    InstallRoot,
    ReadRoot,
    BarrierBefore1,
    FlushBefore,
    WaitBefore,
    BarrierAfter1,
    Translate,
    ReadTranslate,
    BarrierBefore2,
    FlushAfter,
    WaitAfter,
    BarrierAfter2,
    FinalAudit,
    EmptyRetained,
    FaultRetained,
}
/// Fixed descriptive intents only. No arbitrary SID, offset, physical operand,
/// map, reclaim, leaf, queue, reset, PMGR, clock or high operation exists here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    AllocateRoot,
    VerifyRootZero,
    PublishRoot,
    InstallSid2Root { encoded: u32 },
    ReadSid2Root,
    BarrierBeforeFlush,
    FlushSid2,
    PollFlush,
    BarrierAfterFlush,
    TranslateSid2,
    ReadSid2Translate,
    FinalAudit,
}
impl Intent {
    pub fn describes_store(self) -> bool {
        matches!(
            self,
            Self::InstallSid2Root { .. } | Self::FlushSid2 | Self::TranslateSid2
        )
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinRecord {
    pub id: u64,
    pub physical: u64,
    pub bytes: u64,
}
pub enum Completion<'a> {
    Allocated(PinRecord),
    ZeroImage(&'a [u64; ROOT_WORDS]),
    Done,
    Read(u32),
    Failed(Fault),
}
/// A single-use model instance. The future native owner must preallocate one
/// per boot, not construct new instances from request operands on each retry.
pub struct Model {
    binding: Binding,
    baseline: [u32; 54],
    deadline: u64,
    last: u64,
    generation: u64,
    stage: Stage,
    pending: Option<Intent>,
    first_fault: Option<Fault>,
    reserved: u64,
    pin: Option<PinRecord>,
    ttbr: u32,
    tcr: u32,
    flush_deadline: u64,
    polls: u32,
    store_attempts: u32,
}
impl Model {
    pub fn admit(
        layout: Layout,
        denied: &[u32; 54],
        first: Audit,
        deadline: u64,
    ) -> Result<Self, Fault> {
        if layout != T8110 {
            return Err(Fault::Layout);
        }
        if !first.binding.valid() || first.binding.deadline != deadline {
            return Err(Fault::Binding);
        }
        if first.now == 0 || deadline <= first.now || deadline - first.now > LIMIT_NS {
            return Err(Fault::Deadline);
        }
        let mut m = Self {
            binding: first.binding,
            baseline: first.words,
            deadline,
            last: first.now,
            generation: 0,
            stage: Stage::Allocate,
            pending: None,
            first_fault: None,
            reserved: 0,
            pin: None,
            ttbr: 0,
            tcr: 0,
            flush_deadline: 0,
            polls: 0,
            store_attempts: 0,
        };
        // Exact accepted family/geometry. These parameters are not guessed from
        // a caller-selected layout or a PCIe controller using the same IP.
        if first.words[10..14] != [0xbed01022, 0x31221003, 0x24200101, 0x40010]
            || first.words[14] != T8110.flush_sid2
            || first.words[15] & (1 << 31) != 0
            || first.words[16] != 0
            || first.words[19] & 1 != 0
            || first.words[20] & 1 != 0
            || first.words[21] != 4
            || first.words[24] != 0
            || first.words[40] != 0
            || first.words[..9]
                .iter()
                .any(|v| v & (255 | (1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) != 255)
            || first.words[9] & ((7 << 1) | 1 | (3 << 5) | (1 << 21)) != 0x2
        {
            return Err(Fault::Guard);
        }
        // Cached deny words are an immutable comparison reference, never fresh
        // hardware evidence. The separate first audit must match all of them
        // except the already-reviewed PMGR leaf wake. No new baseline adoption.
        if denied[8] & (255 | (1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) != 0
            || denied[8] & !(255 | (3 << 8)) != first.words[8] & !(255 | (3 << 8))
            || (0..54).any(|i| i != 8 && first.words[i] != denied[i])
        {
            return Err(Fault::Guard);
        }
        m.observe(first)?;
        Ok(m)
    }
    pub fn stage(&self) -> Stage {
        self.stage
    }
    pub fn fault(&self) -> Option<Fault> {
        self.first_fault
    }
    pub fn pin(&self) -> Option<PinRecord> {
        self.pin
    }
    pub fn reserved_bytes(&self) -> u64 {
        self.reserved
    }
    pub fn store_attempts(&self) -> u32 {
        self.store_attempts
    }
    fn fail<T>(&mut self, fault: Fault) -> Result<T, Fault> {
        let original = *self.first_fault.get_or_insert(fault);
        self.pending = None;
        self.stage = Stage::FaultRetained;
        Err(original)
    }
    /// Latch loss even while an operation is outstanding. Never clear it.
    pub fn observe(&mut self, a: Audit) -> Result<(), Fault> {
        if let Some(f) = self.first_fault {
            return Err(f);
        }
        let f = if a.closed {
            Some(Fault::Closed)
        } else if a.fault || a.deny.irq != 0 {
            Some(Fault::Irq)
        } else if a.binding != self.binding
            || a.deny.epoch != self.binding.deny_epoch
            || a.deny.phase != 11
            || a.deny.error != 0
        {
            Some(Fault::Binding)
        } else if a.now < self.last {
            Some(Fault::Clock)
        } else if a.now >= self.deadline || self.flush_deadline != 0 && a.now >= self.flush_deadline
        {
            Some(Fault::Deadline)
        } else if a.generation == 0 || a.generation <= self.generation {
            Some(Fault::Stale)
        } else {
            None
        };
        if let Some(f) = f {
            return self.fail(f);
        }
        self.last = a.now;
        self.generation = a.generation;
        for (i, &raw) in a.words.iter().enumerate() {
            let expected = match i {
                14 => raw & !T8110.busy,
                24 => self.tcr,
                40 => self.ttbr,
                _ => self.baseline[i],
            };
            if i == 14 {
                if expected != T8110.flush_sid2
                    || raw & T8110.busy != 0
                        && !matches!(
                            self.stage,
                            Stage::FlushBefore
                                | Stage::WaitBefore
                                | Stage::FlushAfter
                                | Stage::WaitAfter
                        )
                {
                    return self.fail(Fault::Guard);
                }
            } else if raw != expected {
                return self.fail(Fault::Guard);
            }
        }
        Ok(())
    }
    /// This records an ATTEMPT before the hypothetical operation. A future
    /// native writer must still check live latches/deadline AFTER its final
    /// full audit, immediately before its sole fixed volatile store.
    pub fn prepare(&mut self, a: Audit) -> Result<Option<Intent>, Fault> {
        self.observe(a)?;
        if self.pending.is_some() {
            return self.fail(Fault::Sequence);
        }
        let i = match self.stage {
            Stage::Allocate => {
                self.reserved = ROOT_BUDGET;
                Intent::AllocateRoot
            }
            Stage::VerifyZero => Intent::VerifyRootZero,
            Stage::Publish => Intent::PublishRoot,
            Stage::InstallRoot => {
                let Some(p) = self.pin else {
                    return self.fail(Fault::Allocation);
                };
                self.ttbr = ((p.physical >> 14) << 2) as u32 | 1;
                Intent::InstallSid2Root { encoded: self.ttbr }
            }
            Stage::ReadRoot => Intent::ReadSid2Root,
            Stage::BarrierBefore1 | Stage::BarrierBefore2 => {
                self.flush_deadline = self.deadline.min(self.last.saturating_add(FLUSH_NS));
                self.polls = 0;
                Intent::BarrierBeforeFlush
            }
            Stage::FlushBefore | Stage::FlushAfter => Intent::FlushSid2,
            Stage::BarrierAfter1 | Stage::BarrierAfter2 => Intent::BarrierAfterFlush,
            Stage::WaitBefore | Stage::WaitAfter => {
                if self.polls >= MAX_POLLS {
                    return self.fail(Fault::PollLimit);
                }
                self.polls += 1;
                Intent::PollFlush
            }
            Stage::Translate => {
                self.tcr = T8110.translate;
                Intent::TranslateSid2
            }
            Stage::ReadTranslate => Intent::ReadSid2Translate,
            Stage::FinalAudit => Intent::FinalAudit,
            Stage::EmptyRetained => return Ok(None),
            Stage::FaultRetained => return Err(self.first_fault.unwrap()),
        };
        self.store_attempts += u32::from(i.describes_store());
        self.pending = Some(i);
        Ok(Some(i))
    }
    pub fn complete(&mut self, a: Audit, c: Completion<'_>) -> Result<(), Fault> {
        // Even a failed/closed postcheck may follow allocation. Record all
        // returned scalar identity before looking at latches. Never overwrite
        // the one retained pin with a malformed/duplicate allocation reply.
        if let Completion::Allocated(p) = c {
            if self.pin.is_none() && self.reserved != 0 {
                self.pin = Some(p);
            }
        }
        if let Some(f) = self.first_fault {
            return Err(f);
        }
        let Some(i) = self.pending.take() else {
            return self.fail(Fault::Sequence);
        };
        // An operation error precedes its postcheck. Preserve it immediately;
        // do not demand further hardware observations to diagnose an error.
        if let Completion::Failed(f) = c {
            return self.fail(f);
        }
        self.observe(a)?;
        self.stage = match (i, c) {
            (Intent::AllocateRoot, Completion::Allocated(p)) => {
                // Conservative36-bit output matches the pinned SIO PARAMS_8.
                if p.id == 0
                    || p.bytes != ROOT_BYTES
                    || p.physical == 0
                    || p.physical % ROOT_BYTES != 0
                    || p.physical
                        .checked_add(ROOT_BYTES)
                        .is_none_or(|end| end > 1 << 36)
                {
                    return self.fail(Fault::Allocation);
                }
                Stage::VerifyZero
            }
            (Intent::VerifyRootZero, Completion::ZeroImage(v)) => {
                if v.iter().any(|&word| word != 0) {
                    return self.fail(Fault::Zero);
                }
                Stage::Publish
            }
            (Intent::PublishRoot, Completion::Done) => Stage::InstallRoot,
            (Intent::InstallSid2Root { .. }, Completion::Done) => Stage::ReadRoot,
            (Intent::ReadSid2Root, Completion::Read(v)) if v == self.ttbr => Stage::BarrierBefore1,
            (Intent::BarrierBeforeFlush, Completion::Done) => {
                if self.stage == Stage::BarrierBefore1 {
                    Stage::FlushBefore
                } else {
                    Stage::FlushAfter
                }
            }
            (Intent::BarrierAfterFlush, Completion::Done) => {
                if self.stage == Stage::BarrierAfter1 {
                    self.flush_deadline = 0;
                    Stage::Translate
                } else {
                    // The second flush includes FinalAudit's pre/post checks.
                    Stage::FinalAudit
                }
            }
            (Intent::FlushSid2, Completion::Done) => {
                if self.stage == Stage::FlushBefore {
                    Stage::WaitBefore
                } else {
                    Stage::WaitAfter
                }
            }
            (Intent::PollFlush, Completion::Read(v)) if v == a.words[14] => {
                if v & T8110.busy != 0 {
                    self.stage
                } else {
                    if self.stage == Stage::WaitBefore {
                        Stage::BarrierAfter1
                    } else {
                        Stage::BarrierAfter2
                    }
                }
            }
            (Intent::TranslateSid2, Completion::Done) => Stage::ReadTranslate,
            (Intent::ReadSid2Translate, Completion::Read(v)) if v == T8110.translate => {
                Stage::BarrierBefore2
            }
            (Intent::FinalAudit, Completion::Done) => {
                self.flush_deadline = 0;
                Stage::EmptyRetained
            }
            (
                Intent::ReadSid2Root | Intent::PollFlush | Intent::ReadSid2Translate,
                Completion::Read(_),
            ) => return self.fail(Fault::Readback),
            _ => return self.fail(Fault::Sequence),
        };
        Ok(())
    }
}
