//! A channel of fake devices that keep the protocol's rules: BSY while a command runs, DRQ for each data block, the
//! interrupt at each change a real device raises it for and at no other; and a bus-master engine that moves a DMA
//! command's data when it is started. What the driver does that a real device would not take is recorded in
//! `Fake::broken`, which every test ends by checking.
use super::*;
use crate::dma::{ACTIVE, FAILED, INTERRUPT, START, TO_MEMORY};
use crate::identify::tests::{MK8026GAX_SECTORS, data, mk8026gax, modern};
use crate::identify::text;
use crate::task::*;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::string::{String, ToString};
use std::vec::Vec;

const IDLE: u8 = 0x50;
/// A device that never clears BSY.
const NEVER: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Then {
    status: u8,
    error: u8,
    intrq: bool,
}

struct Transfer {
    write: bool,
    lba: u64,
    /// Sectors not yet moved, the block in hand among them.
    left: usize,
    per_block: usize,
    block: Vec<u8>,
    at: usize,
}

/// A DMA command waiting for the engine.
struct Dma {
    write: bool,
    lba: u64,
    count: usize,
}

struct Device {
    atapi: bool,
    identify: [u16; 256],
    sectors: u64,
    /// Sectors written. Every other sector reads as `fill` of its address.
    written: BTreeMap<u64, [u8; SECTOR]>,
    /// Count and the three address registers: the byte written last, and the one before.
    registers: [[u8; 2]; 4],
    /// Features, the same way.
    features: [u8; 2],
    /// The Ultra DMA mode it is set to.
    udma: Option<u8>,
    dma: Option<Dma>,
    select: u8,
    status: u8,
    error: u8,
    multiple: u8,
    intrq: bool,
    /// The host has been told of `intrq`.
    told: bool,
    /// Status reads that still say BSY, and what the device shows after them.
    busy: Option<(u32, Then)>,
    transfer: Option<Transfer>,
    resets: u32,
    flushes: u32,
    parked: bool,
    /// Status reads each spell of BSY lasts.
    slowness: u32,
    /// Commands it ends with ABRT.
    refuses: Vec<u8>,
    /// (sector, Error register, times): a transfer that reaches the sector ends there.
    bad: Vec<(u64, u8, u32)>,
    /// (command, times): the command leaves it busy until a reset.
    hangs: Vec<(u8, u32)>,
    /// The reset, counted from 1, after which it never clears BSY.
    dies_at_reset: Option<u32>,
    /// Flushes that end in an error.
    flushes_fail: u32,
    /// The block setting it reports, whatever it was set to.
    reports_multiple: Option<u8>,
    /// Reads after whose last block it still asks for data.
    trailing_requests: u32,
    /// What LBA Mid and LBA High hold after a reset.
    signature: [u8; 2],
    /// An ATAPI device that shows its signature only when it refuses IDENTIFY DEVICE.
    hides_signature: bool,
}

fn ext(command: u8) -> bool {
    matches!(command, READ_SECTORS_EXT | READ_MULTIPLE_EXT | WRITE_SECTORS_EXT | WRITE_MULTIPLE_EXT | READ_DMA_EXT | WRITE_DMA_EXT)
}

fn fill(lba: u64) -> [u8; SECTOR] {
    core::array::from_fn(|at| (lba as usize * 7 + at * 13 + (at >> 8) + (lba >> 8) as usize) as u8)
}

fn expected(lba: u64, sectors: usize) -> Vec<u8> {
    (0..sectors as u64).flat_map(|at| fill(lba + at)).collect()
}

fn physical_byte(address: u64) -> u8 {
    let mixed = address ^ address.rotate_right(11) ^ address.rotate_right(23);
    mixed.wrapping_mul(0x9e37_79b9_7f4a_7c15) as u8
}

fn disk(words: [u16; 256]) -> Device {
    let sectors = Identity::parse(&data(&words)).map_or(0, |identity| identity.sectors);
    Device {
        atapi: false,
        identify: words,
        sectors,
        written: BTreeMap::new(),
        registers: [[0; 2]; 4],
        features: [0; 2],
        udma: match words[88] >> 8 & 0x7f {
            0 => None,
            set => Some(set.ilog2() as u8),
        },
        dma: None,
        select: 0,
        status: IDLE,
        error: 0,
        multiple: 0,
        intrq: false,
        told: false,
        busy: None,
        transfer: None,
        resets: 0,
        flushes: 0,
        parked: false,
        slowness: 1,
        refuses: Vec::new(),
        bad: Vec::new(),
        hangs: Vec::new(),
        dies_at_reset: None,
        flushes_fail: 0,
        reports_multiple: None,
        trailing_requests: 0,
        signature: [0, 0],
        hides_signature: false,
    }
}

fn cdrom() -> Device {
    let mut words = [0u16; 256];
    words[0] = 0x85c0;
    for (word, pair) in words[27..47].iter_mut().zip(b"QEMU DVD-ROM                            ".chunks(2)) {
        *word = u16::from_be_bytes([pair[0], pair[1]]);
    }
    Device { atapi: true, signature: [0x14, 0xeb], ..disk(words) }
}

impl Device {
    fn poll(&mut self) -> u8 {
        match &mut self.busy {
            Some((0, then)) => {
                let then = *then;
                self.finish(then);
                self.status
            }
            Some((reads, _)) => {
                if *reads != NEVER {
                    *reads -= 1;
                }
                BSY | IDLE
            }
            None => self.status,
        }
    }

    fn finish(&mut self, then: Then) {
        self.busy = None;
        (self.status, self.error) = (then.status, then.error);
        if then.intrq {
            (self.intrq, self.told) = (true, false);
        }
    }

    fn after_busy(&mut self, status: u8, error: u8, intrq: bool) {
        self.busy = Some((self.slowness, Then { status, error, intrq }));
    }

    fn done(&mut self) {
        self.after_busy(IDLE, 0, true);
    }

    fn abort(&mut self) {
        self.transfer = None;
        self.after_busy(IDLE | ERR, ABRT, true);
    }

    fn signature(&mut self) {
        let address = if self.hides_signature { [0, 0] } else { self.signature };
        self.registers = [[1, 0], [1, 0], [address[0], 0], [address[1], 0]];
    }

    fn reset(&mut self) {
        self.resets += 1;
        (self.transfer, self.dma, self.intrq, self.multiple, self.select) = (None, None, false, 0, 0);
        self.signature();
        if self.dies_at_reset == Some(self.resets) {
            self.busy = Some((NEVER, Then { status: IDLE, error: 0, intrq: false }));
        } else {
            self.after_busy(if self.atapi { 0 } else { IDLE }, 1, false);
        }
    }

    fn sector(&self, lba: u64) -> [u8; SECTOR] {
        self.written.get(&lba).copied().unwrap_or_else(|| fill(lba))
    }

    fn identify_data(&self) -> Vec<u8> {
        let mut words = self.identify;
        let multiple = self.reports_multiple.unwrap_or(self.multiple);
        words[59] = if multiple == 0 { 0 } else { 0x100 | multiple as u16 };
        words[88] = words[88] & 0x7f | self.udma.map_or(0, |mode| 1 << (8 + mode));
        data(&words).to_vec()
    }

