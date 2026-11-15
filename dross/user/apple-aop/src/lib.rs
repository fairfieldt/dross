// SPDX-License-Identifier: GPL-2.0-only OR MIT
//! Apple always-on processor (AOP) protocol pieces for J413's internal
//! microphones: bootargs, AFK ring buffers, EPIC framing and the audio calls.
//! Reference: Asahi Linux drivers/soc/apple/aop.rs and
//! sound/soc/apple/aop_audio.rs (asahi branch, 2026-11), and m1n1
//! proxyclient/m1n1/fw/aop. Copyright The Asahi Linux Contributors.
//! Everything the firmware supplies is bounds-checked; nothing here does MMIO.
#![cfg_attr(not(test), no_std)]
extern crate alloc;
pub mod audio;
pub mod coefficients;
pub mod level;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A firmware-supplied offset, size or pointer is outside its buffer.
    Bounds,
    /// A queue entry without the IOP/AOP magic.
    Magic,
    /// The transmit ring has no room.
    Full,
    /// A malformed bootargs blob or EPIC message.
    Format,
}

pub const fn fourcc(name: &[u8; 4]) -> u32 {
    (name[0] as u32) << 24 | (name[1] as u32) << 16 | (name[2] as u32) << 8 | name[3] as u32
}

/// The AOP's boot arguments: `{key: u32, size: u32, value: [u8; size]}` records.
pub mod bootargs {
    use super::{Error, fourcc};
    /// Where the nub publishes the blob's offset and size (m1n1 fw/aop/base.py; macOS 13 firmware).
    pub const OFFSET: u64 = 0x22c;
    pub const SIZE: u64 = 0x230;
    pub const MAX: usize = 0x1000;
    /// Asahi's T8112 values: no external clock request (`EC0p`), no calibration
    /// blob (`nCal`), 128-byte DMA alignment (`alig`), AOP timer off (`AOPt`).
    pub const T8112: [(u32, u64); 4] = [
        (fourcc(b"EC0p"), 0x02_0000),
        (fourcc(b"nCal"), 0),
        (fourcc(b"alig"), 128),
        (fourcc(b"AOPt"), 0),
    ];
    /// Overwrites the listed keys in place; returns how many were found.
    pub fn patch(blob: &mut [u8], patches: &[(u32, u64)]) -> Result<usize, Error> {
        let (mut at, mut found) = (0, 0);
        while at < blob.len() {
            let header = blob.get(at..at + 8).ok_or(Error::Format)?;
            let key = u32::from_le_bytes(header[..4].try_into().unwrap());
            let size = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
            at += 8;
            let value = blob.get_mut(at..at.checked_add(size).ok_or(Error::Format)?).ok_or(Error::Format)?;
            if let Some(&(_, new)) = patches.iter().find(|p| p.0 == key) {
                if size > 8 {
                    return Err(Error::Format);
                }
                value.copy_from_slice(&new.to_le_bytes()[..size]);
                found += 1;
            }
            at += size;
        }
        Ok(found)
    }
    /// The keys present, for the log.
    pub fn keys(blob: &[u8]) -> alloc::vec::Vec<([u8; 4], usize)> {
        let (mut at, mut keys) = (0, alloc::vec::Vec::new());
        while let Some(header) = blob.get(at..at + 8) {
            let mut key: [u8; 4] = header[..4].try_into().unwrap();
            key.reverse();
            let size = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
            keys.push((key, size));
            at += 8 + size;
        }
        keys
    }
}

