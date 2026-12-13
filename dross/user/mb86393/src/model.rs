//! A simulated MB86393 for host tests: the registers and window as `chip` uses them, a firmware that starts once the
//! microcode's first word reads "MB86", answers commands, sends a message unasked when told, and streams a known
//! picture through the DMA engine. What it does where XP's driver doesn't say (the alias of the microcode's address,
//! when status bits clear, the answers' kinds) is a guess, here only so the driver's side can be tested.
use crate::chip::{Bus, CHUNK_BYTES, CHUNKS, LOADED, RUNNING, control, window};
use crate::mailbox::Packet;
use std::collections::BTreeMap;
use std::vec::Vec;

/// Chip addresses repeat every 128 MB here: the microcode written at 0x0800_0000 reads at 0.
const ALIAS: u32 = 0x0800_0000;
const CHUNK_AT: u32 = 0x0100_0000;

#[derive(Default)]
pub struct Model {
    pub now: u64,
    pub status: u32,
    pub enable: u32,
    pub dma_control: u32,
    pub dma_address: u32,
    pub dma_length: u32,
    pub gpio: u32,
    memory: BTreeMap<u32, u32>,
    base: u32,
    pub to_host: u32,
    pub busy: u32,
    pub running: bool,
    starts_at: Option<u64>,
    /// Commands the firmware took, acknowledgements included.
    pub commands: Vec<Packet>,
    /// Parameters set, and the decoder's registers.
    pub parameters: BTreeMap<u16, u32>,
    decoder: Vec<u8>,
    /// Answers due: when, and the packet.
    due: Vec<(u64, Packet)>,
    /// An answer held until the host acknowledges the message sent unasked before it.
    held: Option<Packet>,
    /// Set by a test: the next command's answer is preceded by this message.
    pub unasked: Option<Packet>,
    /// `busy` was set for a message the firmware sent by itself, and clears when the host acknowledges it.
    busy_until_acknowledged: bool,
    /// `busy` as a semaphore a read takes, as the VAIO's is (on by default): a read returns what was there and leaves
    /// it set; the host frees it by writing zero. Stage 2c measured it: two reads back to back read 0 then 1, and
    /// again after a zero. Off, a read only reads it (a test's firmware that holds it).
    pub taken_by_read: bool,
    /// With `taken_by_read`: the host's read took it (and the host has not written zero since).
    held_by_host: bool,
    /// Set by a test: commands of this kind are refused with this error.
    pub refuse: Option<(u8, u16)>,
    /// Set by a test: the firmware never answers.
    pub mute: bool,
    /// Set by a test: this many window accesses fail (status bit 6) before one works.
    pub failures: u32,
    pub capturing: bool,
    /// The raw size the capture streams (from parameter 0x040b), and where the stream is.
    pub stream_at: u64,
    pub dma_due: Option<u64>,
    pub chunks: [Vec<u8>; CHUNKS],
    /// Microseconds the camera takes to fill one chunk.
    pub chunk_us: u64,
    /// Commands sent while `busy` was set (the host must wait).
    pub overruns: u32,
    pub stopping: bool,
}

/// The test picture: byte `index` of frame `frame` of a `width` x `height` YUY2 stream.
pub fn picture(width: usize, _height: usize, frame: u64, index: usize) -> u8 {
    let row = index / (width * 2);
    let column = index % (width * 2);
    let x = column / 2;
    match column % 4 {
        0 | 2 => ((x + row * 3 + frame as usize * 7) & 0xff) as u8,
        1 => (64 + (row & 0x3f) + (x / 2 & 1)) as u8,
        _ => (192 - (row & 0x1f)) as u8,
    }
}

impl Model {
    pub fn new() -> Self {
        Self {
            chunks: [vec![0; CHUNK_BYTES as usize], vec![0; CHUNK_BYTES as usize]],
            chunk_us: 14_000,
            decoder: vec![0; 256],
            taken_by_read: true,
            ..Self::default()
        }
    }

    fn chip_address(&self, offset: u32) -> u32 {
        ((self.base & !(window::APERTURE_BYTES - 1)) | (offset - window::APERTURE)) % ALIAS
    }

    pub fn word(&self, address: u32) -> u32 {
        self.memory.get(&(address % ALIAS)).copied().unwrap_or(0)
    }

    fn size(&self) -> (usize, usize) {
        match self.parameters.get(&0x040b) {
            Some(4) => (640, 480),
            _ => (320, 240),
        }
    }

    fn failed(&mut self) -> bool {
        if self.failures > 0 {
            self.failures -= 1;
            self.status |= control::WINDOW_ERROR;
            return true;
        }
        false
    }