    /// The sector count and address the registers hold, for a 28-bit command or an EXT one.
    fn asked(&self, extended: bool) -> (usize, u64) {
        let r = |register: usize, byte: usize| self.registers[register][byte] as u64;
        let low = r(1, 0) | r(2, 0) << 8 | r(3, 0) << 16;
        if extended {
            let count = (r(0, 1) << 8 | r(0, 0)) as usize;
            (if count == 0 { 65536 } else { count }, low | r(1, 1) << 24 | r(2, 1) << 32 | r(3, 1) << 40)
        } else {
            (if r(0, 0) == 0 { 256 } else { r(0, 0) as usize }, low | (self.select as u64 & 0x0f) << 24)
        }
    }

    fn fail_at(&mut self, lba: u64, error: u8) {
        self.transfer = None;
        for (register, shift) in [(1, 0), (2, 8), (3, 16)] {
            self.registers[register] = [(lba >> shift) as u8, (lba >> (shift + 24)) as u8];
        }
        self.select = self.select & 0xf0 | (lba >> 24) as u8 & 0x0f;
        self.after_busy(IDLE | ERR, error, true);
    }

    fn bad_in(&mut self, lba: u64, sectors: usize) -> Option<(u64, u8)> {
        let found = self.bad.iter_mut().find(|(bad, _, times)| *times != 0 && (lba..lba + sectors as u64).contains(bad))?;
        if found.2 != NEVER {
            found.2 -= 1;
        }
        Some((found.0, found.1))
    }

    /// Readies the next block of a read, or ends the read at a bad sector.
    fn present(&mut self) {
        let (lba, sectors) = {
            let transfer = self.transfer.as_ref().unwrap();
            (transfer.lba, transfer.left.min(transfer.per_block))
        };
        if let Some((bad, error)) = self.bad_in(lba, sectors) {
            return self.fail_at(bad, error);
        }
        let block = (0..sectors as u64).flat_map(|at| self.sector(lba + at)).collect();
        let transfer = self.transfer.as_mut().unwrap();
        (transfer.block, transfer.at) = (block, 0);
        self.after_busy(IDLE | DRQ, 0, true);
    }

    fn execute(&mut self, command: u8, broken: &mut Vec<String>) {
        (self.intrq, self.error) = (false, 0);
        if let Some(hang) = self.hangs.iter_mut().find(|(hung, times)| *hung == command && *times != 0) {
            if hang.1 != NEVER {
                hang.1 -= 1;
            }
            self.busy = Some((NEVER, Then { status: IDLE, error: 0, intrq: false }));
            return;
        }
        if self.refuses.contains(&command) {
            return self.abort();
        }
        let extended = ext(command);
        let multiple = matches!(command, READ_MULTIPLE | READ_MULTIPLE_EXT | WRITE_MULTIPLE | WRITE_MULTIPLE_EXT);
        let write = matches!(command, WRITE_SECTORS | WRITE_SECTORS_EXT | WRITE_MULTIPLE | WRITE_MULTIPLE_EXT | WRITE_DMA | WRITE_DMA_EXT);
        match command {
            IDENTIFY_DEVICE if self.atapi => {
                self.hides_signature = false;
                self.signature();
                self.abort();
            }
            IDENTIFY_DEVICE | IDENTIFY_PACKET_DEVICE if self.atapi == (command == IDENTIFY_PACKET_DEVICE) => {
                self.transfer = Some(Transfer { write: false, lba: 0, left: 1, per_block: 1, block: self.identify_data(), at: 0 });
                self.after_busy(IDLE | DRQ, 0, true);
            }
            SET_FEATURES => {
                let mode = self.registers[0][0];
                // Transfer mode, Ultra DMA, a mode the device has.
                if self.features[0] == 0x03 && mode >> 3 == 0x08 && self.identify[88] >> (mode & 7) & 1 != 0 {
                    self.udma = Some(mode & 7);
                    self.done();
                } else {
                    self.abort();
                }
            }
            READ_DMA | READ_DMA_EXT | WRITE_DMA | WRITE_DMA_EXT => {
                if self.atapi || extended && self.identify[83] & 1 << 10 == 0 {
                    return self.abort();
                }
                if self.udma.is_none() {
                    broken.push(format!("command {command:#04x} to a disk set to no Ultra DMA mode"));
                }
                if self.select & 0x40 == 0 {
                    broken.push(format!("command {command:#04x} without the LBA bit"));
                }
                let (count, lba) = self.asked(extended);
                if lba + count as u64 > self.sectors {
                    return self.fail_at(lba.max(self.sectors), 0x10);
                }
                self.dma = Some(Dma { write, lba, count });
                self.busy = Some((NEVER, Then { status: IDLE, error: 0, intrq: false }));
            }
            SET_MULTIPLE_MODE => {
                let wanted = self.registers[0][0];
                if wanted.is_power_of_two() && wanted <= self.identify[47] as u8 {
                    self.multiple = wanted;
                    self.done();
                } else {
                    self.multiple = 0;
                    self.abort();
                }
            }
            READ_SECTORS | READ_SECTORS_EXT | READ_MULTIPLE | READ_MULTIPLE_EXT | WRITE_SECTORS | WRITE_SECTORS_EXT | WRITE_MULTIPLE
            | WRITE_MULTIPLE_EXT => {
                if self.atapi || multiple && self.multiple == 0 || extended && self.identify[83] & 1 << 10 == 0 {
                    return self.abort();
                }
                if self.select & 0x40 == 0 {
                    broken.push(format!("command {command:#04x} without the LBA bit"));
                }
                let (count, lba) = self.asked(extended);
                if lba + count as u64 > self.sectors {
                    return self.fail_at(lba.max(self.sectors), 0x10);
                }
                let per_block = if multiple { self.multiple as usize } else { 1 };
                self.transfer = Some(Transfer { write, lba, left: count, per_block, block: Vec::new(), at: 0 });
                if write {
                    // The first block is asked for without an interrupt.
                    self.after_busy(IDLE | DRQ, 0, false);
                } else {
                    self.present();
                }
            }
            FLUSH_CACHE | FLUSH_CACHE_EXT => {
                if self.flushes_fail != 0 {
                    self.flushes_fail -= 1;
                    return self.abort();
                }
                self.flushes += 1;
                self.done();
            }
            STANDBY_IMMEDIATE => {
                self.parked = true;
                self.done();
            }
            _ => self.abort(),
        }
    }

    fn data_read(&mut self, out: &mut [u8], broken: &mut Vec<String>) {
        let Some(transfer) = self.transfer.as_mut().filter(|transfer| !transfer.write && self.busy.is_none() && self.status & DRQ != 0) else {
            broken.push(String::from("data read with no data ready"));
            return out.fill(0xff);
        };
        if out.len() > transfer.block.len() - transfer.at {
            broken.push(format!("{} bytes read from a block with {} left", out.len(), transfer.block.len() - transfer.at));
            return out.fill(0xff);
        }
        out.copy_from_slice(&transfer.block[transfer.at..transfer.at + out.len()]);
        transfer.at += out.len();
        if transfer.at < transfer.block.len() {
            return;
        }
        let moved = transfer.block.len() / SECTOR;
        transfer.left -= moved.min(transfer.left);
        transfer.lba += moved as u64;
        if transfer.left != 0 {
            return self.present();
        }
        self.transfer = None;
        if self.trailing_requests != 0 {
            self.trailing_requests -= 1;
            self.after_busy(IDLE | DRQ, 0, true);
        } else {
            self.status = IDLE;
        }
    }

