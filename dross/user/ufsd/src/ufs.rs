//! UTP transfer requests through one slot, which is enough for a block protocol that serves one request at a time, and
//! bringing a device up over them. All DMA goes through `DmaMemory`: this works on a device that doesn't snoop the CPU's
//! caches. Every SCSI command passes `Gate` immediately before it reaches the controller, which reads back from the CDB
//! itself what is about to be sent; see safety.rs for how a gate gets opened.
use crate::hci::{Hardware, Hci, cap, hcs, is, reg};
use crate::scsi::{self, Cdb, Sense};
use crate::upiu::{self, Direction};
use crate::{Error, Refusal, Result};
use alloc::vec::Vec;
use dma_memory::{CACHE_LINE, DmaMemory};

// The control memory. Lists are 1 KiB aligned and the command descriptor 128 bytes, given a page-aligned start. Whatever
// the device writes has cache lines to itself. Native DMA synchronization
// rounds to 128 bytes: the sole active UTRD's neighboring slots are idle, and
// command, response, PRDT and small-data storage each have separate 128B units.
const UTRL: usize = 0;
const UTMRL: usize = 1024;
const LISTS_BYTES: usize = 2048;
const UCD: usize = 2048;
const RESPONSE_OFFSET: usize = 512;
const RESPONSE_BYTES: usize = 512;
const PRDT_OFFSET: usize = 1024;
const COMMAND_UPIU: usize = UCD;
const RESPONSE: usize = UCD + RESPONSE_OFFSET;
const PRDT: usize = UCD + PRDT_OFFSET;
/// Data for commands that aren't reads and writes, so a failed command never touches the client's window.
const SMALL: usize = 4096;
const SMALL_BYTES: usize = 512;

pub const CONTROL_BYTES: usize = 8192;
/// The window of the block protocol: the most one request moves.
pub const WINDOW_BYTES: usize = 1 << 20;

#[cfg(test)]
#[test]
fn native_sync_rounding_keeps_each_live_structure_in_its_own_ownership_unit() {
    let regions = [(UTRL, CACHE_LINE), (UTMRL, 1024), (COMMAND_UPIU, upiu::UPIU_BYTES),
                   (RESPONSE, RESPONSE_BYTES),
                   (PRDT, WINDOW_BYTES.div_ceil(upiu::PRD_MAX) * upiu::PRD_BYTES),
                   (SMALL, SMALL_BYTES)];
    let spans: Vec<_> = regions.iter().map(|&(offset, bytes)|
        crate::cache::range(offset, bytes, CONTROL_BYTES, false).unwrap()).collect();
    for (index, span) in spans.iter().enumerate() {
        for other in &spans[index+1..] {
            assert!(span.end <= other.start || other.end <= span.start,
                    "native cache synchronization overlaps another live UFS structure");
        }
    }
    assert_eq!(crate::cache::range(0, WINDOW_BYTES, WINDOW_BYTES, true), Some(0..WINDOW_BYTES));
}

/// The slot in use, and so a UPIU's task tag.
const SLOT_BIT: u32 = 1;
const TAG: u8 = 0;
const REPORT_LUNS_WLUN: u8 = 0x81;

const LINK_ATTEMPTS: u32 = 4;
const NOP_ATTEMPTS: u32 = 10;
const NOP_MS: u64 = 50;
const QUERY_ATTEMPTS: u32 = 3;
const QUERY_MS: u64 = 1500;
const DEVICE_INIT_MS: u64 = 1500;
const CLEAR_MS: u64 = 1000;
const READY_MS: u64 = 5000;
/// A device has this long to finish a command, so a stuck one fails a request instead of hanging its client.
const SCSI_MS: u64 = 30_000;

/// What a machine must do around the standard sequence: clocks, PHY, vendor registers. Each step gets the registers and
/// UIC commands, but no way to send a request. Link retries repeat the steps from `before_enable`.
pub trait Platform<H: Hardware> {
    /// Before the controller is enabled: resets and PHY.
    fn before_enable(&mut self, _hci: &mut Hci<H>) -> Result<()> {
        Ok(())
    }
    /// After it reads enabled: what UIC commands can confirm.
    fn after_enable(&mut self, _hci: &mut Hci<H>) -> Result<()> {
        Ok(())
    }
    fn before_link_startup(&mut self, _hci: &mut Hci<H>) -> Result<()> {
        Ok(())
    }
    /// The device finished initializing: change the link's power mode.
    fn device_ready(&mut self, _hci: &mut Hci<H>) -> Result<()> {
        Ok(())
    }
}

/// A controller that needs nothing around the standard sequence: QEMU's PCI model, which answers no DME attributes.
pub struct NoPlatform;
impl<H: Hardware> Platform<H> for NoPlatform {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Data {
    None,
    /// Into the small buffer.
    Small(u32),
    /// Device to window.
    FromDevice(u32),
    /// Window to device.
    ToDevice(u32),
}

impl Data {
    fn direction(self) -> Direction {
        match self {
            Data::None => Direction::None,
            Data::Small(_) | Data::FromDevice(_) => Direction::FromDevice,
            Data::ToDevice(_) => Direction::ToDevice,
        }
    }
    fn bytes(self) -> u32 {
        match self {
            Data::None => 0,
            Data::Small(bytes) | Data::FromDevice(bytes) | Data::ToDevice(bytes) => bytes,
        }
    }
}

/// The one block range reads and writes may touch. Once set it never changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fence {
    pub lun: u8,
    pub first: u64,
    pub end: u64,
    pub block_size: u32,
    pub writable: bool,
}

