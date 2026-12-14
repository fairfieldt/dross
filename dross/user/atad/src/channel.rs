//! One parallel ATA channel: the reset every run starts with, what is at its two positions, and the commands its disks
//! are driven with in PIO, one at a time.
//!
//! Nothing is taken from an earlier run. `start` resets both devices (a run ended in the middle of a command leaves a
//! device waiting for data, which only a reset ends), reads each position's signature and identity, and sets what
//! later commands rely on itself.
//!
//! A command's steps follow the device's interrupt. The device raises it when a data block is ready to be read, when
//! it has taken a block written to it, and when a command without data is done. The driver then reads Alternate
//! Status, which doesn't answer the interrupt, and once BSY is clear the Status register, which does. A wait that the
//! interrupt doesn't end is ended by time (`Hw::pause`): a line that never signals costs speed and no data, and
//! `Counts::unsignalled` says how often. Where the device raises none (after a reset, while it takes a command,
//! before the first block of a write) the driver polls.
//!
//! A command the device ends with an error is tried again, `ATTEMPTS` times in all. One it doesn't end, or ends out
//! of step, is followed by a reset, after which each disk's settings are put back and its identity read again; a disk
//! that doesn't come back is given up for the run, and the other position goes on.
//!
//! With a bus-master engine (`Hw::bus_master`), `start` also sets each disk up for Ultra DMA as the engine's
//! controller has it (`dma::Modes`) and proves it: the disk's first sectors read by DMA must match what programmed
//! I/O reads of them, byte for byte (`Channel::proof_sectors`). Then the transfers `Channel::reach` names go by DMA,
//! each through the engine's buffer and bounded by the same time as any other. Where writes go by DMA, each disk's
//! first `Channel::write_proof_sectors` written are read back in programmed I/O before the request is answered, and
//! must be what was asked; sectors that aren't are written again in programmed I/O. A DMA command that fails in any
//! way, a proof that differs, and any reset end DMA for the run: the engine is stopped, the channel reset where a command
//! didn't end, and from then on every disk is driven in programmed I/O, starting with the failed command's next
//! attempt.
//!
//! While the engine runs the driver touches only the engine, as Linux's libata does: the device's registers are read
//! once the engine has latched the device's interrupt or a failure, or the command's time is up, and the engine has
//! been stopped.
use crate::dma::{self, BusMaster, Modes};
use crate::identify::{self, BYTES, Identity, SECTOR};
use crate::task::{self, Address, Task};
use alloc::{format, string::String, vec};
use core::fmt::{self, Write};

/// Command block registers, by their offset. Register 0 is the data register (`Hw::read_data`, `Hw::write_data`).
/// Error is read where Features is written.
const ERROR: u8 = 1;
const FEATURES: u8 = 1;
const COUNT: u8 = 2;
const LBA_LOW: u8 = 3;
const LBA_MID: u8 = 4;
const LBA_HIGH: u8 = 5;
const DEVICE: u8 = 6;
const STATUS: u8 = 7;
const COMMAND: u8 = 7;

pub const BSY: u8 = 0x80;
pub const DF: u8 = 0x20;
pub const DRQ: u8 = 0x08;
pub const ERR: u8 = 0x01;
/// The Error register's bit for a command the device doesn't have, or refuses.
pub const ABRT: u8 = 0x04;
const STATUS_BITS: [&str; 8] = ["ERR", "IDX", "CORR", "DRQ", "DSC", "DF", "DRDY", "BSY"];
const ERROR_BITS: [&str; 8] = ["AMNF", "TK0NF", "ABRT", "MCR", "IDNF", "MC", "UNC", "ICRC"];

/// Device Control. nIEN keeps both devices off the interrupt line, SRST holds both in reset, and HOB has the count
/// and address registers read the bytes an EXT command wrote first.
pub const NIEN: u8 = 0x02;
pub const SRST: u8 = 0x04;
pub const HOB: u8 = 0x80;

/// The address registers of an ATAPI device after a reset, where a disk has zeros.
const ATAPI_SIGNATURE: (u8, u8) = (0x14, 0xeb);

const MS: u64 = 1_000_000;
/// How long after a write that changes Status the register is not to be believed.
const SETTLE_NS: u64 = 400;
/// How long SRST is held. The standard asks for 5 us.
const RESET_PULSE_NS: u64 = 20_000;
/// How long after SRST is released before Status is read. The standard asks for 2 ms; ATAPI drives have been seen to
/// need more, and Linux allows every device 150 ms.
const AFTER_RESET_NS: u64 = 150 * MS;
/// What a device may take to clear BSY after a reset: a disk spinning up.
const RESET_NS: u64 = 31_000 * MS;
/// For IDENTIFY DEVICE and SET MULTIPLE MODE, which a device answers without its platters.
const SETUP_NS: u64 = 10_000 * MS;
/// For a transfer, a flush or a spin-down. A disk that had spun down by itself spins up first.
pub const IO_NS: u64 = 30_000 * MS;
/// How many times a command is sent before its failure is the request's.
pub const ATTEMPTS: u32 = 3;

pub const NAMES: [&str; 2] = ["master", "slave"];

/// What a run with a bus-master engine moves by DMA once a disk's proof has passed (`%dma` on atad's line).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Nothing: the proof's reads alone, and then programmed I/O for the rest of the run.
    Proof,
    /// Reads; writes go in programmed I/O.
    Reads,
    /// Reads and writes.
    All,
}

/// The most sectors a proof reads both ways: 512 MiB, all of them below what 28-bit commands reach.
pub const PROOF_MOST: u64 = 1 << 20;

/// What a wait is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    /// The device raises its interrupt at the change waited for.
    Interrupt,
    /// It raises none.
    Poll,
}

/// What the channel needs from the system.
pub trait Hw {
    /// A command block register, 1 to 7.
    fn read(&mut self, register: u8) -> u8;
    fn write(&mut self, register: u8, value: u8);
    /// Status, read without answering the device's interrupt.
    fn alternate_status(&mut self) -> u8;
    /// Device Control.
    fn control(&mut self, value: u8);
    /// Fills `data` from the data register, two bytes to a word, low byte first.
    fn read_data(&mut self, data: &mut [u8]);
    fn write_data(&mut self, data: &[u8]);
    fn now_ns(&self) -> u64;
    /// Returns at the channel's interrupt (true) or soon anyway, for `Wait::Interrupt`; after a short time for
    /// `Wait::Poll`. `waited_ns` so far on this wait.
    fn pause(&mut self, wait: Wait, waited_ns: u64) -> bool;
    /// A line for the log.
    fn log(&mut self, line: fmt::Arguments<'_>);
    /// Returns once the lines logged so far are where someone can read them: before a step that might stop the
    /// machine, so that it says what it was doing.
    fn logged(&mut self) {}
    type BusMaster: BusMaster;
    /// The channel's bus-master engine, for a run that drives disks by DMA.
    fn bus_master(&mut self) -> Option<&mut Self::BusMaster>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The device ended the command with ERR or DF: its Status and Error registers.
    Device { status: u8, error: u8 },
    /// BSY stayed set for all the time the command had: the last Status.
    Timeout { status: u8 },
    /// The device left the command's protocol: it asked for no data where some was due, or for more than there was,
    /// or moved less by DMA than the command asked for.
    Protocol { status: u8 },
    /// The bus-master engine failed a transfer on the PCI bus: its status.
    Bus { status: u8 },
    /// The device no longer describes itself as the disk this run found.
    Changed,
    /// No disk is at the position.
    Absent,
    /// The disk didn't come back from a reset earlier in this run.
    GivenUp,
    /// Sectors written again in programmed I/O, after a write by DMA read back different, still read back different.
    Unwritten,
}

struct Bits(u8, &'static [&'static str; 8]);

