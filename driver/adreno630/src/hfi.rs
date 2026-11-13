// SPDX-License-Identifier: GPL-2.0-only
//! A630 legacy HFI v1. Layout and wire ABI: Linux v6.12 a6xx_hfi.[ch].
//! Evidence/source manifest: results/oneplus-6/port-20261111/graphics/.
//! The caller supplies one scoped 16-KiB GMU mapping, not physical addresses.

pub const BYTES: usize = 16384;
const WORDS: usize = BYTES / 4;
const QWORDS: usize = 1024;
const HEADER: usize = 6;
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

/// Copies of values observed during the normal request path. Diagnostics never
/// reread queues or MMIO after a failure, or extend the request deadline.
#[derive(Clone, Copy, Debug, Default)]
pub struct Diagnostics {
    pub opcode: u8,
    pub sent: u32,
    pub elapsed_ns: u64,
    pub command_indices: Option<(u32, u32)>,
    pub response_indices: Option<(u32, u32)>,
    pub published_command_write: Option<u32>,
    pub reply: Option<[u32; 4]>,
    pub reply_words: usize,
    pub reply_observed: usize,
    pub stale_replies: u32,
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
    fn diagnostics(&mut self, _: &Diagnostics, _: Option<Error>) {}
}

pub struct Hfi {
    sequence: u32,
    diagnostics: Diagnostics,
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
        Ok(Self { sequence: 0, diagnostics: Diagnostics::default() })
    }

    fn indices(&mut self, io: &mut impl Io, q: usize) -> Result<(usize, usize), Error> {
        io.acquire();
        let h = HEADER + q * QHEADER;
        let r = io.read(h + READ) as usize;
        let w = io.read(h + WRITE) as usize;
        if q == 0 {
            self.diagnostics.command_indices = Some((r as u32, w as u32));
        } else {
            self.diagnostics.response_indices = Some((r as u32, w as u32));
        }
        if io.read(h) != 1 || io.read(h + 3) != QWORDS as u32 || r >= QWORDS || w >= QWORDS {
            return Err(Error::CorruptQueue);
        }
        Ok((r, w))
    }

    fn enqueue(&mut self, io: &mut impl Io, id: u8, payload: &[u32]) -> Result<u32, Error> {
        let count = payload.len().checked_add(1).filter(|n| *n <= 255).ok_or(Error::Message)?;
        let (r, w) = self.indices(io, 0)?;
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
        self.diagnostics.published_command_write = Some(index as u32);
        io.publish();
        io.doorbell();
        Ok(header)
    }

    fn receive(&mut self, io: &mut impl Io, out: &mut [u32; 255]) -> Result<usize, Error> {
        let (r, w) = self.indices(io, 1)?;
        let h = HEADER + QHEADER;
        if r == w {
            io.write(h + 8, 1);
            io.publish();
            return Ok(0);
        }
        let head = io.read(2 * QWORDS + r);
        let count = ((head >> 8) & 0xff) as usize;
        self.diagnostics.reply = Some([head, 0, 0, 0]);
        self.diagnostics.reply_words = count;
        self.diagnostics.reply_observed = 1;
        if count == 0 || count > (w + QWORDS - r) % QWORDS {
            return Err(Error::CorruptQueue);
        }
        for (n, v) in out[..count].iter_mut().enumerate() {
            *v = io.read(2 * QWORDS + (r + n) % QWORDS);
        }
        self.diagnostics.reply = Some([
            out[0],
            if count > 1 { out[1] } else { 0 },
            if count > 2 { out[2] } else { 0 },
            if count > 3 { out[3] } else { 0 },
        ]);
        self.diagnostics.reply_words = count;
        self.diagnostics.reply_observed = count.min(4);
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
        self.diagnostics = Diagnostics { opcode: id, ..Diagnostics::default() };
        let result = self.request_inner(io, id, payload, out, timeout_ns);
        io.diagnostics(&self.diagnostics, result.err());
        result
    }
    fn request_inner(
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
        self.diagnostics.sent = sent;
        let mut message = [0u32; 255];
        loop {
            self.diagnostics.elapsed_ns = io.now_ns().wrapping_sub(started);
            if self.diagnostics.elapsed_ns >= timeout_ns {
                return Err(Error::Timeout);
            }
            let n = self.receive(io, &mut message)?;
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
            // R11 receive_ack_msg correlates ret_hdr.id + ret_hdr.seqnum.
            // Firmware omits echoed length/type fields (actual INIT reply
            // ret_hdr00100000 vs sent00100500); they are not correlation keys.
            // The actual response opcode/type/declared length were checked above.
            if (message[1] ^ sent) & 0xfff000ff != 0 {
                self.diagnostics.stale_replies = self.diagnostics.stale_replies.saturating_add(1);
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
        diagnostic: Option<(Diagnostics, Option<Error>)>,
        echo_mask: u32,
        echo_xor: u32,
        ack_type: u32,
        ack_error: u32,
        ack_seq: u32,
        ack_payload: u32,
    }
    impl Fake {
        fn new() -> Self {
            Self {
                memory: [0; WORDS],
                now: 0,
                reply: false,
                published: false,
                dirty: false,
                diagnostic: None,
                echo_mask: u32::MAX,
                echo_xor: 0,
                ack_type: 2,
                ack_error: 0,
                ack_seq: 0,
                ack_payload: 0x10203,
            }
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
                for (n, v) in [
                    (self.ack_seq << 20) | (self.ack_type << 16) | (4 << 8) | 126,
                    (cmd & self.echo_mask) ^ self.echo_xor,
                    self.ack_error,
                    self.ack_payload,
                ]
                .into_iter()
                .enumerate()
                {
                    self.memory[2 * QWORDS + (w + n) % QWORDS] = v;
                }
                self.memory[h + WRITE] = ((w + 4) % QWORDS) as u32;
            }
        }
        fn diagnostics(&mut self, d: &Diagnostics, error: Option<Error>) {
            self.diagnostic = Some((*d, error));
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
        let (d, e) = io.diagnostic.unwrap();
        assert_eq!(e, Some(Error::Timeout));
        assert_eq!((d.opcode, d.sent >> 20, d.elapsed_ns), (1, 1, 5));
        assert_eq!(d.command_indices, Some((0, 0)));
        assert_eq!(d.published_command_write, Some(2));
        assert_eq!(d.response_indices, Some((0, 0)));
        assert_eq!(d.reply, None);
    }
    #[test]
    fn actual_oem_init_ack_omits_echoed_length_but_keeps_id_and_sequence() {
        let mut io = Fake::new();
        let mut hfi = Hfi::init(&mut io, 0x60010000).unwrap();
        io.reply = true;
        io.echo_mask = 0xfff000ff;
        io.ack_seq = 1;
        io.ack_payload = 0x0c550e55;
        let mut out = [0u32; 16];
        assert_eq!(hfi.request(&mut io, 0, &[0, 0x60020000, 16384, 1], &mut out, 5), Ok(1));
        let (d, e) = io.diagnostic.unwrap();
        assert_eq!(e, None);
        assert_eq!(d.sent, 0x00100500);
        assert_eq!(d.reply, Some([0x0012047e, 0x00100000, 0, 0x0c550e55]));
        assert_eq!(d.stale_replies, 0);
        assert_eq!(out[0], 0x0c550e55);
    }
    #[test]
    fn masked_echo_still_rejects_wrong_opcode_or_sequence_and_bad_reply_type_or_status() {
        for xor in [1, 1 << 20] {
            let mut io = Fake::new();
            let mut h = Hfi::init(&mut io, 0x60010000).unwrap();
            io.reply = true;
            io.echo_mask = 0xfff000ff;
            io.echo_xor = xor;
            assert_eq!(h.request(&mut io, 0, &[0, 0, 0, 1], &mut [0; 16], 5), Err(Error::Timeout));
            assert_eq!(io.diagnostic.unwrap().0.stale_replies, 1);
        }
        for (kind, status, want) in [(1, 0, Error::Message), (2, 7, Error::Firmware(7))] {
            let mut io = Fake::new();
            let mut h = Hfi::init(&mut io, 0x60010000).unwrap();
            io.reply = true;
            io.echo_mask = 0xfff000ff;
            io.ack_type = kind;
            io.ack_error = status;
            assert_eq!(h.request(&mut io, 0, &[0, 0, 0, 1], &mut [0; 16], 5), Err(want));
        }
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

/// Exact legacy perf-table payload, excluding its header. Fixed dimensions
/// match Linux a6xx_hfi_msg_perf_table_v1 and R11 hfi_dcvstable_cmd.
pub fn performance_table(
    gpu: &[qcom_platform::adreno::Level],
    gmu: &[qcom_platform::adreno::Level],
) -> Result<[u32; 42], Error> {
    if gpu.len() > 16 || gmu.len() > 4 {
        return Err(Error::Message);
    }
    let mut perf = [0u32; 42];
    perf[0] = gpu.len() as u32;
    perf[1] = gmu.len() as u32;
    for (i, l) in gpu.iter().enumerate() {
        perf[2 + i * 2] = l.vote;
        perf[3 + i * 2] = l.khz;
    }
    for (i, l) in gmu.iter().enumerate() {
        perf[34 + i * 2] = l.vote;
        perf[35 + i * 2] = l.khz;
    }
    Ok(perf)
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