/// What may be sent. It only moves forward: Closed, Probing, Open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gate {
    /// Queries, and asking which logical units exist.
    Closed,
    /// Identifying this logical unit and, once its size is known, reading it. No writes.
    Probing { lun: u8, capacity: Option<(u64, u32)> },
    /// Reads and writes inside the fence.
    Open(Fence),
}

impl Gate {
    /// Whether this exact command may go to this logical unit with this data. Nothing else about the command
    /// is taken on trust: the block range comes from the CDB's own bytes.
    fn admits(&self, lun: u8, cdb: &Cdb, data: Data) -> bool {
        let small = |bytes: u32| data == Data::Small(bytes) && cdb_is(cdb, bytes);
        match (*self, cdb[0]) {
            (Gate::Closed, scsi::REPORT_LUNS) => lun == REPORT_LUNS_WLUN && small(scsi::REPORT_LUNS_BYTES),
            (Gate::Probing { lun: target, .. }, scsi::TEST_UNIT_READY) => {
                lun == target && data == Data::None && *cdb == scsi::test_unit_ready()
            }
            (Gate::Probing { lun: target, .. }, scsi::INQUIRY) => lun == target && small(scsi::INQUIRY_BYTES as u32),
            (Gate::Probing { lun: target, .. }, scsi::READ_CAPACITY_10) => lun == target && small(scsi::CAPACITY_BYTES as u32),
            (Gate::Probing { lun: target, .. }, scsi::REQUEST_SENSE) => lun == target && small(scsi::SENSE_BYTES as u32),
            (Gate::Open(fence), scsi::REQUEST_SENSE) => lun == fence.lun && small(scsi::SENSE_BYTES as u32),
            (Gate::Probing { lun: target, capacity: Some((blocks, block_size)) }, scsi::READ_10) => {
                lun == target && block_command(cdb, data, 0, blocks, block_size)
            }
            (Gate::Open(fence), scsi::READ_10) => lun == fence.lun && block_command(cdb, data, fence.first, fence.end, fence.block_size),
            (Gate::Open(fence), scsi::WRITE_10) => {
                fence.writable && lun == fence.lun && block_command(cdb, data, fence.first, fence.end, fence.block_size)
            }
            (Gate::Open(fence), scsi::SYNCHRONIZE_CACHE_10) => lun == fence.lun && data == Data::None && *cdb == scsi::synchronize_cache(),
            _ => false,
        }
    }
}

/// Whether a command that takes no address has just the allocation length this length implies.
fn cdb_is(cdb: &Cdb, bytes: u32) -> bool {
    let expected = match cdb[0] {
        scsi::REPORT_LUNS => scsi::report_luns(),
        scsi::INQUIRY => scsi::inquiry(),
        scsi::READ_CAPACITY_10 => scsi::read_capacity(),
        scsi::REQUEST_SENSE => scsi::request_sense(),
        _ => return false,
    };
    let length = match cdb[0] {
        scsi::REPORT_LUNS => scsi::REPORT_LUNS_BYTES,
        scsi::INQUIRY => scsi::INQUIRY_BYTES as u32,
        scsi::READ_CAPACITY_10 => scsi::CAPACITY_BYTES as u32,
        _ => scsi::SENSE_BYTES as u32,
    };
    *cdb == expected && bytes == length
}

