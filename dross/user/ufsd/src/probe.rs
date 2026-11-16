//! Fixed finite OnePlus6 qualification: one UTRD,8KiB isolated DMA, metadata/GPT reads.
//! Ordinary callers use LUN0; NvInventory exposes only fixed LUN5 metadata.
//! No HCE/UIC/PHY reset, IS acknowledgement, descriptor write or block write,
//! REPORT LUNS or boot-LUN request. Any uncertain DMA completion is terminal.
use crate::{
    Error, Refusal, Result,
    hci::{Hardware, Hci, cap, is, reg},
    scsi::{self, Cdb, Sense},
    upiu::{self, Direction},
};
use dma_memory::DmaMemory;
use alloc::vec::Vec;
use crate::gpt::{self, Header, Partition};
pub const CONTROL_BYTES: usize = 8192;
#[path = "nv_snapshot.rs"]
mod nv_snapshot;
pub use nv_snapshot::{NvSnapshot, NvStaging, PAYLOAD_BLOCKS};
#[path = "scratch.rs"]
pub mod scratch;
#[path = "userdata_disk.rs"]
pub mod userdata_disk;
#[path = "slot_update.rs"]
pub mod slot_update;
const UCD: usize = 2048;
const RESPONSE: usize = 2560;
const RESPONSE_BYTES: usize = 512;
const PRDT: usize = 3072;
const SMALL: usize = 4096;
const SMALL_BYTES: usize = 4096;
const BAD_IS: u32 = is::FATAL | is::UE;
const REQUEST_MS: u64 = 500;
const WHOLE_MS: u64 = 4000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identification {
    pub blocks: u64,
    pub block_bytes: u32,
    pub inquiry: [u8; 36],
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GptReport {
    pub identification: Identification,
    pub header: Header,
    pub partitions: Vec<Partition>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum MetadataLun { Os, Modem, Firmware, Slots, Survey(u8) }
impl MetadataLun {
    fn number(self) -> u8 {
        match self {
            Self::Os => 0,
            Self::Modem => 5,
            Self::Firmware => FIRMWARE_LUN,
            Self::Slots => slot_update::SLOTS_LUN,
            Self::Survey(lun) => lun,
        }
    }
}
/// The UFS logical units a survey may name. UFS has at most 8 ordinary LUNs; well-known LUNs are not reachable here.
pub const SURVEY_LUNS: u8 = 8;
/// A read-only survey of each LUN's GPT, one LUN after another on one attached probe: the unit descriptor, INQUIRY,
/// READ CAPACITY and READ(10) of both GPT headers and entry arrays, as `NvInventory` reads LUN 5, and nothing else.
/// A boot LUN is refused from its unit descriptor, before anything is read from it.
pub struct GptSurvey<H: Hardware, C: DmaMemory>(NvInventory<H, C>);
impl<H: Hardware, C: DmaMemory> GptSurvey<H, C> {
    pub fn attach(hci: Hci<H>, control: C) -> Result<Self> {
        Probe::attach_metadata(hci, control, MetadataLun::Survey(0)).map(|p| Self(NvInventory(p)))
    }
    /// Moves to `lun`, forgetting what was identified on the last one.
    pub fn select(&mut self, lun: u8) -> Result<()> {
        let probe = &mut (self.0).0;
        if lun >= SURVEY_LUNS || probe.pending_read.is_some() || probe.read_fence.is_some() || probe.nv_next.is_some() {
            return Err(Error::Refused(Refusal::Gate));
        }
        probe.lun = MetadataLun::Survey(lun);
        probe.identified = None;
        probe.header_crcs = None;
        probe.unit_write_protect = None;
        Ok(())
    }
    pub fn identify(&mut self) -> Result<Identification> { self.0.identify() }
    /// The unit descriptor's write-protect byte (bLUWriteProtect) of the LUN last identified.
    pub fn write_protect(&self) -> Option<u8> { (self.0).0.unit_write_protect }
    pub fn read_gpt(&mut self) -> Result<NvReport> { self.0.read_gpt() }
    pub fn uncertain(&self) -> bool { (self.0).0.uncertain() }
    pub fn finish(&mut self) -> Result<()> { self.0.finish() }
}
/// The logical unit holding the A/B firmware partitions, `modem_a`/`modem_b` among them.
pub const FIRMWARE_LUN: u8 = crate::safety::MODEM_FIRMWARE_EXCEPTION.0;
/// Reading the modem's files (about 64 MB, one 4 KiB block per command) is
/// slower than metadata, and gets its own bound instead of WHOLE_MS.
const FIRMWARE_MS: u64 = 60_000;
/// One block of the firmware partition read for ufsd's block/modem client: one command within REQUEST_MS, with room.
const FIRMWARE_REQUEST_MS: u64 = 2_000;
/// Separate fixed inventory of the Android-proven modem-state LUN. This does
/// not expose a partition/data-read interface or change PhoneDisk admission.
pub struct NvInventory<H: Hardware, C: DmaMemory>(Probe<H, C>);
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartitionIdentity {
    /// Raw GPT byte order, paired with the same-index validated partition.
    pub kind: [u8; 16],
    pub unique: [u8; 16],
    pub attributes: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NvReport {
    pub table: GptReport,
    pub identities: Vec<PartitionIdentity>,
}
/// Fixed LUN0 OS candidate metadata only. No payload view or write authority.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OsEntryIdentity {
    pub index: u32,
    pub partition: Partition,
    pub identity: PartitionIdentity,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OsIdentityReport {
    pub table: GptReport,
    pub header_crcs: [u32; 2],
    pub candidates: Vec<OsEntryIdentity>,
}
impl<H: Hardware, C: DmaMemory> NvInventory<H, C> {
    pub fn attach(hci: Hci<H>, control: C) -> Result<Self> {
        Probe::attach_metadata(hci, control, MetadataLun::Modem).map(Self)
    }
    pub fn identify(&mut self) -> Result<Identification> { self.0.identify_metadata() }
    pub fn read_gpt(&mut self) -> Result<NvReport> { self.read_gpt_checked(false) }
    fn read_gpt_checked(&mut self, snapshot: bool) -> Result<NvReport> {
        let (table, entries) = self.0.read_metadata_gpt_entries_checked(snapshot)?;
        let identities = entries[..table.header.entry_count as usize * gpt::ENTRY_BYTES as usize]
            .chunks_exact(gpt::ENTRY_BYTES as usize)
            .filter(|entry| entry[..16].iter().any(|&b| b != 0))
            .map(|entry| PartitionIdentity {
                kind: entry[..16].try_into().unwrap(),
                unique: entry[16..32].try_into().unwrap(),
                attributes: u64::from_le_bytes(entry[48..56].try_into().unwrap()),
            }).collect::<Vec<_>>();
        if identities.len() != table.partitions.len() { return Err(Error::Malformed); }
        Ok(NvReport { table, identities })
    }
    pub fn finish(&mut self) -> Result<()> { self.0.finish() }
}
/// The active slot's modem partition on LUN 4, for phone-modemd, read the way a
/// normal OS reads its modem firmware. The one exception to the storage rules'
/// refusal of LUN 4 (see `safety::MODEM_FIRMWARE_EXCEPTION`): the probe can only
/// issue its fixed read-only commands (no write, unmap, format or any other
/// data-changing SCSI or UFS command exists here), it reads LUN 4's GPT once,
/// and from then on every read outside `modem_<active slot>` is refused.
pub struct ModemFirmware<H: Hardware, C: DmaMemory> {
    probe: Probe<H, C>,
    first: u64,
    blocks: u64,
    block_bytes: u32,
    slot: char,
    cached: Option<(u64, Vec<u8>)>,
}
impl<H: Hardware, C: DmaMemory> ModemFirmware<H, C> {
    /// Identify LUN 4, read and check both copies of its GPT, choose the active
    /// slot from boot_a/boot_b and fence every later read to `modem_<slot>`.
    /// On a refusal after attaching, the probe is finished before returning, so
    /// the transfer list is stopped and the next probe can attach; if it cannot
    /// be stopped, its DMA memory is kept rather than freed under a running list.
    pub fn open(hci: Hci<H>, control: C) -> Result<Self> {
        let mut probe = Probe::attach_bounded(hci, control, MetadataLun::Firmware, FIRMWARE_MS)?;
        match Self::select(&mut probe) {
            Ok((first, end, block_bytes, slot)) => {
                probe.read_fence = Some((first, end));
                Ok(Self { probe, first, blocks: end - first, block_bytes, slot, cached: None })
            }
            Err(error) => {
                if probe.finish().is_err() {
                    core::mem::forget(probe);
                }
                Err(error)
            }
        }
    }
    /// The active slot's modem partition: (first block, end block, block size, slot).
    fn select(probe: &mut Probe<H, C>) -> Result<(u64, u64, u32, char)> {
        let id = probe.identify_metadata()?;
        let (table, entries) = probe.read_metadata_gpt_entries()?;
        let attributes: Vec<u64> = entries[..table.header.entry_count as usize * gpt::ENTRY_BYTES as usize]
            .chunks_exact(gpt::ENTRY_BYTES as usize)
            .filter(|entry| entry[..16].iter().any(|&b| b != 0))
            .map(|entry| u64::from_le_bytes(entry[48..56].try_into().unwrap()))
            .collect();
        if attributes.len() != table.partitions.len() {
            return Err(Error::Malformed);
        }
        let named: Vec<(alloc::string::String, u64)> =
            table.partitions.iter().zip(&attributes).map(|(p, a)| (p.name.clone(), *a)).collect();
        let slot = crate::modem_fat::active_slot(&named).ok_or(Error::Refused(Refusal::Gate))?;
        // The one partition the exception names, in the active slot.
        let (lun, base) = crate::safety::MODEM_FIRMWARE_EXCEPTION;
        if probe.lun.number() != lun {
            return Err(Error::Refused(Refusal::Gate));
        }
        let name = alloc::format!("{base}_{slot}");
        let mut matches = table.partitions.iter().filter(|p| p.name == name);
        let part = matches.next().ok_or(Error::Refused(Refusal::Gate))?;
        if matches.next().is_some() {
            return Err(Error::Refused(Refusal::Gate));
        }
        let end = part.last.checked_add(1).ok_or(Error::OutOfRange)?;
        Ok((part.first, end, id.block_bytes, slot))
    }
    pub fn slot(&self) -> char {
        self.slot
    }
    /// The partition's length in bytes.
    pub fn len(&self) -> u64 {
        self.blocks * self.block_bytes as u64
    }
    /// The partition's extent on LUN 4, as a read-only view, for the block service ufsd gives the modem's owner.
    pub fn view(&self) -> crate::safety::View {
        crate::safety::View { lun: FIRMWARE_LUN, first: self.first, blocks: self.blocks, block_size: self.block_bytes, writable: false }
    }
    /// Block `block` of the partition (numbered from its start), for a client that reads it for as long as it likes:
    /// each read gets its own bound (FIRMWARE_REQUEST_MS) instead of the whole probe's, as `UserdataDisk`'s requests do.
    /// The read fence and the read-only command set are unchanged.
    pub fn read_block(&mut self, block: u64) -> Result<Vec<u8>> {
        if block >= self.blocks {
            return Err(Error::OutOfRange);
        }
        self.probe.deadline = self.probe.hci.deadline(FIRMWARE_REQUEST_MS);
        self.probe.read_one(self.first + block)
    }
    pub fn uncertain(&self) -> bool {
        self.probe.uncertain()
    }
    /// Stop the transfer engine, as every probe ends. If it cannot be stopped,
    /// the probe and its DMA memory are kept, never freed under a running list. The stop has a read's bound of its
    /// own: the client may have stopped reading long before.
    pub fn finish(mut self) -> Result<()> {
        self.probe.deadline = self.probe.hci.deadline(FIRMWARE_REQUEST_MS);
        let result = self.probe.finish();
        if result.is_err() {
            core::mem::forget(self);
        }
        result
    }
}
impl<H: Hardware, C: DmaMemory> crate::modem_fat::Bytes for ModemFirmware<H, C> {
    fn read(&mut self, offset: u64, out: &mut [u8]) -> crate::modem_fat::Result<()> {
        use crate::modem_fat::FatError;
        let size = self.block_bytes as u64;
        let end = offset.checked_add(out.len() as u64).ok_or(FatError::Range)?;
        if end > self.len() {
            return Err(FatError::Range);
        }
        let mut done = 0usize;
        while done < out.len() {
            let at = offset + done as u64;
            let block = at / size;
            if self.cached.as_ref().is_none_or(|(b, _)| *b != block) {
                let bytes = self.probe.read_one(self.first + block).map_err(|_| FatError::Read)?;
                self.cached = Some((block, bytes));
            }
            let (_, bytes) = self.cached.as_ref().unwrap();
            let from = (at % size) as usize;
            let n = (bytes.len() - from).min(out.len() - done);
            out[done..done + n].copy_from_slice(&bytes[from..from + n]);
            done += n;
        }
        Ok(())
    }
}

/// A command with no data finished GOOD on `lun`, with nothing else in the response.
fn completion(r: &[u8; RESPONSE_BYTES], lun: u8) -> Result<()> {
    if r[0] != upiu::RESPONSE || r[1] != 0 || r[2] != lun || r[3] != 0 || r[6] != 0 || r[10..16].iter().any(|&b| b != 0) {
        return Err(Error::Malformed);
    }
    if r[7] != scsi::GOOD {
        return Err(Error::Status(r[7]));
    }
    Ok(())
}

pub struct Probe<H: Hardware, C: DmaMemory> {
    hci: Hci<H>,
    control: C,
    deadline: u64,
    uncertain: bool,
    started: bool,
    identified: Option<Identification>,
    pending_read: Option<(Cdb, usize)>,
    read_fence: Option<(u64, u64)>,
    // Only the consuming fixed NvSnapshot can install/advance this cursor.
    nv_next: Option<u64>,
    lun: MetadataLun,
    // Copied from already-read headers, published only after both copies pass.
    header_crcs: Option<[u32; 2]>,
    // Actual descriptor byte5, cached without adding queries or changing reads.
    unit_write_protect: Option<u8>,
}
impl<H: Hardware, C: DmaMemory> Probe<H, C> {
    /// Caller must acquire the actual kernel UFS power/stop lease and isolated
    /// SMMU domain before supplying this buffer. Hardware state corroborates
    /// those owners; it never substitutes for either of them.
    pub fn attach(hci: Hci<H>, control: C) -> Result<Self> {
        Self::attach_metadata(hci, control, MetadataLun::Os)
    }
    fn attach_metadata(hci: Hci<H>, control: C, lun: MetadataLun) -> Result<Self> {
        Self::attach_bounded(hci, control, lun, WHOLE_MS)
    }
    fn attach_bounded(hci: Hci<H>, control: C, lun: MetadataLun, budget_ms: u64) -> Result<Self> {
        let end = control
            .device_address()
            .checked_add(control.len() as u64)
            .ok_or(Error::BadMemory)?;
        if control.len() < CONTROL_BYTES
            || control.device_address() % 4096 != 0
            || hci.read(reg::CAP) != 0x1587031f
            || hci.read(reg::VERSION) != 0x210
            || hci.read(reg::CAP) & cap::ADDRESS_64 == 0 && end > 1 << 32
        {
            return Err(Error::BadMemory);
        }
        if hci.read(reg::HCE) != 1
            || hci.read(reg::HCS) != 0x10f
            || hci.read(reg::UTRLRSR) != 0
            || hci.read(reg::UTMRLRSR) != 0
            || hci.read(reg::UTRLDBR) != 0
            || hci.read(reg::UTMRLDBR) != 0
            || hci.read(reg::IS) & BAD_IS != 0
        {
            return Err(Error::NotRunning);
        }
        let deadline = hci.deadline(budget_ms);
        let mut p = Self {
            hci,
            control,
            deadline,
            uncertain: false,
            started: false,
            identified: None,
            pending_read: None,
            read_fence: None,
            nv_next: None,
            lun,
            header_crcs: None,
            unit_write_protect: None,
        };
        p.control.write(0, &[0; CONTROL_BYTES]);
        p.control.flush(0, CONTROL_BYTES);
        p.hci.write(reg::IE, 0);
        let base = p.control.device_address();
        p.hci.write(reg::UTRLBA, base as u32);
        p.hci.write(reg::UTRLBAU, (base >> 32) as u32);
        // Task list stays stopped; its empty owned address replaces firmware's.
        p.hci.write(reg::UTMRLBA, (base + 1024) as u32);
        p.hci.write(reg::UTMRLBAU, ((base + 1024) >> 32) as u32);
        p.hci.write(reg::UTRLRSR, 1);
        p.started = true;
        if p.hci.read(reg::UTRLRSR) != 1 {
            return Err(Error::NotRunning);
        }
        Ok(p)
    }
    pub fn uncertain(&self) -> bool {
        self.uncertain
    }
    fn fail<T>(&mut self, e: Error) -> Result<T> {
        self.uncertain = true;
        Err(e)
    }
    fn healthy(&mut self) -> Result<()> {
        if self.uncertain {
            return Err(Error::Poisoned);
        }
        if self.hci.expired(self.deadline) {
            return self.fail(Error::Timeout);
        }
        if !self.started
            || self.hci.read(reg::HCE) != 1
            || self.hci.read(reg::HCS) != 0x10f
            || self.hci.read(reg::UTRLRSR) != 1
            || self.hci.read(reg::UTMRLRSR) != 0
            || self.hci.read(reg::UTMRLDBR) != 0
        {
            return self.fail(Error::NotRunning);
        }
        let status = self.hci.read(reg::IS);
        if status & BAD_IS != 0 {
            return self.fail(Error::Fatal(status & BAD_IS));
        }
        Ok(())
    }
    fn transact(&mut self, request: &[u8; 32], bytes: usize) -> Result<[u8; RESPONSE_BYTES]> {
        self.healthy()?;
        if bytes > SMALL_BYTES || self.hci.read(reg::UTRLDBR) != 0 {
            return self.fail(Error::NotRunning);
        }
        let direction = if bytes == 0 {
            Direction::None
        } else {
            Direction::FromDevice
        };
        self.control.write(UCD, request);
        self.control.flush(UCD, 32);
        self.control.write(RESPONSE, &[0; RESPONSE_BYTES]);
        self.control.flush(RESPONSE, RESPONSE_BYTES);
        let entries = if bytes == 0 {
            0
        } else {
            self.control.write(SMALL, &[0; SMALL_BYTES]);
            self.control.flush(SMALL, SMALL_BYTES);
            self.control.invalidate(SMALL, SMALL_BYTES);
            self.control.write(
                PRDT,
                &upiu::prd(
                    self.control.device_address() + SMALL as u64,
                    bytes.next_multiple_of(4) as u32,
                ),
            );
            self.control.flush(PRDT, upiu::PRD_BYTES);
            1
        };
        let descriptor = upiu::utrd(
            direction,
            self.control.device_address() + UCD as u64,
            512,
            RESPONSE_BYTES,
            1024,
            entries,
        );
        self.control.write(0, &descriptor);
        self.control.flush(0, 128);
        // The sole doorbell is issued only after all CPU-owned structures are
        // clean and device-owned destinations have isolated cache lines.
        self.hci.write(reg::UTRLDBR, 1);
        let end = self.hci.deadline(REQUEST_MS);
        let mut complete = false;
        for _ in 0..1_000_000 {
            self.healthy()?;
            if self.hci.read(reg::UTRLDBR) == 0 {
                complete = true;
                break;
            }
            if self.hci.expired(end) {
                return self.fail(Error::Timeout);
            }
            self.hci.pause();
        }
        if !complete {
            return self.fail(Error::Timeout);
        }
        self.control.invalidate(0, 128);
        self.control.invalidate(RESPONSE, RESPONSE_BYTES);
        if bytes != 0 {
            self.control.invalidate(SMALL, SMALL_BYTES)
        }
        let mut descriptor = [0; 32];
        self.control.read(0, &mut descriptor);
        if descriptor[8] & 15 != 0 {
            return self.fail(Error::Ocs(descriptor[8] & 15));
        }
        let mut response = [0; RESPONSE_BYTES];
        self.control.read(RESPONSE, &mut response);
        if response[3] != 0 {
            return self.fail(Error::Malformed);
        }
        Ok(response)
    }
    fn query(&mut self, opcode: u8, idn: u8, length: u16) -> Result<[u8; RESPONSE_BYTES]> {
        // Fixed read queries only. No arbitrary descriptor/flag/write API. fPowerOnWPEn only for the slot update,
        // which must know whether a power-on write-protected unit is protected now.
        if !((opcode == upiu::OP_READ_FLAG && idn == upiu::FLAG_DEVICE_INIT && length == 0)
            || (opcode == upiu::OP_READ_FLAG && idn == upiu::FLAG_POWER_ON_WP && length == 0 && self.lun == MetadataLun::Slots)
            || (opcode == upiu::OP_READ_DESCRIPTOR
                && idn == upiu::DESCRIPTOR_UNIT
                && length == 255))
        {
            return Err(Error::Refused(Refusal::Gate));
        }
        let index = if idn == upiu::DESCRIPTOR_UNIT && opcode == upiu::OP_READ_DESCRIPTOR { self.lun.number() } else { 0 };
        let request = upiu::query(0, upiu::QUERY_READ, opcode, idn, index, length);
        let response = self.transact(&request, 0)?;
        if response[0] != upiu::QUERY_RESPONSE || response[12..16] != request[12..16] {
            return self.fail(Error::Malformed);
        }
        if response[6] != 0 {
            return Err(Error::Query(response[6]));
        }
        Ok(response)
    }
    fn scsi_raw(&mut self, cdb: &Cdb, bytes: usize) -> Result<[u8; RESPONSE_BYTES]> {
        let admitted = (*cdb == scsi::test_unit_ready() && bytes == 0)
            || (*cdb == scsi::inquiry() && bytes == 36)
            || (*cdb == scsi::read_capacity() && bytes == 8)
            || (*cdb == scsi::request_sense() && bytes == 18)
            || self.pending_read.as_ref().is_some_and(|(expected, length)| expected == cdb && *length == bytes);
        if !admitted {
            return Err(Error::Refused(Refusal::Gate));
        }
        let direction = if bytes == 0 {
            Direction::None
        } else {
            Direction::FromDevice
        };
        let response = self.transact(&upiu::command(0, self.lun.number(), direction, bytes as u32, cdb), bytes)?;
        if response[0] != upiu::RESPONSE || response[2] != self.lun.number() {
            return self.fail(Error::Malformed);
        }
        if response[6] != 0 {
            return Err(Error::Response(response[6]));
        }
        if bytes != 0 && response[1] & (upiu::FLAG_UNDERFLOW | upiu::FLAG_OVERFLOW) != 0 {
            return Err(Error::Residual);
        }
        Ok(response)
    }
    fn scsi(&mut self, cdb: &Cdb, bytes: usize) -> Result<()> {
        let response = self.scsi_raw(cdb, bytes)?;
        match response[7] {
            scsi::GOOD => Ok(()),
            scsi::CHECK_CONDITION => {
                let segment = u16::from_be_bytes([response[10], response[11]]) as usize;
                let length = (u16::from_be_bytes([response[32], response[33]]) as usize)
                    .min(segment.saturating_sub(2))
                    .min(RESPONSE_BYTES - 34);
                if let Some(sense) = Sense::parse(&response[34..34 + length]) {
                    return Err(Error::Sense(sense));
                }
                let response = self.scsi_raw(&scsi::request_sense(), 18)?;
                if response[7] != scsi::GOOD {
                    return Err(Error::Status(response[7]));
                }
                let mut bytes = [0; 18];
                self.control.read(SMALL, &mut bytes);
                Err(Sense::parse(&bytes)
                    .map(Error::Sense)
                    .unwrap_or(Error::Malformed))
            }
            status => Err(Error::Status(status)),
        }
    }
    /// One WRITE(10) of `bytes` (one block, at most SMALL_BYTES) to this probe's LUN. No gate: the one caller,
    /// slot_update, checks the command against its sealed blocks first.
    fn write_one(&mut self, cdb: &Cdb, bytes: &[u8]) -> Result<()> {
        if bytes.len() > SMALL_BYTES || cdb[0] != scsi::WRITE_10 {
            return Err(Error::Refused(Refusal::Gate));
        }
        let p = self;
        p.healthy()?;
        if p.hci.read(reg::UTRLDBR) != 0 {
            return p.fail(Error::NotRunning);
        }
        let request = upiu::command(0, p.lun.number(), Direction::ToDevice, bytes.len() as u32, cdb);
        p.control.write(UCD, &request);
        p.control.flush(UCD, 32);
        p.control.write(RESPONSE, &[0; RESPONSE_BYTES]);
        p.control.flush(RESPONSE, RESPONSE_BYTES);
        // A CPU-owned source: cleaned once, never invalidated as a FromDevice destination would be.
        p.control.write(SMALL, bytes);
        p.control.flush(SMALL, SMALL_BYTES);
        p.control.write(PRDT, &upiu::prd(p.control.device_address() + SMALL as u64, bytes.len() as u32));
        p.control.flush(PRDT, upiu::PRD_BYTES);
        p.control.write(
            0,
            &upiu::utrd(Direction::ToDevice, p.control.device_address() + UCD as u64, 512, RESPONSE_BYTES, 1024, 1),
        );
        p.control.flush(0, 128);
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
        // A CHECK CONDITION (a write-protected unit answers DATA PROTECT) wrote nothing: an error, not uncertainty.
        if response[0] == upiu::RESPONSE && response[2] == p.lun.number() && response[6] == 0 && response[7] == scsi::CHECK_CONDITION {
            let segment = u16::from_be_bytes([response[10], response[11]]) as usize;
            let length = (u16::from_be_bytes([response[32], response[33]]) as usize)
                .min(segment.saturating_sub(2))
                .min(RESPONSE_BYTES - 34);
            return Err(Sense::parse(&response[34..34 + length]).map(Error::Sense).unwrap_or(Error::Status(scsi::CHECK_CONDITION)));
        }
        if let Err(e) = completion(&response, p.lun.number()) {
            return p.fail(e);
        }
        Ok(())
    }
    /// SYNCHRONIZE CACHE(10) of this probe's whole LUN (LBA 0, count 0). No gate: callers check they wrote first.
    fn sync_unit(&mut self) -> Result<()> {
        let cdb = scsi::synchronize_cache();
        let result = self
            .transact(&upiu::command(0, self.lun.number(), Direction::None, 0, &cdb), 0)
            .and_then(|r| completion(&r, self.lun.number()));
        match result {
            Ok(()) => Ok(()),
            Err(e) => self.fail(e),
        }
    }
    pub fn identify_lun0(&mut self) -> Result<Identification> {
        if self.lun != MetadataLun::Os { return Err(Error::Refused(Refusal::Gate)); }
        self.identify_metadata()
    }
    fn identify_metadata(&mut self) -> Result<Identification> {
        self.identified = None;
        self.unit_write_protect = None;
        let response = self.transact(&upiu::nop_out(0), 0)?;
        if response[0] != upiu::NOP_IN || response[6] != 0 {
            return self.fail(Error::Malformed);
        }
        if self.query(upiu::OP_READ_FLAG, upiu::FLAG_DEVICE_INIT, 0)?[23] & 1 != 0 {
            return Err(Error::NotRunning);
        }
        let response = self.query(upiu::OP_READ_DESCRIPTOR, upiu::DESCRIPTOR_UNIT, 255)?;
        let length = u16::from_be_bytes([response[18], response[19]]) as usize;
        if !(0x13..=255).contains(&length)
            || response[32] as usize != length
            || response[33] != upiu::DESCRIPTOR_UNIT
            || response[34] != self.lun.number()
        {
            return self.fail(Error::Malformed);
        }
        if response[35] == 0 {
            return Err(Error::Refused(Refusal::LunDisabled));
        }
        if response[36] != 0 {
            return Err(Error::Refused(Refusal::BootLun(self.lun.number())));
        }
        self.unit_write_protect = Some(response[37]);
        let unit_block = 1u32
            .checked_shl(response[42] as u32)
            .ok_or(Error::Malformed)?;
        let unit_blocks = u64::from_be_bytes(response[43..51].try_into().unwrap());
        let mut ready = false;
        for _ in 0..4 {
            match self.scsi(&scsi::test_unit_ready(), 0) {
                Ok(()) => {
                    ready = true;
                    break;
                }
                Err(Error::Sense(s)) if matches!(s.key, scsi::UNIT_ATTENTION | scsi::NOT_READY) => {
                }
                Err(e) => return Err(e),
            }
        }
        if !ready {
            return Err(Error::NotRunning);
        }
        self.scsi(&scsi::inquiry(), 36)?;
        let mut inquiry = [0; 36];
        self.control.read(SMALL, &mut inquiry);
        if inquiry[0] != 0 {
            return Err(Error::Refused(Refusal::NotDisk));
        }
        self.scsi(&scsi::read_capacity(), 8)?;
        let mut capacity = [0; 8];
        self.control.read(SMALL, &mut capacity);
        let last = u32::from_be_bytes(capacity[..4].try_into().unwrap());
        let block_bytes = u32::from_be_bytes(capacity[4..].try_into().unwrap());
        let blocks = u64::from(last) + 1;
        if last == u32::MAX
            || !(512..=4096).contains(&block_bytes)
            || !block_bytes.is_power_of_two()
            || block_bytes != unit_block
            || blocks != unit_blocks
        {
            return Err(Error::Refused(Refusal::Geometry));
        }
        let identification = Identification { blocks, block_bytes, inquiry };
        self.identified = Some(identification);
        Ok(identification)
    }
    // No public arbitrary block API: this finite qualification reads GPT metadata
    // only. The private one-command gate is derived from matched Unit0/capacity,
    // then cleared even on error. Count1 keeps DMA within its own4KiB cache unit.
    pub(crate) fn read_one(&mut self, lba: u64) -> Result<Vec<u8>> {
        let id = self.identified.ok_or(Error::Refused(Refusal::Gate))?;
        if self.nv_next.is_some_and(|next| lba != next || next >= 1600) {
            return Err(Error::Refused(Refusal::Gate));
        }
        if lba >= id.blocks || self.pending_read.is_some()
            || self.read_fence.is_some_and(|(first,end)| lba < first || lba >= end) {
            return Err(Error::OutOfRange);
        }
        let cdb = scsi::read_write_10(scsi::READ_10, lba, 1).ok_or(Error::OutOfRange)?;
        self.pending_read = Some((cdb, id.block_bytes as usize));
        let result = self.scsi(&cdb, id.block_bytes as usize);
        self.pending_read = None;
        result?;
        let mut bytes = alloc::vec![0; id.block_bytes as usize];
        self.control.read(SMALL, &mut bytes);
        Ok(bytes)
    }
    fn read_entries(&mut self, header: &Header, block_bytes: u32) -> Result<Vec<u8>> {
        let count = header.entries_blocks(block_bytes);
        let mut bytes = Vec::with_capacity(count as usize * block_bytes as usize);
        for i in 0..count {
            bytes.extend(self.read_one(header.entries_at + i as u64)?);
        }
        Ok(bytes)
    }
    /// Seal the immutable read fence from this instance's newly validated GPT.
    /// The only names admitted are OS filesystem slots, never calibration or
    /// boot partitions. No writable path exists and this fence is never reset.
    pub(crate) fn seal_os_readonly(&mut self, name: crate::phone_block::OsPartition) -> Result<crate::safety::View> {
        if self.read_fence.is_some() { return Err(Error::Refused(Refusal::Gate)); }
        let report = self.read_gpt_lun0()?;
        if report.partitions.iter().any(|p| crate::safety::forbids_lun(&p.name)) {
            return Err(Error::Refused(Refusal::Gate));
        }
        let mut matches = report.partitions.iter().filter(|p| p.name == name.name());
        let part = matches.next().ok_or(Error::Refused(Refusal::Gate))?;
        if matches.next().is_some() { return Err(Error::Refused(Refusal::Gate)); }
        let end = part.last.checked_add(1).ok_or(Error::OutOfRange)?;
        self.read_fence = Some((part.first,end));
        Ok(crate::safety::View { lun:0, first:part.first, blocks:end-part.first,
            block_size:report.identification.block_bytes, writable:false })
    }
    /// READ10 of primary/backup GPT metadata only, after exact Unit0 identity.
    /// Both headers and both entry arrays must pass CRC/location/overlap checks.
    /// This never selects a writable area or sends a data-changing command.
    pub fn read_gpt_lun0(&mut self) -> Result<GptReport> {
        if self.lun != MetadataLun::Os { return Err(Error::Refused(Refusal::Gate)); }
        self.read_metadata_gpt()
    }
    pub fn read_os_identities(&mut self) -> Result<OsIdentityReport> {
        if self.lun != MetadataLun::Os || self.read_fence.is_some() {
            return Err(Error::Refused(Refusal::Gate));
        }
        let (table, entries) = self.read_metadata_gpt_entries()?;
        let mut candidates = Vec::new();
        for name in ["system_a", "odm_a"] {
            let mut named = table.partitions.iter().filter(|p| p.name == name);
            let partition = named.next().ok_or(Error::Refused(Refusal::NotInGpt(name.into())))?;
            if named.next().is_some() { return Err(Error::Refused(Refusal::AmbiguousName(name.into()))); }
            // Match raw same-index entries to the CRC-validated parser result.
            let mut found = None;
            for (index, entry) in entries[..table.header.entry_count as usize * gpt::ENTRY_BYTES as usize].chunks_exact(gpt::ENTRY_BYTES as usize).enumerate() {
                if entry[..16].iter().all(|&b| b == 0) { continue; }
                let first = u64::from_le_bytes(entry[32..40].try_into().unwrap());
                let last = u64::from_le_bytes(entry[40..48].try_into().unwrap());
                if first == partition.first && last == partition.last {
                    found = Some(OsEntryIdentity { index: index as u32 + 1, partition: partition.clone(), identity: PartitionIdentity {
                        kind: entry[..16].try_into().unwrap(), unique: entry[16..32].try_into().unwrap(),
                        attributes: u64::from_le_bytes(entry[48..56].try_into().unwrap()),
                    }});
                }
            }
            candidates.push(found.ok_or(Error::Malformed)?);
        }
        Ok(OsIdentityReport { table, header_crcs: self.header_crcs.ok_or(Error::Malformed)?, candidates })
    }
    fn read_metadata_gpt(&mut self) -> Result<GptReport> {
        self.read_metadata_gpt_entries().map(|(report, _)| report)
    }
    fn read_metadata_gpt_entries(&mut self) -> Result<(GptReport, Vec<u8>)> {
        self.read_metadata_gpt_entries_checked(false)
    }
    fn read_metadata_gpt_entries_checked(&mut self, snapshot: bool) -> Result<(GptReport, Vec<u8>)> {
        self.header_crcs = None;
        if snapshot && self.lun != MetadataLun::Modem { return Err(Error::Refused(Refusal::Gate)); }
        let id = self.identified.ok_or(Error::Refused(Refusal::Gate))?;
        let bad = |e| Error::Refused(Refusal::BadGpt(e));
        let primary_bytes = self.read_one(1)?;
        let primary = gpt::parse_header(&primary_bytes, 1, id.blocks, id.block_bytes).map_err(bad)?;
        if snapshot { nv_snapshot::check_header(&primary)?; }
        let last = id.blocks.checked_sub(1).ok_or(Error::OutOfRange)?;
        let backup_bytes = self.read_one(last)?;
        let backup = gpt::parse_header(&backup_bytes, last, id.blocks, id.block_bytes).map_err(bad)?;
        if snapshot { nv_snapshot::check_header(&backup)?; }
        gpt::check_copies(&primary, &backup, id.blocks).map_err(bad)?;
        let entries = self.read_entries(&primary, id.block_bytes)?;
        let partitions = gpt::parse_entries(&entries, &primary).map_err(bad)?;
        let other = self.read_entries(&backup, id.block_bytes)?;
        gpt::parse_entries(&other, &backup).map_err(bad)?;
        let length = primary.entry_count as usize * gpt::ENTRY_BYTES as usize;
        if entries[..length] != other[..length] {
            return Err(bad(gpt::GptError::BackupMismatch));
        }
        self.header_crcs = Some([u32::from_le_bytes(primary_bytes[16..20].try_into().unwrap()), u32::from_le_bytes(backup_bytes[16..20].try_into().unwrap())]);
        Ok((GptReport { identification: id, header: primary, partitions }, entries))
    }
    /// Stops only this admitted transfer engine; task engine was never started.
    /// Unknown completion never earns a stop/cleanup success or a fresh retry.
    pub fn finish(&mut self) -> Result<()> {
        self.healthy()?;
        if self.hci.read(reg::UTRLDBR) != 0 {
            return self.fail(Error::NotRunning);
        }
        self.hci.write(reg::UTRLRSR, 0);
        let end = self.hci.deadline(100);
        for _ in 0..1_000_000 {
            if self.hci.read(reg::UTRLRSR) == 0
                && self.hci.read(reg::UTMRLRSR) == 0
                && self.hci.read(reg::UTRLDBR) == 0
                && self.hci.read(reg::UTMRLDBR) == 0
            {
                self.started = false;
                return Ok(());
            }
            if self.hci.expired(end) || self.hci.expired(self.deadline) {
                return self.fail(Error::Timeout);
            }
            self.hci.pause();
        }
        self.fail(Error::Timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{self, Bus, Event, Fault, Match, Rig};
    use std::{cell::RefCell, rc::Rc};
    struct Audit {
        bus: Bus,
        access: Rc<RefCell<Vec<(bool, usize, u32)>>>,
    }
    impl Hardware for Audit {
        fn read32(&self, o: usize) -> u32 {
            let v = self.bus.read32(o);
            self.access.borrow_mut().push((false, o, v));
            v
        }
        fn write32(&mut self, o: usize, v: u32) {
            self.access.borrow_mut().push((true, o, v));
            self.bus.write32(o, v)
        }
        fn deadline(&self, ms: u64) -> u64 {
            self.bus.deadline(ms)
        }
        fn expired(&self, d: u64) -> bool {
            self.bus.expired(d)
        }
        fn pause(&mut self) {
            self.bus.pause()
        }
        fn delay_us(&mut self, us: u32) {
            self.bus.delay_us(us)
        }
    }
    fn rig() -> Rig {
        let r = Rig::phone();
        r.bring_up().unwrap().into_parts();
        let mut h = r.hci();
        h.write(reg::UTRLRSR, 0);
        h.write(reg::UTMRLRSR, 0);
        {
            let mut f = r.fake.borrow_mut();
            f.capabilities = 0x1587031f;
            f.hcs = 0x10f;
            f.is = 0x400;
            f.vendor.insert(reg::VERSION, 0x210);
            f.log.clear();
            f.trace.borrow_mut().clear();
        }
        r
    }
    fn attach(
        r: &Rig,
    ) -> (
        Probe<Audit, fake::Shared>,
        Rc<RefCell<Vec<(bool, usize, u32)>>>,
    ) {
        let access = Rc::new(RefCell::new(Vec::new()));
        let h = Hci::new(Audit {
            bus: Bus(r.fake.clone()),
            access: access.clone(),
        });
        (Probe::attach(h, r.control.clone()).unwrap(), access)
    }
    #[test]
    fn exact_metadata_only_scope_and_no_reset_clear_or_block_io() {
        let r = rig();
        let (mut p, access) = attach(&r);
        let v = p.identify_lun0().unwrap();
        assert_eq!((v.blocks, v.block_bytes), (256, 4096));
        p.finish().unwrap();
        let log = &r.fake.borrow().log;
        for e in log {
            match e {
                Event::Nop => {}
                Event::Query {
                    function,
                    opcode,
                    idn,
                    index,
                } => {
                    assert_eq!(*function, upiu::QUERY_READ);
                    assert_eq!(*index, 0);
                    assert!(
                        (*opcode == upiu::OP_READ_FLAG && *idn == upiu::FLAG_DEVICE_INIT)
                            || (*opcode == upiu::OP_READ_DESCRIPTOR
                                && *idn == upiu::DESCRIPTOR_UNIT)
                    );
                }
                Event::Scsi { lun, opcode, .. } => {
                    assert_eq!(*lun, 0);
                    assert!(
                        [
                            scsi::TEST_UNIT_READY,
                            scsi::REQUEST_SENSE,
                            scsi::INQUIRY,
                            scsi::READ_CAPACITY_10
                        ]
                        .contains(opcode)
                    );
                }
            }
        }
        for &(write, o, _) in access.borrow().iter() {
            assert!(
                ![
                    reg::HCE,
                    reg::IS,
                    reg::UICCMD,
                    reg::UCMDARG1,
                    reg::UCMDARG2,
                    reg::UCMDARG3,
                    reg::UTRLCLR
                ]
                .contains(&o)
                    || !write
            );
            assert!(![reg::UECPA, reg::UECDL, reg::UECN, reg::UECT, reg::UECDME].contains(&o));
        }
        assert_eq!(r.fake.borrow().is & 0x400, 0x400);
        r.assert_clean();
    }
    fn os_identity_rig() -> Rig {
        let r=rig();r.fake.borrow_mut().luns.insert(0,fake::Lu::new(4096,256).with_table(&[
            ("persist",6,25),("system_a",26,85),("system_b",86,145),("odm_a",146,169),("odm_b",170,199),("userdata",200,249),
        ]));r
    }
    #[test]
    fn os_identity_reads_only_both_gpt_copies_and_returns_raw_same_entry_ids() {
        let r=os_identity_rig();let before=r.fake.borrow().luns[&0].data.clone();
        let (mut p,_)=attach(&r);let doors=r.fake.borrow().doorbells;
        assert_eq!(p.read_os_identities(),Err(Error::Refused(Refusal::Gate)));assert_eq!(r.fake.borrow().doorbells,doors);
        p.identify_lun0().unwrap();let report=p.read_os_identities().unwrap();
        assert_eq!(report.candidates.len(),2);
        for(c,(index,name,first,last))in report.candidates.iter().zip([(2,"system_a",26,85),(4,"odm_a",146,169)]){
            assert_eq!((c.index,c.partition.name.as_str(),c.partition.first,c.partition.last),(index,name,first,last));
            let at=2*4096+(index as usize-1)*128;
            assert_eq!(&c.identity.kind[..],&before[at..at+16]);assert_eq!(&c.identity.unique[..],&before[at+16..at+32]);
        }
        assert_eq!(report.header_crcs,[u32::from_le_bytes(before[4096+16..4096+20].try_into().unwrap()),u32::from_le_bytes(before[255*4096+16..255*4096+20].try_into().unwrap())]);
        assert_eq!(reads(&r),[1,255,2,3,4,5,251,252,253,254].map(|b|(0,b,1)));
        for e in &r.fake.borrow().log{if let Event::Scsi{lun,opcode,..}=e{assert_eq!(*lun,0);assert!([scsi::TEST_UNIT_READY,scsi::INQUIRY,scsi::READ_CAPACITY_10,scsi::REQUEST_SENSE,scsi::READ_10].contains(opcode));}}
        p.finish().unwrap();assert_eq!(r.fake.borrow().luns[&0].data,before);r.assert_clean();
    }
    #[test]
    fn os_identity_backup_failure_never_publishes_cached_header_or_payload() {
        let r=os_identity_rig();let(mut p,_)=attach(&r);p.identify_lun0().unwrap();p.read_os_identities().unwrap();assert!(p.header_crcs.is_some());
        r.fake.borrow_mut().luns.get_mut(&0).unwrap().data[255*4096+16]^=1;
        assert_eq!(p.read_os_identities(),Err(Error::Refused(Refusal::BadGpt(gpt::GptError::HeaderCrc))));assert!(p.header_crcs.is_none());
        assert_eq!(&reads(&r)[10..],&[(0,1,1),(0,255,1)]);p.finish().unwrap();r.assert_clean();
    }
    #[test]
    fn os_identity_missing_or_duplicate_candidate_and_other_lun_refuse() {
        for parts in [vec![("system_a",6,25),("system_a",26,45),("odm_a",46,65)],vec![("system_a",6,25),("odm_b",26,45)]]{
            let r=rig();r.fake.borrow_mut().luns.insert(0,fake::Lu::new(4096,256).with_table(&parts));let(mut p,_)=attach(&r);p.identify_lun0().unwrap();
            assert!(p.read_os_identities().is_err());assert!(reads(&r).iter().all(|&(l,b,n)|l==0&&n==1&&(b<=5||b>=251)));p.finish().unwrap();r.assert_clean();
        }
        let r=nv_rig();let mut p=nv_attach(&r);let doors=r.fake.borrow().doorbells;assert_eq!(p.0.read_os_identities(),Err(Error::Refused(Refusal::Gate)));assert_eq!(r.fake.borrow().doorbells,doors);p.finish().unwrap();
    }
    #[test]
    fn os_identity_unknown_read_completion_is_terminal_without_retry() {
        let r=os_identity_rig();let(mut p,_)=attach(&r);p.identify_lun0().unwrap();r.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10),Fault::Hang);
        assert_eq!(p.read_os_identities(),Err(Error::Timeout));let doors=r.fake.borrow().doorbells;
        assert_eq!(p.read_os_identities(),Err(Error::Poisoned));assert_eq!(p.finish(),Err(Error::Poisoned));assert_eq!(r.fake.borrow().doorbells,doors);assert!(p.header_crcs.is_none());
    }
    #[test]
    fn boot_lun0_marking_refuses_before_scsi() {
        let r = rig();
        r.fake.borrow_mut().luns.get_mut(&0).unwrap().boot_lun = 1;
        let (mut p, _) = attach(&r);
        assert_eq!(p.identify_lun0(), Err(Error::Refused(Refusal::BootLun(0))));
        assert!(
            !r.fake
                .borrow()
                .log
                .iter()
                .any(|e| matches!(e, Event::Scsi { .. }))
        );
        p.finish().unwrap();
    }
    #[test]
    fn uncertain_timeout_never_clears_retries_or_stops_the_dma_engine() {
        let r = rig();
        r.fake.borrow_mut().inject(Match::Nop, Fault::Hang);
        let (mut p, access) = attach(&r);
        assert_eq!(p.identify_lun0(), Err(Error::Timeout));
        assert!(p.uncertain());
        let before = access.borrow().iter().filter(|a| a.0).count();
        assert_eq!(p.finish(), Err(Error::Poisoned));
        assert_eq!(p.identify_lun0(), Err(Error::Poisoned));
        assert_eq!(before, access.borrow().iter().filter(|a| a.0).count());
        assert_eq!(r.fake.borrow().doorbells, 4); // three startup requests precede trace reset
    }
    #[test]
    fn exact_handoff_rejected_before_control_mmio_writes() {
        let r = rig();
        r.fake.borrow_mut().hcs = 0xf;
        let access = Rc::new(RefCell::new(Vec::new()));
        let h = Hci::new(Audit {
            bus: Bus(r.fake.clone()),
            access: access.clone(),
        });
        assert!(Probe::attach(h, r.control.clone()).is_err());
        assert!(!access.borrow().iter().any(|a| a.0));
    }
    #[test]
    fn uic_error_is_terminal_without_clear_on_read_registers() {
        let r = rig();
        r.fake.borrow_mut().inject(Match::Nop, Fault::Uic(0, 0));
        let (mut p, access) = attach(&r);
        assert_eq!(p.identify_lun0(), Err(Error::Fatal(is::UE)));
        assert!(p.uncertain());
        assert!(
            !access.borrow().iter().any(|a| [
                reg::UECPA,
                reg::UECDL,
                reg::UECN,
                reg::UECT,
                reg::UECDME
            ]
            .contains(&a.1))
        );
    }
    fn reads(r: &Rig) -> Vec<(u8, u64, u32)> {
        r.fake.borrow().log.iter().filter_map(|event| match event {
            Event::Scsi { lun, opcode: scsi::READ_10, lba, count } => Some((*lun, *lba, *count)),
            _ => None,
        }).collect()
    }
    #[test]
    fn gpt_read_requires_matched_nonboot_identity_and_never_changes_media() {
        let r = rig();
        let before: Vec<_> = r.fake.borrow().luns.iter().map(|(&lun, unit)| (lun, unit.data.clone())).collect();
        let (mut p, access) = attach(&r);
        let doors = r.fake.borrow().doorbells;
        assert_eq!(p.read_gpt_lun0(), Err(Error::Refused(Refusal::Gate)));
        assert_eq!(r.fake.borrow().doorbells, doors);
        p.identify_lun0().unwrap();
        let report = p.read_gpt_lun0().unwrap();
        assert_eq!(report.partitions.iter().find(|p| p.name == "userdata").map(|p| (p.first,p.last)), Some((30,199)));
        assert_eq!(reads(&r), [1,255,2,3,4,5,251,252,253,254].map(|lba| (0,lba,1)));
        assert!(p.pending_read.is_none());
        p.finish().unwrap();
        for (lun, bytes) in before { assert_eq!(r.fake.borrow().luns[&lun].data, bytes); }
        for event in &r.fake.borrow().log { if let Event::Scsi { opcode, .. } = event { assert_ne!(*opcode,scsi::WRITE_10); } }
        assert!(!access.borrow().iter().any(|&(write,o,_)| write && [reg::HCE,reg::IS,reg::UTRLCLR,reg::UICCMD].contains(&o)));
        r.assert_clean();
    }
    #[test]
    fn bad_primary_or_backup_gpt_header_refuses_before_entry_reads() {
        for block in [1,255] {
            let r = rig();
            r.fake.borrow_mut().luns.get_mut(&0).unwrap().data[block*4096+16] ^= 1;
            let (mut p, _) = attach(&r);
            p.identify_lun0().unwrap();
            assert_eq!(p.read_gpt_lun0(), Err(Error::Refused(Refusal::BadGpt(gpt::GptError::HeaderCrc))));
            assert_eq!(reads(&r).len(), if block==1 {1} else {2});
            p.finish().unwrap();
        }
    }
    #[test]
    fn either_entry_crc_failure_refuses_without_any_data_write() {
        for block in [2,251] {
            let r = rig();
            r.fake.borrow_mut().luns.get_mut(&0).unwrap().data[block*4096] ^= 1;
            let (mut p, _) = attach(&r);
            p.identify_lun0().unwrap();
            assert_eq!(p.read_gpt_lun0(), Err(Error::Refused(Refusal::BadGpt(gpt::GptError::EntriesCrc))));
            assert_eq!(reads(&r).len(), if block==2 {6} else {10});
            p.finish().unwrap();
        }
    }
    #[test]
    fn read_timeout_retains_dma_no_retry_stop_or_clear() {
        let r = rig();
        let (mut p, access) = attach(&r);
        p.identify_lun0().unwrap();
        let doors = r.fake.borrow().doorbells;
        r.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10), Fault::Hang);
        assert_eq!(p.read_gpt_lun0(),Err(Error::Timeout));
        assert!(p.pending_read.is_none());
        let before = access.borrow().iter().filter(|a|a.0).count();
        assert_eq!(p.finish(),Err(Error::Poisoned));
        assert_eq!(p.read_gpt_lun0(),Err(Error::Poisoned));
        assert_eq!(before,access.borrow().iter().filter(|a|a.0).count());
        assert_eq!(r.fake.borrow().doorbells, doors + 1);
    }
    #[test]
    fn identity_never_opens_an_arbitrary_or_write_cdb() {
        let r = rig();
        let (mut p, _) = attach(&r);
        p.identify_lun0().unwrap();
        let doors = r.fake.borrow().doorbells;
        for opcode in [scsi::READ_10,scsi::WRITE_10] {
            assert_eq!(p.scsi_raw(&scsi::read_write_10(opcode,30,1).unwrap(),4096),Err(Error::Refused(Refusal::Gate)));
        }
        assert_eq!(p.read_one(256),Err(Error::OutOfRange));
        assert_eq!(r.fake.borrow().doorbells,doors);
        p.finish().unwrap();
    }
    #[test]
    fn gpt_reads_need_actual_post_dma_cache_invalidation() {
        let r = rig();
        let (mut p, _) = attach(&r);
        p.identify_lun0().unwrap();
        r.control.skip_invalidate(SMALL,SMALL_BYTES);
        assert!(p.read_gpt_lun0().is_err());
        assert_eq!(reads(&r).len(),1);
    }

    #[derive(Clone)]
    struct CpuTestWindow(Rc<RefCell<Vec<u8>>>);
    impl crate::phone_block::Window for CpuTestWindow {
        fn len(&self)->usize {self.0.borrow().len()}
        fn write(&self,o:usize,b:&[u8]) {self.0.borrow_mut()[o..o+b.len()].copy_from_slice(b)}
    }
    fn os_rig()->Rig {
        let r=rig();
        crate::gpt::image::write(&mut r.fake.borrow_mut().luns.get_mut(&0).unwrap().data,4096,
            &[("system_a",6,26),("odm_a",27,250)]);
        r
    }
    fn cpu_window()->CpuTestWindow {CpuTestWindow(Rc::new(RefCell::new(alloc::vec![0xa5;65536])))}
    fn nv_rig() -> Rig {
        let r = rig();
        r.fake.borrow_mut().luns.insert(5, fake::Lu::new(4096,256).with_table(&[
            ("modemst1",6,59),("modemst2",60,119),("fsg",120,179),("fsc",180,199),
        ]));
        r
    }
    fn nv_attach(r: &Rig) -> NvInventory<Bus,fake::Shared> {
        NvInventory::attach(r.hci(),r.control.clone()).unwrap()
    }
    #[test]
    fn nv_inventory_is_fixed_lun5_gpt_only_and_preserves_all_media() {
        let r=nv_rig();
        let before:Vec<_>=r.fake.borrow().luns.iter().map(|(&n,v)|(n,v.data.clone())).collect();
        let mut p=nv_attach(&r);let doors=r.fake.borrow().doorbells;
        assert_eq!(p.read_gpt(),Err(Error::Refused(Refusal::Gate)));
        assert_eq!(p.0.identify_lun0(),Err(Error::Refused(Refusal::Gate)));
        assert_eq!(p.0.read_gpt_lun0(),Err(Error::Refused(Refusal::Gate)));
        assert_eq!(r.fake.borrow().doorbells,doors);
        p.identify().unwrap();let report=p.read_gpt().unwrap();
        assert_eq!(report.table.partitions.len(),4);
        assert_eq!(report.identities.len(),4);
        assert_eq!(report.identities[0].kind[0],0xaf);
        assert_eq!(report.identities[0].unique[0],1);
        assert_eq!(report.identities[3].unique[0],4);
        assert_eq!(report.identities[0].attributes,0);
        assert_eq!(reads(&r),[1,255,2,3,4,5,251,252,253,254].map(|b|(5,b,1)));
        for e in &r.fake.borrow().log {
            match e {
                Event::Query{opcode,idn,index,..} => assert_eq!(*index,if *opcode==upiu::OP_READ_DESCRIPTOR&&*idn==upiu::DESCRIPTOR_UNIT{5}else{0}),
                Event::Scsi{lun,opcode,..} => {assert_eq!(*lun,5);assert!([scsi::TEST_UNIT_READY,scsi::REQUEST_SENSE,scsi::INQUIRY,scsi::READ_CAPACITY_10,scsi::READ_10].contains(opcode));},
                Event::Nop => {},
            }
        }
        let doors=r.fake.borrow().doorbells;
        assert!(matches!(p.0.seal_os_readonly(crate::phone_block::OsPartition::SystemA),Err(Error::Refused(Refusal::Gate))));
        assert_eq!(p.0.scsi_raw(&scsi::read_write_10(scsi::WRITE_10,6,1).unwrap(),4096),Err(Error::Refused(Refusal::Gate)));
        assert_eq!(r.fake.borrow().doorbells,doors);
        p.finish().unwrap();
        for (n,data) in before {assert_eq!(r.fake.borrow().luns[&n].data,data);}
        r.assert_clean();
    }
    #[test]
    fn nv_inventory_refuses_boot_unit_before_any_scsi_command() {
        let r=nv_rig();r.fake.borrow_mut().luns.get_mut(&5).unwrap().boot_lun=2;
        let mut p=nv_attach(&r);
        assert_eq!(p.identify(),Err(Error::Refused(Refusal::BootLun(5))));
        assert!(!r.fake.borrow().log.iter().any(|e|matches!(e,Event::Scsi{..})));
        p.finish().unwrap();r.assert_clean();
    }
    #[test]
    fn nv_inventory_refuses_bad_backup_before_any_partition_payload() {
        let r=nv_rig();r.fake.borrow_mut().luns.get_mut(&5).unwrap().data[255*4096+16]^=1;
        let mut p=nv_attach(&r);p.identify().unwrap();
        assert_eq!(p.read_gpt(),Err(Error::Refused(Refusal::BadGpt(gpt::GptError::HeaderCrc))));
        assert_eq!(reads(&r),[(5,1,1),(5,255,1)]);
        p.finish().unwrap();r.assert_clean();
    }
    #[test]
    fn nv_inventory_timeout_is_terminal_without_retry_or_dma_stop() {
        let r=nv_rig();let mut p=nv_attach(&r);p.identify().unwrap();
        let before=r.fake.borrow().doorbells;
        r.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10),Fault::Hang);
        assert_eq!(p.read_gpt(),Err(Error::Timeout));
        let doors=r.fake.borrow().doorbells;
        assert_eq!(doors,before+1);
        let mut request=[0;32];r.control.read(UCD,&mut request);
        assert_eq!((request[2],request[16]),(5,scsi::READ_10));
        assert_eq!(&request[18..22],&1u32.to_be_bytes());
        assert_eq!(p.read_gpt(),Err(Error::Poisoned));
        assert_eq!(p.finish(),Err(Error::Poisoned));
        assert_eq!(r.fake.borrow().doorbells,doors);
    }
    #[test]
    fn readonly_os_view_offsets_and_last_partial_window_stay_within_both_fences() {
        use crate::{block::BlockDevice,phone_block::{PhoneDisk,OsPartition}};
        let r=os_rig();let (mut p,_)=attach(&r);p.identify_lun0().unwrap();
        let w=cpu_window();let mut disk=PhoneDisk::open(p,w.clone(),OsPartition::SystemA).ok().unwrap();
        assert_eq!((disk.view().first,disk.view().blocks,disk.view().writable),(6,21,false));
        assert!(w.0.borrow().iter().all(|b|*b==0));
        disk.read(2,3).unwrap();
        assert_eq!(w.0.borrow()[..3*4096],r.fake.borrow().luns[&0].data[8*4096..11*4096]);
        disk.read(16,5).unwrap();
        assert_eq!(w.0.borrow()[..5*4096],r.fake.borrow().luns[&0].data[22*4096..27*4096]);
        let doors=r.fake.borrow().doorbells;
        for (lba,count) in [(0,0),(0,17),(16,6),(20,2),(21,1),(u64::MAX,1),(u64::MAX, u32::MAX)] {
            assert_eq!(disk.read(lba,count),Err(Error::OutOfRange));
        }
        assert_eq!(r.fake.borrow().doorbells,doors);disk.stop().unwrap();
    }
    #[test]
    fn readonly_wire_writes_flush_and_short_requests_never_submit_commands() {
        use crate::{block::Server,phone_block::{PhoneDisk,OsPartition}};
        let r=os_rig();let (mut p,_)=attach(&r);p.identify_lun0().unwrap();
        let mut disk=PhoneDisk::open(p,cpu_window(),OsPartition::SystemA).ok().unwrap();
        let mut server=Server::new();let mut request=[0;16];
        let info=server.serve(&mut disk,&request,1);
        assert!(info.window());assert_eq!(u32::from_le_bytes(info.as_bytes()[8..12].try_into().unwrap()),4096);
        assert!(!server.serve(&mut disk,&request,1).window());
        let doors=r.fake.borrow().doorbells;
        request[0]=2;request[9..13].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(i64::from_le_bytes(server.serve(&mut disk,&request,13).as_bytes().try_into().unwrap()),-30);
        request[0]=3;
        assert_eq!(server.serve(&mut disk,&request,1).as_bytes(),&0i64.to_le_bytes());
        request[0]=1;
        for length in [0,1,12,14,16,17] {assert_eq!(server.serve(&mut disk,&request,length).as_bytes(),&(-22i64).to_le_bytes());}
        assert_eq!(r.fake.borrow().doorbells,doors);disk.stop().unwrap();
    }
    #[test]
    fn short_cpu_window_is_rejected_before_gpt_reads_and_os_names_are_fixed() {
        use crate::phone_block::{PhoneDisk,OsPartition};
        for name in ["userdata","persist","boot_a","system","/system_a","system_a ","SYSTEM_A"] {assert!(OsPartition::parse(name).is_err());}
        let r=os_rig();let (mut p,_)=attach(&r);p.identify_lun0().unwrap();let doors=r.fake.borrow().doorbells;
        let w=CpuTestWindow(Rc::new(RefCell::new(alloc::vec![0;65535])));
        let (mut p,e)=PhoneDisk::open(p,w,OsPartition::SystemA).err().unwrap();
        assert_eq!(e,Error::BadMemory);assert_eq!(r.fake.borrow().doorbells,doors);p.finish().unwrap();
    }
    const ACTIVE: u64 = 1 << 50;
    /// LUN 4 as the phones have it: bootloader-level firmware beside the A/B
    /// boot and modem partitions.
    fn firmware_rig(boot_a: u64, boot_b: u64) -> Rig {
        let r = rig();
        r.fake.borrow_mut().luns.insert(FIRMWARE_LUN, fake::Lu::new(4096, 128).with_attributed_table(&[
            ("abl_a", 6, 9, 0), ("tz_a", 10, 13, 0), ("boot_a", 14, 23, boot_a), ("boot_b", 24, 33, boot_b),
            ("modem_a", 34, 73, 0), ("modem_b", 74, 113, 0),
        ]));
        r
    }
    fn lun4_reads(r: &Rig) -> Vec<u64> {
        reads(r).into_iter().map(|(lun, lba, count)| { assert_eq!((lun, count), (FIRMWARE_LUN, 1)); lba }).collect()
    }
    #[test]
    fn modem_firmware_reads_the_active_slots_partition_and_nothing_else() {
        use crate::modem_fat::Bytes;
        for (boot_a, boot_b, slot, first) in [(ACTIVE, 0, 'a', 34u64), (0, ACTIVE | 1 << 54, 'b', 74)] {
            let r = firmware_rig(boot_a, boot_b);
            let before = r.fake.borrow().luns[&FIRMWARE_LUN].data.clone();
            let mut m = ModemFirmware::open(r.hci(), r.control.clone()).unwrap();
            assert_eq!((m.slot(), m.len()), (slot, 40 * 4096));
            let gpt = lun4_reads(&r);
            let mut out = alloc::vec![0u8; 3 * 4096 + 100];
            m.read(4096 - 50, &mut out).unwrap();
            assert_eq!(out[..], before[(first as usize * 4096 + 4096 - 50)..][..out.len()]);
            assert_eq!(m.read(m.len() - 10, &mut [0u8; 11]), Err(crate::modem_fat::FatError::Range));
            // Every other block of LUN 4 - its GPT, abl, tz, boot, the other slot - is now refused.
            for lba in (0..128u64).filter(|b| !(first..first + 40).contains(b)) {
                assert_eq!(m.probe.read_one(lba), Err(Error::OutOfRange), "LUN 4 block {lba}");
            }
            let data_reads: Vec<u64> = lun4_reads(&r)[gpt.len()..].to_vec();
            assert!(data_reads.iter().all(|b| (first..first + 40).contains(b)), "{data_reads:?}");
            m.finish().unwrap();
            assert_eq!(r.fake.borrow().luns[&FIRMWARE_LUN].data, before, "nothing on LUN 4 changed");
            for e in &r.fake.borrow().log {
                if let Event::Scsi { lun, opcode, .. } = e {
                    assert_eq!(*lun, FIRMWARE_LUN);
                    assert!([scsi::TEST_UNIT_READY, scsi::REQUEST_SENSE, scsi::INQUIRY, scsi::READ_CAPACITY_10, scsi::READ_10].contains(opcode));
                }
            }
            r.assert_clean();
        }
    }
    #[test]
    fn modem_firmware_can_issue_no_write_unmap_format_or_other_command() {
        let r = firmware_rig(ACTIVE, 0);
        let mut m = ModemFirmware::open(r.hci(), r.control.clone()).unwrap();
        let doors = r.fake.borrow().doorbells;
        let mut cdbs = alloc::vec![
            scsi::read_write_10(scsi::WRITE_10, 40, 1).unwrap(),
            scsi::read_write_10(scsi::READ_10, 40, 1).unwrap(), // not the pending read
        ];
        // UNMAP, FORMAT UNIT, SYNCHRONIZE CACHE, WRITE SAME, WRITE(16), START STOP UNIT, SECURITY OUT.
        for opcode in [0x42u8, 0x04, scsi::SYNCHRONIZE_CACHE_10, 0x41, 0x8a, 0x1b, 0xb5] {
            let mut cdb = [0u8; 16];
            cdb[0] = opcode;
            cdbs.push(cdb);
        }
        for cdb in cdbs {
            for bytes in [0usize, 4096] {
                assert_eq!(m.probe.scsi_raw(&cdb, bytes), Err(Error::Refused(Refusal::Gate)), "{:#x}", cdb[0]);
            }
        }
        assert_eq!(m.probe.query(upiu::OP_SET_FLAG, upiu::FLAG_DEVICE_INIT, 0), Err(Error::Refused(Refusal::Gate)));
        assert_eq!(r.fake.borrow().doorbells, doors, "nothing reached the controller");
        m.finish().unwrap();
    }
    #[test]
    fn modem_firmware_refuses_without_exactly_one_active_slot() {
        for (a, b) in [(0, 0), (ACTIVE, ACTIVE)] {
            let r = firmware_rig(a, b);
            assert!(matches!(ModemFirmware::open(r.hci(), r.control.clone()), Err(Error::Refused(Refusal::Gate))));
        }
    }
    /// After a refusal the transfer list is stopped: the next probe attaches,
    /// which it cannot while a list still runs over freed memory.
    fn assert_stopped_and_reopens(r: &Rig) {
        assert_eq!(r.hci().read(reg::UTRLRSR), 0, "the refused probe stopped its list");
        r.assert_clean();
        let mut again = Probe::attach(r.hci(), r.control.clone()).expect("a later probe attaches");
        again.finish().unwrap();
    }
    #[test]
    fn a_refused_open_stops_its_probe() {
        let r = firmware_rig(0, 0);
        assert!(ModemFirmware::open(r.hci(), r.control.clone()).is_err());
        assert_stopped_and_reopens(&r);
    }
    #[test]
    fn a_duplicated_boot_partition_is_refused_and_the_probe_stopped() {
        let r = rig();
        r.fake.borrow_mut().luns.insert(FIRMWARE_LUN, fake::Lu::new(4096, 128).with_attributed_table(&[
            ("boot_a", 14, 23, ACTIVE), ("boot_b", 24, 33, 0), ("boot_a", 114, 115, 0),
            ("modem_a", 34, 73, 0), ("modem_b", 74, 113, 0),
        ]));
        assert!(matches!(ModemFirmware::open(r.hci(), r.control.clone()), Err(Error::Refused(Refusal::Gate))));
        assert_stopped_and_reopens(&r);
    }
    #[test]
    fn a_lun4_backup_entry_array_with_a_bad_crc_is_refused_and_the_probe_stopped() {
        let r = firmware_rig(ACTIVE, 0);
        // Change one byte of the backup entry array (it sits just before the last block); its CRC no longer holds.
        {
            let mut f = r.fake.borrow_mut();
            let lu = f.luns.get_mut(&FIRMWARE_LUN).unwrap();
            let at = (128 - 1 - 4) * 4096 + 56;
            lu.data[at] ^= 1;
        }
        assert_eq!(
            ModemFirmware::open(r.hci(), r.control.clone()).err(),
            Some(Error::Refused(Refusal::BadGpt(gpt::GptError::EntriesCrc)))
        );
        assert_stopped_and_reopens(&r);
    }
    #[test]
    fn two_valid_lun4_gpt_copies_that_disagree_are_refused_and_the_probe_stopped() {
        let r = firmware_rig(ACTIVE, 0);
        // A backup that is sound on its own - entry array and header CRCs recomputed - but names modem_a's first
        // block differently from the primary: only the comparison of the two copies can refuse it.
        {
            let mut f = r.fake.borrow_mut();
            let lu = f.luns.get_mut(&FIRMWARE_LUN).unwrap();
            let entries = (128 - 1 - 4) * 4096;
            let modem_a = entries + 4 * 128; // the fifth entry
            lu.data[modem_a + 32] ^= 1;
            let crc = gpt::crc32(&lu.data[entries..entries + 128 * 128]);
            let header = 127 * 4096;
            lu.data[header + 88..header + 92].copy_from_slice(&crc.to_le_bytes());
            gpt::image::reseal(&mut lu.data[header..header + 92]);
        }
        assert_eq!(
            ModemFirmware::open(r.hci(), r.control.clone()).err(),
            Some(Error::Refused(Refusal::BadGpt(gpt::GptError::BackupMismatch)))
        );
        assert_stopped_and_reopens(&r);
    }
    #[test]
    fn the_partition_read_is_the_one_the_storage_exception_names() {
        assert_eq!(FIRMWARE_LUN, crate::safety::MODEM_FIRMWARE_EXCEPTION.0);
        let r = firmware_rig(ACTIVE, 0);
        let m = ModemFirmware::open(r.hci(), r.control.clone()).unwrap();
        assert_eq!(m.probe.read_fence, Some((34, 74)), "modem_a, named from the exception's base and the slot");
        m.finish().unwrap();
    }
    #[test]
    fn sealed_os_partition_cannot_be_replaced_or_read_outside_its_lba_range() {
        use crate::phone_block::OsPartition;
        let r=os_rig();let (mut p,_)=attach(&r);p.identify_lun0().unwrap();
        p.seal_os_readonly(OsPartition::SystemA).unwrap();let doors=r.fake.borrow().doorbells;
        assert_eq!(p.seal_os_readonly(OsPartition::OdmA),Err(Error::Refused(Refusal::Gate)));
        for lba in [0,1,5,27,255] {assert_eq!(p.read_one(lba),Err(Error::OutOfRange));}
        assert_eq!(r.fake.borrow().doorbells,doors);p.finish().unwrap();
    }
    #[test]
    fn readonly_service_unknown_completion_keeps_lists_and_memory_until_reset() {
        use crate::{block::BlockDevice,phone_block::{PhoneDisk,OsPartition}};
        let r=os_rig();let (mut p,access)=attach(&r);p.identify_lun0().unwrap();
        let mut disk=PhoneDisk::open(p,cpu_window(),OsPartition::SystemA).ok().unwrap();
        r.fake.borrow_mut().inject(Match::Scsi(scsi::READ_10),Fault::Hang);
        assert_eq!(disk.read(0,1),Err(Error::Timeout));assert!(disk.uncertain());
        let ops=access.borrow().len();assert_eq!(disk.read(0,1),Err(Error::Poisoned));assert_eq!(disk.stop(),Err(Error::Poisoned));
        assert_eq!(access.borrow().len(),ops);
    }

}