/// Memory shared with the coprocessor: every access is volatile and bounded.
pub struct Shared {
    ptr: *mut u8,
    len: usize,
}
impl Shared {
    /// # Safety
    /// `ptr..ptr+len` stays mapped read/write for the value's lifetime.
    pub unsafe fn new(ptr: *mut u8, len: usize) -> Self {
        Self { ptr, len }
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    fn span(&self, at: usize, len: usize) -> Result<*mut u8, Error> {
        match at.checked_add(len) {
            // SAFETY: inside the mapping, checked here.
            Some(end) if end <= self.len => Ok(unsafe { self.ptr.add(at) }),
            _ => Err(Error::Bounds),
        }
    }
    pub fn read(&self, at: usize, out: &mut [u8]) -> Result<(), Error> {
        let from = self.span(at, out.len())?;
        for (i, byte) in out.iter_mut().enumerate() {
            // SAFETY: `span` checked the range.
            *byte = unsafe { from.add(i).read_volatile() };
        }
        Ok(())
    }
    pub fn write(&self, at: usize, bytes: &[u8]) -> Result<(), Error> {
        let to = self.span(at, bytes.len())?;
        for (i, byte) in bytes.iter().enumerate() {
            // SAFETY: `span` checked the range.
            unsafe { to.add(i).write_volatile(*byte) };
        }
        Ok(())
    }
    pub fn read32(&self, at: usize) -> Result<u32, Error> {
        let mut word = [0; 4];
        self.read(at, &mut word)?;
        Ok(u32::from_le_bytes(word))
    }
    pub fn write32(&self, at: usize, value: u32) -> Result<(), Error> {
        self.write(at, &value.to_le_bytes())
    }
}

/// AFK: the mailbox words and ring buffers every AOP endpoint speaks.
pub mod afk {
    use super::{Error, Shared, Vec};
    pub const FIRST_ENDPOINT: u8 = 0x20;
    pub const ENDPOINTS: u8 = 0xf;
    pub const INIT: u64 = 0x80 << 48;
    pub const INIT_ACK: u64 = 0xa0 << 48;
    pub const GET_BUF_ACK: u64 = 0xa1 << 48;
    pub const START: u64 = 0xa3 << 48;
    pub const SHUTDOWN: u64 = 0xc0 << 48;
    pub const OP_INIT: u64 = 0x80;
    pub const OP_RECV: u64 = 0x85;
    pub const OP_START_ACK: u64 = 0x86;
    pub const OP_GET_BUF: u64 = 0x89;
    pub const OP_INIT_TX: u64 = 0x8a;
    pub const OP_INIT_RX: u64 = 0x8b;
    pub const OP_INIT_UNK: u64 = 0x8c;
    pub const OP_SEND: u64 = 0xa2;
    pub const OP_SHUTDOWN_ACK: u64 = 0xc1;
    const STEP: usize = 0x40;
    const QUEUE_HEADER: usize = 16;
    const MAGIC: [u32; 2] = [super::fourcc(b" POI"), super::fourcc(b" POA")];