    fn data_written(&mut self, data: &[u8], broken: &mut Vec<String>) {
        let Some(transfer) = self.transfer.as_mut().filter(|transfer| transfer.write && self.busy.is_none() && self.status & DRQ != 0) else {
            return broken.push(String::from("data written with none asked for"));
        };
        let block = transfer.left.min(transfer.per_block) * SECTOR;
        if transfer.block.len() + data.len() > block {
            return broken.push(format!("{} bytes written to a block with {} to go", data.len(), block - transfer.block.len()));
        }
        transfer.block.extend_from_slice(data);
        if transfer.block.len() < block {
            return;
        }
        let (lba, block) = (transfer.lba, core::mem::take(&mut transfer.block));
        let sectors = block.len() / SECTOR;
        transfer.left -= sectors;
        transfer.lba += sectors as u64;
        let more = transfer.left != 0;
        let bad = self.bad_in(lba, sectors);
        for (at, sector) in block.chunks_exact(SECTOR).enumerate() {
            if bad.is_some_and(|(bad, _)| lba + at as u64 >= bad) {
                break;
            }
            self.written.insert(lba + at as u64, sector.try_into().unwrap());
        }
        match bad {
            Some((bad, error)) => self.fail_at(bad, error),
            None if more => self.after_busy(IDLE | DRQ, 0, true),
            None => {
                self.transfer = None;
                self.done();
            }
        }
    }
}

/// A bus-master engine, and the controller it belongs to.
struct Engine {
    modes: Modes,
    ext: bool,
    command: u8,
    status: u8,
    buffer: Vec<u8>,
    /// The bytes the PRD table describes, from the start of `buffer`.
    described: Option<usize>,
    /// A physical source in place of `buffer` for a write to the device.
    physical_source: Option<u64>,
    /// Transfers on the bus it fails.
    fails: u32,
    /// Reads whose byte 7 it moves wrong.
    garbles: u32,
    /// Writes whose byte 7 it moves wrong.
    garbles_writes: u32,
    /// Transfers from a physical source that fail on the bus.
    fails_physical: u32,
    /// The controller's timing as the driver set it, each time.
    timings: Vec<(usize, Option<u8>)>,
}

fn engine(modes: Modes, ext: bool, sectors: usize) -> Engine {
    Engine {
        modes,
        ext,
        command: 0,
        status: 0,
        buffer: vec![0; sectors * SECTOR],
        described: None,
        physical_source: None,
        fails: 0,
        garbles: 0,
        garbles_writes: 0,
        fails_physical: 0,
        timings: Vec::new(),
    }
}

struct Fake {
    devices: [Option<Device>; 2],
    engine: Option<Engine>,
    selected: usize,
    control: u8,
    /// What a position with no device reads as: a bus nothing drives.
    floating: u8,
    /// With no second device the first answers for it, with its registers and a Status of nothing.
    answers_for_second: bool,
    /// The interrupt line doesn't reach the driver.
    deaf: bool,
    /// An interrupt from before is still noted: the next wait for one returns at once.
    stale: bool,
    clock: Cell<u64>,
    log: Vec<String>,
    /// Every command given: position, command, address and sector count as the registers had them.
    commands: Vec<(usize, u8, u64, usize)>,
    controls: Vec<u8>,
    broken: Vec<String>,
    /// Programmed-I/O write blocks whose byte 7 is changed.
    garbles_pio_writes: u32,
}

fn fake(devices: [Option<Device>; 2]) -> Fake {
    Fake {
        devices,
        engine: None,
        selected: 0,
        control: 0,
        floating: 0xff,
        answers_for_second: false,
        deaf: false,
        stale: false,
        clock: Cell::new(0),
        log: Vec::new(),
        commands: Vec::new(),
        controls: Vec::new(),
        broken: Vec::new(),
        garbles_pio_writes: 0,
    }
}

impl Fake {
    /// What a read of `register` gives when no device is at the selected position.
    fn nobody(&mut self, register: u8) -> u8 {
        match &mut self.devices[0] {
            Some(first) if self.answers_for_second && self.selected == 1 => match register {
                STATUS => 0,
                ERROR => first.error,
                DEVICE => first.select,
                _ => first.registers[(register - COUNT) as usize][0],
            },
            _ => self.floating,
        }
    }

    fn device(&mut self, position: usize) -> &mut Device {
        self.devices[position].as_mut().unwrap()
    }

    /// The commands given since `from`, without their registers.
    fn given(&self, from: usize) -> Vec<(usize, u8)> {
        self.commands[from..].iter().map(|&(position, command, ..)| (position, command)).collect()
    }
}

impl Fake {
    /// The driver reads a device register: never while the engine runs, which libata never does either.
    fn touched(&mut self) {
        if self.engine.as_ref().is_some_and(|engine| engine.command & START != 0) {
            self.broken.push(String::from("a device register read while the engine runs"));
        }
    }
}

impl Hw for Fake {
    fn read(&mut self, register: u8) -> u8 {
        self.touched();
        let previous = (self.control & HOB != 0) as usize;
        let Some(device) = self.devices[self.selected].as_mut() else { return self.nobody(register) };
        match register {
            ERROR => device.error,
            COUNT..=LBA_HIGH => device.registers[(register - COUNT) as usize][previous],
            DEVICE => device.select,
            _ => {
                let status = device.poll();
                device.intrq = false;
                status
            }
        }
    }

    fn write(&mut self, register: u8, value: u8) {
        if register == DEVICE {
            self.selected = (value >> 4 & 1) as usize;
            self.devices.iter_mut().flatten().for_each(|device| device.select = value);
            return;
        }
        let ready = self.devices[self.selected].as_ref().is_none_or(|device| device.busy.is_none() && device.status & DRQ == 0);
        if !ready {
            self.broken.push(format!("register {register} written to a device that is busy or wants data"));
            return;
        }
        if register == FEATURES {
            for device in self.devices.iter_mut().flatten() {
                device.features = [value, device.features[0]];
            }
        } else if register != COMMAND {
            // Both devices take what is written, whichever is selected.
            for device in self.devices.iter_mut().flatten() {
                let kept = &mut device.registers[(register - COUNT) as usize];
                *kept = [value, kept[0]];
            }
        } else if let Some(device) = self.devices[self.selected].as_mut() {
            if self.engine.as_ref().is_some_and(|engine| engine.command & START != 0) {
                self.broken.push(format!("command {value:#04x} given while the engine runs"));
            }
            let (count, lba) = device.asked(ext(value));
            self.commands.push((self.selected, value, lba, count));
            device.execute(value, &mut self.broken);
        }
    }

    fn alternate_status(&mut self) -> u8 {
        self.touched();
        match self.devices[self.selected].as_mut() {
            Some(device) => device.poll(),
            None => self.nobody(STATUS),
        }
    }

    fn control(&mut self, value: u8) {
        self.controls.push(value);
        if value & SRST != 0 && self.engine.as_ref().is_some_and(|engine| engine.command & START != 0) {
            self.broken.push(String::from("a reset while the engine runs"));
        }
        if value & SRST != 0 && self.control & SRST == 0 {
            for device in self.devices.iter_mut().flatten() {
                device.busy = Some((NEVER, Then { status: IDLE, error: 0, intrq: false }));
            }
        }
        if value & SRST == 0 && self.control & SRST != 0 {
            self.devices.iter_mut().flatten().for_each(Device::reset);
            self.selected = 0;
        }
        self.control = value;
    }

    fn read_data(&mut self, data: &mut [u8]) {
        match self.devices[self.selected].as_mut() {
            Some(device) => device.data_read(data, &mut self.broken),
            None => self.broken.push(String::from("data read from no device")),
        }
    }