impl fmt::Display for Bits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        for bit in (0..8).rev().filter(|bit| self.0 >> bit & 1 != 0) {
            write!(f, "{}{}", if first { "" } else { " " }, self.1[bit])?;
            first = false;
        }
        Ok(())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Error::Device { status, error } => {
                write!(f, "status {status:#04x} ({}), error {error:#04x} ({})", Bits(status, &STATUS_BITS), Bits(error, &ERROR_BITS))
            }
            Error::Timeout { status } => write!(f, "not ended in time, status {status:#04x} ({})", Bits(status, &STATUS_BITS)),
            Error::Protocol { status } => write!(f, "out of step, status {status:#04x} ({})", Bits(status, &STATUS_BITS)),
            Error::Bus { status } => write!(f, "the bus-master engine failed a transfer, its status {status:#04x}"),
            Error::Changed => write!(f, "the device's identity changed"),
            Error::Absent => write!(f, "no disk"),
            Error::GivenUp => write!(f, "the disk was given up earlier"),
            Error::Unwritten => write!(f, "written again in programmed I/O and still read back different"),
        }
    }
}

/// A physical-memory capture made by having the IDE controller write that memory to scratch sectors, then reading
/// the sectors back in programmed I/O. The scratch sectors are restored before this operation returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysicalDump {
    pub bytes: usize,
    pub chunks: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhysicalDumpError {
    /// The request is outside what the drive or bus-master engine can safely carry.
    Invalid(&'static str),
    /// Saving scratch, proving the direction, capturing memory, or reading it back failed.
    Capture(Error),
    /// An ordinary buffer-to-disk DMA write did not read back byte for byte, so no physical address was tried.
    ControlMismatch,
    /// Replacing the saved scratch sectors or flushing them failed.
    Restore(Error),
    /// The restored scratch sectors did not read back byte for byte.
    RestoreMismatch,
}

impl fmt::Display for PhysicalDumpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(why) => write!(f, "invalid physical-memory capture: {why}"),
            Self::Capture(error) => write!(f, "physical-memory capture failed: {error}"),
            Self::ControlMismatch => write!(f, "the control DMA write read back different"),
            Self::Restore(error) => write!(f, "the scratch sectors could not be restored: {error}"),
            Self::RestoreMismatch => write!(f, "the restored scratch sectors read back different"),
        }
    }
}

/// A disk this run drives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Drive {
    pub identity: Identity,
    /// Sectors to a data block of READ MULTIPLE and WRITE MULTIPLE, as this run set the device and read back; 0 for
    /// READ SECTORS and WRITE SECTORS, a sector to a block.
    pub multiple: u8,
    /// It didn't come back from a reset: every request fails from then on.
    pub given_up: bool,
    /// The Ultra DMA mode its transfers go by DMA in; None for programmed I/O.
    pub udma: Option<u8>,
}

/// Why a device is not driven.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// An ATAPI device (a CD or DVD drive, a tape), with its model if it gave one.
    Atapi(Option<[u8; 40]>),
    /// Neither a disk's signature nor an ATAPI device's, from the LBA Mid and LBA High registers after the reset.
    Signature(u8, u8),
    /// It didn't come out of the reset, or didn't answer when asked what it is.
    Silent(Error),
    /// A disk outside what this driver does.
    Unsupported(&'static str),
}

/// What `start` found at one of the channel's two positions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    Empty,
    Disk(Drive),
    Refused(Refusal),
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Position::Empty => write!(f, "no device"),
            Position::Disk(Drive { identity, multiple, given_up, udma }) => {
                let (model, serial, firmware) = (identify::text(&identity.model), identify::text(&identity.serial), identify::text(&identity.firmware));
                write!(f, "{model} {serial} firmware {firmware}: {} sectors of {SECTOR} bytes, ", identity.sectors)?;
                write!(f, "{}-bit addresses, {} to a data block, ", if identity.lba48 { 48 } else { 28 }, Sectors(*multiple))?;
                write!(f, "write cache {}{}", if identity.write_cache { "on" } else { "off" }, if *given_up { ", given up" } else { "" })?;
                match udma {
                    Some(mode) => write!(f, ", Ultra DMA {mode}"),
                    None => Ok(()),
                }
            }
            Position::Refused(Refusal::Atapi(Some(model))) => write!(f, "ATAPI device {}: not a disk, not served", identify::text(model)),
            Position::Refused(Refusal::Atapi(None)) => write!(f, "ATAPI device that gave no identity: not a disk, not served"),
            Position::Refused(Refusal::Signature(mid, high)) => {
                write!(f, "device with signature {mid:#04x} {high:#04x}, neither a disk's nor an ATAPI device's: not served")
            }
            Position::Refused(Refusal::Silent(error)) => write!(f, "device that gave no answer ({error}): not served"),
            Position::Refused(Refusal::Unsupported(why)) => write!(f, "disk outside what this driver drives ({why}): not served"),
        }
    }
}

struct Sectors(u8);

/// A count of sectors, for the log.
struct Count(u64);

impl fmt::Display for Count {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            1 => write!(f, "1 sector"),
            sectors => write!(f, "{sectors} sectors"),
        }
    }
}

impl fmt::Display for Sectors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            0 | 1 => write!(f, "1 sector"),
            sectors => write!(f, "{sectors} sectors"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub commands: u64,
    /// Waits the device's interrupt ended.
    pub interrupts: u64,
    /// Waits that time ended and found the device done: an interrupt that never came.
    pub unsignalled: u64,
    /// Commands sent again after a failure.
    pub retries: u64,
    /// Resets after `start`'s own.
    pub resets: u64,
    /// Commands whose data the bus-master engine moved.
    pub dma: u64,
}

/// How the channel was left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stopped {
    /// Every disk that was to be flushed has written out its cache.
    pub flushed: bool,
    /// Every disk has stopped its platters with its heads parked: power can go.
    pub parked: bool,
    /// No disk is busy or waiting for data, and neither device can raise the interrupt.
    pub quiet: bool,
}

