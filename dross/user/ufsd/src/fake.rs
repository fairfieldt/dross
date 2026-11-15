//! A UFSHCI controller and a UFS device in memory, for tests. It reads what the driver hands it through the device's view
//! of a `SplitView`, so a missing cache sync shows up as it would on hardware, and treats anything the specification
//! doesn't allow as a violation a test can see. It is one reading of the specification: QEMU's model is the independent one.
use crate::gpt;
use crate::hci::{Hardware, Hci, attr, hcs, is, reg, uic};
use crate::scsi;
use crate::ufs::{CONTROL_BYTES, NoPlatform, Ufs, WINDOW_BYTES};
use crate::upiu;
use dma_memory::{CACHE_LINE, DmaMemory, SplitView};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

pub const CONTROL_ADDRESS: u64 = 0x8000_0000;
/// Above 4 GiB, so that the high address registers matter.
pub const WINDOW_ADDRESS: u64 = 0x2_0000_0040;

/// `SplitView` with what it doesn't model: a dirty line can reach the device at any moment. Sync calls can be dropped for a
/// range, to show the tests would notice a driver that didn't make them.
pub struct Memory {
    view: SplitView,
    dirty: RefCell<Vec<bool>>,
    skip_flush: Cell<Option<(usize, usize)>>,
    skip_invalidate: Cell<Option<(usize, usize)>>,
}

impl Memory {
    /// For a test of memory too small to use.
    pub fn small(length: usize) -> Memory {
        Memory::new(CONTROL_ADDRESS, length)
    }
    pub fn device_view_for_test(&self, offset: usize, bytes: &mut [u8]) {
        self.view.device_read(offset, bytes);
    }
    fn new(address: u64, length: usize) -> Memory {
        let lines = length / CACHE_LINE + 1;
        Memory {
            view: SplitView::new(address, length),
            dirty: RefCell::new(vec![false; lines]),
            skip_flush: Cell::new(None),
            skip_invalidate: Cell::new(None),
        }
    }
    fn lines(offset: usize, length: usize) -> core::ops::Range<usize> {
        offset / CACHE_LINE..(offset + length).div_ceil(CACHE_LINE)
    }
    /// Writes every dirty line back, as a cache may.
    fn evict(&self) {
        let mut dirty = self.dirty.borrow_mut();
        for (line, flag) in dirty.iter_mut().enumerate() {
            if *flag {
                self.view.flush(line * CACHE_LINE, CACHE_LINE);
                *flag = false;
            }
        }
    }
    fn overlaps(range: Option<(usize, usize)>, offset: usize, length: usize) -> bool {
        range.is_some_and(|(start, bytes)| offset < start + bytes && start < offset + length)
    }
}

impl DmaMemory for Memory {
    fn device_address(&self) -> u64 {
        self.view.device_address()
    }
    fn len(&self) -> usize {
        self.view.len()
    }
    fn read(&self, offset: usize, bytes: &mut [u8]) {
        self.view.read(offset, bytes)
    }
    fn write(&self, offset: usize, bytes: &[u8]) {
        self.view.write(offset, bytes);
        for line in Self::lines(offset, bytes.len()) {
            self.dirty.borrow_mut()[line] = true;
        }
    }
    fn flush(&self, offset: usize, length: usize) {
        if Self::overlaps(self.skip_flush.get(), offset, length) {
            return;
        }
        self.view.flush(offset, length);
        for line in Self::lines(offset, length) {
            self.dirty.borrow_mut()[line] = false;
        }
    }
    fn invalidate(&self, offset: usize, length: usize) {
        if Self::overlaps(self.skip_invalidate.get(), offset, length) {
            return;
        }
        self.view.invalidate(offset, length);
        for line in Self::lines(offset, length) {
            self.dirty.borrow_mut()[line] = false;
        }
    }
}

/// A handle on memory that a test and the driver both keep.
#[derive(Clone)]
pub struct Shared(pub Rc<Memory>);
impl DmaMemory for Shared {
    fn device_address(&self) -> u64 {
        self.0.device_address()
    }
    fn len(&self) -> usize {
        self.0.len()
    }
    fn read(&self, offset: usize, bytes: &mut [u8]) {
        self.0.read(offset, bytes)
    }
    fn write(&self, offset: usize, bytes: &[u8]) {
        self.0.write(offset, bytes)
    }
    fn flush(&self, offset: usize, length: usize) {
        self.0.flush(offset, length)
    }
    fn invalidate(&self, offset: usize, length: usize) {
        self.0.invalidate(offset, length)
    }
}

