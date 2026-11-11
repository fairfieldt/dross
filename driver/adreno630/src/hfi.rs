// SPDX-License-Identifier: GPL-2.0-only
//! A630 legacy HFI v1. Layout and wire ABI: Linux v6.12 a6xx_hfi.[ch].
//! Evidence/source manifest: results/oneplus-6/port-20261111/graphics/.
//! The caller supplies one scoped 16-KiB GMU mapping, not physical addresses.

pub const BYTES: usize = 16384;
const WORDS: usize = BYTES / 4;
const QWORDS: usize = 1024;
const HEADER: usize = 7;
const QHEADER: usize = 12;
const READ: usize = 10;
const WRITE: usize = 11;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Mapping,
    Message,
    CorruptQueue,
    Full,
    Output,
    Timeout,
    Firmware(u32),
}

/// Memory operations must be volatile/device-visible, with explicit cache
/// maintenance. `publish` cleans host changes before a release barrier;
/// `acquire` invalidates firmware changes after an acquire barrier. Do not map
/// this memory cacheable unless these operations implement that maintenance.
/// Doorbell is GMU_HOST2GMU_INTR_SET bit0, accessible only after GMU power-on.
pub trait Io {
    fn words(&self) -> usize;
    fn read(&mut self, word: usize) -> u32;
    fn write(&mut self, word: usize, value: u32);
    fn publish(&mut self);
    fn acquire(&mut self);
    fn doorbell(&mut self);
    fn now_ns(&mut self) -> u64;
    fn pause(&mut self);
}

pub struct Hfi {
    sequence: u32,
}

impl Hfi {
    /// The entire 16-KiB object must belong to GMU stream5's DMA space.
    /// Do this while GMU is stopped: reinitializing a live queue loses ownership.
    pub fn init(io: &mut impl Io, iova: u64) -> Result<Self, Error> {
        if io.words() != WORDS || iova & 4095 != 0 || iova.checked_add(BYTES as u64).is_none_or(|n| n > 1 << 32) {
            return Err(Error::Mapping);
        }
        for n in 0..WORDS {
            io.write(n, 0);
        }
        // Linux writes table->size in bytes despite the historical dwords comment.
        for (n, v) in
            [0, ((HEADER + 2 * QHEADER) * 4) as u32, HEADER as u32, QHEADER as u32, 2, 2].into_iter().enumerate()
        {
            io.write(n, v);
        }
        for q in 0..2 {
            let h = HEADER + q * QHEADER;
            let id = if q == 0 { 0 } else { 4 }; // Legacy firmware response queue is ID4.
            let vals =
                [1, (iova + ((q + 1) * 4096) as u64) as u32, (10 << 8) | id, QWORDS as u32, 0, 0, 1, 1, 1, 0, 0, 0];
            for (n, v) in vals.into_iter().enumerate() {
                io.write(h + n, v);
            }
        }
        io.publish();
        Ok(Self { sequence: 0 })
    }

    fn indices(io: &mut impl Io, q: usize) -> Result<(usize, usize), Error> {
        io.acquire();
        let h = HEADER + q * QHEADER;
        let r = io.read(h + READ) as usize;
        let w = io.read(h + WRITE) as usize;
        if io.read(h) != 1 || io.read(h + 3) != QWORDS as u32 || r >= QWORDS || w >= QWORDS {
            return Err(Error::CorruptQueue);
        }
        Ok((r, w))
    }

    fn enqueue(&mut self, io: &mut impl Io, id: u8, payload: &[u32]) -> Result<u32, Error> {
        let count = payload.len().checked_add(1).filter(|n| *n <= 255).ok_or(Error::Message)?;
        let (r, w) = Self::indices(io, 0)?;
        if (r + QWORDS - w - 1) % QWORDS < count {
            return Err(Error::Full);
        }
        self.sequence = (self.sequence + 1) % 0xfff;
        let header = (self.sequence << 20) | ((count as u32) << 8) | id as u32;
        let mut index = w;
        for v in core::iter::once(header).chain(payload.iter().copied()) {
            io.write(QWORDS + index, v);
            index = (index + 1) % QWORDS;
        }
        // Payload visible before producer index, index visible before doorbell.
        io.publish();
        io.write(HEADER + WRITE, index as u32);
        io.publish();
        io.doorbell();
        Ok(header)
    }

    fn receive(io: &mut impl Io, out: &mut [u32; 255]) -> Result<usize, Error> {
        let (r, w) = Self::indices(io, 1)?;
        let h = HEADER + QHEADER;
        if r == w {
            io.write(h + 8, 1);
            io.publish();
            return Ok(0);
        }
        let head = io.read(2 * QWORDS + r);
        let count = ((head >> 8) & 0xff) as usize;
        if count == 0 || count > (w + QWORDS - r) % QWORDS {
            return Err(Error::CorruptQueue);
        }
        for (n, v) in out[..count].iter_mut().enumerate() {
            *v = io.read(2 * QWORDS + (r + n) % QWORDS);
        }
        io.write(h + READ, ((r + count) % QWORDS) as u32);
        io.publish();
        Ok(count)
    }

