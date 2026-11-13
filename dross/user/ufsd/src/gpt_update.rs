//! The one GPT write: Dross's partition carved from the end of userdata on LUN 0 (crate::gpt_edit), and nothing else.
//!
//! The probe reads both copies of LUN 0's table, `gpt_edit::plan` makes the new blocks, and only those blocks, in
//! `gpt_edit::writes` order and with exactly those bytes, can be written: each WRITE(10) of one block is checked
//! against the next sealed (LBA, bytes) pair, so no other block and no other content can reach the medium. A
//! SYNCHRONIZE CACHE follows each copy (backup, then primary). Everything written is read back and compared, and the
//! table is read again through the probe's own two-copy check.
use super::*;
use crate::gpt_edit::{self, Copy, EditError, Plan, State};
use alloc::collections::VecDeque;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateError {
    Probe(Error),
    Edit(EditError),
    /// LUN 0 is write-protected, or its size or block size is not the plan's.
    Unit,
    /// A block read back is not what was written.
    Readback(u64),
}
impl From<Error> for UpdateError {
    fn from(e: Error) -> Self {
        Self::Probe(e)
    }
}
impl From<EditError> for UpdateError {
    fn from(e: EditError) -> Self {
        Self::Edit(e)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Updated {
    pub before: Vec<gpt::Partition>,
    pub after: Vec<gpt::Partition>,
    /// Blocks written; 0 when the table already was the plan's result.
    pub written: usize,
}

pub struct GptUpdate<H: Hardware, C: DmaMemory> {
    probe: Probe<H, C>,
    /// The blocks still allowed to be written, next first.
    sealed: VecDeque<(u64, Vec<u8>)>,
    /// Whether a SYNCHRONIZE CACHE is owed for blocks written since the last.
    owed: bool,
}

impl<H: Hardware, C: DmaMemory> GptUpdate<H, C> {
    /// LUN 0, identified; `plan` is checked against its geometry and write protection before anything is read.
    pub fn attach(hci: Hci<H>, control: C, plan: &Plan) -> core::result::Result<Self, UpdateError> {
        let mut probe = Probe::attach(hci, control)?;
        let id = probe.identify_lun0()?;
        if id.blocks != plan.lun_blocks || id.block_bytes != plan.block_bytes || probe.unit_write_protect != Some(0) {
            return Err(UpdateError::Unit);
        }
        Ok(Self { probe, sealed: VecDeque::new(), owed: false })
    }
    pub fn uncertain(&self) -> bool {
        self.probe.uncertain()
    }
    pub fn finish(&mut self) -> Result<()> {
        self.probe.finish()
    }

    fn copy(&mut self, at: u64) -> Result<Copy> {
        let id = self.probe.identified.ok_or(Error::Refused(Refusal::Gate))?;
        let header = self.probe.read_one(at)?;
        let h = gpt::parse_header(&header, at, id.blocks, id.block_bytes).map_err(|e| Error::Refused(Refusal::BadGpt(e)))?;
        let entries = self.probe.read_entries(&h, id.block_bytes)?;
        Ok(Copy { header_at: at, header, entries })
    }
    fn table(&mut self) -> Result<(Copy, Copy)> {
        let last = self.probe.identified.ok_or(Error::Refused(Refusal::Gate))?.blocks - 1;
        Ok((self.copy(1)?, self.copy(last)?))
    }

    /// Reads the table, makes the edit, writes it and reads it back. Writes nothing unless the table is exactly
    /// the one `plan` expects; does nothing at all if it already is the plan's result.
    pub fn run(&mut self, plan: &Plan) -> core::result::Result<Updated, UpdateError> {
        let (primary, backup) = self.table()?;
        let header = gpt_edit::check_table(&primary, &backup, plan.lun_blocks, plan.block_bytes)?;
        let before = gpt::parse_entries(&primary.entries, &header).map_err(EditError::from)?;
        let edit = match gpt_edit::plan(&primary, &backup, plan)? {
            State::Done => return Ok(Updated { after: before.clone(), before, written: 0 }),
            State::Ready(edit) => edit,
        };
        let backup_entries_at = gpt::parse_header(&backup.header, backup.header_at, plan.lun_blocks, plan.block_bytes)
            .map_err(EditError::from)?
            .entries_at;
        let planned = gpt_edit::writes(&edit, plan.block_bytes, (header.entries_at, backup_entries_at));
        self.sealed = planned.iter().map(|(lba, bytes)| (*lba, bytes.to_vec())).collect();
        let written = planned.len();
        let backup_blocks = written / 2;
        for (i, (lba, bytes)) in planned.into_iter().enumerate() {
            self.write(lba, bytes)?;
            if i + 1 == backup_blocks || i + 1 == written {
                self.sync()?;
            }
        }
        // Every block as written, then the table through the probe's own check of both copies.
        for (lba, bytes) in gpt_edit::writes(&edit, plan.block_bytes, (header.entries_at, backup_entries_at)) {
            if self.probe.read_one(lba)? != bytes {
                return Err(UpdateError::Readback(lba));
            }
        }
        let report = self.probe.read_metadata_gpt()?;
        let (p, b) = self.table()?;
        if (p, b) != (edit.primary.clone(), edit.backup.clone()) || gpt_edit::plan(&edit.primary, &edit.backup, plan)? != State::Done {
            return Err(UpdateError::Readback(1));
        }
        Ok(Updated { before, after: report.partitions, written })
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
            && self.probe.lun == MetadataLun::Os
            && self.probe.read_fence.is_none()
            && self.probe.unit_write_protect == Some(0)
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
        if !self.owed || self.probe.lun != MetadataLun::Os || self.probe.unit_write_protect != Some(0) {
            return Err(Error::Refused(Refusal::Gate));
        }
        self.probe.sync_unit()?;
        self.owed = false;
        Ok(())
    }
}

#[cfg(test)]
#[path = "gpt_update_tests.rs"]
pub(super) mod tests;