    fn post(&mut self, packet: Packet) {
        let mut words = [0u32; 2 + crate::mailbox::BODY / 4];
        // The firmware's own packets carry the length as two bytes (the host's high byte is zero).
        let count = packet.encode(&mut words);
        for (index, word) in words[..count].iter().enumerate() {
            self.memory.insert(0x200 + index as u32 * 4, *word);
        }
        self.to_host = 1;
        self.status |= control::MESSAGE;
    }

    fn command(&mut self) {
        let first = self.word(0x100).to_be_bytes();
        let mut packet = Packet { kind: first[0], sub: first[1], sequence: first[3], length: 0, body: [0; crate::mailbox::BODY] };
        if first[2] != 0 {
            let [_, high, low, body0] = self.word(0x104).to_be_bytes();
            packet.length = u16::from_be_bytes([high, low]) as usize;
            let mut bytes = vec![body0];
            let mut at = 0x108;
            while bytes.len() < packet.length {
                bytes.extend(self.word(at).to_be_bytes());
                at += 4;
            }
            packet.body[..packet.length].copy_from_slice(&bytes[..packet.length]);
        }
        self.commands.push(packet);
        if packet.kind == 0xf1 {
            // The host's acknowledgement: what was held back goes now.
            if let Some(answer) = self.held.take() {
                self.due.push((self.now + 500, answer));
            }
            if core::mem::take(&mut self.busy_until_acknowledged) {
                self.busy = 0;
            }
            return;
        }
        if if self.taken_by_read { !self.held_by_host } else { self.busy != 0 } {
            self.overruns += 1;
        }
        self.busy = 1;
        if self.mute {
            return;
        }
        let answer = |kind: u8, body: &[u8]| {
            let mut answer = Packet::new(kind, packet.sub, body);
            answer.sequence = packet.sequence;
            answer
        };
        let reply = if self.refuse.is_some_and(|(kind, _)| kind == packet.kind) {
            let error = self.refuse.unwrap().1.to_be_bytes();
            answer(0xf2, &[0, 0, 0, 0, error[0], error[1]])
        } else {
            let body = packet.body();
            match (packet.kind, packet.sub) {
                (0x04, 0x00) if body.len() == 5 && body[..2] == [0x00, 0x66] => {
                    self.decoder[body[3] as usize] = body[4];
                    answer(0xf1, &[])
                }
                (0x03, 0x00) if body.len() == 4 && body[..2] == [0x00, 0x66] => {
                    let value = if body[2] == crate::mailbox::DECODER && body[3] == 0 {
                        // A SAA7115 answers register 0 with a nibble of its name, chosen by what was written there.
                        [0x1u8, 0xf, 7, 1, 1, 5, 0xd, 0, 0xe].get(self.decoder[0] as usize).copied().unwrap_or(0) | 0x10
                    } else {
                        self.decoder[body[3] as usize]
                    };
                    answer(0x01, &[body[2], body[3], value])
                }
                (0x04, 0x00) if body.len() == 6 => {
                    let name = u16::from_be_bytes([body[0], body[1]]);
                    self.parameters.insert(name, u32::from_be_bytes(body[2..6].try_into().unwrap()));
                    answer(0xf1, &[])
                }
                (0x90, 0x00) => {
                    self.capturing = true;
                    self.stream_at = 0;
                    answer(0x11, &[])
                }
                (0x01, 0x01) => {
                    self.capturing = false;
                    answer(0x11, &[])
                }
                _ => answer(0xf2, &[0, 0, 0, 0, 0xee, 0xee]),
            }
        };
        match self.unasked.take() {
            Some(message) => {
                self.due.push((self.now + 500, message));
                self.held = Some(reply);
            }
            None => self.due.push((self.now + 2_000, reply)),
        }
    }

    fn dma_finish(&mut self) {
        self.dma_due = None;
        let Some(index) = (0..CHUNKS).find(|&i| CHUNK_AT + i as u32 * CHUNK_BYTES == self.dma_address) else { return };
        let (width, height) = self.size();
        let frame_bytes = (width * height * 2) as u64;
        for byte in 0..self.dma_length as usize {
            let at = self.stream_at + byte as u64;
            self.chunks[index][byte] = picture(width, height, at / frame_bytes, (at % frame_bytes) as usize);
        }
        self.stream_at += self.dma_length as u64;
        self.dma_control &= !3;
        self.status |= control::DMA_DONE;
    }