    fn write_data(&mut self, data: &[u8]) {
        match self.devices[self.selected].as_mut() {
            Some(device) if self.garbles_pio_writes != 0 => {
                self.garbles_pio_writes -= 1;
                let mut changed = data.to_vec();
                changed[7] ^= 0x10;
                device.data_written(&changed, &mut self.broken);
            }
            Some(device) => device.data_written(data, &mut self.broken),
            None => self.broken.push(String::from("data written to no device")),
        }
    }

    fn now_ns(&self) -> u64 {
        self.clock.set(self.clock.get() + 100);
        self.clock.get()
    }

    fn pause(&mut self, wait: Wait, waited_ns: u64) -> bool {
        if wait == Wait::Poll {
            self.clock.set(self.clock.get() + if waited_ns < 1_000_000 { 10_000 } else { 1_000_000 });
            return false;
        }
        if core::mem::take(&mut self.stale) {
            return true;
        }
        // A device that is busy finishes in the meantime, unless it never will.
        let heard = !self.deaf && self.control & NIEN == 0;
        if let Some(device) = self.devices[self.selected].as_mut() {
            if let Some((reads, then)) = device.busy
                && reads != NEVER
            {
                device.finish(then);
            }
            if heard && device.intrq && !device.told {
                device.told = true;
                return true;
            }
        }
        self.clock.set(self.clock.get() + 10_000_000);
        false
    }

    fn log(&mut self, line: fmt::Arguments<'_>) {
        self.log.push(line.to_string());
    }
    type BusMaster = Self;
    fn bus_master(&mut self) -> Option<&mut Self> {
        if self.engine.is_some() { Some(self) } else { None }
    }
}

impl BusMaster for Fake {
    fn command(&mut self, value: u8) {
        let engine = self.engine.as_mut().unwrap();
        let was = core::mem::replace(&mut engine.command, value);
        if value & START == 0 {
            engine.status &= !ACTIVE;
            return;
        }
        if was & START != 0 {
            return;
        }
        let Some(described) = engine.described else {
            return self.broken.push(String::from("the engine started with no table"));
        };
        engine.status |= ACTIVE;
        let Some(device) = self.devices[self.selected].as_mut() else { return };
        // A device that took no DMA command, or hangs, moves nothing.
        let Some(Dma { write, lba, count }) = device.dma.take() else { return };
        if write == (value & TO_MEMORY != 0) {
            self.broken.push(String::from("the engine runs the wrong way for the command"));
        }
        if described != count * SECTOR {
            self.broken.push(format!("a table of {described} bytes for {count} sectors"));
        }
        if engine.fails != 0 {
            engine.fails -= 1;
            engine.status |= FAILED;
            return;
        }
        if engine.physical_source.is_some() && engine.fails_physical != 0 {
            engine.fails_physical -= 1;
            engine.status |= FAILED;
            return;
        }
        let bad = device.bad_in(lba, count);
        let good = bad.map_or(count, |(bad, _)| (bad - lba) as usize).min(described / SECTOR);
        let garble = write && good != 0 && engine.garbles_writes != 0;
        if garble {
            engine.garbles_writes -= 1;
        }
        for at in 0..good {
            let physical_source = engine.physical_source;
            let sector = &mut engine.buffer[at * SECTOR..(at + 1) * SECTOR];
            if write {
                let mut sector: [u8; SECTOR] = match physical_source {
                    Some(address) => core::array::from_fn(|byte| physical_byte(address + (at * SECTOR + byte) as u64)),
                    None => sector.try_into().unwrap(),
                };
                if garble && at == 0 {
                    sector[7] ^= 0x10;
                }
                device.written.insert(lba + at as u64, sector);
            } else {
                sector.copy_from_slice(&device.sector(lba + at as u64));
            }
        }
        if !write && engine.garbles != 0 {
            engine.garbles -= 1;
            engine.buffer[7] ^= 0x10;
        }
        engine.status |= INTERRUPT;
        match bad {
            Some((bad, error)) => device.fail_at(bad, error),
            None => {
                engine.status &= !ACTIVE;
                device.done();
            }
        }
    }
    fn status(&mut self) -> u8 {
        self.engine.as_ref().unwrap().status
    }
    fn set_status(&mut self, value: u8) {
        let engine = self.engine.as_mut().unwrap();
        engine.status = value & 0x60 | engine.status & ACTIVE | engine.status & !value & (FAILED | INTERRUPT);
    }
    fn buffer(&mut self) -> &mut [u8] {
        &mut self.engine.as_mut().unwrap().buffer
    }
    fn describe(&mut self, bytes: usize) {
        let engine = self.engine.as_mut().unwrap();
        if engine.command & START != 0 || bytes > engine.buffer.len() {
            self.broken.push(format!("a table of {bytes} bytes written while the engine runs or past its buffer"));
        }
        engine.described = Some(bytes);
        engine.physical_source = None;
    }
    fn describe_physical_source(&mut self, address: u64, bytes: usize) -> bool {
        let engine = self.engine.as_mut().unwrap();
        if engine.command & START != 0 || bytes > engine.buffer.len() {
            self.broken.push(format!("a physical table of {bytes} bytes written while the engine runs or past its limit"));
            return false;
        }
        if !address.is_multiple_of(2) || !bytes.is_multiple_of(2) || bytes == 0 || address.checked_add(bytes as u64).is_none_or(|end| end > 1 << 32) {
            return false;
        }
        engine.described = Some(bytes);
        engine.physical_source = Some(address);
        true
    }
    fn modes(&self) -> Modes {
        self.engine.as_ref().unwrap().modes
    }
    fn ext(&self) -> bool {
        self.engine.as_ref().unwrap().ext
    }
    fn set_mode(&mut self, device: usize, mode: Option<u8>) {
        let engine = self.engine.as_mut().unwrap();
        if engine.modes == Modes::AsLeft {
            self.broken.push(String::from("timing set on a controller as the firmware left it"));
        }
        engine.timings.push((device, mode));
    }
}

fn started(devices: [Option<Device>; 2]) -> Channel<Fake> {
    let mut channel = Channel::new(fake(devices));
    channel.start();
    channel
}

fn drive<H: Hw>(channel: &Channel<H>, device: usize) -> Drive {
    match channel.position(device) {
        Position::Disk(drive) => *drive,
        other => panic!("{other:?} where a disk was expected"),
    }
}

fn ended_well(channel: &Channel<Fake>) {
    assert_eq!(channel.hw.broken, Vec::<String>::new());
}

const SECOND: u64 = 1_000_000_000;

#[test]
fn start_resets_the_channel_and_readies_its_disk() {
    let channel = started([Some(disk(modern(1 << 20))), None]);
    assert_eq!(channel.hw.controls, [SRST, 0], "reset held, then let go with the interrupt on");
    let found = drive(&channel, 0);
    assert_eq!((found.identity.sectors, found.multiple, found.given_up), (1 << 20, 16, false));
    assert_eq!(text(&found.identity.model), "QEMU HARDDISK");
    assert_eq!(*channel.position(1), Position::Empty);
    assert_eq!(channel.hw.given(0), [(0, IDENTIFY_DEVICE), (0, SET_MULTIPLE_MODE), (0, IDENTIFY_DEVICE)]);
    assert_eq!(channel.hw.commands[1].3, 16, "the largest block the disk has");
    assert_eq!(channel.counts, Counts { interrupts: 3, ..Counts::default() });
    assert!(channel.hw.clock.get() < SECOND);
    ended_well(&channel);
}

