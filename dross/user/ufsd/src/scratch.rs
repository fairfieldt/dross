//! Fixed first8MiB of actual inactive odm_a. Separate from PhoneDisk/NV.
//! Exact identity: results/oneplus-6/port-20261111/os-identity-1/observations.json.
use super::*;
use crate::{
    block::BlockDevice,
    phone_block::{Window, WINDOW_BYTES},
    safety::View,
};
pub const FIRST: u64 = 1_550_144;
pub const BLOCKS: u64 = 2048;
pub const END: u64 = FIRST + BLOCKS;
pub const BYTES: usize = BLOCKS as usize * 4096;
const DISK: [u8; 16] = [
    0xfa, 0x4d, 0x9a, 0xbe, 0x7f, 0x9a, 0x6e, 0xcb, 0xa6, 0xd3, 1, 0xaf, 0x47, 0x9e, 0x38, 0x8b,
];
const SYSTEM_KIND: [u8; 16] = [
    0xd4, 0x6c, 3, 0x77, 0xd5, 3, 0xbb, 0x42, 0x8e, 0xd1, 0x37, 0xe5, 0xa8, 0x8b, 0xaa, 0x34,
];
const SYSTEM_ID: [u8; 16] = [
    0xd3, 0x8a, 0x66, 0x52, 0xbb, 0x45, 0xdc, 0x5a, 0xe7, 0x42, 0x24, 0x49, 0x72, 0xbe, 0xee, 0x8c,
];
const ODM_KIND: [u8; 16] = [
    0x4e, 0x51, 0xb6, 0xe4, 0x77, 0x25, 0x5d, 0x49, 0xa4, 0x84, 0x1a, 0x0c, 0x46, 0x0c, 0x61, 1,
];
const ODM_ID: [u8; 16] = [
    0x35, 0x33, 0xbb, 0x1d, 0xe5, 0x40, 0xa8, 0x75, 0xc4, 0x1f, 0xe4, 0xc8, 0xcb, 0x4e, 0xda, 0x53,
];
fn policy(r: &OsIdentityReport) -> Result<()> {
    let t = &r.table;
    let h = &t.header;
    if (t.identification.blocks, t.identification.block_bytes) != (30_437_376, 4096)
        || h.alternate != 30_437_375
        || h.entries_at != 2
        || h.disk != DISK
        || h.first_usable != 6
        || h.last_usable != 30_437_370
        || h.entry_count != 32
        || h.entries_crc != 0xb61223bd
        || t.partitions.len() != 17
        || r.header_crcs != [0x700e3e78, 0xc53c8dbf]
        || r.candidates.len() != 2
    {
        return Err(Error::Refused(Refusal::Geometry));
    }
    for (c, (index, name, first, last, kind, unique, attributes)) in r.candidates.iter().zip([
        (
            13,
            "system_a",
            85824,
            817983,
            SYSTEM_KIND,
            SYSTEM_ID,
            0x007b000000000000,
        ),
        (15, "odm_a", FIRST, 1575743, ODM_KIND, ODM_ID, 0),
    ]) {
        if c.index != index
            || c.partition.name != name
            || c.partition.first != first
            || c.partition.last != last
            || c.identity.kind != kind
            || c.identity.unique != unique
            || c.identity.attributes != attributes
            || !t.partitions.iter().any(|p| p == &c.partition)
        {
            return Err(Error::Refused(Refusal::Gate));
        }
    }
    Ok(())
}
pub trait ScratchWindow: Window {
    fn read(&self, offset: usize, bytes: &mut [u8]);
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub write_attempts: u32,
    pub writes: u32,
    pub reads: u32,
    pub flush_attempts: u32,
    pub flushes: u32,
    pub last_write: Option<u64>,
}
pub struct ScratchDisk<H: Hardware, C: DmaMemory, W: ScratchWindow> {
    probe: Probe<H, C>,
    window: W,
    view: View,
    stats: Stats,
    dirty: bool,
}
impl<H: Hardware, C: DmaMemory, W: ScratchWindow> ScratchDisk<H, C, W> {
    #[allow(clippy::result_large_err)]
    pub fn open(
        mut probe: Probe<H, C>,
        window: W,
    ) -> core::result::Result<Self, (Probe<H, C>, Error)> {
        if window.len() != WINDOW_BYTES
            || probe.lun != MetadataLun::Os
            || probe.read_fence.is_some()
            || probe.nv_next.is_some()
        {
            return Err((probe, Error::Refused(Refusal::Gate)));
        }
        if probe.unit_write_protect != Some(0) {
            return Err((probe, Error::Refused(Refusal::LunWriteProtected)));
        }
        let report = match probe.read_os_identities() {
            Ok(r) => r,
            Err(e) => return Err((probe, e)),
        };
        Self::from_report(probe, window, &report)
    }
    #[allow(clippy::result_large_err)]
    fn from_report(
        mut probe: Probe<H, C>,
        window: W,
        report: &OsIdentityReport,
    ) -> core::result::Result<Self, (Probe<H, C>, Error)> {
        if let Err(e) = policy(report) {
            return Err((probe, e));
        }
        if probe.lun != MetadataLun::Os
            || probe.identified.map(|i| (i.blocks, i.block_bytes)) != Some((30_437_376, 4096))
            || probe.unit_write_protect != Some(0)
            || probe.read_fence.is_some()
            || probe.nv_next.is_some()
            || window.len() != WINDOW_BYTES
        {
            return Err((probe, Error::Refused(Refusal::Gate)));
        }
        probe.read_fence = Some((FIRST, END));
        for o in (0..WINDOW_BYTES).step_by(4096) {
            window.write(o, &[0; 4096]);
        }
        Ok(Self {
            probe,
            window,
            view: View {
                lun: 0,
                first: FIRST,
                blocks: BLOCKS,
                block_size: 4096,
                writable: true,
            },
            stats: Stats::default(),
            dirty: false,
        })
    }
    pub fn window(&self) -> &W {
        &self.window
    }
    pub fn uncertain(&self) -> bool {
        self.probe.uncertain()
    }
    pub fn whole_deadline(&self) -> u64 {
        self.probe.deadline
    }
    pub fn stats(&self) -> Stats {
        self.stats
    }
    pub fn dirty(&self) -> bool {
        self.dirty
    }
    pub fn stop(&mut self) -> Result<()> {
        self.probe.finish()
    }
    fn locate(&self, lba: u64, count: u32) -> Result<u64> {
        if count == 0
            || count as u64 * 4096 > self.window.len() as u64
            || lba.checked_add(count as u64).is_none_or(|e| e > BLOCKS)
        {
            return Err(Error::OutOfRange);
        }
        FIRST.checked_add(lba).ok_or(Error::OutOfRange)
    }
    fn write_request(&mut self, cdb: &Cdb, bytes: &[u8]) -> Result<()> {
        let (lba, count) = scsi::decode_read_write_10(cdb);
        if bytes.len() != 4096
            || count != 1
            || !(FIRST..END).contains(&lba)
            || *cdb != scsi::read_write_10(scsi::WRITE_10, lba, 1).ok_or(Error::OutOfRange)?
            || self.probe.lun != MetadataLun::Os
            || self.probe.read_fence != Some((FIRST, END))
        {
            return Err(Error::Refused(Refusal::Gate));
        }
        let p = &mut self.probe;
        p.healthy()?;
        if p.hci.read(reg::UTRLDBR) != 0 {
            return p.fail(Error::NotRunning);
        }
        let request = upiu::command(0, 0, Direction::ToDevice, 4096, cdb);
        p.control.write(UCD, &request);
        p.control.flush(UCD, 32);
        p.control.write(RESPONSE, &[0; RESPONSE_BYTES]);
        p.control.flush(RESPONSE, RESPONSE_BYTES);
        // CPU-owned source: clean once; never invalidate/discard it as though
        // it were a FromDevice destination. Every object owns128B cache units.
        p.control.write(SMALL, bytes);
        p.control.flush(SMALL, SMALL_BYTES);
        p.control.write(
            PRDT,
            &upiu::prd(p.control.device_address() + SMALL as u64, 4096),
        );
        p.control.flush(PRDT, upiu::PRD_BYTES);
        p.control.write(
            0,
            &upiu::utrd(
                Direction::ToDevice,
                p.control.device_address() + UCD as u64,
                512,
                RESPONSE_BYTES,
                1024,
                1,
            ),
        );
        p.control.flush(0, 128);
        self.stats.write_attempts += 1;
        self.dirty = true;
        self.stats.last_write = Some(lba);
        p.hci.write(reg::UTRLDBR, 1);
        let end = p.hci.deadline(REQUEST_MS);
        let mut complete = false;
        for _ in 0..1_000_000 {
            p.healthy()?;
            if p.hci.read(reg::UTRLDBR) == 0 {
                complete = true;
                break;
            }
            if p.hci.expired(end) {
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
        if let Err(e) = completion(&response) {
            return p.fail(e);
        }
        self.stats.writes += 1;
        Ok(())
    }
    pub fn provision(&mut self, image: &[u8]) -> Result<()> {
        if image.len() != BYTES {
            return Err(Error::BadMemory);
        }
        for (i, block) in image.chunks_exact(4096).enumerate() {
            let lba = FIRST + i as u64;
            let cdb = scsi::read_write_10(scsi::WRITE_10, lba, 1).unwrap();
            self.write_request(&cdb, block)?;
        }
        self.flush()?;
        for (i, expected) in image.chunks_exact(4096).enumerate() {
            if self.probe.read_one(FIRST + i as u64)? != expected {
                return self.probe.fail(Error::Malformed);
            }
            self.stats.reads += 1;
        }
        Ok(())
    }
    fn flush_request(&mut self, cdb: &Cdb) -> Result<()> {
        if *cdb != range_sync()
            || self.probe.lun != MetadataLun::Os
            || self.probe.read_fence != Some((FIRST, END))
            || self.probe.unit_write_protect != Some(0)
        {
            return Err(Error::Refused(Refusal::Gate));
        }
        let result = self
            .probe
            .transact(&upiu::command(0, 0, Direction::None, 0, cdb), 0)
            .and_then(|r| completion(&r));
        self.stats.flush_attempts += 1;
        match result {
            Ok(()) => {
                self.stats.flushes += 1;
                self.dirty = false;
                Ok(())
            }
            Err(e) => self.probe.fail(e),
        }
    }
}
pub(super) fn completion(r: &[u8; RESPONSE_BYTES]) -> Result<()> {
    if r[0] != upiu::RESPONSE
        || r[1] != 0
        || r[2] != 0
        || r[3] != 0
        || r[6] != 0
        || r[10..16].iter().any(|&b| b != 0)
    {
        return Err(Error::Malformed);
    }
    if r[7] != scsi::GOOD {
        return Err(Error::Status(r[7]));
    }
    Ok(())
}
fn range_sync() -> Cdb {
    let mut c = [0; 16];
    c[0] = scsi::SYNCHRONIZE_CACHE_10;
    c[2..6].copy_from_slice(&(FIRST as u32).to_be_bytes());
    c[7..9].copy_from_slice(&(BLOCKS as u16).to_be_bytes());
    c
}
impl<H: Hardware, C: DmaMemory, W: ScratchWindow> BlockDevice for ScratchDisk<H, C, W> {
    fn view(&self) -> &View {
        &self.view
    }
    fn read(&mut self, lba: u64, count: u32) -> Result<()> {
        let first = self.locate(lba, count)?;
        for i in 0..count {
            let bytes = self.probe.read_one(first + i as u64)?;
            self.stats.reads += 1;
            self.window.write(i as usize * 4096, &bytes)
        }
        Ok(())
    }
    fn write(&mut self, lba: u64, count: u32) -> Result<()> {
        let first = self.locate(lba, count)?;
        for i in 0..count {
            let mut block = [0; 4096];
            self.window.read(i as usize * 4096, &mut block);
            let cdb = scsi::read_write_10(scsi::WRITE_10, first + i as u64, 1).unwrap();
            self.write_request(&cdb, &block)?
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        self.flush_request(&range_sync())
    }
}
#[cfg(test)]
#[path = "scratch_tests.rs"]
mod tests;