/// What a position's signature says is there.
#[derive(Clone, Copy)]
enum Kind {
    Disk,
    Atapi,
}

/// One command's data, or what it does instead.
enum Work<'a> {
    Read(&'a mut [u8]),
    Write(&'a [u8]),
    Flush,
    Park,
}

impl Work<'_> {
    /// The sectors it moves: 0 for a command without data.
    fn sectors(&self) -> usize {
        match self {
            Work::Read(data) => data.len() / SECTOR,
            Work::Write(data) => data.len() / SECTOR,
            Work::Flush | Work::Park => 0,
        }
    }
}

/// Whether the device ended the command that failed with `error`: it is neither busy nor waiting for data.
fn ended(error: &Error) -> bool {
    matches!(error, Error::Device { status, .. } if status & (BSY | DRQ) == 0)
}

pub struct Channel<H: Hw> {
    pub hw: H,
    positions: [Position; 2],
    /// Status as `start` found it before its reset: BSY or DRQ here is a command an earlier run left unfinished.
    pub status_before: u8,
    pub counts: Counts,
    /// What goes by DMA once a disk's proof has passed; set before `start`.
    pub reach: Reach,
    /// The sectors from 0 a disk's proof reads both ways before anything else goes by DMA: at least 1, at most
    /// `PROOF_MOST`; set before `start`.
    pub proof_sectors: u64,
    /// The sectors each disk's first writes by DMA (`Reach::All`) are read back in programmed I/O and checked against
    /// what was asked, before each request is answered; 0 for none. Set before `start`.
    pub write_proof_sectors: u64,
    /// Each position's write proof as it goes.
    write_proofs: [WriteProof; 2],
}

/// A disk's write proof (`Channel::write_proof_sectors`): what is left of it, and what it has taken so far.
#[derive(Clone, Copy, Default)]
struct WriteProof {
    /// Sectors still to be read back; 0 once the proof is over, or where there is none.
    left: u64,
    sectors: u64,
    dma_ns: u64,
    pio_ns: u64,
}

impl<H: Hw> Channel<H> {
    pub fn new(hw: H) -> Self {
        Self {
            hw,
            positions: [Position::Empty; 2],
            status_before: 0,
            counts: Counts::default(),
            reach: Reach::All,
            proof_sectors: 1,
            write_proof_sectors: 0,
            write_proofs: [WriteProof::default(); 2],
        }
    }

    pub fn position(&self, device: usize) -> &Position {
        &self.positions[device]
    }

    /// A run asked to prove writes must first have passed the full read qualification on this disk.
    /// Keep a failed disk in the channel so stop still flushes/parks it; do not publish its geometry.
    pub fn qualified(&self, device: usize) -> bool {
        let proof = &self.write_proofs[device];
        self.write_proof_sectors == 0 || self.reach != Reach::All || proof.left != 0 || proof.sectors != 0
    }

    /// Resets the channel, finds what is at both positions and readies each disk.
    pub fn start(&mut self) {
        // An engine an earlier run left running is stopped before anything else, the device's registers too, and what
        // it latched is cleared.
        if let Some(engine) = self.hw.bus_master() {
            engine.command(0);
            let status = engine.status();
            engine.set_status(dma::cleared(status));
        }
        self.status_before = self.hw.alternate_status();
        self.reset();
        // Both signatures are read before any command is given: what a command writes to the registers reaches both
        // devices, and an ATAPI device at the other position would be left with a disk's zeros for a signature.
        let found = [0, 1].map(|device| self.find(device));
        for (device, found) in found.into_iter().enumerate() {
            self.positions[device] = match found {
                Ok(Kind::Disk) => self.disk(device),
                Ok(Kind::Atapi) => self.atapi(device),
                Err(position) => position,
            };
        }
        for device in 0..2 {
            self.configure(device);
        }
        for device in 0..2 {
            self.configure_dma(device);
        }
    }

    pub fn read(&mut self, device: usize, lba: u64, data: &mut [u8]) -> Result<(), Error> {
        let most = self.most(device);
        let mut lba = lba;
        for part in data.chunks_mut(most * SECTOR) {
            let sectors = (part.len() / SECTOR) as u64;
            self.command(device, lba, Work::Read(part))?;
            lba += sectors;
        }
        Ok(())
    }

    pub fn write(&mut self, device: usize, lba: u64, data: &[u8]) -> Result<(), Error> {
        let most = self.most(device);
        let mut lba = lba;
        for part in data.chunks(most * SECTOR) {
            self.command(device, lba, Work::Write(part))?;
            lba += (part.len() / SECTOR) as u64;
        }
        Ok(())
    }