#[test]
fn a_channel_with_nothing_on_it_is_known_at_once() {
    for floating in [0xff, 0x7f, 0x00] {
        let mut channel = Channel::new(fake([None, None]));
        channel.hw.floating = floating;
        channel.start();
        assert_eq!((*channel.position(0), *channel.position(1)), (Position::Empty, Position::Empty), "{floating:#x}");
        assert!(channel.hw.commands.is_empty() && channel.hw.clock.get() < SECOND);
        assert_eq!(channel.read(0, 0, &mut [0; SECTOR]), Err(Error::Absent));
        assert_eq!(channel.stop([true, true]), Stopped { flushed: true, parked: true, quiet: true });
        assert_eq!(channel.hw.controls.last(), Some(&NIEN));
    }
}

#[test]
fn a_first_device_answering_for_a_missing_second_is_not_taken_for_a_disk() {
    let mut channel = Channel::new(fake([Some(disk(mk8026gax())), None]));
    channel.hw.answers_for_second = true;
    channel.start();
    assert_eq!(*channel.position(1), Position::Empty);
    assert_eq!(drive(&channel, 0).multiple, 16);
    assert!(channel.hw.commands.iter().all(|&(position, ..)| position == 0));
    let mut read = [0u8; 2 * SECTOR];
    assert_eq!(channel.read(0, 7, &mut read), Ok(()));
    assert_eq!(read[..], expected(7, 2)[..]);
    ended_well(&channel);
}

#[test]
fn a_command_nothing_takes_means_nobody_is_there() {
    // A first device that gives its own Status for the second position: the signature and Status look like a disk's,
    // and only IDENTIFY DEVICE going unanswered tells.
    let mut channel = Channel::new(fake([Some(disk(modern(4096))), None]));
    channel.hw.answers_for_second = true;
    channel.hw.floating = IDLE;
    let mut hw = Mirror(channel.hw);
    hw.0.control(0);
    let mut channel = Channel::new(hw);
    channel.start();
    assert_eq!(*channel.position(1), Position::Empty);
    assert_eq!(drive(&channel, 0).multiple, 16);
    assert_eq!(channel.counts.unsignalled, 1, "no interrupt came for the command nobody took");
    assert!(channel.hw.0.broken.is_empty());
}

/// A `Fake` whose first device answers the second position's Status with its own idle Status.
struct Mirror(Fake);

impl Hw for Mirror {
    fn read(&mut self, register: u8) -> u8 {
        if self.0.selected == 1 && register == STATUS { IDLE } else { self.0.read(register) }
    }
    fn write(&mut self, register: u8, value: u8) {
        self.0.write(register, value);
    }
    fn alternate_status(&mut self) -> u8 {
        if self.0.selected == 1 { IDLE } else { self.0.alternate_status() }
    }
    fn control(&mut self, value: u8) {
        self.0.control(value);
    }
    fn read_data(&mut self, data: &mut [u8]) {
        self.0.read_data(data);
    }
    fn write_data(&mut self, data: &[u8]) {
        self.0.write_data(data);
    }
    fn now_ns(&self) -> u64 {
        self.0.now_ns()
    }
    fn pause(&mut self, wait: Wait, waited_ns: u64) -> bool {
        self.0.pause(wait, waited_ns)
    }
    fn log(&mut self, line: fmt::Arguments<'_>) {
        self.0.log(line);
    }
    type BusMaster = Fake;
    fn bus_master(&mut self) -> Option<&mut Fake> {
        self.0.bus_master()
    }
}

#[test]
fn an_atapi_device_is_refused_by_name_and_the_disk_beside_it_serves() {
    let mut channel = started([Some(disk(modern(4096))), Some(cdrom())]);
    let Position::Refused(Refusal::Atapi(Some(model))) = channel.position(1) else { panic!("{:?}", channel.position(1)) };
    assert_eq!(text(model), "QEMU DVD-ROM");
    assert_eq!(channel.hw.given(0), [(0, IDENTIFY_DEVICE), (1, IDENTIFY_PACKET_DEVICE), (0, SET_MULTIPLE_MODE), (0, IDENTIFY_DEVICE)]);
    let mut read = [0u8; SECTOR];
    assert_eq!(channel.read(0, 4095, &mut read), Ok(()));
    assert_eq!(read, fill(4095));
    assert_eq!(channel.read(1, 0, &mut read), Err(Error::Absent));
    assert_eq!(channel.write(1, 0, &read), Err(Error::Absent));
    assert_eq!(channel.flush(1), Err(Error::Absent));
    // It is not spun down or flushed either: nothing is sent to it once it is refused.
    let before = channel.hw.commands.len();
    assert_eq!(channel.stop([true, true]), Stopped { flushed: true, parked: true, quiet: true });
    assert_eq!(channel.hw.given(before), [(0, FLUSH_CACHE_EXT), (0, STANDBY_IMMEDIATE)]);
    ended_well(&channel);
}

#[test]
fn an_atapi_device_alone_or_one_that_shows_its_signature_late_is_refused_too() {
    let channel = started([Some(cdrom()), None]);
    assert!(matches!(channel.position(0), Position::Refused(Refusal::Atapi(Some(_)))));
    ended_well(&channel);
    let mut late = cdrom();
    late.hides_signature = true;
    let channel = started([Some(late), None]);
    assert!(matches!(channel.position(0), Position::Refused(Refusal::Atapi(Some(_)))), "{:?}", channel.position(0));
    assert_eq!(channel.hw.given(0), [(0, IDENTIFY_DEVICE), (0, IDENTIFY_PACKET_DEVICE)]);
    ended_well(&channel);
}

#[test]
fn a_device_with_another_signature_or_outside_what_is_driven_is_refused_with_the_reason() {
    // A port multiplier's signature, from a SATA bridge: nothing is sent to it.
    let mut odd = disk(modern(4096));
    odd.signature = [0x69, 0x96];
    let channel = started([Some(odd), Some(disk(mk8026gax()))]);
    assert_eq!(*channel.position(0), Position::Refused(Refusal::Signature(0x69, 0x96)));
    assert!(channel.hw.commands.iter().all(|&(position, ..)| position == 1));
    assert_eq!(drive(&channel, 1).multiple, 16);
    ended_well(&channel);
    let mut words = modern(4096);
    words[49] &= !(1 << 9);
    let channel = started([Some(disk(words)), None]);
    assert_eq!(*channel.position(0), Position::Refused(Refusal::Unsupported("no LBA addressing")));
    assert_eq!(channel.hw.given(0), [(0, IDENTIFY_DEVICE)]);
    ended_well(&channel);
}

#[test]
fn a_device_that_never_leaves_reset_is_given_31_seconds_and_the_other_position_serves() {
    let mut dead = disk(modern(4096));
    dead.dies_at_reset = Some(1);
    let mut channel = started([Some(dead), Some(disk(mk8026gax()))]);
    assert_eq!(*channel.position(0), Position::Refused(Refusal::Silent(Error::Timeout { status: BSY | IDLE })));
    assert!((31 * SECOND..32 * SECOND).contains(&channel.hw.clock.get()));
    assert_eq!(drive(&channel, 1).multiple, 16);
    let mut read = [0u8; SECTOR];
    assert_eq!(channel.read(1, MK8026GAX_SECTORS - 1, &mut read), Ok(()));
    assert_eq!(read, fill(MK8026GAX_SECTORS - 1));
    assert_eq!(channel.read(0, 0, &mut read), Err(Error::Absent));
    ended_well(&channel);
}

