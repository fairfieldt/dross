// SPDX-License-Identifier: GPL-2.0-or-later
//! Closed G14/13.5 compute job and its standard firmware microsequence.
//!
//! Derived from Aurora fc0a069587a6588426d9d9a87b6ad45389ef629d
//! asahi/{queue/compute.rs,queue/mod.rs,fw/compute.rs,fw/job.rs,fw/microseq.rs}.
//! This path has no helper program, sampler heap, user timestamps or preemption
//! option. The owner supplies compiler-produced USC/CDM state and mappings.
use crate::{
    Error,
    bootstrap::Region,
    event::{Slot, StampValue},
    queue::{self, disjoint, firmware},
    uat::{ContextId, GpuVa, HALF_SIZE},
};
#[path = "compute/parameters.rs"]
mod parameters;
pub use parameters::*;

pub const COMMAND_BYTES: usize = 0x31c;
pub const MICROSEQUENCE_BYTES: usize = 0x268;
/// T8112 source value remains marked TODO in the reference, not hardware qualification.
pub const PREEMPT_BYTES: usize = 0x10020;
pub const TIMESTAMP_BYTES: usize = 16;
pub const STATS_BYTES: usize = 0x3000;
pub const MAX_ATTACHMENTS: usize = 16;
pub const JOB_PARAMETERS1_OFFSET: usize = 0x70;
pub const JOB_PARAMETERS2_OFFSET: usize = 0x1fc;
pub const COMMAND_TIME_OFFSET: usize = 0x2b0;
pub const TIMESTAMP_POINTERS_OFFSET: usize = 0x2b8;
pub const USER_TIMESTAMP_POINTERS_OFFSET: usize = 0x2c8;
pub const CONTEXT_STORE_REQ_OFFSET: usize = 0x2e1;
pub const FLAG_OFFSET: usize = 0x305;
pub const START_BYTES: usize = 0x16c;
pub const TIMESTAMP_OPERATION_BYTES: usize = 0x3c;
pub const FINALIZE_OFFSET: usize = 0x1e8;
pub const FINALIZE_BYTES: usize = 0x7c;

