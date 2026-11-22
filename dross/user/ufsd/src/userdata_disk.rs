//! LUN 0's `userdata` partition as the block device fsd formats and mounts: Dross's own disk on a phone whose OS
//! is Dross (Android's data partition, taken over whole; the GPT is never changed).
//!
//! Its extent comes from LUN 0's GPT, read when the disk opens through the probe's two-copy check: exactly one entry
//! named `userdata`, with Android's userdata type GUID, and no partition after it on the LUN. From then on the
//! probe's read fence is that extent, and the only commands this sends are READ(10) and WRITE(10) of 1 to
//! MAX_BLOCKS blocks inside it and SYNCHRONIZE CACHE(10); each READ and WRITE is checked against the extent again
//! where it is built. FLUSH answers only after the SYNCHRONIZE CACHE has completed, so what was written is on the
//! medium. Data moves through a DMA buffer of this process's own: a request's blocks are copied between it and the
//! client's CPU window, which the device never sees, and go to the device as one command.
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
/// The most one READ(10) or WRITE(10) moves: the client's whole window.
pub const MAX_BLOCKS: u32 = (WINDOW_BYTES / 4096) as u32;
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

pub struct UserdataDisk<H: Hardware, C: DmaMemory, W: ScratchWindow, D: DmaMemory> {
    probe: Probe<H, C>,
    window: W,
    /// Where the device reads and writes a request's blocks: at least WINDOW_BYTES, dword-aligned (UFSHCI PRD).
    data: D,
    view: View,
    stats: Stats,
    /// Written since the last SYNCHRONIZE CACHE.
    dirty: bool,
}