    pub const fn opcode(message: u64) -> u64 {
        message >> 48
    }
    /// The byte size a GET_BUF asks for.
    pub const fn buffer_size(message: u64) -> usize {
        ((message >> 16) & 0xffff) as usize * STEP
    }
    /// One direction's ring: three header blocks (size, read pointer, write pointer), then the data.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Ring {
        offset: usize,
        block: usize,
        size: usize,
    }
    impl Ring {
        /// From an INIT_RX or INIT_TX word and the size the firmware wrote at the ring's start.
        pub fn parse(shared: &Shared, message: u64) -> Result<Self, Error> {
            let total = ((message >> 16) & 0xffff) as usize * STEP;
            let offset = ((message >> 32) & 0xffff) as usize * STEP;
            let size = shared.read32(offset)? as usize;
            if size < QUEUE_HEADER || size >= total || offset.checked_add(total).is_none_or(|end| end > shared.len()) {
                return Err(Error::Bounds);
            }
            let block = (total - size) / 3;
            if block < QUEUE_HEADER || !block.is_power_of_two() || size % block != 0 {
                return Err(Error::Bounds);
            }
            Ok(Self { offset, block, size })
        }
        /// The layout, for an owner's restart handoff, and back: `shared` is the endpoint's buffer.
        pub fn words(&self) -> [u64; 3] {
            [self.offset as u64, self.block as u64, self.size as u64]
        }
        pub fn from_words(shared: &Shared, words: [u64; 3]) -> Result<Self, Error> {
            let [offset, block, size] = words.map(|word| word as usize);
            let fits = offset.checked_add(block.checked_mul(3).ok_or(Error::Bounds)?).and_then(|base| base.checked_add(size));
            if block < QUEUE_HEADER || !block.is_power_of_two() || size < QUEUE_HEADER || size % block != 0 || fits.is_none_or(|end| end > shared.len()) {
                return Err(Error::Bounds);
            }
            Ok(Self { offset, block, size })
        }
        fn base(&self) -> usize {
            self.offset + self.block * 3
        }
        fn pointer(&self, shared: &Shared, which: usize) -> Result<usize, Error> {
            let value = shared.read32(self.offset + self.block * which)? as usize;
            if value >= self.size {
                return Err(Error::Bounds);
            }
            Ok(value)
        }
        fn header(&self, shared: &Shared, at: usize) -> Result<(usize, u32, u32), Error> {
            if at + QUEUE_HEADER > self.size {
                return Err(Error::Bounds);
            }
            let mut bytes = [0; QUEUE_HEADER];
            shared.read(self.base() + at, &mut bytes)?;
            let word = |i: usize| u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
            if !MAGIC.contains(&word(0)) {
                return Err(Error::Magic);
            }
            Ok((word(1) as usize, word(2), word(3)))
        }
        /// Every queued entry as (channel, type, payload); advances the read pointer past each.
        pub fn receive(&self, shared: &Shared, limit: usize) -> Result<Vec<(u32, u32, Vec<u8>)>, Error> {
            let mut entries = Vec::new();
            let mut read = self.pointer(shared, 1)?;
            let mut write = self.pointer(shared, 2)?;
            while write != read && entries.len() < limit {
                let (mut size, mut channel, mut kind) = self.header(shared, read)?;
                if size > self.size - read - QUEUE_HEADER {
                    // The writer wrapped: the entry restarts at the ring's beginning.
                    read = 0;
                    (size, channel, kind) = self.header(shared, read)?;
                    if size > self.size - QUEUE_HEADER {
                        return Err(Error::Bounds);
                    }
                }
                let mut payload = alloc::vec![0; size];
                shared.read(self.base() + read + QUEUE_HEADER, &mut payload)?;
                entries.push((channel, kind, payload));
                read = (read + QUEUE_HEADER + size).next_multiple_of(self.block) % self.size;
                shared.write32(self.offset + self.block, read as u32)?;
                write = self.pointer(shared, 2)?;
            }
            Ok(entries)
        }
        /// Queues one entry; returns the mailbox word that tells the firmware.
        pub fn send(&self, shared: &Shared, channel: u32, kind: u32, header: &[u8], data: &[u8]) -> Result<u64, Error> {
            let read = self.pointer(shared, 1)?;
            let mut write = self.pointer(shared, 2)?;
            let size = header.len() + data.len();
            if size + QUEUE_HEADER > self.size || write + QUEUE_HEADER > self.size {
                return Err(Error::Bounds);
            }
            // The write pointer never catches the read pointer: equal pointers mean empty.
            let need = (QUEUE_HEADER + size).next_multiple_of(self.block);
            if write < read {
                if write + need >= read {
                    return Err(Error::Full);
                }
            } else if size <= self.size - write - QUEUE_HEADER {
                if (write + need) % self.size == read {
                    return Err(Error::Full);
                }
            } else {
                if need >= read {
                    return Err(Error::Full);
                }
                // Mark the tail so the reader wraps too.
                self.put_header(shared, write, size, channel, kind)?;
                write = 0;
            }
            self.put_header(shared, write, size, channel, kind)?;
            shared.write(self.base() + write + QUEUE_HEADER, header)?;
            shared.write(self.base() + write + QUEUE_HEADER + header.len(), data)?;
            write = (write + QUEUE_HEADER + size).next_multiple_of(self.block) % self.size;
            shared.write32(self.offset + self.block * 2, write as u32)?;
            Ok(write as u64 | OP_SEND << 48)
        }
        fn put_header(&self, shared: &Shared, at: usize, size: usize, channel: u32, kind: u32) -> Result<(), Error> {
            let mut bytes = [0; QUEUE_HEADER];
            for (i, word) in [MAGIC[0], size as u32, channel, kind].into_iter().enumerate() {
                bytes[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
            }
            shared.write(self.base() + at, &bytes)
        }
    }
}

/// EPIC: the message header inside AFK queue entries.
pub mod epic {
    use super::Error;
    pub const HEADER: usize = 40;
    pub const TYPE_NOTIFY: u32 = 0;
    pub const CATEGORY_REPORT: u8 = 0x00;
    pub const CATEGORY_NOTIFY: u8 = 0x10;
    pub const CATEGORY_REPLY: u8 = 0x20;
    pub const SUBTYPE_WRAPPED_CALL: u16 = 0x20;
    pub const SUBTYPE_RETCODE: u16 = 0x84;
    pub const SUBTYPE_STRING: u16 = 0x8a;
    pub const SUBTYPE_RETCODE_PAYLOAD: u16 = 0xa0;
    pub const SUBTYPE_STD_SERVICE: u16 = 0xc0;