impl Shared {
    pub fn skip_flush(&self, offset: usize, length: usize) {
        self.0.skip_flush.set(Some((offset, length)));
    }
    pub fn skip_invalidate(&self, offset: usize, length: usize) {
        self.0.skip_invalidate.set(Some((offset, length)));
    }
    pub fn device_write(&self, offset: usize, bytes: &[u8]) {
        self.0.view.device_write(offset, bytes);
    }
}

/// One logical unit.
pub struct Lu {
    pub block_size: usize,
    /// What a read sees.
    pub data: Vec<u8>,
    /// What survives power loss.
    pub stable: Vec<u8>,
    pub boot_lun: u8,
    pub write_protect: u8,
    pub enabled: bool,
    pub peripheral_type: u8,
    /// The first commands get UNIT ATTENTION, as after a reset.
    pub unit_attention: bool,
    /// This many more TEST UNIT READYs say it's becoming ready.
    pub not_ready: u32,
    /// What READ CAPACITY claims instead of the truth.
    pub capacity_lie: Option<u32>,
    /// Test-only real phone geometry without allocating its entire medium.
    pub sparse: Option<SparseLu>,
}
pub struct SparseLu {
    pub blocks: u64,
    pub data: BTreeMap<u64, Vec<u8>>,
    pub stable: BTreeMap<u64, Vec<u8>>,
}

impl Lu {
    pub fn new(block_size: usize, blocks: usize) -> Lu {
        let data = vec![0; block_size * blocks];
        Lu {
            block_size,
            stable: data.clone(),
            data,
            sparse: None,
            boot_lun: 0,
            write_protect: 0,
            enabled: true,
            peripheral_type: 0,
            unit_attention: false,
            not_ready: 0,
            capacity_lie: None,
        }
    }
    /// Every block different, then a table. What's there is stable already.
    pub fn with_table(mut self, partitions: &[(&str, u64, u64)]) -> Lu {
        for (index, block) in self.data.chunks_mut(self.block_size).enumerate() {
            block.fill((index % 251) as u8 + 1);
        }
        gpt::image::write(&mut self.data, self.block_size, partitions);
        self.stable = self.data.clone();
        self
    }
    pub fn with_attributed_table(mut self, partitions: &[(&str, u64, u64, u64)]) -> Lu {
        for (index, block) in self.data.chunks_mut(self.block_size).enumerate() {
            block.fill((index % 251) as u8 + 1);
        }
        gpt::image::write_attributed(&mut self.data, self.block_size, partitions);
        self.stable = self.data.clone();
        self
    }
    pub fn blocks(&self) -> u64 {
        self.sparse.as_ref().map_or((self.data.len() / self.block_size) as u64, |s|s.blocks)
    }
    pub fn sparse(block_size: usize, blocks:u64)->Self {
        let mut lu=Self::new(block_size,0);
        lu.sparse=Some(SparseLu{blocks,data:BTreeMap::new(),stable:BTreeMap::new()});lu
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Nop,
    Query { function: u8, opcode: u8, idn: u8, index: u8 },
    Scsi { lun: u8, opcode: u8, lba: u64, count: u32 },
}

/// What a fault applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Match {
    Any,
    Nop,
    Query,
    Scsi(u8),
}