impl<H: Hardware, C: DmaMemory, W: ScratchWindow, D: DmaMemory> UserdataDisk<H, C, W, D> {
    /// `probe` has identified LUN 0 and nothing else; on refusal it comes back, still attached, to be finished.
    /// The window is the caller's and is left as it is: a disk opened again (after the controller was lent) may find
    /// in it the blocks of a WRITE the client has just asked for.
    #[allow(clippy::result_large_err)]
    pub fn open(mut probe: Probe<H, C>, window: W, data: D) -> core::result::Result<Self, (Probe<H, C>, Error)> {
        if window.len() != WINDOW_BYTES
            || data.len() < WINDOW_BYTES
            || data.device_address() % 4 != 0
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
        Ok(Self { probe, window, data, view, stats: Stats::default(), dirty: false })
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
    /// One-way: after this disk opens for a RAM probe, even a faulty filesystem
    /// client or a late clear-head request must not send a write on the wire.
    pub fn make_read_only(&mut self) { self.view.writable = false; }
    pub fn dirty(&self) -> bool {
        self.dirty
    }
    /// Flushes what was written, then stops the transfer list, so the controller can be handed to another user.
    /// The disk is gone afterwards; open it again to serve.
    /// The stop has a request's bound of its own: the disk may have been idle for longer than its last request's.
    pub fn stop(mut self) -> core::result::Result<(), Error> {
        self.renew();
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
        self.clear_head()?;
        Ok(Some(found))
    }
    /// Zeroes the partition's first CLEARED_BLOCKS blocks and syncs, whatever they hold, so fsd formats it anew: for
    /// a test image that must start from a fresh disk (phone-modemd's `%disk-fresh=1`). Everything on it is lost.
    pub fn clear_head(&mut self) -> Result<()> {
        self.renew();
        let bytes = CLEARED_BLOCKS as usize * 4096;
        for offset in (0..bytes).step_by(4096) {
            self.data.write(offset, &[0; 4096]);
        }
        self.data.flush(0, bytes);
        let cdb = scsi::read_write_10(scsi::WRITE_10, self.view.first, CLEARED_BLOCKS as u32).ok_or(Error::OutOfRange)?;
        self.transfer(&cdb)?;
        self.flush()
    }
    fn renew(&mut self) {
        self.probe.deadline = self.probe.hci.deadline(REQUEST_BUDGET_MS);
    }
    fn locate(&self, lba: u64, count: u32) -> Result<u64> {
        if count == 0
            || count > MAX_BLOCKS
            || count as usize * 4096 > self.window.len()
            || lba.checked_add(count as u64).is_none_or(|e| e > self.view.blocks)
        {
            return Err(Error::OutOfRange);
        }
        self.view.first.checked_add(lba).ok_or(Error::OutOfRange)
    }
    /// One READ(10) or WRITE(10) of the data buffer's first count blocks, which must lie inside the extent the GPT
    /// gave, by the command itself. A WRITE's blocks are in the buffer and flushed already; a READ's are there,
    /// invalidated, when this returns.
    fn transfer(&mut self, cdb: &Cdb) -> Result<()> {
        let (lba, count) = scsi::decode_read_write_10(cdb);
        let end = self.view.first + self.view.blocks;
        let to_device = cdb[0] == scsi::WRITE_10;
        if to_device && !self.view.writable { return Err(Error::ReadOnly); }
        let admitted = (cdb[0] == scsi::READ_10 || to_device)
            && (1..=MAX_BLOCKS).contains(&count)
            && lba >= self.view.first
            && lba.checked_add(count as u64).is_some_and(|e| e <= end)
            && scsi::read_write_10(cdb[0], lba, count).is_some_and(|built| built == *cdb)
            && self.data.len() >= count as usize * 4096
            && self.probe.lun == MetadataLun::Os
            && self.probe.read_fence == Some((self.view.first, end))
            && (!to_device || self.probe.unit_write_protect == Some(0));
        if !admitted {
            return Err(Error::Refused(Refusal::Gate));
        }
        let bytes = count as usize * 4096;
        if to_device {
            self.stats.write_attempts += 1;
            self.dirty = true;
            self.stats.last_write = Some(lba);
        } else {
            // Nothing the CPU holds may be written back over what the device puts there.
            self.data.invalidate(0, bytes);
        }
        let p = &mut self.probe;
        p.healthy()?;
        if p.hci.read(reg::UTRLDBR) != 0 {
            return p.fail(Error::NotRunning);
        }
        let direction = if to_device { Direction::ToDevice } else { Direction::FromDevice };
        p.control.write(UCD, &upiu::command(0, p.lun.number(), direction, bytes as u32, cdb));
        p.control.flush(UCD, 32);
        p.control.write(RESPONSE, &[0; RESPONSE_BYTES]);
        p.control.flush(RESPONSE, RESPONSE_BYTES);
        p.control.write(PRDT, &upiu::prd(self.data.device_address(), bytes as u32));
        p.control.flush(PRDT, upiu::PRD_BYTES);
        p.control.write(0, &upiu::utrd(direction, p.control.device_address() + UCD as u64, 512, RESPONSE_BYTES, 1024, 1));
        p.control.flush(0, 128);
        p.hci.write(reg::UTRLDBR, 1);
        let deadline = p.hci.deadline(REQUEST_MS);
        let mut complete = false;
        for _ in 0..1_000_000 {
            p.healthy()?;
            if p.hci.read(reg::UTRLDBR) == 0 {
                complete = true;
                break;
            }
            if p.hci.expired(deadline) {
                return p.fail(Error::Timeout);
            }
            p.hci.pause()
        }
        if !complete {
            return p.fail(Error::Timeout);
        }
        p.control.invalidate(0, 128);
        p.control.invalidate(RESPONSE, RESPONSE_BYTES);
        let mut descriptor = [0; 32];
        p.control.read(0, &mut descriptor);
        if descriptor[8] & 15 != 0 {
            return p.fail(Error::Ocs(descriptor[8] & 15));
        }
        let mut response = [0; RESPONSE_BYTES];
        p.control.read(RESPONSE, &mut response);
        if let Err(e) = scratch::completion(&response) {
            return p.fail(e);
        }
        if to_device {
            self.stats.writes += 1;
        } else {
            self.data.invalidate(0, bytes);
            self.stats.reads += count;
        }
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

impl<H: Hardware, C: DmaMemory, W: ScratchWindow, D: DmaMemory> BlockDevice for UserdataDisk<H, C, W, D> {
    fn view(&self) -> &View {
        &self.view
    }
    /// One READ(10) for the whole request, then its blocks copied to the client's window.
    fn read(&mut self, lba: u64, count: u32) -> Result<()> {
        let first = self.locate(lba, count)?;
        self.renew();
        let cdb = scsi::read_write_10(scsi::READ_10, first, count).ok_or(Error::OutOfRange)?;
        self.transfer(&cdb)?;
        let mut block = [0; 4096];
        for i in 0..count as usize {
            self.data.read(i * 4096, &mut block);
            self.window.write(i * 4096, &block);
        }
        Ok(())
    }
    /// The request's blocks copied from the client's window, then one WRITE(10).
    fn write(&mut self, lba: u64, count: u32) -> Result<()> {
        let first = self.locate(lba, count)?;
        self.renew();
        let mut block = [0; 4096];
        for i in 0..count as usize {
            self.window.read(i * 4096, &mut block);
            self.data.write(i * 4096, &block);
        }
        self.data.flush(0, count as usize * 4096);
        let cdb = scsi::read_write_10(scsi::WRITE_10, first, count).ok_or(Error::OutOfRange)?;
        self.transfer(&cdb)
    }
    /// SYNCHRONIZE CACHE, answered only once the device has completed it.
    fn flush(&mut self) -> Result<()> {
        if !self.view.writable { return Ok(()); }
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
