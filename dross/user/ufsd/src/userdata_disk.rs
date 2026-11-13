//! LUN 0's `userdata` partition as the block device fsd formats and mounts: Dross's own disk on a phone whose OS
//! is Dross (Android's data partition, taken over whole; the GPT is never changed).
//!
//! Its extent comes from LUN 0's GPT, read when the disk opens through the probe's two-copy check: exactly one entry
//! named `userdata`, with Android's userdata type GUID, and no partition after it on the LUN. From then on the
//! probe's read fence is that extent, and the only commands this sends are READ(10) and WRITE(10) of one block inside
//! it and SYNCHRONIZE CACHE(10); each WRITE is checked against the extent again where it is built. FLUSH answers only
//! after the SYNCHRONIZE CACHE has completed, so what was written is on the medium.
//!
//! Android's file system on it (f2fs, or ext4 that Android mounted at /data or that uses ext4 encryption) is replaced
//! once, by `replace_android`: its first blocks are zeroed so that fsd formats the partition as a new disk. Nothing
//! else is ever cleared, so fsd's refusal to format over a file system stays as it is everywhere else.
//!
//! It serves for as long as the system runs, so each request gets its own deadline (`REQUEST_BUDGET_MS`) instead of
//! the probe's one whole-life budget.
use super::scratch::{ScratchWindow, Stats};
use super::*;
use crate::{block::BlockDevice, phone_block::WINDOW_BYTES, safety::View};

/// One block-protocol request: at most WINDOW_BYTES / 4096 blocks, each one command within REQUEST_MS.
const REQUEST_BUDGET_MS: u64 = 10_000;
pub const NAME: &str = "userdata";
/// Android's userdata partition type, 1b81e7e6-f50d-419b-a739-2aeef8da3335 as GPT stores it (both phones' survey,
/// results/phone-storage/survey-oneplus6{,t}-2/console.log).
pub const USERDATA_TYPE: [u8; 16] =
    [0xe6, 0xe7, 0x81, 0x1b, 0x0d, 0xf5, 0x9b, 0x41, 0xa7, 0x39, 0x2a, 0xee, 0xf8, 0xda, 0x33, 0x35];
/// What `replace_android` clears: every superblock fsd or lwext4 looks at (ext4's at 1024, f2fs's two at 1024 and
/// 5120), with room to spare.
pub const CLEARED_BLOCKS: u64 = 16;

/// Android's file system, as the partition's first two blocks show it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Android {
    F2fs,
    /// ext4 last mounted at /data, or with the encrypt feature (Android's file-based encryption).
    Ext4,
}

/// Which Android file system `head` (the partition's first 8 KiB) starts, if any. Dross's own ext4 (from fsd, never
/// mounted by Linux and never encrypted) is not one.
pub fn android_filesystem(head: &[u8]) -> Option<Android> {
    let sb = head.get(1024..2048)?;
    if sb[..4] == 0xf2f5_2010u32.to_le_bytes() {
        return Some(Android::F2fs);
    }
    if sb[56..58] == [0x53, 0xef] {
        let incompat = u32::from_le_bytes(sb[96..100].try_into().unwrap());
        let mounted = &sb[136..200];
        let at_data = mounted.starts_with(b"/data") && matches!(mounted.get(5), Some(0) | Some(b'/'));
        if at_data || incompat & 0x1_0000 != 0 {
            return Some(Android::Ext4);
        }
    }
    None
}

pub struct UserdataDisk<H: Hardware, C: DmaMemory, W: ScratchWindow> {
    probe: Probe<H, C>,
    window: W,
    view: View,
    stats: Stats,
    /// Written since the last SYNCHRONIZE CACHE.
    dirty: bool,
}

impl<H: Hardware, C: DmaMemory, W: ScratchWindow> UserdataDisk<H, C, W> {
    /// `probe` has identified LUN 0 and nothing else; on refusal it comes back, still attached, to be finished.
    /// The window is the caller's and is left as it is: a disk opened again (after the controller was lent) may find
    /// in it the blocks of a WRITE the client has just asked for.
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
        let (first, last) = match extent(&table, &entries) {
            Ok(v) => v,
            Err(e) => return Err((probe, e)),
        };
        probe.read_fence = Some((first, last + 1));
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
    /// If the partition still holds Android's file system, zeroes its first CLEARED_BLOCKS blocks and syncs, so
    /// fsd finds a new disk. Reads and writes go straight to the medium, not through the client's window.
    pub fn replace_android(&mut self) -> Result<Option<Android>> {
        self.renew();
        let mut head = self.probe.read_one(self.view.first)?;
        head.extend(self.probe.read_one(self.view.first + 1)?);
        self.stats.reads += 2;
        let Some(found) = android_filesystem(&head) else { return Ok(None) };
        let zero = [0u8; 4096];
        for lba in self.view.first..self.view.first + CLEARED_BLOCKS {
            let cdb = scsi::read_write_10(scsi::WRITE_10, lba, 1).ok_or(Error::OutOfRange)?;
            self.write_request(&cdb, &zero)?;
        }
        self.flush()?;
        Ok(Some(found))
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

/// The `userdata` entry's inclusive extent: exactly one entry of that name, with Android's userdata type, and no
/// partition starting after it.
fn extent(table: &GptReport, entries: &[u8]) -> Result<(u64, u64)> {
    let named: Vec<&gpt::Partition> = table.partitions.iter().filter(|p| p.name == NAME).collect();
    let [partition] = named[..] else {
        return Err(Error::Refused(if named.is_empty() { Refusal::NotInGpt(NAME.into()) } else { Refusal::AmbiguousName(NAME.into()) }));
    };
    if table.partitions.iter().any(|p| p.first > partition.first) {
        return Err(Error::Refused(Refusal::Gate));
    }
    let slots = table.header.entry_count as usize;
    let raw = entries[..slots * gpt::ENTRY_BYTES as usize].chunks_exact(gpt::ENTRY_BYTES as usize).find(|e| {
        e[..16].iter().any(|&b| b != 0)
            && u64::from_le_bytes(e[32..40].try_into().unwrap()) == partition.first
            && u64::from_le_bytes(e[40..48].try_into().unwrap()) == partition.last
    });
    match raw {
        Some(e) if e[..16] == USERDATA_TYPE => Ok((partition.first, partition.last)),
        _ => Err(Error::Refused(Refusal::Gate)),
    }
}

impl<H: Hardware, C: DmaMemory, W: ScratchWindow> BlockDevice for UserdataDisk<H, C, W> {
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
    /// SYNCHRONIZE CACHE, answered only once the device has completed it.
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
#[path = "userdata_disk_tests.rs"]
mod tests;
