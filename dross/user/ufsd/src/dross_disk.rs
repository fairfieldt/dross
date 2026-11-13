//! The `dross` partition on LUN 0 (made by gpt_update) as the block device fsd formats and mounts: Dross's own disk.
//!
//! Its extent comes from LUN 0's GPT, read when the disk opens through the probe's two-copy check: exactly one entry
//! named `dross`, and it must carry Dross's type GUID. From then on the probe's read fence is that extent, and the only
//! commands this sends are READ(10) and WRITE(10) of one block inside it and SYNCHRONIZE CACHE(10); each WRITE is
//! checked against the extent again where it is built. Nothing else on the phone is reachable through it.
//!
//! It serves for as long as the system runs, so each request gets its own deadline (`REQUEST_BUDGET_MS`) instead of
//! the probe's one whole-life budget.
use super::scratch::{ScratchWindow, Stats};
use super::*;
use crate::{
    block::BlockDevice,
    gpt_edit::{DROSS_TYPE, NAME},
    phone_block::WINDOW_BYTES,
    safety::View,
};

/// One block-protocol request: at most WINDOW_BYTES / 4096 blocks, each one command within REQUEST_MS.
const REQUEST_BUDGET_MS: u64 = 10_000;

pub struct DrossDisk<H: Hardware, C: DmaMemory, W: ScratchWindow> {
    probe: Probe<H, C>,
    window: W,
    view: View,
    stats: Stats,
    /// Written since the last SYNCHRONIZE CACHE.
    dirty: bool,
}

impl<H: Hardware, C: DmaMemory, W: ScratchWindow> DrossDisk<H, C, W> {
    /// `probe` has identified LUN 0 and nothing else; on refusal it comes back, still attached, to be finished.
    #[allow(clippy::result_large_err)]
    pub fn open(mut probe: Probe<H, C>, window: W) -> core::result::Result<Self, (Probe<H, C>, Error)> {
        if window.len() != WINDOW_BYTES
            || probe.lun != MetadataLun::Os
            || probe.read_fence.is_some()
            || probe.nv_next.is_some()
            || probe.identified.is_none_or(|id| id.block_bytes != 4096)
        {
            return Err((probe, Error::Refused(Refusal::Gate)));
        }
        if probe.unit_write_protect != Some(0) {
            return Err((probe, Error::Refused(Refusal::LunWriteProtected)));
        }
        let (table, entries) = match probe.read_metadata_gpt_entries() {
            Ok(v) => v,
            Err(e) => return Err((probe, e)),
        };
        let found = match extent(&table, &entries) {
            Ok(v) => v,
            Err(e) => return Err((probe, e)),
        };
        let (first, last) = found;
        probe.read_fence = Some((first, last + 1));
        // The window is the caller's and is left as it is: a disk opened again (after the controller was lent) may
        // find in it the blocks of a WRITE the client has just asked for.
        let view = View { lun: 0, first, blocks: last + 1 - first, block_size: 4096, writable: true };
        Ok(Self { probe, window, view, stats: Stats::default(), dirty: false })
    }
    pub fn window(&self) -> &W {
        &self.window
    }
    pub fn uncertain(&self) -> bool {
        self.probe.uncertain()
    }
    pub fn stats(&self) -> Stats {
        self.stats
    }
    pub fn dirty(&self) -> bool {
        self.dirty
    }
    /// Flushes what was written, then stops the transfer list, so the controller can be handed to another user.
    /// The disk is gone afterwards; open it again to serve.
    pub fn stop(mut self) -> core::result::Result<(), Error> {
        let flushed = if self.dirty { self.flush() } else { Ok(()) };
        let stopped = self.probe.finish();
        flushed.and(stopped)
    }
    fn renew(&mut self) {
        self.probe.deadline = self.probe.hci.deadline(REQUEST_BUDGET_MS);
    }
    fn locate(&self, lba: u64, count: u32) -> Result<u64> {
        if count == 0
            || count as usize * 4096 > self.window.len()
            || lba.checked_add(count as u64).is_none_or(|e| e > self.view.blocks)
        {
            return Err(Error::OutOfRange);
        }
        self.view.first.checked_add(lba).ok_or(Error::OutOfRange)
    }
    /// One block, which must lie inside the extent the GPT gave, by the command itself.
    fn write_request(&mut self, cdb: &Cdb, bytes: &[u8]) -> Result<()> {
        let (lba, count) = scsi::decode_read_write_10(cdb);
        let end = self.view.first + self.view.blocks;
        if bytes.len() != 4096
            || count != 1
            || !(self.view.first..end).contains(&lba)
            || *cdb != scsi::read_write_10(scsi::WRITE_10, lba, 1).ok_or(Error::OutOfRange)?
            || self.probe.lun != MetadataLun::Os
            || self.probe.read_fence != Some((self.view.first, end))
            || self.probe.unit_write_protect != Some(0)
        {
            return Err(Error::Refused(Refusal::Gate));
        }
        self.stats.write_attempts += 1;
        self.dirty = true;
        self.stats.last_write = Some(lba);
        self.probe.write_one(cdb, bytes)?;
        self.stats.writes += 1;
        Ok(())
    }
}

/// The `dross` entry's inclusive extent: exactly one entry of that name, with Dross's type GUID.
fn extent(table: &GptReport, entries: &[u8]) -> Result<(u64, u64)> {
    let named: Vec<&gpt::Partition> = table.partitions.iter().filter(|p| p.name == NAME).collect();
    let [partition] = named[..] else {
        return Err(Error::Refused(if named.is_empty() { Refusal::NotInGpt(NAME.into()) } else { Refusal::AmbiguousName(NAME.into()) }));
    };
    let slots = table.header.entry_count as usize;
    let raw = entries[..slots * gpt::ENTRY_BYTES as usize].chunks_exact(gpt::ENTRY_BYTES as usize).find(|e| {
        e[..16].iter().any(|&b| b != 0)
            && u64::from_le_bytes(e[32..40].try_into().unwrap()) == partition.first
            && u64::from_le_bytes(e[40..48].try_into().unwrap()) == partition.last
    });
    match raw {
        Some(e) if e[..16] == DROSS_TYPE => Ok((partition.first, partition.last)),
        _ => Err(Error::Refused(Refusal::Gate)),
    }
}

impl<H: Hardware, C: DmaMemory, W: ScratchWindow> BlockDevice for DrossDisk<H, C, W> {
    fn view(&self) -> &View {
        &self.view
    }
    fn read(&mut self, lba: u64, count: u32) -> Result<()> {
        let first = self.locate(lba, count)?;
        self.renew();
        for i in 0..count {
            let bytes = self.probe.read_one(first + i as u64)?;
            self.stats.reads += 1;
            self.window.write(i as usize * 4096, &bytes)
        }
        Ok(())
    }
    fn write(&mut self, lba: u64, count: u32) -> Result<()> {
        let first = self.locate(lba, count)?;
        self.renew();
        for i in 0..count {
            let mut block = [0; 4096];
            self.window.read(i as usize * 4096, &mut block);
            let cdb = scsi::read_write_10(scsi::WRITE_10, first + i as u64, 1).ok_or(Error::OutOfRange)?;
            self.write_request(&cdb, &block)?
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        self.renew();
        self.stats.flush_attempts += 1;
        self.probe.sync_unit()?;
        self.stats.flushes += 1;
        self.dirty = false;
        Ok(())
    }
}

#[cfg(test)]
#[path = "dross_disk_tests.rs"]
mod tests;