/// READ (10) or WRITE (10) with nothing but an address and a count, inside first..end, moving just that much data and
/// in its own direction.
fn block_command(cdb: &Cdb, data: Data, first: u64, end: u64, block_size: u32) -> bool {
    let want = match cdb[0] {
        scsi::READ_10 => Data::FromDevice(data.bytes()),
        scsi::WRITE_10 => Data::ToDevice(data.bytes()),
        _ => return false,
    };
    let (lba, count) = scsi::decode_read_write_10(cdb);
    let clean = cdb[1] == 0 && cdb[6] == 0 && cdb[9..].iter().all(|&byte| byte == 0);
    clean
        && data == want
        && count != 0
        && lba >= first
        && lba.checked_add(count as u64).is_some_and(|last| last <= end)
        && (count as u64).checked_mul(block_size as u64) == Some(data.bytes() as u64)
        && data.bytes() as usize <= WINDOW_BYTES
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub logical_units: u8,
    pub specification: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitInfo {
    pub enabled: bool,
    pub boot_lun: u8,
    pub write_protect: u8,
    pub block_size: u32,
    pub blocks: u64,
}

pub struct Ufs<H: Hardware, C: DmaMemory, W: DmaMemory> {
    hci: Hci<H>,
    control: C,
    window: W,
    gate: Gate,
    /// A request may still be running, or the controller has failed: it may still own the memory it was given.
    poisoned: bool,
}

impl<H: Hardware, C: DmaMemory, W: DmaMemory> Ufs<H, C, W> {
    /// The whole sequence: resets the controller, starts the link and initializes the device.
    pub fn bring_up<P: Platform<H>>(hci: Hci<H>, control: C, window: W, platform: &mut P) -> Result<Self> {
        let mut ufs = Self::new(hci, control, window)?;
        let result = ufs.link_up(platform).and_then(|()| ufs.program_lists()).and_then(|()| ufs.start_device());
        let result = result.and_then(|()| platform.device_ready(&mut ufs.hci));
        match result {
            Ok(()) => Ok(ufs),
            Err(error) => {
                let _ = ufs.hci.disable();
                Err(error)
            }
        }
    }

    /// Takes over a controller firmware left running, with its link and device initialized: touches no reset, UIC
    /// command or attribute, and replaces only the list addresses, whose memory is firmware's. Any other state is an
    /// error, not a reason to start again: the caller knows what the phone showed.
    pub fn inherit(hci: Hci<H>, control: C, window: W) -> Result<Self> {
        if !hci.state().running() {
            return Err(Error::NotRunning);
        }
        let mut ufs = Self::new(hci, control, window)?;
        ufs.hci.write(reg::IS, u32::MAX);
        ufs.program_lists()?;
        ufs.nop()?;
        if ufs.read_flag(upiu::FLAG_DEVICE_INIT)? {
            return Err(Error::NotRunning);
        }
        Ok(ufs)
    }

    fn new(mut hci: Hci<H>, control: C, window: W) -> Result<Self> {
        let reach = |memory_end: u64, capabilities: u32| capabilities & cap::ADDRESS_64 != 0 || memory_end <= 1 << 32;
        let capabilities = hci.read(reg::CAP);
        let control_end = control.device_address().checked_add(control.len() as u64).ok_or(Error::BadMemory)?;
        let window_end = window.device_address().checked_add(window.len() as u64).ok_or(Error::BadMemory)?;
        if control.len() < CONTROL_BYTES
            || window.len() < WINDOW_BYTES
            || !control.device_address().is_multiple_of(4096)
            || !window.device_address().is_multiple_of(CACHE_LINE as u64)
            || !reach(control_end, capabilities)
            || !reach(window_end, capabilities)
        {
            return Err(Error::BadMemory);
        }
        // Polled: whatever interrupts firmware left on, nothing here answers them.
        hci.write(reg::IE, 0);
        Ok(Ufs { hci, control, window, gate: Gate::Closed, poisoned: false })
    }

    /// Controller enable through link startup. A link that fails to come up goes back to the start, as on Linux and
    /// U-Boot, but no device answering it is final.
    fn link_up<P: Platform<H>>(&mut self, platform: &mut P) -> Result<()> {
        let mut attempt = 1;
        loop {
            match self.try_link_up(platform) {
                Err(Error::NoDevice) => return Err(Error::NoDevice),
                Err(_) if attempt < LINK_ATTEMPTS => attempt += 1,
                result => return result,
            }
        }
    }

    fn try_link_up<P: Platform<H>>(&mut self, platform: &mut P) -> Result<()> {
        if self.hci.read(reg::HCE) & 1 != 0 {
            self.hci.disable()?;
        }
        platform.before_enable(&mut self.hci)?;
        self.hci.enable()?;
        platform.after_enable(&mut self.hci)?;
        platform.before_link_startup(&mut self.hci)?;
        self.hci.uic(crate::hci::uic::DME_LINK_STARTUP, 0, 0, 0)?;
        if self.hci.read(reg::HCS) & hcs::DP == 0 {
            return Err(Error::NoDevice);
        }
        // Line resets during startup are normal: nothing left in these registers means anything now.
        let _ = self.hci.uic_error_is_fatal();
        self.hci.write(reg::IS, u32::MAX);
        Ok(())
    }

    fn program_lists(&mut self) -> Result<()> {
        self.control.write(UTRL, &[0; LISTS_BYTES]);
        self.control.flush(UTRL, LISTS_BYTES);
        self.hci.write(reg::UTRLRSR, 0);
        self.hci.write(reg::UTMRLRSR, 0);
        let base = self.control.device_address();
        let task = base + UTMRL as u64;
        self.hci.write(reg::UTRLBA, base as u32);
        self.hci.write(reg::UTRLBAU, (base >> 32) as u32);
        self.hci.write(reg::UTMRLBA, task as u32);
        self.hci.write(reg::UTMRLBAU, (task >> 32) as u32);
        self.hci.wait(reg::HCS, hcs::READY, hcs::READY, QUERY_MS)?;
        self.hci.write(reg::UTRLRSR, 1);
        self.hci.write(reg::UTMRLRSR, 1);
        Ok(())
    }

    fn start_device(&mut self) -> Result<()> {
        self.nop()?;
        self.set_device_init()?;
        let end = self.hci.deadline(DEVICE_INIT_MS);
        while self.read_flag(upiu::FLAG_DEVICE_INIT)? {
            if self.hci.expired(end) {
                return Err(Error::Timeout);
            }
            self.hci.pause();
        }
        Ok(())
    }

    /// Stops the controller. Ok means nothing it was given can be in use any more.
    pub fn stop(&mut self) -> Result<()> {
        self.poisoned = true;
        self.hci.disable()
    }

    /// Gives the parts back with the controller still running, as firmware would leave it.
    pub fn into_parts(self) -> (Hci<H>, C, W) {
        (self.hci, self.control, self.window)
    }

    pub fn window(&self) -> &W {
        &self.window
    }

    pub fn poisoned(&self) -> bool {
        self.poisoned
    }

    /// One request through the slot, to completion or an error. The response comes back whole, whatever it says.
    fn transact(&mut self, request: &[u8; upiu::UPIU_BYTES], data: Data, ms: u64) -> Result<[u8; RESPONSE_BYTES]> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        let entries = self.write_prdt(data);
        self.control.write(COMMAND_UPIU, request);
        self.control.flush(COMMAND_UPIU, upiu::UPIU_BYTES);
        // Zeroed so that nothing left from an earlier request reads as this one's answer.
        self.control.write(RESPONSE, &[0; RESPONSE_BYTES]);
        self.control.flush(RESPONSE, RESPONSE_BYTES);
        let base = self.control.device_address() + UCD as u64;
        let descriptor = upiu::utrd(data.direction(), base, RESPONSE_OFFSET, RESPONSE_BYTES, PRDT_OFFSET, entries);
        self.control.write(UTRL, &descriptor);
        self.control.flush(UTRL, CACHE_LINE);
        // No dirty line may be evicted over what the device writes, and it must see what the client wrote.
        match data {
            Data::None => {}
            Data::Small(_) => self.control.invalidate(SMALL, SMALL_BYTES),
            Data::FromDevice(bytes) => self.window.invalidate(0, bytes as usize),
            Data::ToDevice(bytes) => self.window.flush(0, bytes as usize),
        }
        self.hci.write(reg::UTRLDBR, SLOT_BIT);
        let end = self.hci.deadline(ms);
        loop {
            let status = self.hci.read(reg::IS);
            if status & is::FATAL != 0 {
                self.poisoned = true;
                return Err(Error::Fatal(status & is::FATAL));
            }
            if status & is::UE != 0 && self.hci.uic_error_is_fatal() {
                self.poisoned = true;
                return Err(Error::Fatal(is::UE));
            }
            if self.hci.read(reg::UTRLDBR) & SLOT_BIT == 0 {
                break;
            }
            if self.hci.expired(end) {
                return Err(Error::Timeout);
            }
            self.hci.pause();
        }
        // Dropped again now, in case a line was fetched speculatively while the device was writing.
        self.control.invalidate(UTRL, CACHE_LINE);
        self.control.invalidate(RESPONSE, RESPONSE_BYTES);
        match data {
            Data::None | Data::ToDevice(_) => {}
            Data::Small(_) => self.control.invalidate(SMALL, SMALL_BYTES),
            Data::FromDevice(bytes) => self.window.invalidate(0, bytes as usize),
        }
        let mut descriptor = [0; 32];
        self.control.read(UTRL, &mut descriptor);
        match descriptor[8] & 0x0f {
            0 => {}
            ocs => {
                self.poisoned |= ocs == upiu::OCS_FATAL || ocs == upiu::OCS_DEVICE_FATAL;
                return Err(Error::Ocs(ocs));
            }
        }
        let mut response = [0; RESPONSE_BYTES];
        self.control.read(RESPONSE, &mut response);
        Ok(response)
    }

    /// The physical region descriptors for this data, split at what each can carry, and how many. Lengths are padded to
    /// whole 32-bit words: only a sense buffer needs it.
    fn write_prdt(&mut self, data: Data) -> u16 {
        let address = match data {
            Data::None => return 0,
            Data::Small(_) => self.control.device_address() + SMALL as u64,
            Data::FromDevice(_) | Data::ToDevice(_) => self.window.device_address(),
        };
        let padded = (data.bytes() as usize).next_multiple_of(4);
        let mut entries = 0;
        let mut done = 0;
        while done < padded {
            let bytes = (padded - done).min(upiu::PRD_MAX);
            let entry = upiu::prd(address + done as u64, bytes as u32);
            self.control.write(PRDT + entries * upiu::PRD_BYTES, &entry);
            entries += 1;
            done += bytes;
        }
        self.control.flush(PRDT, entries * upiu::PRD_BYTES);
        entries as u16
    }

    /// A request with no data: a stuck one can be taken back, since there is nothing for the device to touch later.
    fn device_request(&mut self, request: &[u8; upiu::UPIU_BYTES], ms: u64) -> Result<[u8; RESPONSE_BYTES]> {
        match self.transact(request, Data::None, ms) {
            Err(Error::Timeout) => {
                self.hci.write(reg::UTRLCLR, !SLOT_BIT);
                if self.hci.wait(reg::UTRLDBR, SLOT_BIT, 0, CLEAR_MS).is_err() {
                    self.poisoned = true;
                }
                Err(Error::Timeout)
            }
            result => result,
        }
    }

    /// Whether the device answers at all. It may take a few tries just after link startup.
    fn nop(&mut self) -> Result<()> {
        let mut attempt = 1;
        loop {
            match self.device_request(&upiu::nop_out(TAG), NOP_MS) {
                Ok(response) if response[0] == upiu::NOP_IN && response[3] == TAG && response[6] == 0 => return Ok(()),
                Ok(_) => return Err(Error::Malformed),
                Err(Error::Timeout) if attempt < NOP_ATTEMPTS && !self.poisoned => attempt += 1,
                Err(error) => return Err(error),
            }
        }
    }

    fn query(&mut self, function: u8, opcode: u8, idn: u8, index: u8, length: u16) -> Result<[u8; RESPONSE_BYTES]> {
        let request = upiu::query(TAG, function, opcode, idn, index, length);
        let mut attempt = 1;
        loop {
            match self.device_request(&request, QUERY_MS) {
                Ok(response) if response[0] != upiu::QUERY_RESPONSE || response[3] != TAG => return Err(Error::Malformed),
                Ok(response) if response[6] != 0 => return Err(Error::Query(response[6])),
                Ok(response) => return Ok(response),
                Err(Error::Timeout) if attempt < QUERY_ATTEMPTS && !self.poisoned => attempt += 1,
                Err(error) => return Err(error),
            }
        }
    }

    fn read_flag(&mut self, flag: u8) -> Result<bool> {
        let response = self.query(upiu::QUERY_READ, upiu::OP_READ_FLAG, flag, 0, 0)?;
        Ok(response[23] & 1 != 0)
    }

    /// The only query that changes anything in the device. Attributes and descriptors are never written: some are
    /// permanent, and some choose what the phone boots from.
    fn set_device_init(&mut self) -> Result<()> {
        self.query(upiu::QUERY_WRITE, upiu::OP_SET_FLAG, upiu::FLAG_DEVICE_INIT, 0, 0).map(|_| ())
    }

    fn read_descriptor(&mut self, idn: u8, index: u8) -> Result<Vec<u8>> {
        let response = self.query(upiu::QUERY_READ, upiu::OP_READ_DESCRIPTOR, idn, index, upiu::DESCRIPTOR_MAX_BYTES)?;
        let length = u16::from_be_bytes([response[18], response[19]]) as usize;
        if !(2..=upiu::DESCRIPTOR_MAX_BYTES as usize).contains(&length) || response[33] != idn {
            return Err(Error::Malformed);
        }
        Ok(response[32..32 + length].to_vec())
    }

    pub fn device_info(&mut self) -> Result<DeviceInfo> {
        let descriptor = self.read_descriptor(upiu::DESCRIPTOR_DEVICE, 0)?;
        if descriptor.len() < 0x12 {
            return Err(Error::Malformed);
        }
        Ok(DeviceInfo { logical_units: descriptor[6], specification: u16::from_be_bytes([descriptor[0x10], descriptor[0x11]]) })
    }

    pub fn unit_info(&mut self, lun: u8) -> Result<UnitInfo> {
        let descriptor = self.read_descriptor(upiu::DESCRIPTOR_UNIT, lun)?;
        if descriptor.len() < 0x13 || descriptor[2] != lun {
            return Err(Error::Malformed);
        }
        Ok(UnitInfo {
            enabled: descriptor[3] != 0,
            boot_lun: descriptor[4],
            write_protect: descriptor[5],
            block_size: 1u32.checked_shl(descriptor[0xa] as u32).ok_or(Error::Malformed)?,
            blocks: u64::from_be_bytes(descriptor[0xb..0x13].try_into().unwrap()),
        })
    }

    /// One SCSI command to the gate's logical unit. A command the gate doesn't admit never reaches the controller.
    fn scsi_to(&mut self, lun: u8, cdb: &Cdb, data: Data) -> Result<()> {
        if !self.gate.admits(lun, cdb, data) {
            return Err(Error::Refused(Refusal::Gate));
        }
        let request = upiu::command(TAG, lun, data.direction(), data.bytes(), cdb);
        let response = match self.transact(&request, data, SCSI_MS) {
            Err(Error::Timeout) => {
                // The device may yet move data for it, whatever a clear of the slot says.
                self.poisoned = true;
                return Err(Error::Timeout);
            }
            result => result?,
        };
        if response[0] != upiu::RESPONSE || response[3] != TAG {
            return Err(Error::Malformed);
        }
        match response[7] {
            scsi::GOOD if response[6] != 0 => Err(Error::Response(response[6])),
            scsi::GOOD => {
                let whole = matches!(data, Data::FromDevice(_) | Data::ToDevice(_));
                if whole && response[1] & (upiu::FLAG_UNDERFLOW | upiu::FLAG_OVERFLOW) != 0 {
                    return Err(Error::Residual);
                }
                Ok(())
            }
            scsi::CHECK_CONDITION => Err(self.sense(lun, cdb, &response)),
            status => Err(Error::Status(status)),
        }
    }

    /// What a CHECK CONDITION means: in the response, or REQUEST SENSE if the device didn't include it.
    fn sense(&mut self, lun: u8, cdb: &Cdb, response: &[u8; RESPONSE_BYTES]) -> Error {
        let segment = u16::from_be_bytes([response[10], response[11]]) as usize;
        let length = (u16::from_be_bytes([response[32], response[33]]) as usize).min(segment.saturating_sub(2)).min(RESPONSE_BYTES - 34);
        if let Some(sense) = Sense::parse(&response[34..34 + length]) {
            return Error::Sense(sense);
        }
        let unknown = Error::Status(scsi::CHECK_CONDITION);
        if cdb[0] == scsi::REQUEST_SENSE {
            return unknown;
        }
        match self.scsi_to(lun, &scsi::request_sense(), Data::Small(scsi::SENSE_BYTES as u32)) {
            Ok(()) => Sense::parse(&self.small::<{ scsi::SENSE_BYTES as usize }>()).map_or(unknown, Error::Sense),
            Err(error @ (Error::Poisoned | Error::Timeout | Error::Fatal(_))) => error,
            Err(_) => unknown,
        }
    }

    fn small<const N: usize>(&self) -> [u8; N] {
        let mut bytes = [0; N];
        self.control.read(SMALL, &mut bytes);
        bytes
    }

    fn target(&self) -> Result<(u8, u32)> {
        match self.gate {
            Gate::Probing { lun, capacity: Some((_, block_size)) } => Ok((lun, block_size)),
            Gate::Open(fence) => Ok((fence.lun, fence.block_size)),
            _ => Err(Error::Refused(Refusal::Gate)),
        }
    }

    pub(crate) fn report_luns(&mut self) -> Result<Vec<u8>> {
        self.scsi_to(REPORT_LUNS_WLUN, &scsi::report_luns(), Data::Small(scsi::REPORT_LUNS_BYTES))?;
        let list = self.small::<{ scsi::REPORT_LUNS_BYTES as usize }>();
        let bytes = u32::from_be_bytes(list[..4].try_into().unwrap()) as usize;
        if !bytes.is_multiple_of(8) || bytes + 8 > list.len() {
            return Err(Error::Malformed);
        }
        // Single-level addressing. Well known logical units, if listed, have the top bits set.
        Ok(list[8..8 + bytes].chunks_exact(8).filter(|entry| entry[0] == 0).map(|entry| entry[1]).collect())
    }

    /// Fixes the logical unit everything from now on goes to.
    pub(crate) fn begin_probe(&mut self, lun: u8) -> Result<()> {
        match self.gate {
            Gate::Closed => {
                self.gate = Gate::Probing { lun, capacity: None };
                Ok(())
            }
            _ => Err(Error::Refused(Refusal::Gate)),
        }
    }

    fn probing_lun(&self) -> Result<u8> {
        match self.gate {
            Gate::Probing { lun, .. } => Ok(lun),
            _ => Err(Error::Refused(Refusal::Gate)),
        }
    }

    /// Waits for the logical unit: after a reset, its first answers report that with UNIT ATTENTION.
    pub(crate) fn wait_ready(&mut self) -> Result<()> {
        let lun = self.probing_lun()?;
        let end = self.hci.deadline(READY_MS);
        loop {
            match self.scsi_to(lun, &scsi::test_unit_ready(), Data::None) {
                Ok(()) => return Ok(()),
                Err(Error::Sense(sense)) if matches!(sense.key, scsi::UNIT_ATTENTION | scsi::NOT_READY) => {}
                Err(error) => return Err(error),
            }
            if self.hci.expired(end) {
                return Err(Error::Timeout);
            }
            self.hci.pause();
        }
    }

    /// The peripheral type.
    pub(crate) fn inquiry(&mut self) -> Result<u8> {
        let lun = self.probing_lun()?;
        self.scsi_to(lun, &scsi::inquiry(), Data::Small(scsi::INQUIRY_BYTES as u32))?;
        Ok(self.small::<1>()[0] & 0x1f)
    }

    /// Blocks and block size. None if it needs READ CAPACITY (16), and so can't be addressed with READ (10).
    pub(crate) fn read_capacity(&mut self) -> Result<Option<(u64, u32)>> {
        let lun = self.probing_lun()?;
        self.scsi_to(lun, &scsi::read_capacity(), Data::Small(scsi::CAPACITY_BYTES as u32))?;
        let bytes = self.small::<{ scsi::CAPACITY_BYTES }>();
        let last = u32::from_be_bytes(bytes[..4].try_into().unwrap());
        if last == u32::MAX {
            return Ok(None);
        }
        Ok(Some((last as u64 + 1, u32::from_be_bytes(bytes[4..].try_into().unwrap()))))
    }

    /// Reads become possible, anywhere in the logical unit.
    pub(crate) fn set_capacity(&mut self, blocks: u64, block_size: u32) -> Result<()> {
        match self.gate {
            Gate::Probing { lun, capacity: None } => {
                self.gate = Gate::Probing { lun, capacity: Some((blocks, block_size)) };
                Ok(())
            }
            _ => Err(Error::Refused(Refusal::Gate)),
        }
    }

    /// From here on only the fence can be reached, for the rest of this object's life.
    pub(crate) fn open_fence(&mut self, fence: Fence) -> Result<()> {
        match self.gate {
            Gate::Probing { lun, capacity: Some((blocks, block_size)) }
                if lun == fence.lun && block_size == fence.block_size && fence.first < fence.end && fence.end <= blocks =>
            {
                self.gate = Gate::Open(fence);
                Ok(())
            }
            _ => Err(Error::Refused(Refusal::Gate)),
        }
    }

    fn window_bytes(&self, block_size: u32, count: u32) -> Result<u32> {
        match (count as u64).checked_mul(block_size as u64) {
            Some(bytes) if bytes <= WINDOW_BYTES as u64 => Ok(bytes as u32),
            _ => Err(Error::Refused(Refusal::Gate)),
        }
    }

    /// Reads blocks into the start of the window. `lba` is the logical unit's.
    pub(crate) fn read_blocks(&mut self, lba: u64, count: u32) -> Result<()> {
        let (lun, block_size) = self.target()?;
        let bytes = self.window_bytes(block_size, count)?;
        let cdb = scsi::read_write_10(scsi::READ_10, lba, count).ok_or(Error::Refused(Refusal::Gate))?;
        self.scsi_to(lun, &cdb, Data::FromDevice(bytes))
    }

    /// Writes blocks from the start of the window. `lba` is the logical unit's.
    pub(crate) fn write_blocks(&mut self, lba: u64, count: u32) -> Result<()> {
        let (lun, block_size) = self.target()?;
        let bytes = self.window_bytes(block_size, count)?;
        let cdb = scsi::read_write_10(scsi::WRITE_10, lba, count).ok_or(Error::Refused(Refusal::Gate))?;
        self.scsi_to(lun, &cdb, Data::ToDevice(bytes))
    }

    pub(crate) fn synchronize(&mut self) -> Result<()> {
        let (lun, _) = self.target()?;
        self.scsi_to(lun, &scsi::synchronize_cache(), Data::None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Lu, Rig};
    use std::collections::BTreeMap;

    const LUN: u8 = 2;
    const BLOCK: u32 = 4096;
    const FENCE: Fence = Fence { lun: LUN, first: 100, end: 200, block_size: BLOCK, writable: true };

    fn write_at(lba: u64, count: u32) -> Cdb {
        scsi::read_write_10(scsi::WRITE_10, lba, count).unwrap()
    }
    fn read_at(lba: u64, count: u32) -> Cdb {
        scsi::read_write_10(scsi::READ_10, lba, count).unwrap()
    }

    #[test]
    fn nothing_moves_blocks_before_a_fence_except_reads_of_a_probed_lun() {
        let closed = Gate::Closed;
        let probing = Gate::Probing { lun: LUN, capacity: None };
        let sized = Gate::Probing { lun: LUN, capacity: Some((1000, BLOCK)) };
        assert!(!closed.admits(LUN, &read_at(1, 1), Data::FromDevice(BLOCK)));
        assert!(!closed.admits(LUN, &write_at(1, 1), Data::ToDevice(BLOCK)));
        assert!(!closed.admits(LUN, &scsi::synchronize_cache(), Data::None));
        assert!(!probing.admits(LUN, &read_at(1, 1), Data::FromDevice(BLOCK)));
        assert!(!probing.admits(LUN, &write_at(1, 1), Data::ToDevice(BLOCK)));
        assert!(sized.admits(LUN, &read_at(999, 1), Data::FromDevice(BLOCK)));
        assert!(!sized.admits(LUN, &read_at(1000, 1), Data::FromDevice(BLOCK)));
        assert!(!sized.admits(LUN, &read_at(999, 2), Data::FromDevice(2 * BLOCK)));
        assert!(!sized.admits(LUN + 1, &read_at(1, 1), Data::FromDevice(BLOCK)));
        assert!(!sized.admits(LUN, &write_at(1, 1), Data::ToDevice(BLOCK)));
        assert!(!sized.admits(LUN, &scsi::synchronize_cache(), Data::None));
    }

    #[test]
    fn an_open_gate_admits_exactly_the_fence() {
        let open = Gate::Open(FENCE);
        for (lba, count, inside) in [
            (100, 1, true),
            (199, 1, true),
            (100, 100, true),
            (99, 1, false),
            (99, 2, false),
            (200, 1, false),
            (199, 2, false),
            (100, 101, false),
            (0, 1, false),
            (u32::MAX as u64, 1, false),
            (u32::MAX as u64, u16::MAX as u32, false),
        ] {
            let bytes = count * BLOCK;
            assert_eq!(open.admits(LUN, &write_at(lba, count), Data::ToDevice(bytes)), inside, "write {lba} {count}");
            assert_eq!(open.admits(LUN, &read_at(lba, count), Data::FromDevice(bytes)), inside, "read {lba} {count}");
        }
    }

    #[test]
    fn a_read_only_fence_admits_no_write() {
        let open = Gate::Open(Fence { writable: false, ..FENCE });
        assert!(!open.admits(LUN, &write_at(100, 1), Data::ToDevice(BLOCK)));
        assert!(open.admits(LUN, &read_at(100, 1), Data::FromDevice(BLOCK)));
    }

    #[test]
    fn the_lun_must_be_the_fences() {
        let open = Gate::Open(FENCE);
        for lun in [0, 1, 3, 31, 0x81, 0xb0, 0xc4, 0xd0, 0xff] {
            assert!(!open.admits(lun, &write_at(100, 1), Data::ToDevice(BLOCK)), "{lun:#x}");
            assert!(!open.admits(lun, &read_at(100, 1), Data::FromDevice(BLOCK)), "{lun:#x}");
            assert!(!open.admits(lun, &scsi::synchronize_cache(), Data::None), "{lun:#x}");
            assert!(!open.admits(lun, &scsi::request_sense(), Data::Small(18)), "{lun:#x}");
        }
    }

    #[test]
    fn data_must_match_the_cdb() {
        let open = Gate::Open(FENCE);
        assert!(!open.admits(LUN, &write_at(100, 1), Data::ToDevice(BLOCK * 2)));
        assert!(!open.admits(LUN, &write_at(100, 2), Data::ToDevice(BLOCK)));
        assert!(!open.admits(LUN, &write_at(100, 1), Data::FromDevice(BLOCK)));
        assert!(!open.admits(LUN, &read_at(100, 1), Data::ToDevice(BLOCK)));
        assert!(!open.admits(LUN, &write_at(100, 1), Data::None));
        assert!(!open.admits(LUN, &write_at(100, 0), Data::ToDevice(0)));
        assert!(!open.admits(LUN, &write_at(100, 0), Data::None));
        assert!(!open.admits(LUN, &scsi::synchronize_cache(), Data::ToDevice(BLOCK)));
    }

    #[test]
    fn more_than_the_window_is_not_a_block_command() {
        let big = Fence { end: 1 << 20, ..FENCE };
        let open = Gate::Open(big);
        let blocks = (WINDOW_BYTES as u32) / BLOCK;
        assert!(open.admits(LUN, &write_at(100, blocks), Data::ToDevice(WINDOW_BYTES as u32)));
        assert!(!open.admits(LUN, &write_at(100, blocks + 1), Data::ToDevice(WINDOW_BYTES as u32 + BLOCK)));
    }

    #[test]
    fn no_other_command_gets_through_any_gate() {
        // Every opcode but the eight the driver sends, including UNMAP, FORMAT UNIT, WRITE BUFFER, WRITE (16), SECURITY
        // PROTOCOL OUT, START STOP UNIT and MODE SELECT, with the shape of a command otherwise accepted.
        let sent = [
            scsi::TEST_UNIT_READY,
            scsi::REQUEST_SENSE,
            scsi::INQUIRY,
            scsi::READ_CAPACITY_10,
            scsi::READ_10,
            scsi::WRITE_10,
            scsi::SYNCHRONIZE_CACHE_10,
            scsi::REPORT_LUNS,
        ];
        let gates = [Gate::Closed, Gate::Probing { lun: LUN, capacity: Some((1000, BLOCK)) }, Gate::Open(FENCE)];
        for opcode in (0..=255u8).filter(|opcode| !sent.contains(opcode)) {
            let mut cdb = write_at(100, 1);
            cdb[0] = opcode;
            for gate in gates {
                for data in [Data::None, Data::Small(36), Data::FromDevice(BLOCK), Data::ToDevice(BLOCK)] {
                    for lun in [LUN, REPORT_LUNS_WLUN, 0xc4] {
                        assert!(!gate.admits(lun, &cdb, data), "{opcode:#x} {gate:?} {data:?} {lun}");
                    }
                }
            }
        }
    }

    #[test]
    fn stray_bits_in_a_cdb_are_refused() {
        let open = Gate::Open(FENCE);
        // Byte 1 would be FUA or a protection field, byte 6 a group number, past byte 9 anything at all.
        for offset in [1, 6, 9, 10, 15] {
            let mut cdb = write_at(100, 1);
            cdb[offset] = 8;
            assert!(!open.admits(LUN, &cdb, Data::ToDevice(BLOCK)), "{offset}");
        }
        let mut immediate = scsi::synchronize_cache();
        immediate[1] = 2;
        assert!(!open.admits(LUN, &immediate, Data::None));
        let mut ranged = scsi::synchronize_cache();
        ranged[5] = 1;
        assert!(!open.admits(LUN, &ranged, Data::None));
    }

    #[test]
    fn identifying_commands_only_go_where_they_belong() {
        let probing = Gate::Probing { lun: LUN, capacity: None };
        assert!(probing.admits(LUN, &scsi::inquiry(), Data::Small(36)));
        assert!(!probing.admits(LUN, &scsi::inquiry(), Data::Small(35)));
        assert!(!probing.admits(LUN + 1, &scsi::inquiry(), Data::Small(36)));
        assert!(!probing.admits(REPORT_LUNS_WLUN, &scsi::report_luns(), Data::Small(scsi::REPORT_LUNS_BYTES)));
        let closed = Gate::Closed;
        assert!(closed.admits(REPORT_LUNS_WLUN, &scsi::report_luns(), Data::Small(scsi::REPORT_LUNS_BYTES)));
        assert!(!closed.admits(LUN, &scsi::report_luns(), Data::Small(scsi::REPORT_LUNS_BYTES)));
        assert!(!closed.admits(LUN, &scsi::inquiry(), Data::Small(36)));
        assert!(!Gate::Open(FENCE).admits(LUN, &scsi::inquiry(), Data::Small(36)));
    }

    fn up() -> (Rig, Ufs<crate::fake::Bus, crate::fake::Shared, crate::fake::Shared>) {
        let mut luns = BTreeMap::new();
        luns.insert(LUN, Lu::new(BLOCK as usize, 1000));
        let rig = Rig::with_luns(luns);
        let ufs = rig.bring_up().unwrap();
        (rig, ufs)
    }

    #[test]
    fn a_refused_command_never_rings_the_doorbell() {
        let (rig, mut ufs) = up();
        ufs.begin_probe(LUN).unwrap();
        ufs.set_capacity(1000, BLOCK).unwrap();
        ufs.open_fence(FENCE).unwrap();
        let before = rig.fake.borrow().doorbells;
        let refused = Err(Error::Refused(Refusal::Gate));
        assert_eq!(ufs.write_blocks(99, 1), refused);
        assert_eq!(ufs.write_blocks(199, 2), refused);
        assert_eq!(ufs.write_blocks(0, 0), refused);
        assert_eq!(ufs.write_blocks(1 << 32, 1), refused);
        assert_eq!(ufs.write_blocks(100, 1 << 16), refused);
        assert_eq!(ufs.read_blocks(200, 1), refused);
        assert_eq!(ufs.scsi_to(LUN, &[0x42; 16], Data::None), refused);
        assert_eq!(rig.fake.borrow().doorbells, before);
        rig.assert_clean();
    }

    #[test]
    fn a_gate_only_moves_forward() {
        let (_rig, mut ufs) = up();
        let refused = Err(Error::Refused(Refusal::Gate));
        // Not from Closed.
        assert_eq!(ufs.set_capacity(1000, BLOCK), refused);
        assert_eq!(ufs.open_fence(FENCE), refused);
        assert_eq!(ufs.read_blocks(0, 1), refused);
        assert_eq!(ufs.write_blocks(0, 1), refused);
        assert_eq!(ufs.synchronize(), refused);
        ufs.begin_probe(LUN).unwrap();
        // The target can't change, nor can a size be given twice or a fence opened with none.
        assert_eq!(ufs.begin_probe(LUN + 1), refused);
        assert_eq!(ufs.open_fence(FENCE), refused);
        ufs.set_capacity(1000, BLOCK).unwrap();
        assert_eq!(ufs.set_capacity(2000, BLOCK), refused);
        // A fence must fit what was probed.
        assert_eq!(ufs.open_fence(Fence { lun: LUN + 1, ..FENCE }), refused);
        assert_eq!(ufs.open_fence(Fence { end: 1001, ..FENCE }), refused);
        assert_eq!(ufs.open_fence(Fence { block_size: 512, ..FENCE }), refused);
        assert_eq!(ufs.open_fence(Fence { first: 200, ..FENCE }), refused);
        ufs.open_fence(FENCE).unwrap();
        // And once open, nothing moves it.
        assert_eq!(ufs.open_fence(Fence { first: 0, ..FENCE }), refused);
        assert_eq!(ufs.begin_probe(LUN), refused);
        assert_eq!(ufs.set_capacity(1000, BLOCK), refused);
    }
}