    /// A message the firmware sends by itself `after_us` from now, holding `busy` set until the host acknowledges it:
    /// one way a firmware could keep the mailbox to itself (a test's guess, not something XP's driver shows).
    pub fn message_holding_busy(&mut self, message: Packet, after_us: u64) {
        self.due.push((self.now + after_us, message));
        self.busy = 1;
        self.busy_until_acknowledged = true;
    }

    /// Runs the firmware up to `until`. One message at a time: the next waits until the host has taken this one.
    fn advance(&mut self, until: u64) {
        loop {
            if self.to_host == 0 {
                if let Some(position) = self.due.iter().position(|(due, _)| *due <= self.now) {
                    let (_, packet) = self.due.remove(position);
                    self.post(packet);
                }
            }
            let answer = if self.to_host == 0 { self.due.iter().map(|(at, _)| *at).min() } else { None };
            let next = [self.starts_at, self.dma_due, answer].into_iter().flatten().filter(|at| *at <= until).min();
            let Some(at) = next else { break };
            self.now = self.now.max(at);
            if self.starts_at == Some(at) {
                self.starts_at = None;
                self.running = true;
                self.memory.insert(0, RUNNING);
            }
            if self.dma_due == Some(at) {
                self.dma_finish();
            }
        }
        self.now = self.now.max(until);
    }
}

impl Bus for Model {
    fn control_read(&mut self, offset: u16) -> u32 {
        match offset {
            control::STATUS => self.status,
            control::ENABLE => self.enable,
            control::DMA_CONTROL => self.dma_control,
            control::GPIO => self.gpio,
            control::GPIO_IN => 0xbb,
            _ => 0,
        }
    }
    fn control_write(&mut self, offset: u16, value: u32) {
        match offset {
            control::STATUS => self.status &= !(value & (control::WINDOW_ERROR | control::ERROR)),
            control::ENABLE => self.enable = value,
            control::DMA_ADDRESS => self.dma_address = value,
            control::DMA_LENGTH => self.dma_length = value,
            control::DMA_CONTROL => {
                if value & 8 != 0 {
                    self.status &= !control::DMA_DONE;
                }
                if value == 0x3_0703 && self.capturing {
                    self.dma_due = Some(self.now + self.chunk_us);
                }
                if value == 0 {
                    self.dma_due = None;
                }
                self.dma_control = value & !8;
            }
            control::GPIO => {
                if value >> 24 == 0 {
                    // Held in reset: the firmware stops.
                    self.running = false;
                    self.capturing = false;
                    self.starts_at = None;
                    self.dma_due = None;
                }
                self.gpio = value;
            }
            _ => {}
        }
    }
    fn window_read(&mut self, offset: u32) -> u32 {
        if self.failed() {
            return 0xdead_beef;
        }
        match offset {
            window::TO_HOST => self.to_host,
            window::BUSY if self.taken_by_read => {
                let was = self.busy;
                self.held_by_host |= was == 0;
                self.busy = 1;
                was
            }
            window::BUSY => self.busy,
            window::APERTURE_BASE => self.base,
            offset if (window::APERTURE..window::APERTURE + window::APERTURE_BYTES).contains(&offset) => {
                self.word(self.chip_address(offset))
            }
            _ => 0,
        }
    }
    fn window_write(&mut self, offset: u32, value: u32) {
        if self.failed() {
            return;
        }
        match offset {
            window::TO_HOST => {
                self.to_host = value;
                if value == 0 {
                    self.status &= !control::MESSAGE;
                }
            }
            window::BUSY => {
                self.busy = value;
                self.held_by_host = false;
            }
            window::APERTURE_BASE => self.base = value,
            window::TO_CHIP if value == 1 => {
                if self.running {
                    self.command();
                } else if self.word(0) == LOADED && self.gpio >> 24 != 0 {
                    self.starts_at = Some(self.now + 300_000);
                }
            }
            offset if (window::APERTURE..window::APERTURE + window::APERTURE_BYTES).contains(&offset) => {
                let address = self.chip_address(offset);
                self.memory.insert(address, value);
            }
            _ => {}
        }
    }
    fn now_us(&mut self) -> u64 {
        self.now
    }
    /// The line is up when the chip has something pending that is enabled.
    fn wait(&mut self, until_us: u64) -> bool {
        self.advance(until_us.max(self.now));
        self.status & self.enable != 0
    }
    fn stopping(&mut self) -> bool {
        self.stopping
    }
    fn chunk_address(&self, index: usize) -> u32 {
        CHUNK_AT + index as u32 * CHUNK_BYTES
    }
    fn chunk(&self, index: usize) -> &[u8] {
        &self.chunks[index]
    }
}