/// One thing to go wrong with the next matching request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Ocs(u8),
    /// CHECK CONDITION, with or without sense data in the response.
    Check(Option<(u8, u8, u8)>),
    /// A SCSI status other than GOOD.
    Status(u8),
    Response(u8),
    /// GOOD, with fewer bytes moved than asked.
    Short,
    WrongTag,
    WrongType,
    /// The doorbell never clears.
    Hang,
    /// The doorbell clears after this many polls.
    Slow(u32),
    /// These interrupt status bits appear, and the doorbell never clears.
    Is(u32),
    /// A UIC error in these layer registers (data link, network), with a normal completion.
    Uic(u32, u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UicFault {
    Fail(u8),
    Hang,
}

pub struct Fake {
    pub hce: u32,
    pub hcs: u32,
    pub is: u32,
    pub ie: u32,
    pub capabilities: u32,
    pub utrlba: u64,
    utmrlba: u64,
    utrlrsr: u32,
    utmrlrsr: u32,
    args: [u32; 3],
    errors: [u32; 5],
    pub time_us: u64,
    control: Rc<Memory>,
    window: Rc<Memory>,
    pub luns: BTreeMap<u8, Lu>,
    pub log: Vec<Event>,
    pub violations: Vec<String>,
    /// Register writes, UIC commands and whatever else tests of order want to see, with a `Soc`'s calls among them.
    pub trace: Rc<RefCell<Vec<String>>>,
    faults: Vec<(Match, Fault)>,
    pub uic_faults: VecDeque<(u32, UicFault)>,
    pub device_present: bool,
    pub hce_stuck: Option<u32>,
    pub ucrdy_stuck: bool,
    /// A clear of a stuck slot works.
    pub clear_works: bool,
    /// The doorbell is set; polls left until it clears, or None for never.
    pending: Option<Option<u32>>,
    pub doorbells: u32,
    device_init: bool,
    /// fDeviceInit stays set for this many more reads after it's set.
    pub device_init_reads: u32,
    pub attributes: BTreeMap<u16, u32>,
    pub peer_attributes: BTreeMap<u16, u32>,
    pub vendor: BTreeMap<usize, u32>,
    pub hidden_luns: Vec<u8>,
    /// What a power mode change reports, or None for nothing at all.
    pub power_mode_result: Option<u32>,
    /// fPowerOnWPEn: a unit with bLUWriteProtect 1 refuses writes while it is set.
    pub power_on_wp: bool,
}

impl Fake {
    pub fn hold_doorbell(&mut self) {
        self.pending = Some(None);
    }
    pub fn set_device_init(&mut self, value: bool) {
        self.device_init = value;
    }

    fn violation(&mut self, what: String) {
        self.violations.push(what);
    }

    pub fn inject(&mut self, on: Match, fault: Fault) {
        self.faults.push((on, fault));
    }

    fn take_fault(&mut self, request: Match) -> Option<Fault> {
        let index = self.faults.iter().position(|&(on, _)| on == Match::Any || on == request)?;
        Some(self.faults.remove(index).1)
    }

    fn read(&mut self, offset: usize) -> u32 {
        match offset {
            reg::CAP => self.capabilities,
            reg::IS => self.is,
            reg::IE => self.ie,
            reg::HCS if self.ucrdy_stuck => self.hcs & !hcs::UCRDY,
            reg::HCS => self.hcs,
            reg::HCE => self.hce_stuck.unwrap_or(self.hce),
            reg::UECPA | reg::UECDL | reg::UECN | reg::UECT | reg::UECDME => {
                let index = (offset - reg::UECPA) / 4;
                core::mem::take(&mut self.errors[index])
            }
            reg::UTRLBA => self.utrlba as u32,
            reg::UTRLBAU => (self.utrlba >> 32) as u32,
            reg::UTMRLBA => self.utmrlba as u32,
            reg::UTMRLBAU => (self.utmrlba >> 32) as u32,
            reg::UTRLRSR => self.utrlrsr,
            reg::UTMRLRSR => self.utmrlrsr,
            reg::UTMRLDBR => 0,
            reg::UTRLDBR => match self.pending {
                None => 0,
                Some(None) => 1,
                Some(Some(0)) => {
                    self.pending = None;
                    0
                }
                Some(Some(polls)) => {
                    self.pending = Some(Some(polls - 1));
                    1
                }
            },
            reg::UCMDARG1 => self.args[0],
            reg::UCMDARG2 => self.args[1],
            reg::UCMDARG3 => self.args[2],
            _ => *self.vendor.get(&offset).unwrap_or(&0),
        }
    }

    fn write(&mut self, offset: usize, value: u32) {
        match offset {
            reg::IS => self.is &= !value,
            reg::IE => self.ie = value,
            reg::HCE => {
                self.trace.borrow_mut().push(format!("HCE={value}"));
                if value & 1 != 0 {
                    self.hce = 1;
                    self.hcs |= hcs::UCRDY;
                } else {
                    self.hce = 0;
                    self.hcs = 0;
                    self.pending = None;
                }
            }
            reg::UTRLBA | reg::UTRLBAU | reg::UTMRLBA | reg::UTMRLBAU => {
                self.trace.borrow_mut().push(format!("list base {offset:#x}"));
                if self.utrlrsr != 0 || self.utmrlrsr != 0 {
                    self.violation(format!("list address {offset:#x} written while a list runs"));
                }
                match offset {
                    reg::UTRLBA => self.utrlba = self.utrlba & !0xffff_ffff | value as u64,
                    reg::UTRLBAU => self.utrlba = self.utrlba & 0xffff_ffff | (value as u64) << 32,
                    reg::UTMRLBA => self.utmrlba = self.utmrlba & !0xffff_ffff | value as u64,
                    _ => self.utmrlba = self.utmrlba & 0xffff_ffff | (value as u64) << 32,
                }
                if matches!(offset, reg::UTRLBA | reg::UTMRLBA) && value & 0x3ff != 0 {
                    self.violation(format!("list address {value:#x} not 1 KiB aligned"));
                }
            }
            reg::UTRLRSR => self.utrlrsr = value,
            reg::UTMRLRSR => self.utmrlrsr = value,
            reg::UTRLCLR => {
                if value != !1 {
                    self.violation(format!("UTRLCLR {value:#x}"));
                }
                if self.clear_works {
                    self.pending = None;
                }
            }
            reg::UTRLDBR => self.ring(value),
            reg::UCMDARG1 => self.args[0] = value,
            reg::UCMDARG2 => self.args[1] = value,
            reg::UCMDARG3 => self.args[2] = value,
            reg::UICCMD => self.uic(value),
            _ => {
                self.trace.borrow_mut().push(format!("vendor {offset:#x}={value:#x}"));
                self.vendor.insert(offset, value);
            }
        }
    }

    fn uic(&mut self, command: u32) {
        self.trace.borrow_mut().push(format!("UIC {command:#x} {:#x}", self.args[0]));
        if self.hcs & hcs::UCRDY == 0 {
            self.violation(format!("UIC command {command:#x} with UCRDY clear"));
        }
        let attribute = (self.args[0] >> 16) as u16;
        let fault = self.uic_faults.iter().position(|&(on, _)| on == command).map(|index| self.uic_faults.remove(index).unwrap().1);
        match fault {
            Some(UicFault::Hang) => return,
            Some(UicFault::Fail(result)) => {
                self.args[1] = result as u32;
                self.is |= is::UCCS;
                return;
            }
            None => {}
        }
        self.args[1] = 0;
        match command {
            uic::DME_LINK_STARTUP => {
                if self.device_present {
                    self.hcs |= hcs::DP | hcs::UTRLRDY | hcs::UTMRLRDY;
                }
                // Line resets during startup are normal.
                self.errors[0] = 1 << 31 | 1;
            }
            uic::DME_GET | uic::DME_PEER_GET => {
                let table = if command == uic::DME_GET { &self.attributes } else { &self.peer_attributes };
                match table.get(&attribute) {
                    Some(&value) => self.args[2] = value,
                    None => self.args[1] = 1,
                }
            }
            uic::DME_SET => {
                let value = self.args[2];
                self.attributes.insert(attribute, value);
                if let (attr::PA_PWRMODE, Some(result)) = (attribute, self.power_mode_result) {
                    self.is |= is::UPMS;
                    self.hcs = self.hcs & !(hcs::UPMCRS_MASK << hcs::UPMCRS_SHIFT) | result << hcs::UPMCRS_SHIFT;
                }
            }
            _ => self.args[1] = 1,
        }
        self.is |= is::UCCS;
    }

    /// Which memory a device address is in, and where.
    fn locate(&self, address: u64, length: usize) -> Option<(Rc<Memory>, usize)> {
        for memory in [&self.control, &self.window] {
            let start = memory.device_address();
            if address >= start && address + length as u64 <= start + memory.len() as u64 {
                return Some((memory.clone(), (address - start) as usize));
            }
        }
        None
    }

    fn device_read(&mut self, address: u64, bytes: &mut [u8]) -> bool {
        match self.locate(address, bytes.len()) {
            Some((memory, offset)) => {
                memory.view.device_read(offset, bytes);
                true
            }
            None => {
                self.violation(format!("DMA read outside memory at {address:#x}"));
                false
            }
        }
    }

    fn device_write(&mut self, address: u64, bytes: &[u8]) -> bool {
        match self.locate(address, bytes.len()) {
            Some((memory, offset)) => {
                memory.view.device_write(offset, bytes);
                true
            }
            None => {
                self.violation(format!("DMA write outside memory at {address:#x}"));
                false
            }
        }
    }

    /// The controller reads the request as soon as the doorbell rings, and moves its data. What the driver sees of
    /// that waits for the doorbell to clear, and until then it has no business looking.
    fn ring(&mut self, value: u32) {
        self.doorbells += 1;
        if value != 1 {
            self.violation(format!("doorbell {value:#x}: only one slot is in use"));
        }
        if self.hce == 0 || self.utrlrsr != 1 {
            self.violation("doorbell with the list stopped".into());
        }
        if self.pending.is_some() {
            self.violation("doorbell with a request running".into());
        }
        self.pending = Some(Some(0));
        let mut descriptor = [0; 32];
        if !self.device_read(self.utrlba, &mut descriptor) {
            return;
        }
        let ocs = self.execute(&descriptor);
        if self.pending != Some(None) {
            let mut finished = descriptor;
            finished[8] = ocs;
            let at = self.utrlba;
            self.device_write(at, &finished);
        }
        // Whatever the driver left dirty can land now, on top of what the device wrote.
        self.control.evict();
        self.window.evict();
    }

    /// Runs the request and writes its response: the overall command status comes back.
    fn execute(&mut self, descriptor: &[u8; 32]) -> u8 {
        const INVALID_TABLE: u8 = 1;
        let dword0 = u32::from_le_bytes(descriptor[0..4].try_into().unwrap());
        let direction = dword0 >> 25 & 3;
        if dword0 >> 28 != 1 {
            self.violation(format!("UTRD command type {dword0:#x}"));
            return INVALID_TABLE;
        }
        if dword0 & 1 << 24 != 0 {
            self.violation("an interrupt asked for on a polled request".into());
        }
        if descriptor[8] != upiu::OCS_INVALID {
            self.violation(format!("OCS {:#x} at the doorbell: stale descriptor", descriptor[8]));
            return INVALID_TABLE;
        }
        let base = u64::from_le_bytes(descriptor[16..24].try_into().unwrap());
        if base % 128 != 0 {
            self.violation(format!("command descriptor at {base:#x} not 128-byte aligned"));
            return INVALID_TABLE;
        }
        let response_bytes = u16::from_le_bytes(descriptor[24..26].try_into().unwrap()) as usize * 4;
        let response_at = base + u16::from_le_bytes(descriptor[26..28].try_into().unwrap()) as u64 * 4;
        let entries = u16::from_le_bytes(descriptor[28..30].try_into().unwrap()) as usize;
        let prdt_at = base + u16::from_le_bytes(descriptor[30..32].try_into().unwrap()) as u64 * 4;
        if response_bytes < 32 {
            self.violation("no response space".into());
            return INVALID_TABLE;
        }
        let mut request = [0; 32];
        if !self.device_read(base, &mut request) {
            return INVALID_TABLE;
        }
        let mut regions = Vec::new();
        let mut total = 0;
        for index in 0..entries {
            let mut entry = [0; upiu::PRD_BYTES];
            if !self.device_read(prdt_at + (index * upiu::PRD_BYTES) as u64, &mut entry) {
                return INVALID_TABLE;
            }
            let address = u64::from_le_bytes(entry[0..8].try_into().unwrap());
            let count = u32::from_le_bytes(entry[12..16].try_into().unwrap());
            if count & 3 != 3 || address & 3 != 0 || count as usize + 1 > upiu::PRD_MAX || entry[8..12] != [0; 4] {
                self.violation(format!("PRD {index}: address {address:#x} count {count:#x}"));
                return INVALID_TABLE;
            }
            regions.push((address, count as usize + 1));
            total += count as usize + 1;
        }

        let tag = request[3];
        if tag != 0 {
            self.violation(format!("task tag {tag}: only slot 0 is in use"));
        }
        let kind = match request[0] {
            upiu::NOP_OUT => Match::Nop,
            upiu::QUERY_REQUEST => Match::Query,
            upiu::COMMAND => Match::Scsi(request[16]),
            other => {
                self.violation(format!("UPIU type {other:#x}: stale or wrong command"));
                return INVALID_TABLE;
            }
        };
        if kind == Match::Nop {
            self.log.push(Event::Nop);
        }
        let fault = self.take_fault(kind);
        match fault {
            Some(Fault::Hang) => {
                self.pending = Some(None);
                return 0;
            }
            Some(Fault::Is(bits)) => {
                self.is |= bits;
                self.pending = Some(None);
                return 0;
            }
            Some(Fault::Ocs(ocs)) => return ocs,
            Some(Fault::Slow(polls)) => self.pending = Some(Some(polls)),
            Some(Fault::Uic(link, network)) => {
                self.is |= is::UE;
                self.errors[1] = link;
                self.errors[2] = network;
            }
            _ => {}
        }

        let mut response = [0u8; 512];
        match kind {
            Match::Nop => response[0] = upiu::NOP_IN,
            Match::Query => self.query(&request, &mut response),
            _ => self.command(&request, direction, total, &regions, fault, &mut response),
        }
        response[3] = tag;
        match fault {
            Some(Fault::WrongTag) => response[3] = tag + 1,
            Some(Fault::WrongType) => response[0] = upiu::NOP_IN,
            _ => {}
        }
        self.device_write(response_at, &response[..response_bytes.min(512)]);
        0
    }

    fn query(&mut self, request: &[u8; 32], response: &mut [u8; 512]) {
        const INVALID_INDEX: u8 = 0xfc;
        const NOT_ALLOWED: u8 = 0xf7;
        let (function, opcode, idn, index) = (request[5], request[12], request[13], request[14]);
        self.log.push(Event::Query { function, opcode, idn, index });
        response[0] = upiu::QUERY_RESPONSE;
        response[12..16].copy_from_slice(&request[12..16]);
        match (function, opcode, idn) {
            (upiu::QUERY_READ, upiu::OP_READ_DESCRIPTOR, upiu::DESCRIPTOR_DEVICE) => {
                let mut descriptor = [0u8; 0x40];
                descriptor[0] = 0x40;
                descriptor[1] = idn;
                descriptor[6] = self.luns.len() as u8;
                descriptor[0x10..0x12].copy_from_slice(&0x0210u16.to_be_bytes());
                Self::answer(response, &descriptor);
            }
            (upiu::QUERY_READ, upiu::OP_READ_DESCRIPTOR, upiu::DESCRIPTOR_UNIT) => match self.luns.get(&index) {
                Some(lu) => {
                    let mut descriptor = [0u8; 0x2d];
                    descriptor[0] = 0x2d;
                    descriptor[1] = idn;
                    descriptor[2] = index;
                    descriptor[3] = lu.enabled as u8;
                    descriptor[4] = lu.boot_lun;
                    descriptor[5] = lu.write_protect;
                    descriptor[0xa] = lu.block_size.trailing_zeros() as u8;
                    descriptor[0xb..0x13].copy_from_slice(&lu.blocks().to_be_bytes());
                    Self::answer(response, &descriptor);
                }
                None => response[6] = INVALID_INDEX,
            },
            (upiu::QUERY_READ, upiu::OP_READ_FLAG, upiu::FLAG_DEVICE_INIT) => {
                if self.device_init && self.device_init_reads == 0 {
                    self.device_init = false;
                }
                self.device_init_reads = self.device_init_reads.saturating_sub(1);
                response[23] = self.device_init as u8;
            }
            (upiu::QUERY_READ, upiu::OP_READ_FLAG, upiu::FLAG_POWER_ON_WP) => {
                response[23] = self.power_on_wp as u8;
            }
            (upiu::QUERY_WRITE, upiu::OP_SET_FLAG, upiu::FLAG_DEVICE_INIT) => {
                self.device_init = true;
                response[23] = 1;
            }
            _ => {
                self.violation(format!("query function {function:#x} opcode {opcode:#x} idn {idn:#x}"));
                response[6] = NOT_ALLOWED;
            }
        }
    }

    fn answer(response: &mut [u8; 512], descriptor: &[u8]) {
        response[10..12].copy_from_slice(&(descriptor.len() as u16).to_be_bytes());
        response[18..20].copy_from_slice(&(descriptor.len() as u16).to_be_bytes());
        response[32..32 + descriptor.len()].copy_from_slice(descriptor);
    }

    fn command(
        &mut self,
        request: &[u8; 32],
        direction: u32,
        total: usize,
        regions: &[(u64, usize)],
        fault: Option<Fault>,
        response: &mut [u8; 512],
    ) {
        response[0] = upiu::RESPONSE;
        let lun = request[2];
        // QEMU ufs_build_upiu_header also retains the request's LUN.
        response[2] = lun;
        let cdb: [u8; 16] = request[16..32].try_into().unwrap();
        let expected = u32::from_be_bytes(request[12..16].try_into().unwrap()) as usize;
        let flags = request[1];
        let (want_flags, want_direction) = match cdb[0] {
            scsi::WRITE_10 => (upiu::FLAG_WRITE, 1),
            scsi::TEST_UNIT_READY | scsi::SYNCHRONIZE_CACHE_10 => (0, 0),
            _ => (upiu::FLAG_READ, 2),
        };
        if flags != want_flags || direction != want_direction {
            self.violation(format!("command {:#x}: flags {flags:#x} direction {direction}", cdb[0]));
        }
        if total != expected.next_multiple_of(4) {
            self.violation(format!("command {:#x}: {expected} bytes expected, {total} in the PRDT", cdb[0]));
        }
        let (lba, count) = if matches!(cdb[0], scsi::READ_10 | scsi::WRITE_10) { scsi::decode_read_write_10(&cdb) } else { (0, 0) };
        self.log.push(Event::Scsi { lun, opcode: cdb[0], lba, count });

        match fault {
            Some(Fault::Check(sense)) => return Self::check_condition(response, sense),
            Some(Fault::Status(status)) => {
                response[7] = status;
                return;
            }
            Some(Fault::Response(code)) => {
                response[6] = code;
                return;
            }
            Some(Fault::Short) => {
                response[1] = upiu::FLAG_UNDERFLOW;
                response[12..16].copy_from_slice(&512u32.to_be_bytes());
                return;
            }
            _ => {}
        }

        if lun == 0x81 {
            if cdb[0] != scsi::REPORT_LUNS {
                self.violation(format!("command {:#x} to the REPORT LUNS well known unit", cdb[0]));
            }
            let shown: Vec<u8> = self.luns.keys().copied().filter(|number| !self.hidden_luns.contains(number)).collect();
            let mut list = vec![0u8; 8];
            list[..4].copy_from_slice(&(shown.len() as u32 * 8).to_be_bytes());
            for number in shown {
                list.extend_from_slice(&[0, number, 0, 0, 0, 0, 0, 0]);
            }
            self.deliver(regions, &list);
            return;
        }
        let power_on_wp = self.power_on_wp;
        let Some(lu) = self.luns.get_mut(&lun) else {
            return Self::check_condition(response, Some((5, 0x25, 0)));
        };
        // bLUWriteProtect 1 protects only while fPowerOnWPEn is set; 2 always.
        let protected = lu.write_protect != 0 && !(lu.write_protect == 1 && !power_on_wp);
        if lu.unit_attention && !matches!(cdb[0], scsi::INQUIRY | scsi::REQUEST_SENSE | scsi::REPORT_LUNS) {
            lu.unit_attention = false;
            return Self::check_condition(response, Some((scsi::UNIT_ATTENTION, 0x29, 0)));
        }
        let block_size = lu.block_size;
        match cdb[0] {
            scsi::TEST_UNIT_READY => {
                if lu.not_ready > 0 {
                    lu.not_ready -= 1;
                    return Self::check_condition(response, Some((scsi::NOT_READY, 0x04, 0x01)));
                }
            }
            scsi::INQUIRY => {
                let mut data = [0u8; 36];
                data[0] = lu.peripheral_type;
                data[8..12].copy_from_slice(b"FAKE");
                self.deliver(regions, &data);
            }
            scsi::READ_CAPACITY_10 => {
                let mut data = [0u8; 8];
                let last = lu.capacity_lie.unwrap_or(lu.blocks() as u32 - 1);
                data[..4].copy_from_slice(&last.to_be_bytes());
                data[4..].copy_from_slice(&(block_size as u32).to_be_bytes());
                self.deliver(regions, &data);
            }
            scsi::REQUEST_SENSE => {
                let mut data = [0u8; 18];
                data[0] = 0x70;
                data[2] = 5;
                data[7] = 10;
                data[12] = 0x20;
                self.deliver(regions, &data);
            }
            scsi::READ_10 | scsi::WRITE_10 => {
                if let Some(sparse)=&lu.sparse {
                    if lba+u64::from(count)>sparse.blocks || expected!=count as usize*block_size {return Self::check_condition(response,Some((5,0x21,0)));}
                    if cdb[0]==scsi::WRITE_10&&protected{return Self::check_condition(response,Some((7,0x27,0)));}
                    if cdb[0]==scsi::READ_10 {
                        let mut data=vec![0;expected];
                        for (i,chunk) in data.chunks_mut(block_size).enumerate(){let at=lba+i as u64;if let Some(b)=sparse.data.get(&at){chunk.copy_from_slice(b)}else{chunk.fill((at%251)as u8+1)}}
                        self.deliver(regions,&data);
                    }else{
                        let mut data=vec![0;total];self.collect(regions,&mut data);
                        let sparse=self.luns.get_mut(&lun).unwrap().sparse.as_mut().unwrap();
                        for (i,chunk) in data.chunks_exact(block_size).enumerate(){sparse.data.insert(lba+i as u64,chunk.to_vec());}
                    }
                    return;
                }
                let (start, end) = (lba as usize * block_size, (lba as usize + count as usize) * block_size);
                if end > lu.data.len() {
                    return Self::check_condition(response, Some((5, 0x21, 0)));
                }
                if cdb[0] == scsi::WRITE_10 && protected {
                    return Self::check_condition(response, Some((7, 0x27, 0)));
                }
                if expected != end - start {
                    self.violation(format!("{count} blocks, {expected} bytes"));
                }
                if cdb[0] == scsi::READ_10 {
                    let data = self.luns[&lun].data[start..end].to_vec();
                    self.deliver(regions, &data);
                } else {
                    let mut data = vec![0; total];
                    self.collect(regions, &mut data);
                    self.luns.get_mut(&lun).unwrap().data[start..end].copy_from_slice(&data[..end - start]);
                }
            }
            scsi::SYNCHRONIZE_CACHE_10 => {
                lu.stable = lu.data.clone();
                if let Some(s)=&mut lu.sparse {s.stable=s.data.clone();}
            }
            other => {
                self.violation(format!("SCSI command {other:#x}"));
                Self::check_condition(response, Some((5, 0x20, 0)));
            }
        }
    }

    fn check_condition(response: &mut [u8; 512], sense: Option<(u8, u8, u8)>) {
        response[7] = scsi::CHECK_CONDITION;
        if let Some((key, asc, ascq)) = sense {
            response[10..12].copy_from_slice(&20u16.to_be_bytes());
            response[32..34].copy_from_slice(&18u16.to_be_bytes());
            response[34] = 0x70;
            response[36] = key;
            response[41] = 10;
            response[46] = asc;
            response[47] = ascq;
        }
    }

    fn deliver(&mut self, regions: &[(u64, usize)], mut data: &[u8]) {
        for &(address, bytes) in regions {
            let piece = bytes.min(data.len());
            self.device_write(address, &data[..piece]);
            data = &data[piece..];
        }
    }

    fn collect(&mut self, regions: &[(u64, usize)], data: &mut [u8]) {
        let mut at = 0;
        for &(address, bytes) in regions {
            self.device_read(address, &mut data[at..at + bytes]);
            at += bytes;
        }
    }
}

/// The driver's end of the fake.
pub struct Bus(pub Rc<RefCell<Fake>>);

impl Hardware for Bus {
    fn read32(&self, offset: usize) -> u32 {
        self.0.borrow_mut().read(offset)
    }
    fn write32(&mut self, offset: usize, value: u32) {
        self.0.borrow_mut().write(offset, value)
    }
    fn deadline(&self, ms: u64) -> u64 {
        self.0.borrow().time_us + ms * 1000
    }
    fn expired(&self, deadline: u64) -> bool {
        self.0.borrow().time_us >= deadline
    }
    fn pause(&mut self) {
        self.0.borrow_mut().time_us += 1000;
    }
    fn delay_us(&mut self, us: u32) {
        self.0.borrow_mut().time_us += us as u64;
    }
}

/// A fake with its memory, and a test's handles on all of it.
pub struct Rig {
    pub fake: Rc<RefCell<Fake>>,
    pub control: Shared,
    pub window: Shared,
}

impl Rig {
    pub fn with_luns(luns: BTreeMap<u8, Lu>) -> Rig {
        let control = Rc::new(Memory::new(CONTROL_ADDRESS, CONTROL_BYTES));
        let window = Rc::new(Memory::new(WINDOW_ADDRESS, WINDOW_BYTES));
        let fake = Fake {
            hce: 0,
            hcs: 0,
            is: 0,
            ie: 0xffff,
            capabilities: crate::hci::cap::ADDRESS_64 | 31,
            utrlba: 0,
            utmrlba: 0,
            utrlrsr: 0,
            utmrlrsr: 0,
            args: [0; 3],
            errors: [0; 5],
            time_us: 0,
            control: control.clone(),
            window: window.clone(),
            luns,
            log: Vec::new(),
            violations: Vec::new(),
            trace: Rc::new(RefCell::new(Vec::new())),
            faults: Vec::new(),
            uic_faults: VecDeque::new(),
            device_present: true,
            hce_stuck: None,
            ucrdy_stuck: false,
            clear_works: true,
            pending: None,
            doorbells: 0,
            device_init: false,
            device_init_reads: 0,
            attributes: BTreeMap::new(),
            peer_attributes: BTreeMap::new(),
            vendor: BTreeMap::new(),
            hidden_luns: Vec::new(),
            power_mode_result: Some(hcs::PWR_LOCAL),
            power_on_wp: true,
        };
        Rig { fake: Rc::new(RefCell::new(fake)), control: Shared(control), window: Shared(window) }
    }

    /// A phone's shape, as far as anyone has said: `userdata` on a LUN with `persist`, boot firmware and modem state on others.
    /// Sizes are small so that a test can look at every byte. Blocks are 4 KiB.
    pub fn phone() -> Rig {
        let mut luns = BTreeMap::new();
        luns.insert(
            0,
            Lu::new(4096, 256).with_table(&[
                ("ssd", 6, 9),
                ("persist", 10, 19),
                ("misc", 20, 29),
                ("userdata", 30, 199),
                ("frp", 200, 209),
            ]),
        );
        let mut boot = Lu::new(4096, 64).with_table(&[("xbl_a", 6, 19), ("xbl_config_a", 20, 39)]);
        boot.boot_lun = 1;
        luns.insert(1, boot);
        luns.insert(2, Lu::new(4096, 64).with_table(&[("abl_a", 6, 19), ("tz_a", 20, 29), ("boot_a", 30, 39)]));
        luns.insert(3, Lu::new(4096, 64).with_table(&[("modemst1", 6, 19), ("modemst2", 20, 29), ("fsg", 30, 39)]));
        Rig::with_luns(luns)
    }

    pub fn hci(&self) -> Hci<Bus> {
        Hci::new(Bus(self.fake.clone()))
    }

    pub fn bring_up(&self) -> crate::Result<Ufs<Bus, Shared, Shared>> {
        Ufs::bring_up(self.hci(), self.control.clone(), self.window.clone(), &mut NoPlatform)
    }

    /// Fails the test if the driver did anything the specification doesn't allow.
    pub fn assert_clean(&self) {
        let fake = self.fake.borrow();
        assert!(fake.violations.is_empty(), "{:?}", fake.violations);
    }
}