    /// Captures physical memory through a disk controller that can fetch it when the CPU cannot address it.
    ///
    /// `scratch_lba` must name unused sectors. Before trying the physical source, this saves those sectors in PIO,
    /// proves a normal memory-to-disk DMA write there, and reads it back in PIO. It then uses the same sectors for
    /// each physical-memory chunk. DMA is ended and the saved sectors are written back in PIO, flushed, and read
    /// back before success or a capture failure is returned. A restoration failure takes precedence.
    pub fn dump_physical(&mut self, device: usize, source: u64, scratch_lba: u64, output: &mut [u8]) -> Result<PhysicalDump, PhysicalDumpError> {
        if output.is_empty() || !output.len().is_multiple_of(SECTOR) {
            return Err(PhysicalDumpError::Invalid("the byte count is not a positive whole number of sectors"));
        }
        if !source.is_multiple_of(2) || source.checked_add(output.len() as u64).is_none_or(|end| end > 1 << 32) {
            return Err(PhysicalDumpError::Invalid("the physical source is not an even range below 4 GiB"));
        }
        let drive = self.drive(device).map_err(PhysicalDumpError::Capture)?;
        if drive.udma.is_none() {
            return Err(PhysicalDumpError::Invalid("the disk did not pass DMA qualification"));
        }
        let most = (self.engine().buffer().len() / SECTOR).min(task::MOST);
        if most == 0 {
            return Err(PhysicalDumpError::Invalid("the DMA engine holds no sector"));
        }
        let scratch_sectors = most.min(output.len() / SECTOR);
        if scratch_lba.checked_add(scratch_sectors as u64).is_none_or(|end| end > drive.identity.sectors) {
            return Err(PhysicalDumpError::Invalid("the scratch range is outside the disk"));
        }
        if task::needs_ext(scratch_lba, scratch_sectors) && !self.engine().ext() {
            return Err(PhysicalDumpError::Invalid("the controller cannot DMA to these extended-address sectors"));
        }

        let scratch_bytes = scratch_sectors * SECTOR;
        let mut saved = vec![0u8; scratch_bytes];
        self.pio_read(device, scratch_lba, &mut saved).map_err(PhysicalDumpError::Capture)?;
        self.hw.log(format_args!(
            "{}: saved {} at scratch sector {scratch_lba}; a control DMA write and read-back come next",
            NAMES[device],
            Count(scratch_sectors as u64)
        ));
        self.hw.logged();

        let mut back = vec![0u8; scratch_bytes];
        for (at, byte) in self.engine().buffer()[..scratch_bytes].iter_mut().enumerate() {
            *byte = (at as u64 ^ (at as u64).rotate_right(7) ^ 0xa5).wrapping_mul(0x9e37_79b9) as u8;
        }
        let control_task = task::dma(&drive.identity, true, scratch_lba, scratch_sectors);
        self.counts.commands += 1;
        let capture = match self.dma(device, &control_task, scratch_bytes, false) {
            Err(error) => {
                self.recover();
                Err(PhysicalDumpError::Capture(error))
            }
            Ok(()) => match self.pio_read(device, scratch_lba, &mut back) {
                Err(error) => {
                    if ended(&error) {
                        self.stop_dma();
                    } else {
                        self.recover();
                    }
                    Err(PhysicalDumpError::Capture(error))
                }
                Ok(()) if back != self.engine().buffer()[..scratch_bytes] => Err(PhysicalDumpError::ControlMismatch),
                Ok(()) => {
                    self.hw.log(format_args!(
                        "{}: control DMA write read back byte for byte; capturing {} bytes from physical address {source:#010x}",
                        NAMES[device],
                        output.len()
                    ));
                    self.hw.logged();
                    let mut chunks = 0;
                    let mut result = Ok(());
                    for (at, part) in output.chunks_mut(scratch_bytes).enumerate() {
                        let count = part.len() / SECTOR;
                        let address = source + (at * scratch_bytes) as u64;
                        let task = task::dma(&drive.identity, true, scratch_lba, count);
                        if !self.engine().describe_physical_source(address, part.len()) {
                            result = Err(PhysicalDumpError::Invalid("the DMA table cannot describe the physical source"));
                            break;
                        }
                        self.counts.commands += 1;
                        if let Err(error) = self.dma_described(device, &task, false) {
                            self.recover();
                            result = Err(PhysicalDumpError::Capture(error));
                            break;
                        }
                        if let Err(error) = self.pio_read(device, scratch_lba, part) {
                            if ended(&error) {
                                self.stop_dma();
                            } else {
                                self.recover();
                            }
                            result = Err(PhysicalDumpError::Capture(error));
                            break;
                        }
                        chunks += 1;
                    }
                    result.map(|()| PhysicalDump { bytes: output.len(), chunks })
                }
            },
        };

        self.stop_dma();
        self.hw.log(format_args!("{}: restoring the saved scratch sectors in programmed I/O", NAMES[device]));
        let written = self.write(device, scratch_lba, &saved);
        let flushed = if written.is_ok() { self.flush(device) } else { Ok(()) };
        let mut restored = vec![0u8; scratch_bytes];
        let read = self.read(device, scratch_lba, &mut restored);
        if let Err(error) = written.or(flushed).or(read) {
            return Err(PhysicalDumpError::Restore(error));
        }
        if restored != saved {
            return Err(PhysicalDumpError::RestoreMismatch);
        }
        self.hw.log(format_args!("{}: the scratch sectors were restored and verified", NAMES[device]));
        capture
    }

    /// Has the disk write out its cache. Without a write cache what was written has already landed.
    pub fn flush(&mut self, device: usize) -> Result<(), Error> {
        if !self.drive(device)?.identity.write_cache {
            return Ok(());
        }
        self.command(device, 0, Work::Flush)
    }

    /// Leaves the channel so that the machine can lose power or another run can take it: each disk in `flush`
    /// writes out its cache, every disk spins down, neither device can raise the interrupt any more, and the
    /// bus-master engine is stopped.
    pub fn stop(&mut self, flush: [bool; 2]) -> Stopped {
        let mut stopped = Stopped { flushed: true, parked: true, quiet: true };
        for device in 0..2 {
            let Position::Disk(drive) = self.positions[device] else { continue };
            if drive.given_up {
                stopped.flushed &= !flush[device];
                stopped.parked = false;
            } else {
                stopped.flushed &= !flush[device] || self.flush(device).is_ok();
                stopped.parked &= self.command(device, 0, Work::Park).is_ok();
            }
            self.select(device);
            stopped.quiet &= self.hw.alternate_status() & (BSY | DRQ) == 0;
        }
        // Both devices take Device Control, whichever is selected.
        self.hw.control(NIEN);
        if let Some(engine) = self.hw.bus_master() {
            engine.command(0);
            stopped.quiet &= engine.status() & dma::ACTIVE == 0;
        }
        stopped
    }

    /// The most sectors one command to `device` moves: what the engine's buffer holds, for a disk driven by DMA.
    fn most(&mut self, device: usize) -> usize {
        match self.positions[device] {
            Position::Disk(Drive { udma: Some(_), .. }) => self.engine().buffer().len() / SECTOR,
            _ => task::MOST,
        }
    }

    /// The bus-master engine, which a run with a disk driven by DMA has.
    fn engine(&mut self) -> &mut H::BusMaster {
        self.hw.bus_master().expect("a channel with a disk driven by DMA has a bus-master engine")
    }

    fn drive(&self, device: usize) -> Result<Drive, Error> {
        match self.positions[device] {
            Position::Disk(drive) if drive.given_up => Err(Error::GivenUp),
            Position::Disk(drive) => Ok(drive),
            _ => Err(Error::Absent),
        }
    }

    /// One programmed-I/O read, even while the disk is otherwise being driven by DMA.
    fn pio_read(&mut self, device: usize, lba: u64, data: &mut [u8]) -> Result<(), Error> {
        let drive = self.drive(device)?;
        let count = data.len() / SECTOR;
        let (task, block) = task::transfer(&drive.identity, drive.multiple, false, lba, count);
        self.counts.commands += 1;
        self.data_in(device, &task, data, block * SECTOR, IO_NS)
    }

