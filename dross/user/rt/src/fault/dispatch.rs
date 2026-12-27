//! Bounded bridge to a handler thread in the faulting process. The process
//! supervisor remains outside; frame/engine pointers stay in their own space.
use super::{FaultInfo, StoppedFault};
use crate::deadline::{Deadline, Duration};
use crate::owned::Channel;
use crate::{Error, sys};
use dross_abi::task;

pub const BYTES: usize = 64;
pub const HELLO: u32 = 1;
pub const READY: u32 = 2;
pub const FAULT: u32 = 3;
pub const RESUME: u32 = 4;
pub const UNHANDLED: u32 = 5;
pub const MEMORY: u32 = 1;
pub const ILLEGAL_INSTRUCTION: u32 = 2;
const MAGIC: &[u8; 8] = b"DRSFLT01";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Registers {
    pub pc: u64,
    pub fp: u64,
    pub sp: u64,
    pub lr: u64,
}
impl Registers {
    pub fn from_context(context: &task::Context) -> Self {
        let r = &context.registers;
        #[cfg(target_arch = "x86_64")]
        {
            Self {
                pc: r[17],
                fp: r[8],
                sp: r[20],
                lr: 0,
            }
        }
        // EIP, EBP and ESP, as the kernel's `arch::reg` orders them.
        #[cfg(target_arch = "x86")]
        {
            Self {
                pc: r[13],
                fp: r[6],
                sp: r[16],
                lr: 0,
            }
        }
        #[cfg(target_arch = "aarch64")]
        {
            Self {
                pc: r[32],
                fp: r[29],
                sp: r[31],
                lr: r[30],
            }
        }
        #[cfg(target_arch = "m68k")]
        {
            Self { pc: r[16], fp: r[14], sp: r[15], lr: 0 }
        }
        #[cfg(target_arch = "riscv64")]
        {
            Self {
                pc: r[32],
                fp: r[8],
                sp: r[2],
                lr: r[1],
            }
        }
    }
    pub fn apply_pc(self, mut original: task::Context) -> Result<task::Context, Error> {
        let old = Self::from_context(&original);
        if self.fp != old.fp
            || self.sp != old.sp
            || self.lr != old.lr
            || self.pc == 0
            || self.pc >= dross_abi::USER_TOP
        {
            return Err(Error::InvalidArgs);
        }
        #[cfg(target_arch = "aarch64")]
        if self.pc & 3 != 0 {
            return Err(Error::InvalidArgs);
        }
        #[cfg(any(target_arch = "riscv64", target_arch = "m68k"))]
        if self.pc & 1 != 0 {
            return Err(Error::InvalidArgs);
        }
        #[cfg(target_arch = "x86_64")]
        {
            original.registers[17] = self.pc;
        }
        #[cfg(target_arch = "x86")]
        {
            original.registers[13] = self.pc;
        }
        #[cfg(any(target_arch = "aarch64", target_arch = "riscv64"))]
        {
            original.registers[32] = self.pc;
        }
        #[cfg(target_arch = "m68k")]
        { original.registers[16] = self.pc; }
        Ok(original)
    }
}