#[cfg(test)]
mod refusal_tests {
    use super::*;
    use crate::fake::Rig;
    fn rig() -> Rig {
        let r = Rig::phone();
        r.bring_up().unwrap().into_parts();
        let mut h = r.hci();
        h.write(reg::UTRLRSR, 0);
        h.write(reg::UTMRLRSR, 0);
        {
            let mut f = r.fake.borrow_mut();
            f.capabilities = 0x1587031f;
            f.hcs = 0x10f;
            f.is = 0x400;
            f.vendor.insert(reg::VERSION, 0x210);
            f.log.clear();
        }
        r
    }
    #[test]
    fn no_write_query_block_read_or_write_can_reach_the_controller() {
        let r = rig();
        let mut p = Probe::attach(r.hci(), r.control.clone()).unwrap();
        let before = r.fake.borrow().doorbells;
        assert_eq!(
            p.query(upiu::OP_SET_FLAG, upiu::FLAG_DEVICE_INIT, 0),
            Err(Error::Refused(Refusal::Gate))
        );
        for opcode in [scsi::READ_10, scsi::WRITE_10] {
            assert_eq!(
                p.scsi_raw(&scsi::read_write_10(opcode, 0, 1).unwrap(), 4096),
                Err(Error::Refused(Refusal::Gate))
            );
        }
        let mut malformed = scsi::inquiry();
        malformed[1] = 1;
        assert_eq!(
            p.scsi_raw(&malformed, 36),
            Err(Error::Refused(Refusal::Gate))
        );
        assert_eq!(r.fake.borrow().doorbells, before);
        p.finish().unwrap();
    }
    #[test]
    fn geometry_must_match_the_unit_descriptor_before_success() {
        let r = rig();
        r.fake.borrow_mut().luns.get_mut(&0).unwrap().capacity_lie = Some(99);
        let mut p = Probe::attach(r.hci(), r.control.clone()).unwrap();
        assert_eq!(p.identify_lun0(), Err(Error::Refused(Refusal::Geometry)));
        p.finish().unwrap();
    }
    #[test]
    fn split_cache_views_detect_missing_small_response_invalidation() {
        let r = rig();
        let mut p = Probe::attach(r.hci(), r.control.clone()).unwrap();
        r.control.skip_invalidate(SMALL, SMALL_BYTES);
        assert!(p.identify_lun0().is_err());
    }
}
