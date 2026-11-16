// SPDX-License-Identifier: GPL-2.0-only
//! Narrow polling register reads adapted from Linux 6ba0637d
//! drivers/i2c/busses/i2c-pasemi-{core,platform}.c (GPL-2.0-only).
//! m1n1 cf37927d src/i2c.c independently confirms the FIFO flag encodings;
//! its SMBus block length framing is deliberately not used for codec regmap.
use crate::{Bus, pins};

pub const TX: u16 = 0x00;
pub const RX: u16 = 0x04;
// Passive mode/FIFO observations from m1n1 cf37927d
// proxyclient/m1n1/hw/i2c.py (SHAa53d95fd78789871...). Neither is written.
pub const FIFO_COUNTS: u16 = 0x08;
pub const XFSTA: u16 = 0x0c;
pub const SLAVE_ADDRESS_CONTROL: u16 = 0x10;
pub const STATUS: u16 = 0x14;
pub const IMASK: u16 = 0x18;
pub const CONTROL: u16 = 0x1c;
pub const REVISION: u16 = 0x28;
pub const START: u32 = 1 << 8;
pub const STOP: u32 = 1 << 9;
pub const READ: u32 = 1 << 10;
pub const RX_EMPTY: u32 = 1 << 8;
pub const BUSY: u32 = 1 << 28;
pub const ENDED: u32 = 1 << 27;
pub const JAMMED: u32 = 1 << 24;
pub const TX_EMPTY: u32 = 1 << 16;
const JAM_DETECTED: u32 = 1 << 25;
const PERIPHERAL_TIMEOUT: u32 = 1 << 23;
const ARBITRATION_LOST: u32 = 1 << 22;
const NACK: u32 = 1 << 21;
const RX_NOT_EMPTY: u32 = 1 << 19;
const CONTROLLER_TIMEOUT: u32 = 1 << 6;
const BAD_FIFO: u32 =
    RX_NOT_EMPTY | JAM_DETECTED | PERIPHERAL_TIMEOUT | CONTROLLER_TIMEOUT | NACK | ARBITRATION_LOST;
/// m1n1 cf37927d proxyclient/m1n1/hw/i2c.py SMSTA: STE (bit8, slave TX FIFO
/// empty), DCO/DDO (bits2/1, direct clock/data line state). Both hallow
/// controllers read idle 0x10106 before and after reset; Linux's
/// pasemi_smb_clear writes the observed word back unchanged, as `read_inner` does.
const LINE_STATE: u32 = (1 << 8) | (1 << 2) | (1 << 1);
const KNOWN_STATUS: u32 = BAD_FIFO | BUSY | ENDED | JAMMED | TX_EMPTY | LINE_STATE;
const ENABLE: u32 = 1 << 11;
const FIFO_CLEAR_UNJAM: u32 = (1 << 10) | (1 << 9) | (1 << 8);
const DIVIDER: u32 = crate::REF_CLOCK_HZ.div_ceil(16 * crate::BUS_CLOCK_HZ);
pub const TRANSFER_TIMEOUT_NS: u64 = 100_000_000;
/// Status polls per transfer. A three-byte write takes about 0.1 ms at 375 kHz;
/// `wait` is a short spin, so the clock deadline normally ends a stuck transfer.
pub const POLL_LIMIT: usize = 20_000;