fn word(out: &mut [u8], offset: usize, value: u32) {
    out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
fn wide(out: &mut [u8], offset: usize, value: u64) {
    out[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}
fn address(region: Region, offset: usize) -> Result<u64, Error> {
    if offset as u64 >= region.size() {
        return Err(Error::Length);
    }
    Ok(GpuVa::new(region.address().raw() + offset as u64)?.canonical())
}
fn lower(region: Region, bytes: usize, alignment: u64) -> Result<(), Error> {
    region.require(bytes, alignment)?;
    if region.address().raw() >= HALF_SIZE {
        return Err(Error::Address);
    }
    Ok(())
}

/// Self-relative pointers are derived from these checked regions. This only
/// checks wire bounds/geometry; it does not prove backing, access, custody or
/// compiler correctness. All objects must stay pinned until known quiescence.
pub struct Job<'a> {
    pub command: Region,
    pub microsequence: Region,
    pub vm_slot: ContextId,
    pub notifier: Region,
    pub queue: Region,
    pub stats: Region,
    pub preempt: Region,
    pub cdm: Region,
    /// Explicit protocol value within, or at the end of, cdm. No end convention is inferred.
    pub cdm_end: GpuVa,
    pub usc_exec_base: GpuVa,
    pub shared_stamp: Region,
    pub firmware_stamp: Region,
    pub expected_stamp: StampValue,
    pub event_slot: Slot,
    pub event_sequence: u64,
    pub generation: u32,
    pub counter: u64,
    pub timestamps: Region,
    /// Source cache-maintenance attachments, encoded as ceil(bytes/128).
    pub attachments: &'a [Region],
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedJob {
    pub command: [u8; COMMAND_BYTES],
    pub microsequence: [u8; MICROSEQUENCE_BYTES],
}
impl Job<'_> {
    pub fn encode(&self) -> Result<EncodedJob, Error> {
        // Aurora reserves slot0 for kernel mappings; execution VMs bind to1..63.
        if self.vm_slot.number() == 0 {
            return Err(Error::Context);
        }
        firmware(self.command, COMMAND_BYTES, 4)?;
        firmware(self.microsequence, MICROSEQUENCE_BYTES, 4)?;
        firmware(self.notifier, queue::NOTIFIER_BYTES, 4)?;
        firmware(self.queue, queue::QUEUE_INFO_BYTES, 4)?;
        firmware(self.stats, STATS_BYTES, 4)?;
        firmware(self.shared_stamp, 4, 4)?;
        firmware(self.firmware_stamp, 4, 4)?;
        firmware(self.timestamps, TIMESTAMP_BYTES, 8)?;
        lower(self.preempt, PREEMPT_BYTES, 8)?;
        lower(self.cdm, 4, 4)?;
        if self.cdm_end.raw() < self.cdm.address().raw()
            || self.cdm_end.raw() > self.cdm.address().raw() + self.cdm.size()
            || self.cdm_end.raw() % 4 != 0
            || self.cdm_end.raw() >= HALF_SIZE
            || self.usc_exec_base.raw() == 0
            || self.usc_exec_base.raw() >= HALF_SIZE
        {
            return Err(Error::Address);
        }
        disjoint(&[
            self.command,
            self.microsequence,
            self.notifier,
            self.queue,
            self.stats,
            self.shared_stamp,
            self.firmware_stamp,
            self.timestamps,
            self.preempt,
            self.cdm,
        ])?;
        if self.attachments.len() > MAX_ATTACHMENTS {
            return Err(Error::Length);
        }
        let mut attachments = [0u8; 0x104];
        for (index, region) in self.attachments.iter().enumerate() {
            lower(*region, 1, 1)?;
            let lines = region.size().checked_add(127).ok_or(Error::Length)? >> 7;
            let lines = u32::try_from(lines).map_err(|_| Error::Length)?;
            let offset = index * 0x10;
            wide(&mut attachments, offset, region.address().canonical());
            word(&mut attachments, offset + 8, lines);
            attachments[offset + 0xc..offset + 0xe].copy_from_slice(&0x17u16.to_le_bytes());
            attachments[offset + 0xe..offset + 0x10].copy_from_slice(&1u16.to_le_bytes());
        }
        word(&mut attachments, 0x100, self.attachments.len() as u32);

        let mut command = [0u8; COMMAND_BYTES];
        word(&mut command, 0, 3);
        wide(&mut command, 4, self.counter);
        word(&mut command, 0x10, self.vm_slot.number() as u32);
        wide(&mut command, 0x14, address(self.notifier, 0)?);
        let p1 = &mut command[JOB_PARAMETERS1_OFFSET..0x1d0];
        wide(p1, 0, address(self.preempt, 0)?);
        wide(p1, 8, self.cdm.address().canonical());
        for (field, offset) in [
            (0x10, 0x10000),
            (0x18, 0x10008),
            (0x20, 0x10010),
            (0x28, 0x10018),
        ] {
            wide(p1, field, address(self.preempt, offset)?);
        }
        wide(p1, 0x30, self.usc_exec_base.canonical());
        wide(p1, 0x38, 0x8c60);
        word(p1, 0x58, 1);
        wide(&mut command, 0x1f0, address(self.microsequence, 0)?);
        word(&mut command, 0x1f8, MICROSEQUENCE_BYTES as u32);
        let p2 = &mut command[JOB_PARAMETERS2_OFFSET..0x25c];
        wide(p2, 0x28, address(self.preempt, 0)?);
        wide(p2, 0x30, self.cdm_end.canonical());
        let encoder = &mut command[0x25c..0x284];
        word(encoder, 0x14, u32::MAX);
        word(encoder, 0x24, 1); // No samplers: sampler_count0, sampler_max=count+1.
        let meta = &mut command[0x284..0x2b0];
        wide(meta, 4, address(self.shared_stamp, 0)?);
        wide(meta, 0xc, address(self.firmware_stamp, 0)?);
        word(meta, 0x14, self.expected_stamp.raw());
        word(meta, 0x18, self.event_slot.number());
        word(meta, 0x20, 1); // Flush completion stamps to make CPU observation explicit.
        word(meta, 0x28, self.event_sequence as u32);
        wide(
            &mut command,
            TIMESTAMP_POINTERS_OFFSET,
            address(self.timestamps, 0)?,
        );
        wide(
            &mut command,
            TIMESTAMP_POINTERS_OFFSET + 8,
            address(self.timestamps, 8)?,
        );
        command[0x2d8] = self.generation as u8;

        let mut microsequence = [0u8; MICROSEQUENCE_BYTES];
        let start = &mut microsequence[..START_BYTES];
        word(start, 0, 0x29);
        wide(start, 4, address(self.command, 0x1c)?);
        wide(start, 0xc, address(self.command, JOB_PARAMETERS1_OFFSET)?);
        wide(start, 0x14, address(self.stats, 0)?);
        wide(start, 0x1c, address(self.queue, 0)?);
        word(start, 0x24, self.vm_slot.number() as u32);
        word(start, 0x28, 1);
        word(start, 0x2c, self.generation);
        wide(start, 0x30, self.event_sequence);
        wide(start, 0x3c, address(self.command, JOB_PARAMETERS2_OFFSET)?);
        start[0x4c..0x150].copy_from_slice(&attachments);
        wide(start, 0x154, address(self.command, FLAG_OFFSET)?);
        wide(start, 0x15c, self.counter);
        wide(
            start,
            0x164,
            address(self.notifier, queue::NOTIFIER_BUFFER_OFFSET)?,
        );
        for (offset, begin) in [(0x16c, true), (0x1ac, false)] {
            let timestamp = &mut microsequence[offset..offset + TIMESTAMP_OPERATION_BYTES];
            word(timestamp, 0, if begin { 0x80000019 } else { 0x19 });
            wide(timestamp, 4, address(self.command, COMMAND_TIME_OFFSET)?);
            wide(
                timestamp,
                0xc,
                address(self.command, TIMESTAMP_POINTERS_OFFSET)?,
            );
            wide(
                timestamp,
                0x14,
                address(
                    self.command,
                    TIMESTAMP_POINTERS_OFFSET + if begin { 0 } else { 8 },
                )?,
            );
            wide(timestamp, 0x1c, address(self.queue, 0)?);
            wide(
                timestamp,
                0x24,
                address(self.command, USER_TIMESTAMP_POINTERS_OFFSET)?,
            );
            wide(
                timestamp,
                0x2c,
                address(self.command, CONTEXT_STORE_REQ_OFFSET)?,
            );
        }
        word(&mut microsequence, 0x1a8, 0x00800001); // WaitForIdle(Compute).
        let finalizer = &mut microsequence[FINALIZE_OFFSET..FINALIZE_OFFSET + FINALIZE_BYTES];
        word(finalizer, 0, 0x2a);
        wide(finalizer, 4, address(self.stats, 0)?);
        wide(finalizer, 0xc, address(self.queue, 0)?);
        word(finalizer, 0x14, self.vm_slot.number() as u32);
        wide(
            finalizer,
            0x18,
            address(self.command, JOB_PARAMETERS2_OFFSET)?,
        );
        wide(finalizer, 0x28, address(self.firmware_stamp, 0)?);
        word(finalizer, 0x30, self.expected_stamp.raw());
        word(finalizer, 0x58, (-(FINALIZE_OFFSET as i32)) as u32);
        word(finalizer, 0x5c, u32::from(!self.attachments.is_empty()));
        wide(finalizer, 0x6d, address(self.command, FLAG_OFFSET)?);
        word(&mut microsequence, 0x264, 0x40000018); // RetireStamp.
        Ok(EncodedJob {
            command,
            microsequence,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn r(address: u64, size: usize) -> Region {
        Region::new(GpuVa::new(address).unwrap(), size as u64).unwrap()
    }
    fn job() -> Job<'static> {
        Job {
            command: r(0xffffffa600004000, COMMAND_BYTES),
            microsequence: r(0xffffffa000004000, MICROSEQUENCE_BYTES),
            vm_slot: ContextId::new(1).unwrap(),
            notifier: r(0xffffffa000008000, 0xb0),
            queue: r(0xffffffa00000c000, 0xb8),
            stats: r(0xffffffa000010000, 0x3000),
            preempt: r(0x1500000000, PREEMPT_BYTES),
            cdm: r(0x1500020000, 0x100),
            cdm_end: GpuVa::new(0x1500020020).unwrap(),
            usc_exec_base: GpuVa::new(0x1100000000).unwrap(),
            shared_stamp: r(0xffffffa800004000, 4),
            firmware_stamp: r(0xffffffa000014000, 4),
            expected_stamp: StampValue::from_raw(0x100),
            event_slot: Slot::new(0).unwrap(),
            event_sequence: 7,
            generation: 19,
            counter: 3,
            timestamps: r(0xffffffa800008000, 16),
            attachments: &[],
        }
    }
    fn wide_at(bytes: &[u8], offset: usize) -> u64 {
        u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
    }
    #[test]
    fn closed_sequence_has_source_headers_bounded_internal_pointers_and_restart() {
        let job = job();
        let result = job.encode().unwrap();
        assert_eq!(
            wide_at(&result.microsequence, 0x154),
            job.command.address().canonical() + FLAG_OFFSET as u64
        );
        assert_eq!(
            wide_at(&result.microsequence, 0x164),
            job.notifier.address().canonical() + 0xa8
        );
        assert_eq!(
            &result.microsequence[0x1a8..0x1ac],
            &0x00800001u32.to_le_bytes()
        );
        assert_eq!(
            &result.microsequence[FINALIZE_OFFSET + 0x58..FINALIZE_OFFSET + 0x5c],
            &(-0x1e8i32).to_le_bytes()
        );
        assert_eq!(&result.microsequence[0x264..], &0x40000018u32.to_le_bytes());
        assert!(result.command[0x2c8..0x2d8].iter().all(|b| *b == 0));
        assert_eq!(
            wide_at(&result.command, 0x70 + 0x28),
            job.preempt.address().raw() + 0x10018
        );
    }
    #[test]
    fn missing_backing_overlap_kernel_slot_and_attachment_overflow_are_refused() {
        let mut job = job();
        job.vm_slot = ContextId::new(0).unwrap();
        assert_eq!(job.encode(), Err(Error::Context));
        job.vm_slot = ContextId::new(1).unwrap();
        job.preempt = r(0x1500000000, PREEMPT_BYTES - 1);
        assert_eq!(job.encode(), Err(Error::Length));
        job.preempt = r(0x1500000000, PREEMPT_BYTES);
        job.microsequence = job.command;
        assert_eq!(job.encode(), Err(Error::Overlap));
        job.microsequence = r(0xffffffa000004000, MICROSEQUENCE_BYTES);
        let too_many = [r(0x1600000000, 128); 17];
        job.attachments = &too_many;
        assert_eq!(job.encode(), Err(Error::Length));
        let output = [r(0x1600000000, 129)];
        job.attachments = &output;
        let result = job.encode().unwrap();
        assert_eq!(&result.microsequence[0x54..0x58], &2u32.to_le_bytes());
        assert_eq!(&result.microsequence[0x58..0x5c], &[0x17, 0, 1, 0]);
    }
}