#[test]
fn a_read_comes_in_the_disks_blocks_with_an_interrupt_for_each() {
    for slowness in [0, 1, 5] {
        let mut device = disk(modern(1 << 20));
        device.slowness = slowness;
        let mut channel = started([Some(device), None]);
        let interrupts = channel.counts.interrupts;
        let mut read = vec![0u8; 40 * SECTOR];
        assert_eq!(channel.read(0, 100, &mut read), Ok(()));
        assert_eq!(read, expected(100, 40));
        assert_eq!(channel.hw.commands.last(), Some(&(0, READ_MULTIPLE, 100, 40)));
        assert_eq!(channel.counts.interrupts - interrupts, 3, "blocks of 16, 16 and 8 sectors");
        assert_eq!(channel.counts.unsignalled, 0);
        ended_well(&channel);
    }
}

#[test]
fn a_write_is_asked_for_block_by_block_and_lands() {
    for slowness in [0, 1, 5] {
        let mut device = disk(modern(1 << 20));
        device.slowness = slowness;
        let mut channel = started([Some(device), None]);
        let interrupts = channel.counts.interrupts;
        let data: Vec<u8> = (0..40 * SECTOR).map(|at| (at * 3 + (at >> 9)) as u8).collect();
        assert_eq!(channel.write(0, 1000, &data), Ok(()));
        assert_eq!(channel.hw.commands.last(), Some(&(0, WRITE_MULTIPLE, 1000, 40)));
        assert_eq!(channel.counts.interrupts - interrupts, 3, "one for each block taken; the first is asked for without");
        let device = channel.hw.device(0);
        assert_eq!(device.written.len(), 40);
        assert!(data.chunks(SECTOR).enumerate().all(|(at, sector)| device.written[&(1000 + at as u64)][..] == *sector));
        let mut read = vec![0u8; 42 * SECTOR];
        assert_eq!(channel.read(0, 999, &mut read), Ok(()));
        assert_eq!(read[SECTOR..41 * SECTOR], data[..]);
        assert_eq!((read[..SECTOR].to_vec(), read[41 * SECTOR..].to_vec()), (fill(999).to_vec(), fill(1040).to_vec()));
        ended_well(&channel);
    }
}

#[test]
fn a_request_longer_than_one_command_is_cut_every_256_sectors() {
    let mut channel = started([Some(disk(modern(1 << 20))), None]);
    let before = channel.hw.commands.len();
    let mut read = vec![0u8; 600 * SECTOR];
    assert_eq!(channel.read(0, 5, &mut read), Ok(()));
    assert_eq!(read, expected(5, 600));
    assert_eq!(channel.hw.commands[before..], [(0, READ_MULTIPLE, 5, 256), (0, READ_MULTIPLE, 261, 256), (0, READ_MULTIPLE, 517, 88)]);
    let data: Vec<u8> = (0..2048 * SECTOR).map(|at| (at ^ at >> 8 ^ at >> 16) as u8).collect();
    let before = channel.hw.commands.len();
    assert_eq!(channel.write(0, 70_000, &data), Ok(()));
    assert_eq!(channel.hw.commands.len() - before, 8);
    assert!(channel.hw.commands[before..].iter().enumerate().all(|(at, command)| *command == (0, WRITE_MULTIPLE, 70_000 + 256 * at as u64, 256)));
    let mut back = vec![0u8; 2048 * SECTOR];
    assert_eq!(channel.read(0, 70_000, &mut back), Ok(()));
    assert!(back == data);
    ended_well(&channel);
}

#[test]
fn a_disk_without_block_commands_is_driven_a_sector_at_a_time() {
    let mut words = mk8026gax();
    words[47] = 0;
    let mut channel = started([Some(disk(words)), None]);
    assert_eq!(drive(&channel, 0).multiple, 0);
    assert_eq!(channel.hw.given(0), [(0, IDENTIFY_DEVICE)]);
    let interrupts = channel.counts.interrupts;
    let data = expected(900, 3);
    assert_eq!(channel.write(0, 20, &data), Ok(()));
    let mut read = vec![0u8; 3 * SECTOR];
    assert_eq!(channel.read(0, 20, &mut read), Ok(()));
    assert_eq!(read, data);
    assert_eq!(channel.hw.commands[1..], [(0, WRITE_SECTORS, 20, 3), (0, READ_SECTORS, 20, 3)]);
    assert_eq!(channel.counts.interrupts - interrupts, 6);
    ended_well(&channel);
}

#[test]
fn a_block_size_the_disk_did_not_take_is_not_used() {
    let mut refusing = disk(modern(4096));
    refusing.refuses.push(SET_MULTIPLE_MODE);
    let mut lying = disk(modern(4096));
    lying.reports_multiple = Some(8);
    for device in [refusing, lying] {
        let mut channel = started([Some(device), None]);
        assert_eq!(drive(&channel, 0).multiple, 0);
        let mut read = vec![0u8; 20 * SECTOR];
        assert_eq!(channel.read(0, 30, &mut read), Ok(()));
        assert_eq!(read, expected(30, 20));
        assert_eq!(channel.hw.commands.last(), Some(&(0, READ_SECTORS, 30, 20)));
        ended_well(&channel);
    }
}

#[test]
fn sectors_past_the_28_bit_limit_are_reached_with_ext_commands_and_those_below_without() {
    let mut channel = started([Some(disk(modern(400_000_000))), None]);
    let before = channel.hw.commands.len();
    let mut read = vec![0u8; 8 * SECTOR];
    assert_eq!(channel.read(0, 0x0fff_ffff - 8, &mut read), Ok(()));
    assert_eq!(read, expected(0x0fff_ffff - 8, 8));
    assert_eq!(channel.read(0, 0x0fff_ffff - 4, &mut read), Ok(()));
    assert_eq!(read, expected(0x0fff_ffff - 4, 8));
    assert_eq!(channel.read(0, 399_999_992, &mut read), Ok(()));
    assert_eq!(read, expected(399_999_992, 8));
    assert_eq!(
        channel.hw.commands[before..],
        [(0, READ_MULTIPLE, 0x0fff_ffff - 8, 8), (0, READ_MULTIPLE_EXT, 0x0fff_ffff - 4, 8), (0, READ_MULTIPLE_EXT, 399_999_992, 8)]
    );
    // A write across the limit: the command that reaches it is the first EXT one.
    let data: Vec<u8> = (0..600 * SECTOR).map(|at| (at * 5 + (at >> 9)) as u8).collect();
    let before = channel.hw.commands.len();
    assert_eq!(channel.write(0, 0x0fff_ffff - 300, &data), Ok(()));
    assert_eq!(
        channel.hw.commands[before..],
        [(0, WRITE_MULTIPLE, 0x0fff_ffff - 300, 256), (0, WRITE_MULTIPLE_EXT, 0x0fff_ffff - 44, 256), (0, WRITE_MULTIPLE_EXT, 0x0fff_ffff + 212, 88)]
    );
    let mut back = vec![0u8; 600 * SECTOR];
    assert_eq!(channel.read(0, 0x0fff_ffff - 300, &mut back), Ok(()));
    assert!(back == data);
    ended_well(&channel);
}

#[test]
fn a_disk_mk8026gax_is_driven_with_28_bit_commands_to_its_last_sector() {
    let mut channel = started([Some(disk(mk8026gax())), None]);
    assert_eq!(drive(&channel, 0).multiple, 16);
    let last = MK8026GAX_SECTORS - 1;
    let data = expected(5, 1);
    assert_eq!(channel.write(0, last, &data), Ok(()));
    let mut read = [0u8; SECTOR];
    assert_eq!(channel.read(0, last, &mut read), Ok(()));
    assert_eq!(read[..], data[..]);
    assert_eq!(channel.flush(0), Ok(()));
    assert_eq!(channel.hw.commands[3..], [(0, WRITE_MULTIPLE, last, 1), (0, READ_MULTIPLE, last, 1), (0, FLUSH_CACHE, 0, 256)]);
    ended_well(&channel);
}