    /// One command, sent again if it fails. A flush the device ends with an error isn't: the device has dropped what
    /// it couldn't write, and a second flush would succeed without it. Nor is anything after a device fault, which
    /// only power clears.
    fn command(&mut self, device: usize, lba: u64, mut work: Work<'_>) -> Result<(), Error> {
        let mut last = Error::Absent;
        let sectors = work.sectors();
        let transfer = sectors != 0;
        for attempt in 1..=ATTEMPTS {
            let drive = self.drive(device)?;
            let reached = matches!(work, Work::Read(_)) || self.reach == Reach::All;
            let by_dma = transfer && reached && drive.udma.is_some() && (!task::needs_ext(lba, sectors) || self.engine().ext());
            let (task, block) = match &work {
                Work::Read(_) if by_dma => (task::dma(&drive.identity, false, lba, sectors), 0),
                Work::Write(_) if by_dma => (task::dma(&drive.identity, true, lba, sectors), 0),
                Work::Read(_) => task::transfer(&drive.identity, drive.multiple, false, lba, sectors),
                Work::Write(_) => task::transfer(&drive.identity, drive.multiple, true, lba, sectors),
                Work::Flush => (task::flush(&drive.identity), 0),
                Work::Park => (Task::plain(task::STANDBY_IMMEDIATE), 0),
            };
            self.counts.commands += 1;
            self.counts.retries += (attempt > 1) as u64;
            let result = match &mut work {
                Work::Read(data) if by_dma => {
                    let result = self.dma(device, &task, data.len(), true);
                    result.map(|()| data.copy_from_slice(&self.engine().buffer()[..data.len()]))
                }
                Work::Write(data) if by_dma => {
                    self.engine().buffer()[..data.len()].copy_from_slice(data);
                    let started = self.hw.now_ns();
                    let written = self.dma(device, &task, data.len(), false);
                    let took = self.hw.now_ns() - started;
                    if written.is_ok() && self.write_proofs[device].left != 0 { self.check_write(device, lba, data, took) } else { written }
                }
                Work::Read(data) => self.data_in(device, &task, data, block * SECTOR, IO_NS),
                Work::Write(data) => self.data_out(device, &task, data, block * SECTOR, IO_NS),
                Work::Flush | Work::Park => self.no_data(device, &task, IO_NS),
            };
            let name = task::name(task.command);
            let Err(error) = result else {
                if attempt > 1 {
                    self.hw.log(format_args!("{}: {name} succeeded on attempt {attempt}", NAMES[device]));
                }
                return Ok(());
            };
            let ended = ended(&error);
            let again = attempt < ATTEMPTS && (!ended || transfer && !matches!(error, Error::Device { status, .. } if status & DF != 0));
            let mut line = format!("{}: {name}", NAMES[device]);
            if transfer {
                let _ = write!(line, " of {} sectors at {lba}", task.count);
            }
            let _ = write!(line, ": {error}");
            if transfer && ended {
                let _ = write!(line, ", the device's address {}", self.address(&task));
            }
            self.hw.log(format_args!("{line}; attempt {attempt}, {}", if again { "sending it again" } else { "the request fails" }));
            last = error;
            if !ended || by_dma {
                self.recover();
            }
            if !again {
                break;
            }
        }
        Err(last)
    }

    /// The address in the device's registers: after an error, the first sector it couldn't transfer.
    fn address(&mut self, task: &Task) -> u64 {
        let low = [LBA_LOW, LBA_MID, LBA_HIGH].map(|register| self.hw.read(register) as u64);
        let low = low[0] | low[1] << 8 | low[2] << 16;
        if task.address == Address::Lba48 {
            self.hw.control(HOB);
            let high = [LBA_LOW, LBA_MID, LBA_HIGH].map(|register| self.hw.read(register) as u64);
            self.hw.control(0);
            low | high[0] << 24 | high[1] << 32 | high[2] << 40
        } else {
            low | (self.hw.read(DEVICE) as u64 & 0x0f) << 24
        }
    }

    /// Holds both devices in reset, lets them go, and waits until Status can be read. Each then clears BSY in its own
    /// time, with its signature in its registers; what it was set to before is not relied on.
    fn reset(&mut self) {
        self.hw.control(SRST);
        self.delay(RESET_PULSE_NS);
        self.hw.control(0);
        self.delay(AFTER_RESET_NS);
    }

    /// What the registers of `device` show after a reset: the kind of device to ask for its identity, or what the
    /// position is without asking.
    fn find(&mut self, device: usize) -> Result<Kind, Position> {
        self.select(device);
        // A bus with nothing on it reads all ones.
        if self.hw.alternate_status() == 0xff {
            return Err(Position::Empty);
        }
        let deadline = self.hw.now_ns() + RESET_NS;
        let status = self.polled(deadline).map_err(|error| Position::Refused(Refusal::Silent(error)))?;
        if !self.keeps_registers() {
            return Err(Position::Empty);
        }
        match (self.hw.read(LBA_MID), self.hw.read(LBA_HIGH)) {
            ATAPI_SIGNATURE => Ok(Kind::Atapi),
            // With no second device the first answers for it, with a Status of nothing. A first device with that
            // Status is asked what it is: an ATAPI device can be slow to show its own signature.
            (0, 0) if status == 0 && device == 1 => Err(Position::Empty),
            (0, 0) => Ok(Kind::Disk),
            // QEMU's empty position: registers that keep what is written, and all ones where a signature would be.
            (0xff, 0xff) => Err(Position::Empty),
            (mid, high) => Err(Position::Refused(Refusal::Signature(mid, high))),
        }
    }

    /// Whether the selected device keeps what is written to its registers. A bus with nothing on it gives back the
    /// last byte driven, so each register is read after the other was written.
    fn keeps_registers(&mut self) -> bool {
        [(0x55, 0xaa), (0xaa, 0x55)].into_iter().all(|(count, low)| {
            self.hw.write(COUNT, count);
            self.hw.write(LBA_LOW, low);
            self.hw.read(COUNT) == count && self.hw.read(LBA_LOW) == low
        })
    }

    fn atapi(&mut self, device: usize) -> Position {
        let mut data = [0u8; BYTES];
        let model = match self.data_in(device, &Task::plain(task::IDENTIFY_PACKET_DEVICE), &mut data, BYTES, SETUP_NS) {
            Ok(()) => Some(identify::model(&data)),
            Err(error) => {
                self.unstick(error);
                None
            }
        };
        Position::Refused(Refusal::Atapi(model))
    }

    fn disk(&mut self, device: usize) -> Position {
        match self.identify(device) {
            Ok(Ok(identity)) => Position::Disk(Drive { identity, multiple: 0, given_up: false, udma: None }),
            Ok(Err(why)) => Position::Refused(Refusal::Unsupported(why)),
            // Nothing took the command: the first device, showing its own registers for a second that isn't there.
            Err(Error::Protocol { status }) if status & DRQ == 0 => Position::Empty,
            // An ATAPI device refuses the command and shows its signature.
            Err(Error::Device { error, .. }) if error & ABRT != 0 && (self.hw.read(LBA_MID), self.hw.read(LBA_HIGH)) == ATAPI_SIGNATURE => {
                self.atapi(device)
            }
            Err(error) => {
                self.unstick(error);
                Position::Refused(Refusal::Silent(error))
            }
        }
    }

    /// While positions are being found: frees the bus of a device that didn't end a command, for the other position.
    fn unstick(&mut self, error: Error) {
        if !matches!(error, Error::Device { status, .. } if status & (BSY | DRQ) == 0) {
            self.reset();
        }
    }

