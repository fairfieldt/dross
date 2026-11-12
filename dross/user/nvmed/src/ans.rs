// SPDX-License-Identifier: GPL-2.0-or-later
//! Passive ANS2 descriptions and read-only block planning. No hardware authority.
//! Source revisions, disagreements and ownership requirements: ../ANS.md.
use crate::{
    namespace::Namespace,
    service::{EINVAL, EROFS},
};

/// Source baseline, NOT live discovery or permission to map these addresses.
/// Linux t8112.dtsi: nvme@27bcc0000 and sart@27bc50000.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub base: u64,
    pub bytes: u64,
}
impl Region {
    fn end(self) -> Option<u64> {
        if self.bytes == 0 {
            None
        } else {
            self.base.checked_add(self.bytes)
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inventory {
    pub nvme: Region,
    pub ans: Region,
    pub sart: Region,
    pub irq: u32,
}
pub const T8112_REFERENCE: Inventory = Inventory {
    nvme: Region {
        base: 0x27bcc0000,
        bytes: 0x40000,
    },
    ans: Region {
        base: 0x277400000,
        bytes: 0x4000,
    },
    sart: Region {
        base: 0x27bc50000,
        bytes: 0x10000,
    },
    irq: 724,
};
impl Inventory {
    /// Compare externally decoded, translated FDT resources with the pinned baseline.
    /// Equality does not validate firmware, mailbox/reset/power links or authority.
    pub fn matches_t8112(self) -> bool {
        self == T8112_REFERENCE
    }
    pub fn validate(self) -> Result<Self, i64> {
        let regions = [self.nvme, self.ans, self.sart];
        for (i, region) in regions.iter().enumerate() {
            let end = region.end().ok_or(EINVAL)?;
            if region.base & 0xfff != 0 || region.bytes & 0xfff != 0 {
                return Err(EINVAL);
            }
            for other in &regions[..i] {
                if region.base < other.end().ok_or(EINVAL)? && other.base < end {
                    return Err(EINVAL);
                }
            }
        }
        if self.nvme.bytes < T8112_REFERENCE.nvme.bytes
            || self.ans.bytes < T8112_REFERENCE.ans.bytes
            || self.sart.bytes < T8112_REFERENCE.sart.bytes
        {
            return Err(EINVAL);
        }
        Ok(self)
    }
}

/// Observational decoding of the 128-byte NVMMU TCB; never a DMA authorization.
/// Linux apple_nvmmu_tcb and m1n1 agree on these byte offsets.
#[derive(Debug, PartialEq, Eq)]
pub struct TcbObservation {
    pub opcode: u8,
    pub dma_flags: u8,
    pub tag: u8,
    /// NVMe zero-based NLB for read/write, not bytes. Interpretation is command-specific.
    pub length: u16,
    pub prp1: u64,
    pub prp2: u64,
}
impl TcbObservation {
    pub fn decode(data: &[u8]) -> Result<Self, i64> {
        if data.len() != 128 {
            return Err(EINVAL);
        }
        Ok(Self {
            opcode: data[0],
            dma_flags: data[1],
            tag: data[2],
            length: u16::from_le_bytes(data[4..6].try_into().unwrap()),
            prp1: u64::from_le_bytes(data[24..32].try_into().unwrap()),
            prp2: u64::from_le_bytes(data[32..40].try_into().unwrap()),
        })
    }
}

/// Namespace and extent chosen by a trusted owner after identity verification.
/// Clients cannot select a namespace or change the extent through the block protocol.
#[derive(Debug)]
pub struct ReadOnly {
    namespace: u32,
    identity: Namespace,
    first: u64,
    blocks: u64,
    window_bytes: u64,
    most_blocks: u32,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    Info {
        block_bytes: u32,
        blocks: u64,
    },
    Read {
        namespace: u32,
        lba: u64,
        count: u32,
    },
    /// Read-only FLUSH is a local no-op, never an admin or I/O submission.
    Flush,
}
impl ReadOnly {
    pub fn new(
        namespace: u32,
        identify: &[u8],
        first: u64,
        blocks: u64,
        window_bytes: u64,
        most_blocks: u32,
    ) -> Result<Self, i64> {
        let identity = Namespace::decode(identify).map_err(|_| EINVAL)?;
        // No thin provisioning for this initial policy: NCAP must equal NSZE.
        if namespace == 0
            || namespace == u32::MAX
            || identity.capacity != identity.blocks
            || blocks == 0
            || first
                .checked_add(blocks)
                .is_none_or(|end| end > identity.blocks)
            || window_bytes == 0
            || window_bytes > 1024 * 1024
            || !window_bytes.is_multiple_of(identity.block_bytes as u64)
            || most_blocks == 0
            || most_blocks > 65536
        {
            return Err(EINVAL);
        }
        Ok(Self {
            namespace,
            identity,
            first,
            blocks,
            window_bytes,
            most_blocks,
        })
    }
    /// Same wire lengths as service::Service. This returns a plan, never executes it.
    pub fn plan(&self, request: &[u8]) -> Result<Plan, i64> {
        match (request.len(), request.first()) {
            (1, Some(0)) => Ok(Plan::Info {
                block_bytes: self.identity.block_bytes,
                blocks: self.blocks,
            }),
            (1, Some(3)) => Ok(Plan::Flush),
            (13, Some(&op @ (1 | 2))) => {
                let lba = u64::from_le_bytes(request[1..9].try_into().unwrap());
                let count = u32::from_le_bytes(request[9..13].try_into().unwrap());
                if count == 0
                    || count > self.most_blocks
                    || count as u64 * self.identity.block_bytes as u64 > self.window_bytes
                    || lba
                        .checked_add(count as u64)
                        .is_none_or(|end| end > self.blocks)
                {
                    return Err(EINVAL);
                }
                if op == 2 {
                    return Err(EROFS);
                }
                Ok(Plan::Read {
                    namespace: self.namespace,
                    lba: self.first.checked_add(lba).ok_or(EINVAL)?,
                    count,
                })
            }
            _ => Err(EINVAL),
        }
    }
}

/// Accounting model only. No state represents hardware readiness or proves DMA stop.
/// One command globally; ANS admin and I/O queues share tags 0..63.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandState {
    Unpublished,
    /// Enter BEFORE any queue/TCB publication; retain on a partial write as well.
    MayBePublished {
        tag: u8,
        started: u64,
        deadline: u64,
    },
    /// CQE observed, but NVMMU invalidation/drain has not been established.
    CompletionObserved {
        tag: u8,
        status: u16,
    },
    /// Terminal uncertainty: no retry, tag reuse, memory release or later submission.
    Retain,
}
impl CommandState {
    pub fn begin(&mut self, tag: u8, now: u64, limit: u64) -> Result<(), i64> {
        if *self != Self::Unpublished || tag >= 64 || limit == 0 {
            return Err(EINVAL);
        }
        let deadline = now
            .checked_add(limit)
            .filter(|d| *d != u64::MAX)
            .ok_or(EINVAL)?;
        *self = Self::MayBePublished {
            tag,
            started: now,
            deadline,
        };
        Ok(())
    }
    /// Caller supplies a monotonic clock. Deadline equality fails closed.
    /// Any lost clock/firmware/register/invalidation evidence calls uncertain().
    pub fn completion(&mut self, tag: u8, status: u16, now: u64) -> Result<(), i64> {
        if let Self::MayBePublished {
            tag: expected,
            started,
            deadline,
        } = *self
        {
            if tag == expected && now >= started && now < deadline {
                *self = Self::CompletionObserved { tag, status };
                return Ok(());
            }
        }
        self.uncertain();
        Err(EINVAL)
    }
    pub fn uncertain(&mut self) {
        *self = Self::Retain;
    }
    // Deliberately no reclaim/reset transition. Inherited RTKit/SART/queue ownership
    // needs a separate native authority design, even if a command has completed.
}

#[cfg(test)]
mod tests;

pub mod layout;
pub mod inherited;

pub mod guard;
pub mod capsule;
pub mod packet;