    /// One outstanding request per HFI owner. Every reply read and stale reply
    /// consumes the same fixed wall-clock deadline; malformed firmware cannot
    /// extend it. Returns firmware payload words copied into `out`.
    pub fn request(
        &mut self,
        io: &mut impl Io,
        id: u8,
        payload: &[u32],
        out: &mut [u32],
        timeout_ns: u64,
    ) -> Result<usize, Error> {
        if timeout_ns == 0 {
            return Err(Error::Timeout);
        }
        let started = io.now_ns();
        let sent = self.enqueue(io, id, payload)?;
        let mut message = [0u32; 255];
        loop {
            if io.now_ns().wrapping_sub(started) >= timeout_ns {
                return Err(Error::Timeout);
            }
            let n = Self::receive(io, &mut message)?;
            if n == 0 {
                io.pause();
                continue;
            }
            let opcode = message[0] & 0xff;
            if opcode == 100 {
                return Err(Error::Firmware(*message.get(1).filter(|_| n >= 2).ok_or(Error::Message)?));
            }
            if opcode != 126 || n < 3 || (message[0] >> 16) & 0xf != 2 {
                return Err(Error::Message);
            }
            // Match opcode AND sequence, rather than accepting unrelated acknowledgements.
            if message[1] != sent {
                continue;
            }
            if message[2] != 0 {
                return Err(Error::Firmware(message[2]));
            }
            if n - 3 > out.len() {
                return Err(Error::Output);
            }
            out[..n - 3].copy_from_slice(&message[3..n]);
            return Ok(n - 3);
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    struct Fake {
        memory: [u32; WORDS],
        now: u64,
        reply: bool,
        published: bool,
        dirty: bool,
    }
    impl Fake {
        fn new() -> Self {
            Self { memory: [0; WORDS], now: 0, reply: false, published: false, dirty: false }
        }
    }
    impl Io for Fake {
        fn words(&self) -> usize {
            WORDS
        }
        fn read(&mut self, n: usize) -> u32 {
            self.memory[n]
        }
        fn write(&mut self, n: usize, v: u32) {
            self.memory[n] = v;
            self.dirty = true;
        }
        fn publish(&mut self) {
            self.published = true;
            self.dirty = false;
        }
        fn acquire(&mut self) {}
        fn doorbell(&mut self) {
            assert!(self.published && !self.dirty);
            if self.reply {
                let cmd = self.memory[QWORDS + self.memory[HEADER + READ] as usize];
                let h = HEADER + QHEADER;
                let w = self.memory[h + WRITE] as usize;
                for (n, v) in [(2 << 16) | (4 << 8) | 126, cmd, 0, 0x10203].into_iter().enumerate() {
                    self.memory[2 * QWORDS + (w + n) % QWORDS] = v;
                }
                self.memory[h + WRITE] = ((w + 4) % QWORDS) as u32;
            }
        }
        fn now_ns(&mut self) -> u64 {
            self.now
        }
        fn pause(&mut self) {
            self.now = self.now.wrapping_add(1);
        }
    }
    #[test]
    fn request_and_wrapped_response() {
        let mut io = Fake::new();
        let mut hfi = Hfi::init(&mut io, 0x60010000).unwrap();
        io.reply = true;
        io.memory[HEADER + QHEADER + READ] = 1022;
        io.memory[HEADER + QHEADER + WRITE] = 1022;
        let mut out = [0; 1];
        assert_eq!(hfi.request(&mut io, 1, &[0], &mut out, 5), Ok(1));
        assert_eq!(out, [0x10203]);
        assert_eq!(io.memory[HEADER + QHEADER + READ], 2);
        assert_eq!(io.memory[HEADER + QHEADER + 2], 0xa04);
    }
    #[test]
    fn deadline_even_when_no_firmware_responds() {
        let mut io = Fake::new();
        let mut hfi = Hfi::init(&mut io, 0).unwrap();
        io.now = u64::MAX - 2;
        assert_eq!(hfi.request(&mut io, 1, &[0], &mut [], 5), Err(Error::Timeout));
        assert_eq!(io.now, 2);
    }
    #[test]
    fn reject_dma_truncation_queue_corruption_and_full_ring() {
        let mut io = Fake::new();
        assert!(matches!(Hfi::init(&mut io, 0xfffff000), Err(Error::Mapping)));
        let mut hfi = Hfi::init(&mut io, 0).unwrap();
        io.memory[HEADER + WRITE] = QWORDS as u32;
        assert_eq!(hfi.request(&mut io, 1, &[], &mut [], 5), Err(Error::CorruptQueue));
        io.memory[HEADER + WRITE] = 1023;
        assert_eq!(hfi.request(&mut io, 1, &[], &mut [], 5), Err(Error::Full));
    }
    #[test]
    fn reject_incomplete_firmware_reply() {
        let mut io = Fake::new();
        let mut hfi = Hfi::init(&mut io, 0).unwrap();
        io.memory[HEADER + QHEADER + WRITE] = 1;
        io.memory[2 * QWORDS] = (4 << 8) | 126;
        assert_eq!(hfi.request(&mut io, 1, &[], &mut [], 5), Err(Error::CorruptQueue));
    }
}

/// SDM845 legacy GMU bandwidth table, excluding the message header. Values and
/// fixed dimensions follow Linux a6xx_build_bw_table. Kept separate for a
/// compiled-upstream-C byte comparison in tools/check-source.py.
pub fn bandwidth_table() -> [u32; 159] {
    let mut bw = [0u32; 159];
    bw[..5].copy_from_slice(&[1, 3, 3, 5, 7]);
    bw[5..8].copy_from_slice(&[0x50034, 0x5007c, 0x5004c]);
    bw[11..14].copy_from_slice(&[0x40000000, 0, 0x40000000]);
    bw[17..20].copy_from_slice(&[0x60000001, 0x20000001, 0x60000001]);
    bw[23..26].copy_from_slice(&[0x50000, 0x5005c, 0x5000c]);
    bw[31..34].copy_from_slice(&[0x40000000; 3]);
    bw
}