    /// A notify header for `length` bytes of call data. `tag` (from 1) comes back in the reply.
    pub fn notify(seq: u16, tag: u16, subtype: u16, length: u32) -> [u8; HEADER] {
        let mut h = [0; HEADER];
        h[0] = 2;
        h[1..3].copy_from_slice(&seq.to_le_bytes());
        h[16..20].copy_from_slice(&length.to_le_bytes());
        h[20] = 2;
        h[21] = CATEGORY_NOTIFY;
        h[22..24].copy_from_slice(&subtype.to_le_bytes());
        h[24..26].copy_from_slice(&tag.to_le_bytes());
        h
    }
    pub struct Message<'a> {
        pub category: u8,
        pub subtype: u16,
        pub tag: u16,
        pub data: &'a [u8],
    }
    pub fn parse(payload: &[u8]) -> Result<Message<'_>, Error> {
        if payload.len() < HEADER {
            return Err(Error::Format);
        }
        Ok(Message {
            category: payload[21],
            subtype: u16::from_le_bytes([payload[22], payload[23]]),
            tag: u16::from_le_bytes([payload[24], payload[25]]),
            data: &payload[HEADER..],
        })
    }
    /// A service announcement's name and channel.
    pub fn announce(data: &[u8]) -> Result<(&str, u32), Error> {
        if data.len() < 36 {
            return Err(Error::Format);
        }
        let end = data[..20].iter().position(|b| *b == 0).unwrap_or(20);
        let name = core::str::from_utf8(&data[..end]).map_err(|_| Error::Format)?;
        Ok((name, u32::from_le_bytes(data[32..36].try_into().unwrap())))
    }
    /// A reply's return code.
    pub fn retcode(data: &[u8]) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(data.get(..4).ok_or(Error::Format)?.try_into().unwrap()))
    }
}

/// The AOP-side ADMAC's registers, as Linux drivers/dma/apple-admac.c lays them out.
pub mod admac {
    /// The microphone stream (`dmas = <&aop_admac 1>`).
    pub const CHANNEL: u32 = 1;
    pub const RX_START: u64 = 0x8;
    pub const RX_STOP: u64 = 0xc;
    pub const RX_SRAM_SIZE: u64 = 0x98;
    pub const fn chan(ch: u32) -> u64 {
        0x8000 + ch as u64 * 0x200
    }
    pub const CTL: u64 = 0x0;
    /// The AOP ADMAC raises its third interrupt output.
    pub const INTSTATUS: u64 = 0x10 + 2 * 4;
    pub const BUS_WIDTH: u64 = 0x40;
    pub const CARVEOUT: u64 = 0x50;
    pub const FIFOCTL: u64 = 0x54;
    pub const REPORT_RING: u64 = 0x74;
    pub const fn desc_write(ch: u32) -> u64 {
        0x10000 + (ch as u64 / 2) * 4 + (ch as u64 & 1) * 0x4000
    }
    pub const fn report_read(ch: u32) -> u64 {
        0x10100 + (ch as u64 / 2) * 4 + (ch as u64 & 1) * 0x4000
    }
    pub const fn start_bit(ch: u32) -> u32 {
        1 << (ch / 2)
    }
    /// 32-bit words, four-word frame window.
    pub const BUS_WIDTH_VALUE: u32 = 0x22;
    pub const FIFOCTL_VALUE: u32 = ((0x30 * 4) << 16) | (0x18 * 4);
    /// The first 2048-byte SRAM block.
    pub const CARVEOUT_VALUE: u32 = 2048 << 16;
    pub const NOTIFY: u32 = 1 << 16;
    pub const DESC_DONE: u32 = 1;
    pub const ERR: u32 = 1 << 6;
    pub const REPORT_EMPTY: u32 = 1 << 8;
    pub const REPORT_ERR: u32 = 1 << 10;
}

#[cfg(test)]
mod tests;