    /// IDENTIFY DEVICE: the disk's identity, or why this driver doesn't serve it.
    fn identify(&mut self, device: usize) -> Result<Result<Identity, &'static str>, Error> {
        let mut data = [0u8; BYTES];
        self.data_in(device, &Task::plain(task::IDENTIFY_DEVICE), &mut data, BYTES, SETUP_NS)?;
        Ok(Identity::parse(&data))
    }

    /// Sets the disk at `device` to the largest data block it has, if it has READ MULTIPLE and WRITE MULTIPLE.
    fn configure(&mut self, device: usize) {
        let Position::Disk(drive) = self.positions[device] else { return };
        let wanted = match drive.identity.multiple_most {
            0 => return,
            most => 1 << most.ilog2(),
        };
        match self.prepare(device, &drive.identity, wanted) {
            Ok(multiple) => self.positions[device] = Position::Disk(Drive { multiple, ..drive }),
            Err(error) => {
                self.positions[device] = Position::Refused(Refusal::Silent(error));
                self.recover();
            }
        }
    }

    /// Sets the disk at `device` up for Ultra DMA as the engine's controller has it, or leaves it in programmed I/O and
    /// says why. Where the driver sets modes, the controller's timing is set first and the disk's second, as Linux does,
    /// and the disk's identity read again must say the mode is set.
    fn configure_dma(&mut self, device: usize) {
        let Position::Disk(drive) = self.positions[device] else { return };
        if self.hw.bus_master().is_none() {
            return;
        }
        if self.counts.resets != 0 {
            return self.hw.log(format_args!("{}: programmed I/O: the channel was reset during this run", NAMES[device]));
        }
        let engine = self.engine();
        let modes = engine.modes();
        let mode = match dma::mode(&drive.identity, modes) {
            Ok(mode) => mode,
            Err(why) => return self.hw.log(format_args!("{}: programmed I/O: {why}", NAMES[device])),
        };
        if let Modes::Set(_) = modes {
            engine.set_mode(device, Some(mode));
            let taken = self.no_data(device, &Task::set_udma(mode), SETUP_NS).and_then(|()| match self.identify(device)? {
                Ok(now) if now.same_disk(&drive.identity) => Ok(now.udma_now),
                _ => Err(Error::Changed),
            });
            if taken != Ok(Some(mode)) {
                self.engine().set_mode(device, None);
                let why = match taken {
                    Ok(Some(now)) => format!("the disk says it is set to Ultra DMA {now}"),
                    Ok(None) => String::from("the disk says it is set to no Ultra DMA mode"),
                    Err(error) => format!("{error}"),
                };
                self.hw.log(format_args!("{}: Ultra DMA {mode} not taken ({why}); programmed I/O", NAMES[device]));
                if taken.is_err_and(|error| !ended(&error)) {
                    self.recover();
                }
                return;
            }
        }
        self.positions[device] = Position::Disk(Drive { udma: Some(mode), ..drive });
        self.prove_dma(device, mode);
    }

    /// Proves DMA on the disk at `device` before any request goes by it: the first `proof_sectors` sectors read in
    /// programmed I/O and then by DMA, a command of each at a time, must match byte for byte. Before each DMA read the
    /// engine's buffer holds the complement of what programmed I/O read, so a byte the engine didn't write can't
    /// match. Says what it found. A difference ends DMA for the run; a command that fails or doesn't end does too,
    /// with a reset. So does the end of the proof where the run asked for nothing more (`Reach::Proof`).
    fn prove_dma(&mut self, device: usize, mode: u8) {
        let Position::Disk(drive) = self.positions[device] else { return };
        let name = NAMES[device];
        let sectors = self.proof_sectors.clamp(1, PROOF_MOST.min(drive.identity.sectors));
        let most = (self.engine().buffer().len() / SECTOR) as u64;
        let mut pio = vec![0u8; (most.min(sectors) as usize) * SECTOR];
        self.hw.log(format_args!("{name}: Ultra DMA {mode} next: {} from sector 0 by DMA, checked against programmed I/O", Count(sectors)));
        self.hw.logged();
        let (mut pio_ns, mut dma_ns) = (0, 0);
        let mut lba = 0;
        while lba < sectors {
            let count = (sectors - lba).min(most) as usize;
            let bytes = count * SECTOR;
            let (task, block) = task::transfer(&drive.identity, drive.multiple, false, lba, count);
            let started = self.hw.now_ns();
            self.counts.commands += 1;
            let read = self.data_in(device, &task, &mut pio[..bytes], block * SECTOR, IO_NS);
            pio_ns += self.hw.now_ns() - started;
            if let Err(error) = read {
                self.hw.log(format_args!("{name}: the proof's {} of {} at {lba}: {error}", task::name(task.command), Count(count as u64)));
                return self.recover();
            }
            for (to, from) in self.engine().buffer()[..bytes].iter_mut().zip(&pio[..bytes]) {
                *to = !from;
            }
            let task = task::dma(&drive.identity, false, lba, count);
            let started = self.hw.now_ns();
            self.counts.commands += 1;
            let read = self.dma(device, &task, bytes, true);
            dma_ns += self.hw.now_ns() - started;
            if let Err(error) = read {
                self.hw.log(format_args!("{name}: the proof's {} of {} at {lba}: {error}", task::name(task.command), Count(count as u64)));
                return self.recover();
            }
            let found = &self.engine().buffer()[..bytes];
            if let Some(at) = found.iter().zip(&pio[..bytes]).position(|(dma, pio)| dma != pio) {
                let differ = found.iter().zip(&pio[..bytes]).filter(|(dma, pio)| dma != pio).count();
                let (by_dma, by_pio) = (found[at], pio[at]);
                let sector = lba + (at / SECTOR) as u64;
                self.hw.log(format_args!(
                    "{name}: sector {sector} byte {}: {by_dma:#04x} by DMA, {by_pio:#04x} in programmed I/O; {differ} of {bytes} bytes differ",
                    at % SECTOR
                ));
                self.stop_dma();
                return self.hw.log(format_args!("DMA ends for this run: its proof differs from programmed I/O, which drives the disks from now on"));
            }
            lba += count as u64;
        }
        let rate = |ns: u64| sectors * SECTOR as u64 * 1_000_000 / (ns / 1000).max(1) / 1000;
        self.hw.log(format_args!(
            "{name}: Ultra DMA {mode} proven: {} by DMA match programmed I/O byte for byte; DMA {} us ({} kB/s), programmed I/O {} us ({} kB/s)",
            Count(sectors),
            dma_ns / 1000,
            rate(dma_ns),
            pio_ns / 1000,
            rate(pio_ns)
        ));
        if self.reach == Reach::Proof {
            self.stop_dma();
            self.hw.log(format_args!("DMA ends for this run after its proof, as asked (%dma=once): programmed I/O from now on"));
        } else if self.reach == Reach::All && self.write_proof_sectors != 0 {
            self.write_proofs[device] = WriteProof { left: self.write_proof_sectors, ..WriteProof::default() };
            self.hw.log(format_args!(
                "{name}: writes by DMA next: the first {} each read back in programmed I/O before the request is answered",
                Count(self.write_proof_sectors)
            ));
        }
    }

    /// A write by DMA under the disk's write proof, which took `dma_ns`: its sectors read back in programmed I/O must
    /// be `data`. Sectors that aren't end DMA for the run and are written again in programmed I/O, and read back again.
    /// A read back that fails is the request's failure, which ends DMA too; the request's next attempt writes in
    /// programmed I/O.
    fn check_write(&mut self, device: usize, lba: u64, data: &[u8], dma_ns: u64) -> Result<(), Error> {
        let drive = self.drive(device)?;
        let name = NAMES[device];
        let count = data.len() / SECTOR;
        let mut back = vec![0u8; data.len()];
        let (task, block) = task::transfer(&drive.identity, drive.multiple, false, lba, count);
        let started = self.hw.now_ns();
        self.counts.commands += 1;
        let read = self.data_in(device, &task, &mut back, block * SECTOR, IO_NS);
        let pio_ns = self.hw.now_ns() - started;
        if let Err(error) = read {
            self.hw.log(format_args!("{name}: the write proof's {} of {} at {lba}: {error}", task::name(task.command), Count(count as u64)));
            return Err(error);
        }
        if let Some(at) = back.iter().zip(data).position(|(back, asked)| back != asked) {
            let differ = back.iter().zip(data).filter(|(back, asked)| back != asked).count();
            self.hw.log(format_args!(
                "{name}: sector {} byte {}: {:#04x} read back in programmed I/O after a write by DMA of {:#04x}; {differ} of {} bytes differ",
                lba + (at / SECTOR) as u64,
                at % SECTOR,
                back[at],
                data[at],
                data.len()
            ));
            self.stop_dma();
            self.hw.log(format_args!(
                "DMA ends for this run: a write by DMA read back different; {} at {lba} written again in programmed I/O, which drives the disks from now on",
                Count(count as u64)
            ));
            let (task, block) = task::transfer(&drive.identity, drive.multiple, true, lba, count);
            self.counts.commands += 1;
            self.data_out(device, &task, data, block * SECTOR, IO_NS)?;
            let (task, block) = task::transfer(&drive.identity, drive.multiple, false, lba, count);
            self.counts.commands += 1;
            self.data_in(device, &task, &mut back, block * SECTOR, IO_NS)?;
            return if back == data { Ok(()) } else { Err(Error::Unwritten) };
        }
        let proof = &mut self.write_proofs[device];
        proof.left = proof.left.saturating_sub(count as u64);
        proof.sectors += count as u64;
        proof.dma_ns += dma_ns;
        proof.pio_ns += pio_ns;
        if proof.left == 0 {
            let WriteProof { sectors, dma_ns, pio_ns, .. } = *proof;
            let mode = drive.udma.unwrap_or(0);
            let rate = |ns: u64| sectors * SECTOR as u64 * 1_000_000 / (ns / 1000).max(1) / 1000;
            self.hw.log(format_args!(
                "{name}: Ultra DMA {mode} writes proven: {} written by DMA read back as asked in programmed I/O; writing {} us ({} kB/s), reading back {} us ({} kB/s); writes by DMA unchecked from now on",
                Count(sectors),
                dma_ns / 1000,
                rate(dma_ns),
                pio_ns / 1000,
                rate(pio_ns)
            ));
        }
        Ok(())
    }

    /// Has the disk at `device` use data blocks of `wanted` sectors (0: leaves that alone) and reads its identity,
    /// which must be `known`'s. The block size the device then reports is the one in force, whatever was asked: a
    /// device may refuse, and reading with a block size it doesn't hold would take one sector for another.
    fn prepare(&mut self, device: usize, known: &Identity, wanted: u8) -> Result<u8, Error> {
        if wanted != 0 {
            match self.no_data(device, &Task::set_multiple(wanted), SETUP_NS) {
                Ok(()) | Err(Error::Device { .. }) => {}
                Err(error) => return Err(error),
            }
        }
        match self.identify(device)? {
            Ok(now) if now.same_disk(known) => Ok(if wanted != 0 && now.multiple_now == wanted { wanted } else { 0 }),
            _ => Err(Error::Changed),
        }
    }

    /// Resets the channel after a command that got no proper end, and puts each disk back as commands expect it, in
    /// programmed I/O.
    fn recover(&mut self) {
        self.counts.resets += 1;
        self.end_dma();
        self.reset();
        for device in 0..2 {
            let Position::Disk(mut drive) = self.positions[device] else { continue };
            if drive.given_up {
                continue;
            }
            self.select(device);
            let deadline = self.hw.now_ns() + RESET_NS;
            match self.polled(deadline).and_then(|_| self.prepare(device, &drive.identity, drive.multiple)) {
                Ok(multiple) => drive.multiple = multiple,
                Err(error) => {
                    drive.given_up = true;
                    self.hw.log(format_args!("{}: given up after a reset: {error}", NAMES[device]));
                }
            }
            self.positions[device] = Position::Disk(drive);
        }
    }

    /// Ends DMA for the rest of the run, before a reset.
    fn end_dma(&mut self) {
        let Some(status) = self.stop_dma() else { return };
        self.hw.log(format_args!(
            "DMA ends for this run (bus master status {status:#04x}): the channel is reset, and its disks are driven in programmed I/O from now on"
        ));
    }

    /// Stops the engine, and puts each disk driven by DMA back to programmed I/O, the controller's timing with it
    /// where the driver set that. The engine's status as it was, if any disk was driven by DMA.
    fn stop_dma(&mut self) -> Option<u8> {
        let driven = [0, 1].map(|device| matches!(self.positions[device], Position::Disk(Drive { udma: Some(_), .. })));
        if driven == [false; 2] {
            return None;
        }
        let engine = self.engine();
        engine.command(0);
        let status = engine.status();
        engine.set_status(dma::cleared(status));
        let set = matches!(engine.modes(), Modes::Set(_));
        for device in (0..2).filter(|&device| driven[device]) {
            if set {
                self.engine().set_mode(device, None);
            }
            if let Position::Disk(drive) = &mut self.positions[device] {
                drive.udma = None;
            }
        }
        Some(status)
    }

    fn select(&mut self, device: usize) {
        self.hw.write(DEVICE, Task::plain(0).device(device));
        self.settle();
    }

    /// Selects `device`, waits for it to be idle and gives it `task`. Returns when the command must have ended.
    fn issue(&mut self, device: usize, task: &Task, limit_ns: u64) -> Result<u64, Error> {
        let deadline = self.hw.now_ns() + limit_ns;
        self.hw.write(DEVICE, task.device(device));
        self.settle();
        let status = self.polled(deadline)?;
        if status & DRQ != 0 {
            return Err(Error::Protocol { status });
        }
        let registers = [FEATURES, COUNT, LBA_LOW, LBA_MID, LBA_HIGH];
        for bytes in task.previous().into_iter().chain([task.registers()]) {
            for (register, byte) in registers.into_iter().zip(bytes) {
                self.hw.write(register, byte);
            }
        }
        self.hw.write(COMMAND, task.command);
        self.settle();
        Ok(deadline)
    }

    /// A command that reads `data`, in blocks of `block_bytes`: the device raises its interrupt for each.
    fn data_in(&mut self, device: usize, task: &Task, data: &mut [u8], block_bytes: usize, limit_ns: u64) -> Result<(), Error> {
        let deadline = self.issue(device, task, limit_ns)?;
        for block in data.chunks_mut(block_bytes) {
            let status = self.signalled(deadline)?;
            self.ended_well(status)?;
            if status & DRQ == 0 {
                return Err(Error::Protocol { status });
            }
            self.hw.read_data(block);
            self.settle();
        }
        let status = self.polled(deadline)?;
        self.ended_well(status)?;
        if status & DRQ != 0 {
            return Err(Error::Protocol { status });
        }
        Ok(())
    }

    /// A command that writes `data`, in blocks of `block_bytes`. The device asks for the first without an interrupt
    /// and raises one when it has taken each.
    fn data_out(&mut self, device: usize, task: &Task, data: &[u8], block_bytes: usize, limit_ns: u64) -> Result<(), Error> {
        let deadline = self.issue(device, task, limit_ns)?;
        let mut status = self.polled(deadline)?;
        for block in data.chunks(block_bytes) {
            self.ended_well(status)?;
            if status & DRQ == 0 {
                return Err(Error::Protocol { status });
            }
            self.hw.write_data(block);
            self.settle();
            status = self.signalled(deadline)?;
        }
        self.ended_well(status)?;
        if status & DRQ != 0 {
            return Err(Error::Protocol { status });
        }
        Ok(())
    }

    /// A command without data, which the device ends with an interrupt.
    fn no_data(&mut self, device: usize, task: &Task, limit_ns: u64) -> Result<(), Error> {
        let deadline = self.issue(device, task, limit_ns)?;
        let status = self.signalled(deadline)?;
        self.ended_well(status)?;
        if status & DRQ != 0 {
            return Err(Error::Protocol { status });
        }
        Ok(())
    }

    /// A transfer whose data the bus-master engine moves through its buffer: the first `bytes` of it, into memory for a
    /// read. The engine is told where and which way before the command goes, and started after; the device's
    /// interrupt, latched in the engine's status, says when the command has ended. As in libata's
    /// `ata_bmdma_port_intr` and its error handler, the engine's status is read and the engine stopped before the
    /// device's registers are, however the wait ended.
    fn dma(&mut self, device: usize, task: &Task, bytes: usize, to_memory: bool) -> Result<(), Error> {
        self.engine().describe(bytes);
        self.dma_described(device, task, to_memory)
    }

    /// A DMA transfer whose PRD table has just been supplied by the caller.
    fn dma_described(&mut self, device: usize, task: &Task, to_memory: bool) -> Result<(), Error> {
        let direction = if to_memory { dma::TO_MEMORY } else { 0 };
        let engine = self.engine();
        engine.command(direction);
        let status = engine.status();
        engine.set_status(dma::cleared(status));
        let deadline = self.issue(device, task, IO_NS)?;
        self.engine().command(direction | dma::START);
        let latched = self.dma_wait(deadline);
        // The status is read before the engine is stopped, which clears ACTIVE.
        let bus = self.engine().status();
        self.engine().command(direction);
        self.engine().set_status(dma::cleared(bus));
        if bus & dma::FAILED != 0 {
            return Err(Error::Bus { status: bus });
        }
        if !latched {
            return Err(Error::Timeout { status: self.hw.alternate_status() });
        }
        // The device raised its interrupt at the command's end; BSY is clear by now, or soon.
        let status = self.polled(deadline)?;
        self.ended_well(status)?;
        if status & DRQ != 0 || bus & dma::ACTIVE != 0 {
            return Err(Error::Protocol { status });
        }
        self.counts.dma += 1;
        Ok(())
    }

    /// Waits for the end of a DMA command, looking only at the engine: the device's interrupt latched in its status,
    /// or a failed transfer on the bus (true); false once the command's time is up.
    fn dma_wait(&mut self, deadline: u64) -> bool {
        let started = self.hw.now_ns();
        loop {
            let waited = self.hw.now_ns().saturating_sub(started);
            let came = self.hw.pause(Wait::Interrupt, waited);
            if self.engine().status() & (dma::FAILED | dma::INTERRUPT) != 0 {
                if came {
                    self.counts.interrupts += 1;
                } else {
                    self.counts.unsignalled += 1;
                }
                return true;
            }
            if self.hw.now_ns() >= deadline {
                return false;
            }
        }
    }

    fn ended_well(&mut self, status: u8) -> Result<(), Error> {
        if status & (ERR | DF) == 0 {
            return Ok(());
        }
        Err(Error::Device { status, error: self.hw.read(ERROR) })
    }

    /// Waits for the device's interrupt and for BSY to clear, and answers the interrupt by reading Status.
    fn signalled(&mut self, deadline: u64) -> Result<u8, Error> {
        let started = self.hw.now_ns();
        loop {
            let waited = self.hw.now_ns().saturating_sub(started);
            let came = self.hw.pause(Wait::Interrupt, waited);
            let status = self.hw.alternate_status();
            if status & BSY == 0 {
                if came {
                    self.counts.interrupts += 1;
                } else {
                    self.counts.unsignalled += 1;
                }
                return Ok(self.hw.read(STATUS));
            }
            if self.hw.now_ns() >= deadline {
                return Err(Error::Timeout { status });
            }
        }
    }

    /// Waits for BSY to clear where the device raises no interrupt. Status then.
    fn polled(&mut self, deadline: u64) -> Result<u8, Error> {
        let started = self.hw.now_ns();
        loop {
            let status = self.hw.alternate_status();
            if status & BSY == 0 {
                return Ok(self.hw.read(STATUS));
            }
            let now = self.hw.now_ns();
            if now >= deadline {
                return Err(Error::Timeout { status });
            }
            self.hw.pause(Wait::Poll, now - started);
        }
    }

    /// After a write that changes Status: one read the device may answer with the old value, and the time the
    /// standard gives it.
    fn settle(&mut self) {
        let started = self.hw.now_ns();
        self.hw.alternate_status();
        while self.hw.now_ns().saturating_sub(started) < SETTLE_NS {}
    }

    fn delay(&mut self, ns: u64) {
        let started = self.hw.now_ns();
        loop {
            let waited = self.hw.now_ns().saturating_sub(started);
            if waited >= ns {
                return;
            }
            self.hw.pause(Wait::Poll, waited);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