/// Only a trusted native owner implements these ordered device accesses.
/// `wait` is one short bounded pause; no externally supplied I/O or clock source
/// enters the native adapter. Tests inject register side effects and failures.
pub trait Registers {
    fn read32(&mut self, offset: u16) -> Result<u32, ()>;
    fn write32(&mut self, offset: u16, value: u32) -> Result<(), ()>;
    fn now(&mut self) -> u64;
    fn wait(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Register {
    Page,
    Book,
    Revision,
    PowerControl,
}
impl Register {
    pub const fn offset(self) -> u8 {
        match self {
            Self::Page => 0x00,
            Self::Book => 0x7f,
            Self::Revision => 0x7d,
            Self::PowerControl => 0x02,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub revision: u32,
    pub control: u32,
    pub status: u32,
    pub transfer_status: u32,
    pub interrupt_mask: u32,
    pub fifo_counts: u32,
    pub slave_address_control: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Inspect,
    Initialize,
    Prepare,
    Transfer,
    Receive,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Io,
    Busy,
    UnknownState,
    WrongBus,
    NotInitialized,
    Poisoned,
    Address,
    Clock,
    Timeout,
    ControllerTimeout,
    PeripheralTimeout,
    ArbitrationLost,
    Nack,
    EmptyReceive,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    pub kind: Kind,
    pub stage: Stage,
    pub snapshot: Snapshot,
    pub transfer_may_be_active: bool,
}

pub struct Controller<R> {
    bus: Bus,
    registers: R,
    snapshot: Snapshot,
    initialized: bool,
    poisoned: bool,
    transfer_may_be_active: bool,
}
impl<R: Registers> Controller<R> {
    pub const fn new(bus: Bus, registers: R) -> Self {
        Self {
            bus,
            registers,
            snapshot: Snapshot {
                revision: 0,
                control: 0,
                status: 0,
                transfer_status: 0,
                interrupt_mask: 0,
                fifo_counts: 0,
                slave_address_control: 0,
            },
            initialized: false,
            poisoned: false,
            transfer_may_be_active: false,
        }
    }
    pub const fn bus(&self) -> Bus {
        self.bus
    }
    pub const fn snapshot(&self) -> Snapshot {
        self.snapshot
    }
    pub const fn poisoned(&self) -> bool {
        self.poisoned
    }
    /// Separate controller-only entry; this cannot set codec initialization.
    #[cfg(feature = "native")]
    pub(crate) fn controller_only_io(&mut self) -> &mut R {
        &mut self.registers
    }
    fn fault(&self, kind: Kind, stage: Stage) -> Fault {
        Fault {
            kind,
            stage,
            snapshot: self.snapshot,
            transfer_may_be_active: self.transfer_may_be_active,
        }
    }
    fn read(&mut self, offset: u16, stage: Stage) -> Result<u32, Fault> {
        self.registers
            .read32(offset)
            .map_err(|_| self.fault(Kind::Io, stage))
    }
    fn write(&mut self, offset: u16, value: u32, stage: Stage) -> Result<(), Fault> {
        self.registers
            .write32(offset, value)
            .map_err(|_| self.fault(Kind::Io, stage))
    }
    pub fn inspect(&mut self) -> Result<Snapshot, Fault> {
        if self.poisoned {
            return Err(self.fault(Kind::Poisoned, Stage::Inspect));
        }
        self.snapshot.revision = self.read(REVISION, Stage::Inspect)?;
        self.snapshot.control = self.read(CONTROL, Stage::Inspect)?;
        self.snapshot.status = self.read(STATUS, Stage::Inspect)?;
        self.snapshot.transfer_status = self.read(XFSTA, Stage::Inspect)?;
        self.snapshot.interrupt_mask = self.read(IMASK, Stage::Inspect)?;
        self.snapshot.fifo_counts = self.read(FIFO_COUNTS, Stage::Inspect)?;
        self.snapshot.slave_address_control = self.read(SLAVE_ADDRESS_CONTROL, Stage::Inspect)?;
        Ok(self.snapshot)
    }
    fn check_idle(&self, stage: Stage) -> Result<(), Fault> {
        if self.snapshot.status & (BUSY | JAMMED) != 0 {
            return Err(self.fault(Kind::Busy, stage));
        }
        if self.snapshot.status & !KNOWN_STATUS != 0 {
            return Err(self.fault(Kind::UnknownState, stage));
        }
        Ok(())
    }
    fn clear_fifos(&mut self, stage: Stage) -> Result<(), Fault> {
        let value = FIFO_CLEAR_UNJAM
            | DIVIDER
            | if self.snapshot.revision >= 6 {
                ENABLE
            } else {
                0
            };
        self.write(CONTROL, value, stage)
    }
    fn check_transfer_clock(&mut self, last: &mut u64, deadline: u64) -> Result<(), Fault> {
        let now = self.registers.now();
        if now < *last {
            return Err(self.fault(Kind::Clock, Stage::Transfer));
        }
        if now >= deadline {
            return Err(self.fault(Kind::Timeout, Stage::Transfer));
        }
        *last = now;
        Ok(())
    }
    /// Legacy codec-ready initialization also acknowledges inherited status.
    /// The separate controller-only gate never calls this path or its ack.
    pub fn initialize(&mut self, pins: pins::Ready) -> Result<Snapshot, Fault> {
        if pins.bus != self.bus {
            return Err(self.fault(Kind::WrongBus, Stage::Initialize));
        }
        if self.initialized {
            return Err(self.fault(Kind::UnknownState, Stage::Initialize));
        }
        let before = self.inspect()?;
        self.check_idle(Stage::Initialize)?;
        // Every failure after the first write retains a sticky uncertain owner.
        self.poisoned = true;
        self.write(IMASK, 0, Stage::Initialize)?;
        self.clear_fifos(Stage::Initialize)?;
        self.write(STATUS, before.status, Stage::Initialize)?;
        self.snapshot.control = self.read(CONTROL, Stage::Initialize)?;
        self.snapshot.status = self.read(STATUS, Stage::Initialize)?;
        self.check_idle(Stage::Initialize)?;
        if self.snapshot.control & 255 != DIVIDER
            || (self.snapshot.revision >= 6 && self.snapshot.control & ENABLE == 0)
        {
            return Err(self.fault(Kind::UnknownState, Stage::Initialize));
        }
        self.snapshot.interrupt_mask = self.read(IMASK, Stage::Initialize)?;
        if self.snapshot.interrupt_mask != 0 {
            return Err(self.fault(Kind::UnknownState, Stage::Initialize));
        }
        self.initialized = true;
        self.poisoned = false;
        Ok(before)
    }
    pub fn read_register(&mut self, address: u8, register: Register) -> Result<u8, Fault> {
        self.read_byte(address, register.offset())
    }
    /// Combined register-pointer write, repeated START and one-byte READ+STOP.
    pub fn read_byte(&mut self, address: u8, offset: u8) -> Result<u8, Fault> {
        self.transfer(address, &[offset], None)
    }
    /// One-byte register write: START, address, register, value+STOP.
    pub fn write_byte(&mut self, address: u8, offset: u8, value: u8) -> Result<(), Fault> {
        self.transfer(address, &[offset], Some(value)).map(|_| ())
    }
    /// As `read_byte`, for a device with 16-bit register addresses (high byte first).
    pub fn read_byte16(&mut self, address: u8, register: u16) -> Result<u8, Fault> {
        self.transfer(address, &register.to_be_bytes(), None)
    }
    /// As `write_byte`, for a device with 16-bit register addresses (high byte first).
    pub fn write_byte16(&mut self, address: u8, register: u16, value: u8) -> Result<(), Fault> {
        self.transfer(address, &register.to_be_bytes(), Some(value)).map(|_| ())
    }
    fn transfer(&mut self, address: u8, pointer: &[u8], write: Option<u8>) -> Result<u8, Fault> {
        if self.poisoned {
            return Err(self.fault(Kind::Poisoned, Stage::Prepare));
        }
        if !self.initialized {
            return Err(self.fault(Kind::NotInitialized, Stage::Prepare));
        }
        if !self.bus.admits(address) {
            return Err(self.fault(Kind::Address, Stage::Prepare));
        }
        // Once a transfer is attempted, any error is sticky. There is no
        // retry/reset-after-timeout or destructor hardware rollback.
        self.poisoned = true;
        let result = self.transfer_inner(address, pointer, write);
        if result.is_ok() {
            self.poisoned = false;
            self.transfer_may_be_active = false;
        }
        result
    }
    fn transfer_inner(&mut self, address: u8, pointer: &[u8], write: Option<u8>) -> Result<u8, Fault> {
        self.snapshot.status = self.read(STATUS, Stage::Prepare)?;
        self.check_idle(Stage::Prepare)?;
        if self.snapshot.status & BAD_FIFO != 0 || self.snapshot.status & TX_EMPTY == 0 {
            self.clear_fifos(Stage::Prepare)?;
        }
        self.write(STATUS, self.snapshot.status, Stage::Prepare)?;
        let start = self.registers.now();
        let deadline = start
            .checked_add(TRANSFER_TIMEOUT_NS)
            .ok_or_else(|| self.fault(Kind::Clock, Stage::Transfer))?;
        self.transfer_may_be_active = true;
        self.write(TX, START | ((address as u32) << 1), Stage::Transfer)?;
        for &byte in pointer {
            self.write(TX, byte as u32, Stage::Transfer)?;
        }
        if let Some(value) = write {
            self.write(TX, STOP | value as u32, Stage::Transfer)?;
        } else {
            self.write(TX, START | ((address as u32) << 1) | 1, Stage::Transfer)?;
            self.write(TX, READ | STOP | 1, Stage::Transfer)?;
        }
        let mut last = start;
        for _ in 0..=POLL_LIMIT {
            self.check_transfer_clock(&mut last, deadline)?;
            self.snapshot.status = self.read(STATUS, Stage::Transfer)?;
            // Device access or scheduling can consume the remaining budget;
            // do not use the earlier poll timestamp as completion evidence.
            self.check_transfer_clock(&mut last, deadline)?;
            if self.snapshot.status & !KNOWN_STATUS != 0 {
                return Err(self.fault(Kind::UnknownState, Stage::Transfer));
            }
            if self.snapshot.status & ENDED != 0 {
                let s = self.snapshot.status;
                let kind = if s & CONTROLLER_TIMEOUT != 0 {
                    Some(Kind::ControllerTimeout)
                } else if s & PERIPHERAL_TIMEOUT != 0 {
                    Some(Kind::PeripheralTimeout)
                } else if s & (BUSY | JAMMED | JAM_DETECTED) != 0 {
                    Some(Kind::Busy)
                } else if s & ARBITRATION_LOST != 0 {
                    Some(Kind::ArbitrationLost)
                } else if s & NACK != 0 {
                    Some(Kind::Nack)
                } else {
                    None
                };
                if let Some(kind) = kind {
                    return Err(self.fault(kind, Stage::Transfer));
                }
                self.write(STATUS, ENDED, Stage::Receive)?;
                if write.is_some() {
                    self.check_transfer_clock(&mut last, deadline)?;
                    return Ok(0);
                }
                let value = self.read(RX, Stage::Receive)?;
                self.check_transfer_clock(&mut last, deadline)?;
                if value & RX_EMPTY != 0 {
                    return Err(self.fault(Kind::EmptyReceive, Stage::Receive));
                }
                return Ok(value as u8);
            }
            self.registers.wait();
        }
        Err(self.fault(
            if last == start {
                Kind::Clock
            } else {
                Kind::Timeout
            },
            Stage::Transfer,
        ))
    }
}