#[test]
fn a_failed_read_is_sent_again_and_the_log_has_the_error_decoded() {
    let mut device = disk(modern(4096));
    device.bad.push((205, 0x40, 1));
    let mut channel = started([Some(device), None]);
    let mut read = vec![0u8; 16 * SECTOR];
    assert_eq!(channel.read(0, 200, &mut read), Ok(()));
    assert_eq!(read, expected(200, 16));
    assert_eq!(
        channel.hw.log,
        [
            "master: READ MULTIPLE of 16 sectors at 200: status 0x51 (DRDY DSC ERR), error 0x40 (UNC), the device's address 205; attempt 1, sending it again",
            "master: READ MULTIPLE succeeded on attempt 2",
        ]
    );
    assert_eq!((channel.counts.retries, channel.counts.resets), (1, 0));
    ended_well(&channel);
}

#[test]
fn a_sector_that_stays_bad_fails_its_request_after_three_attempts_and_the_disk_goes_on() {
    let mut device = disk(modern(400_000_000));
    device.bad.push((300_000_003, 0x10, NEVER));
    let mut channel = started([Some(device), None]);
    let before = channel.hw.commands.len();
    let mut read = vec![0u8; 16 * SECTOR];
    assert_eq!(channel.read(0, 300_000_000, &mut read), Err(Error::Device { status: IDLE | ERR, error: 0x10 }));
    assert_eq!(channel.hw.given(before), [(0, READ_MULTIPLE_EXT); 3]);
    assert_eq!(channel.hw.log.len(), 3);
    assert!(channel.hw.log[1].ends_with("error 0x10 (IDNF), the device's address 300000003; attempt 2, sending it again"), "{}", channel.hw.log[1]);
    assert!(channel.hw.log[2].ends_with("attempt 3, the request fails"), "{}", channel.hw.log[2]);
    assert_eq!(channel.hw.control, 0, "the registers read their last bytes again");
    assert_eq!(channel.read(0, 300_000_016, &mut read), Ok(()));
    assert_eq!(read, expected(300_000_016, 16));
    ended_well(&channel);
}

#[test]
fn a_failed_write_is_sent_again_whole() {
    let mut device = disk(modern(4096));
    device.bad.push((40, 0x04, 1));
    let mut channel = started([Some(device), None]);
    let data = expected(7000, 48);
    assert_eq!(channel.write(0, 16, &data), Ok(()));
    assert!(channel.hw.log[0].starts_with("master: WRITE MULTIPLE of 48 sectors at 16: status 0x51 (DRDY DSC ERR), error 0x04 (ABRT), the device's address 40;"));
    let mut read = vec![0u8; 48 * SECTOR];
    assert_eq!(channel.read(0, 16, &mut read), Ok(()));
    assert_eq!(read, data);
    ended_well(&channel);
}

#[test]
fn a_device_fault_is_not_tried_again() {
    let mut device = disk(modern(4096));
    device.bad.push((9, ABRT, NEVER));
    let started = started([Some(device), None]);
    // The fake ends the command with ERR; the fault bit is added as a failing device would show it.
    let before = started.hw.commands.len();
    let mut channel = Channel { hw: Faulting(started.hw), positions: started.positions, status_before: 0, counts: Counts::default(), reach: Reach::All, proof_sectors: 1, write_proof_sectors: 0, write_proofs: started.write_proofs };
    assert_eq!(channel.read(0, 8, &mut [0u8; 2 * SECTOR]), Err(Error::Device { status: IDLE | ERR | DF, error: ABRT }));
    assert_eq!(channel.hw.0.given(before), [(0, READ_MULTIPLE)]);
    assert!(channel.hw.0.log[0].ends_with("attempt 1, the request fails") && channel.hw.0.log[0].contains("(DRDY DF DSC ERR)"), "{}", channel.hw.0.log[0]);
}

/// A `Fake` whose device shows DF with every ERR.
struct Faulting(Fake);

impl Hw for Faulting {
    fn read(&mut self, register: u8) -> u8 {
        match (register, self.0.read(register)) {
            (STATUS, status) if status & ERR != 0 => status | DF,
            (_, value) => value,
        }
    }
    fn write(&mut self, register: u8, value: u8) {
        self.0.write(register, value);
    }
    fn alternate_status(&mut self) -> u8 {
        self.0.alternate_status()
    }
    fn control(&mut self, value: u8) {
        self.0.control(value);
    }
    fn read_data(&mut self, data: &mut [u8]) {
        self.0.read_data(data);
    }
    fn write_data(&mut self, data: &[u8]) {
        self.0.write_data(data);
    }
    fn now_ns(&self) -> u64 {
        self.0.now_ns()
    }
    fn pause(&mut self, wait: Wait, waited_ns: u64) -> bool {
        self.0.pause(wait, waited_ns)
    }
    fn log(&mut self, line: fmt::Arguments<'_>) {
        self.0.log(line);
    }
    type BusMaster = Fake;
    fn bus_master(&mut self) -> Option<&mut Fake> {
        self.0.bus_master()
    }
}

#[test]
fn a_command_the_disk_never_ends_is_followed_by_a_reset_and_sent_again() {
    let mut device = disk(modern(4096));
    device.hangs.push((READ_MULTIPLE, 1));
    let mut channel = started([Some(device), Some(disk(mk8026gax()))]);
    let (before, started_at) = (channel.hw.commands.len(), channel.hw.clock.get());
    let mut read = vec![0u8; 16 * SECTOR];
    assert_eq!(channel.read(0, 64, &mut read), Ok(()));
    assert_eq!(read, expected(64, 16));
    assert!((30 * SECOND..31 * SECOND).contains(&(channel.hw.clock.get() - started_at)));
    // Both disks lost their settings to the reset and have them back, checked.
    assert_eq!(
        channel.hw.given(before),
        [(0, READ_MULTIPLE), (0, SET_MULTIPLE_MODE), (0, IDENTIFY_DEVICE), (1, SET_MULTIPLE_MODE), (1, IDENTIFY_DEVICE), (0, READ_MULTIPLE)]
    );
    assert_eq!((drive(&channel, 0).multiple, drive(&channel, 1).multiple), (16, 16));
    assert_eq!((channel.counts.resets, channel.counts.retries), (1, 1));
    assert_eq!(channel.hw.log[0], "master: READ MULTIPLE of 16 sectors at 64: not ended in time, status 0xd0 (BSY DRDY DSC); attempt 1, sending it again");
    assert_eq!(channel.read(1, 64, &mut read), Ok(()));
    ended_well(&channel);
}