pub fn fault_kind(info: FaultInfo) -> Option<u32> {
    #[cfg(target_arch = "m68k")]
    return match info.exception {
        2 | 3 => Some(MEMORY),
        4 | 8 | 10 | 11 => Some(ILLEGAL_INSTRUCTION),
        _ => None,
    };
    #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
    {
        match info.exception {
            14 => Some(MEMORY),
            6 => Some(ILLEGAL_INSTRUCTION),
            _ => None,
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        match info.exception >> 26 {
            0x20 | 0x24 => Some(MEMORY),
            0 => Some(ILLEGAL_INSTRUCTION),
            _ => None,
        }
    }
    #[cfg(target_arch = "riscv64")]
    {
        match info.exception {
            1 | 5 | 7 | 12 | 13 | 15 => Some(MEMORY),
            2 => Some(ILLEGAL_INSTRUCTION),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Packet {
    pub operation: u32,
    pub kind: u32,
    pub sequence: u64,
    pub address: u64,
    pub registers: Registers,
}
impl Packet {
    pub fn hello(operation: u32) -> Self {
        Self {
            operation,
            ..Self::default()
        }
    }
    pub fn encode(self) -> [u8; BYTES] {
        let mut bytes = [0; BYTES];
        bytes[..8].copy_from_slice(MAGIC);
        bytes[8..12].copy_from_slice(&self.operation.to_le_bytes());
        bytes[12..16].copy_from_slice(&self.kind.to_le_bytes());
        for (slot, value) in bytes[16..].chunks_exact_mut(8).zip([
            self.sequence,
            self.address,
            self.registers.pc,
            self.registers.fp,
            self.registers.sp,
            self.registers.lr,
        ]) {
            slot.copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() != BYTES || &bytes[..8] != MAGIC {
            return Err(Error::InvalidArgs);
        }
        let operation = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
        if !(HELLO..=UNHANDLED).contains(&operation) {
            return Err(Error::InvalidArgs);
        }
        let mut words = [0; 6];
        for (word, slot) in words.iter_mut().zip(bytes[16..].chunks_exact(8)) {
            *word = u64::from_le_bytes(slot.try_into().unwrap());
        }
        Ok(Self {
            operation,
            kind: u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
            sequence: words[0],
            address: words[1],
            registers: Registers {
                pc: words[2],
                fp: words[3],
                sp: words[4],
                lr: words[5],
            },
        })
    }
}

pub fn receive(channel: &Channel, deadline: Deadline) -> Result<Packet, Error> {
    if deadline.is_forever() {
        return Err(Error::InvalidArgs);
    }
    let mut bytes = [0; BYTES];
    let (length, handles) = sys::channel_read(
        channel.as_handle().as_raw(),
        &mut bytes,
        &mut [],
        deadline.as_monotonic_ns(),
    )?;
    if handles != 0 {
        return Err(Error::InvalidArgs);
    }
    Packet::decode(&bytes[..length])
}
pub fn send(channel: &Channel, packet: Packet) -> Result<(), Error> {
    sys::channel_write(channel.as_handle().as_raw(), &packet.encode(), &[])
}

/// One outstanding fault per route. Child replies carry a monotonic identity;
/// an expired/stale/malformed reply never resumes a different fault.
pub struct Route {
    channel: Channel,
    sequence: u64,
    ready: bool,
}
impl Route {
    pub fn new(channel: Channel) -> Self {
        Self {
            channel,
            sequence: 0,
            ready: false,
        }
    }
    pub fn accept(&mut self, deadline: Deadline) -> Result<(), Error> {
        if self.ready {
            return Err(Error::Busy);
        }
        let hello = receive(&self.channel, deadline)?;
        if hello != Packet::hello(HELLO) {
            return Err(Error::InvalidArgs);
        }
        send(&self.channel, Packet::hello(READY))?;
        self.ready = true;
        Ok(())
    }
    pub fn dispatch(&mut self, fault: StoppedFault, deadline: Deadline) -> Result<(), Error> {
        if !self.ready || deadline.is_forever() {
            return Err(Error::InvalidArgs);
        }
        let info = fault.info();
        let Some(kind) = fault_kind(info) else {
            return fault.terminate(-1);
        };
        self.sequence = self.sequence.checked_add(1).ok_or(Error::NoResources)?;
        let original = fault.context();
        let request = Packet {
            operation: FAULT,
            kind,
            sequence: self.sequence,
            address: info.address,
            registers: Registers::from_context(&original),
        };
        // A broker callback may inspect the stopped process but cannot keep a
        // live process indefinitely paused. The kernel's own bound also remains.
        let limit = Deadline::from_now(Duration::from_secs(1));
        let until =
            Deadline::at_monotonic_ns(deadline.as_monotonic_ns().min(limit.as_monotonic_ns()));
        let response = send(&self.channel, request).and_then(|_| receive(&self.channel, until));
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                self.ready = false;
                return Err(error);
            }
        };
        if response.sequence != request.sequence
            || response.kind != request.kind
            || response.address != request.address
        {
            self.ready = false;
            return Err(Error::InvalidArgs);
        }
        match response.operation {
            RESUME => fault.resume(response.registers.apply_pc(original)?),
            UNHANDLED => fault.terminate(-1),
            _ => {
                self.ready = false;
                Err(Error::InvalidArgs)
            }
        }
    }
}
