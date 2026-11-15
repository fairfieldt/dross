//! The running slot's boot marked successful on LUN 4 (crate::slot_mark), as Android's boot control HAL does once a
//! boot has come up, so that ABL stops spending the slot's retries. Nothing else is written.
//!
//! The probe reads both copies of LUN 4's table, `slot_mark::plan` makes the new blocks, and only those blocks, in
//! `slot_mark::writes` order and with exactly those bytes, can be written: each WRITE(10) of one block is checked
//! against the next sealed (LBA, bytes) pair, so no other block and no other content can reach the medium. A
//! SYNCHRONIZE CACHE follows each copy (backup, then primary). Everything written is read back, and both copies are
//! read again and must be exactly the planned table. A table already marked is left alone: nothing is written.
use super::*;
use crate::slot_mark::{self, Copy, MarkError, State};
use alloc::collections::VecDeque;

/// The logical unit with the A/B boot partitions on the OnePlus 6 and 6T (survey-oneplus6t-2, survey-oneplus6-2).
pub const SLOTS_LUN: u8 = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateError {
    Probe(Error),
    Mark(MarkError),
    /// bLUWriteProtect and fPowerOnWPEn: the unit is write-protected now (or permanently).
    WriteProtected(u8, bool),
    /// A block read back, or the table read again, is not what was written.
    Readback(u64),
}
impl From<Error> for UpdateError {
    fn from(e: Error) -> Self {
        Self::Probe(e)
    }
}
impl From<MarkError> for UpdateError {
    fn from(e: MarkError) -> Self {
        Self::Mark(e)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marked {
    /// `boot_<slot>`'s attributes before and after.
    pub before: u64,
    pub after: u64,
    /// Blocks written; 0 when the slot already was marked.
    pub written: usize,
}

pub struct SlotUpdate<H: Hardware, C: DmaMemory> {
    probe: Probe<H, C>,
    /// The blocks still allowed to be written, next first.
    sealed: VecDeque<(u64, Vec<u8>)>,
    /// Whether a SYNCHRONIZE CACHE is owed for blocks written since the last.
    owed: bool,
}

impl<H: Hardware, C: DmaMemory> SlotUpdate<H, C> {
    /// LUN 4 attached and identified (not a boot LUN, its sizes agreeing), and not write-protected now. On a
    /// refusal after attaching, the probe is finished before returning, as `ModemFirmware::open` does.
    pub fn attach(hci: Hci<H>, control: C) -> core::result::Result<Self, UpdateError> {
        let mut probe = Probe::attach_metadata(hci, control, MetadataLun::Slots)?;
        let checked = (|| -> core::result::Result<(), UpdateError> {
            probe.identify_metadata()?;
            // bLUWriteProtect 1 is power-on write protection, in force only while fPowerOnWPEn is set; LUN 4 has it on
            // both phones, and ABL and Android write this table, so the flag is expected clear.
            match probe.unit_write_protect {
                Some(0) => Ok(()),
                Some(1) => match probe.query(upiu::OP_READ_FLAG, upiu::FLAG_POWER_ON_WP, 0)?[23] & 1 {
                    0 => Ok(()),
                    _ => Err(UpdateError::WriteProtected(1, true)),
                },
                other => Err(UpdateError::WriteProtected(other.unwrap_or(0xff), false)),
            }
        })();
        match checked {
            Ok(()) => Ok(Self { probe, sealed: VecDeque::new(), owed: false }),
            Err(e) => {
                if probe.finish().is_err() {
                    core::mem::forget(probe);
                }
                Err(e)
            }
        }
    }
    pub fn uncertain(&self) -> bool {
        self.probe.uncertain()
    }
    /// Stop the transfer engine. If it cannot be stopped, the probe and its DMA memory are kept, never freed under a
    /// running list.
    pub fn finish(mut self) -> Result<()> {
        let result = self.probe.finish();
        if result.is_err() {
            core::mem::forget(self);
        }
        result
    }

    fn copy(&mut self, at: u64) -> Result<Copy> {
        let id = self.probe.identified.ok_or(Error::Refused(Refusal::Gate))?;
        let header = self.probe.read_one(at)?;
        let h = gpt::parse_header(&header, at, id.blocks, id.block_bytes).map_err(|e| Error::Refused(Refusal::BadGpt(e)))?;
        let entries = self.probe.read_entries(&h, id.block_bytes)?;
        Ok(Copy { header_at: at, header, entries })
    }
    fn table(&mut self) -> Result<(Copy, Copy, Identification)> {
        let id = self.probe.identified.ok_or(Error::Refused(Refusal::Gate))?;
        Ok((self.copy(1)?, self.copy(id.blocks - 1)?, id))
    }

    /// Marks `slot` ('a' or 'b', as the bootloader said it started) successful. Writes nothing unless the table is
    /// sound and agreeing in both copies and `slot` is its active, bootable slot; nothing at all if it is marked.
    pub fn run(&mut self, slot: char) -> core::result::Result<Marked, UpdateError> {
        let (primary, backup, id) = self.table()?;
        let mark = match slot_mark::plan(&primary, &backup, id.blocks, id.block_bytes, slot)? {
            State::Done(attributes) => return Ok(Marked { before: attributes, after: attributes, written: 0 }),
            State::Ready(mark) => mark,
        };
        let header = |c: &Copy| gpt::parse_header(&c.header, c.header_at, id.blocks, id.block_bytes).map(|h| h.entries_at);
        let entries_at = (header(&primary).map_err(MarkError::from)?, header(&backup).map_err(MarkError::from)?);
        let planned: Vec<(u64, Vec<u8>)> =
            slot_mark::writes(&mark, id.block_bytes, entries_at).into_iter().map(|(lba, b)| (lba, b.to_vec())).collect();
        self.sealed = planned.iter().cloned().collect();
        for (i, (lba, bytes)) in planned.iter().enumerate() {
            self.write(*lba, bytes)?;
            // After the backup's two blocks, and after the primary's.
            if i == 1 || i == 3 {
                self.sync()?;
            }
        }
        for (lba, bytes) in &planned {
            if self.probe.read_one(*lba)? != *bytes {
                return Err(UpdateError::Readback(*lba));
            }
        }
        let (p, b, _) = self.table()?;
        if (&p, &b) != (&mark.primary, &mark.backup) || slot_mark::plan(&p, &b, id.blocks, id.block_bytes, slot)? != State::Done(mark.after) {
            return Err(UpdateError::Readback(1));
        }
        Ok(Marked { before: mark.before, after: mark.after, written: planned.len() })
    }

    /// One block, which must be the next sealed one, byte for byte.
    fn write(&mut self, lba: u64, bytes: &[u8]) -> Result<()> {
        let cdb = scsi::read_write_10(scsi::WRITE_10, lba, 1).ok_or(Error::OutOfRange)?;
        self.write_request(&cdb, bytes)
    }
    fn write_request(&mut self, cdb: &Cdb, bytes: &[u8]) -> Result<()> {
        let (lba, count) = scsi::decode_read_write_10(cdb);
        let admitted = self.sealed.front().is_some_and(|(l, b)| *l == lba && b[..] == *bytes)
            && count == 1
            && *cdb == scsi::read_write_10(scsi::WRITE_10, lba, 1).ok_or(Error::OutOfRange)?
            && self.probe.lun == MetadataLun::Slots
            && self.probe.read_fence.is_none()
            && self.probe.identified.is_some_and(|id| bytes.len() == id.block_bytes as usize && bytes.len() <= SMALL_BYTES);
        if !admitted {
            return Err(Error::Refused(Refusal::Gate));
        }
        self.sealed.pop_front();
        self.owed = true;
        self.probe.write_one(cdb, bytes)
    }
    /// SYNCHRONIZE CACHE(10) of the whole unit, only when blocks were written since the last.
    fn sync(&mut self) -> Result<()> {
        if !self.owed || self.probe.lun != MetadataLun::Slots {
            return Err(Error::Refused(Refusal::Gate));
        }
        self.probe.sync_unit()?;
        self.owed = false;
        Ok(())
    }
}

#[cfg(test)]
#[path = "slot_update_tests.rs"]
mod tests;