#[test]
fn a_disk_that_does_not_come_back_from_a_reset_is_given_up_and_the_other_goes_on() {
    let mut device = disk(modern(4096));
    device.hangs.push((WRITE_MULTIPLE, NEVER));
    device.dies_at_reset = Some(2);
    let mut channel = started([Some(device), Some(disk(mk8026gax()))]);
    let data = expected(1, 16);
    assert_eq!(channel.write(0, 64, &data), Err(Error::GivenUp));
    assert_eq!(channel.hw.log.len(), 2);
    assert_eq!(channel.hw.log[1], "master: given up after a reset: not ended in time, status 0xd0 (BSY DRDY DSC)");
    assert!(drive(&channel, 0).given_up);
    assert_eq!(channel.read(0, 0, &mut [0u8; SECTOR]), Err(Error::GivenUp));
    assert_eq!(channel.flush(0), Err(Error::GivenUp));
    // The other disk has its block size back and serves.
    assert_eq!(channel.write(1, 64, &data), Ok(()));
    let mut read = vec![0u8; 16 * SECTOR];
    assert_eq!(channel.read(1, 64, &mut read), Ok(()));
    assert_eq!(read, data);
    assert_eq!(channel.hw.commands.last(), Some(&(1, READ_MULTIPLE, 64, 16)));
    // What was to be flushed on the lost disk was not, and it is not parked.
    assert_eq!(channel.stop([true, true]), Stopped { flushed: false, parked: false, quiet: false });
    assert!(channel.hw.device(1).parked && channel.hw.device(1).flushes == 1);
    ended_well(&channel);
}

#[test]
fn a_disk_that_asks_for_data_after_the_last_block_is_reset() {
    let mut device = disk(modern(4096));
    device.trailing_requests = 1;
    let mut channel = started([Some(device), None]);
    // Start's own IDENTIFY DEVICE met it: the position is refused, and the reset left the bus usable.
    assert_eq!(*channel.position(0), Position::Refused(Refusal::Silent(Error::Protocol { status: IDLE | DRQ })));
    assert_eq!(channel.hw.device(0).resets, 2);
    // Met during a transfer, the command is sent again after the reset.
    let mut channel = started([Some(disk(modern(4096))), None]);
    channel.hw.device(0).trailing_requests = 1;
    let mut read = vec![0u8; 32 * SECTOR];
    assert_eq!(channel.read(0, 0, &mut read), Ok(()));
    assert_eq!(read, expected(0, 32));
    assert_eq!((channel.counts.resets, channel.counts.retries), (1, 1));
    assert_eq!(channel.hw.log[0], "master: READ MULTIPLE of 32 sectors at 0: out of step, status 0x58 (DRDY DSC DRQ); attempt 1, sending it again");
    ended_well(&channel);
}

#[test]
fn a_flush_goes_to_a_disk_with_its_write_cache_on_and_is_never_sent_twice() {
    let mut channel = started([Some(disk(modern(4096))), Some(disk(mk8026gax()))]);
    let before = channel.hw.commands.len();
    assert_eq!((channel.flush(0), channel.flush(1)), (Ok(()), Ok(())));
    assert_eq!(channel.hw.given(before), [(0, FLUSH_CACHE_EXT), (1, FLUSH_CACHE)]);
    // The disk dropped what it couldn't write: asking again would succeed without it.
    channel.hw.device(0).flushes_fail = 1;
    let before = channel.hw.commands.len();
    assert_eq!(channel.flush(0), Err(Error::Device { status: IDLE | ERR, error: ABRT }));
    assert_eq!(channel.hw.given(before), [(0, FLUSH_CACHE_EXT)]);
    assert_eq!(channel.hw.log, ["master: FLUSH CACHE EXT: status 0x51 (DRDY DSC ERR), error 0x04 (ABRT); attempt 1, the request fails"]);
    assert_eq!(channel.flush(0), Ok(()));
    // Without a write cache there is nothing to write out.
    let mut words = mk8026gax();
    words[85] &= !(1 << 5);
    let mut channel = started([Some(disk(words)), None]);
    let before = channel.hw.commands.len();
    assert_eq!(channel.flush(0), Ok(()));
    assert_eq!(channel.hw.commands.len(), before);
    ended_well(&channel);
}

#[test]
fn a_stop_flushes_what_was_written_spins_every_disk_down_and_takes_both_off_the_interrupt() {
    let mut channel = started([Some(disk(modern(4096))), Some(disk(mk8026gax()))]);
    let before = channel.hw.commands.len();
    assert_eq!(channel.stop([true, false]), Stopped { flushed: true, parked: true, quiet: true });
    assert_eq!(channel.hw.given(before), [(0, FLUSH_CACHE_EXT), (0, STANDBY_IMMEDIATE), (1, STANDBY_IMMEDIATE)]);
    assert_eq!(channel.hw.controls.last(), Some(&NIEN));
    assert!(channel.hw.device(0).parked && channel.hw.device(1).parked);
    assert_eq!((channel.hw.device(0).flushes, channel.hw.device(1).flushes), (1, 0));
    ended_well(&channel);
    // A disk that refuses to spin down, or fails its flush, is reported as it was left.
    let mut device = disk(modern(4096));
    device.refuses.push(STANDBY_IMMEDIATE);
    device.flushes_fail = 1;
    let mut channel = started([Some(device), None]);
    assert_eq!(channel.stop([true, false]), Stopped { flushed: false, parked: false, quiet: true });
    assert_eq!(channel.hw.controls.last(), Some(&NIEN));
    ended_well(&channel);
}

#[test]
fn a_line_that_never_signals_costs_time_and_no_data() {
    let mut channel = Channel::new(fake([Some(disk(modern(4096))), None]));
    channel.hw.deaf = true;
    channel.start();
    assert_eq!(drive(&channel, 0).multiple, 16);
    let (unsignalled, started_at) = (channel.counts.unsignalled, channel.hw.clock.get());
    let data = expected(50, 40);
    assert_eq!(channel.write(0, 300, &data), Ok(()));
    let mut read = vec![0u8; 40 * SECTOR];
    assert_eq!(channel.read(0, 300, &mut read), Ok(()));
    assert_eq!(read, data);
    assert_eq!((channel.counts.interrupts, channel.counts.unsignalled - unsignalled), (0, 6));
    assert!((60_000_000..70_000_000).contains(&(channel.hw.clock.get() - started_at)), "10 ms for each block");
    ended_well(&channel);
}

#[test]
fn an_interrupt_noted_before_does_not_end_a_wait_early() {
    let mut device = disk(modern(4096));
    device.slowness = 3;
    let mut channel = started([Some(device), None]);
    let data = expected(77, 40);
    channel.hw.stale = true;
    assert_eq!(channel.write(0, 300, &data), Ok(()));
    let mut read = vec![0u8; 40 * SECTOR];
    channel.hw.stale = true;
    assert_eq!(channel.read(0, 300, &mut read), Ok(()));
    assert_eq!(read, data);
    assert_eq!(channel.counts.unsignalled, 0);
    ended_well(&channel);
}

#[test]
fn a_run_that_was_ended_in_the_middle_of_a_write_leaves_nothing_the_next_start_trips_on() {
    let mut hw = fake([Some(disk(modern(4096))), None]);
    // The run before set the block size and was ended with the device waiting for the second block of a write.
    hw.device(0).multiple = 16;
    hw.device(0).status = IDLE | DRQ;
    hw.device(0).transfer = Some(Transfer { write: true, lba: 32, left: 16, per_block: 16, block: vec![0xee; 5 * SECTOR], at: 0 });
    hw.device(0).intrq = true;
    let mut channel = Channel::new(hw);
    channel.start();
    assert_eq!(channel.status_before, IDLE | DRQ);
    assert_eq!(drive(&channel, 0).multiple, 16);
    assert!(channel.hw.device(0).written.is_empty(), "the block the dead run had not finished is dropped");
    let mut read = vec![0u8; 16 * SECTOR];
    assert_eq!(channel.read(0, 32, &mut read), Ok(()));
    assert_eq!(read, expected(32, 16));
    ended_well(&channel);
}

mod bus_master;
