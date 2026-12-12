//! A raw capture from the camera: the firmware's settings for the camera input, the capture's start and stop, the
//! DMA chunks it streams, and the frame buffers they fill.
//!
//! XP sets the camera input up once the microcode runs (XP 0x14173: 0x1d2f2, then 0x1ca64's common settings), and
//! each capture's size as it starts (XP 0x1d959, 0x1ccf1), then sends 0x90 and keeps one 64 KB transfer under way
//! at a time (XP 0x17a65); a capture stops with the idle command once no transfer is under way. Here two chunks
//! take turns: as one finishes the other starts, and the finished one is converted while the next fills.
use crate::Fault;
use crate::chip::{Bus, CHUNKS, Chip};
use crate::frame::Assembler;
use crate::mailbox::{Mailbox, command};
use alloc::vec::Vec;

/// A size the firmware captures at, and its raw mode (parameter 0x040b; XP 0x1ccf1 for the camera input).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
    pub raw_mode: u32,
}

/// What the camera captures natively: XP's 160x120 and 80x60 are 320x240 scaled down in the driver.
pub const SIZES: [Size; 2] = [
    Size { width: 320, height: 240, raw_mode: 5 },
    Size { width: 640, height: 480, raw_mode: 4 },
];

/// The firmware's settings for the camera input (XP 0x1d2f2, then 0x1ca64's), in XP's order. 0x061f and 0x0621 are
/// MPEG rates, set as XP sets them when its compression quality isn't 1.
pub const CAMERA_INPUT: [(u16, u32); 21] = [
    (0x0100, 1),
    (0x0105, 0),
    (0x0155, 1),
    (0x014d, 1),
    (0x0112, 0x14),
    (0x0227, 640),
    (0x0228, 480),
    (0x0360, 1),
    (0x0621, 0xc00),
    (0x061f, 0x1000),
    (0x0726, 1),
    (0x0728, 3),
    (0x0729, 4),
    (0x0730, 0x1900),
    (0x036e, 0),
    (0x0718, 0),
    (0x080e, 0),
    (0x071e, 2),
    (0x0509, 4),
    (0x0807, 1),
    (0x0808, 0),
];

/// The settings each raw capture from the camera input sends before it starts (XP 0x1d959): the raw mode first.
pub fn raw_settings(size: Size) -> [(u16, u32); 5] {
    [(0x040b, size.raw_mode), (0x0151, 1), (0x0116, 0xf2), (0x022d, 4), (0x0117, 0x750)]
}

/// The firmware made ready for the camera: whatever it was doing stopped, then the camera input's settings.
pub fn prepare<B: Bus>(chip: &mut Chip<B>, mailbox: &mut Mailbox) -> Result<(), Fault> {
    mailbox.command(chip, command::IDLE)?;
    for (name, value) in CAMERA_INPUT {
        mailbox.set(chip, name, value)?;
    }
    Ok(())
}

/// As `prepare`, but each command sent whatever the one before did, as XP sends them (its senders don't look at the
/// outcome): the idle command (named 0 here), then each setting, with what it did. A kit's view; it stops after three
/// busy timeouts in a row, since the rest would only wait out theirs.
pub fn prepare_each<B: Bus>(chip: &mut Chip<B>, mailbox: &mut Mailbox) -> Vec<(u16, Result<(), Fault>)> {
    let mut results = Vec::new();
    results.push((0, mailbox.command(chip, command::IDLE).map(|_| ())));
    for (name, value) in CAMERA_INPUT {
        if results.iter().rev().take_while(|(_, result)| *result == Err(Fault::MailboxBusy)).count() >= 3 {
            break;
        }
        results.push((name, mailbox.set(chip, name, value)));
    }
    results
}

/// XP waits half a second after a capture stops before the next one starts.
pub const RESTART_US: u64 = 500_000;
/// A transfer longer than this has failed (XP's DMA timer).
pub const DMA_US: u64 = 5_000_000;

pub struct Session {
    pub size: Size,
    in_flight: Option<usize>,
    next: usize,
    /// Chunks the chip has delivered.
    pub chunks: u64,
    pub started_us: u64,
    last_us: u64,
}

impl Session {
    /// Sends the size's settings and the start, and starts the first transfer. `since_stop_us` is how long ago the
    /// last capture stopped: a start sooner than XP allows waits out the rest.
    pub fn start<B: Bus>(chip: &mut Chip<B>, mailbox: &mut Mailbox, size: Size, since_stop_us: Option<u64>) -> Result<Self, Fault> {
        if let Some(since) = since_stop_us.filter(|since| *since < RESTART_US) {
            chip.pause(RESTART_US - since);
        }
        for (name, value) in raw_settings(size) {
            mailbox.set(chip, name, value)?;
        }
        mailbox.command(chip, command::RAW_START)?;
        let now = chip.bus.now_us();
        chip.dma_start(0);
        Ok(Self { size, in_flight: Some(0), next: 1 % CHUNKS, chunks: 0, started_us: now, last_us: now })
    }

    /// The chunk a transfer has just filled, if one has (`Chip::service` saw it), with the next transfer already
    /// started. A transfer that has run too long is an error.
    pub fn pump<B: Bus>(&mut self, chip: &mut Chip<B>) -> Result<Option<usize>, Fault> {
        let now = chip.bus.now_us();
        if !chip.take_dma() {
            if self.in_flight.is_some() && now - self.last_us > DMA_US {
                return Err(Fault::DmaTimeout);
            }
            return Ok(None);
        }
        let Some(done) = self.in_flight.take() else { return Ok(None) };
        chip.dma_start(self.next);
        self.in_flight = Some(self.next);
        self.next = (self.next + 1) % CHUNKS;
        self.chunks += 1;
        self.last_us = now;
        Ok(Some(done))
    }

    /// When the transfer under way must finish, for the driver's wait.
    pub fn deadline_us(&self) -> u64 {
        self.last_us + DMA_US
    }

    /// Lets the transfer under way finish (up to 200 ms), stops the firmware's capture and resets the DMA engine,
    /// which must then read idle: only then may the chunks' memory go.
    pub fn stop<B: Bus>(self, chip: &mut Chip<B>, mailbox: &mut Mailbox) -> Result<(), Fault> {
        if self.in_flight.is_some() {
            let _ = chip.poll(200_000, 1_000, |chip| chip.take_dma().then_some(()));
        }
        let idle = mailbox.command(chip, command::IDLE).map(|_| ());
        let reset = chip.dma_reset();
        idle?;
        if reset & 3 == 0 { Ok(()) } else { Err(Fault::DmaStuck) }
    }
}

/// Where each frame buffer is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Free,
    Filling,
    /// Finished and not yet taken: its sequence number and when it finished.
    Ready(u64, u64),
    /// Taken by the camera service, which has it until `release`.
    Held,
}

/// Which frame buffer the stream fills, which is newest and which the client holds. A frame that finds no free
/// buffer is dropped whole (the stream is still counted through it).
pub struct Frames {
    states: [State; 4],
    count: usize,
    filling: Option<usize>,
    /// Frames finished, and dropped for want of a free buffer or replaced before they were taken.
    pub sequence: u64,
    pub dropped: u64,
    pub replaced: u64,
}

impl Frames {
    pub fn new(count: usize) -> Self {
        assert!((1..=4).contains(&count));
        let mut frames = Self { states: [State::Free; 4], count, filling: None, sequence: 0, dropped: 0, replaced: 0 };
        frames.next();
        frames
    }

    fn next(&mut self) {
        self.filling = (0..self.count).find(|&index| self.states[index] == State::Free);
        if let Some(index) = self.filling {
            self.states[index] = State::Filling;
        }
    }

    /// Takes a chunk of the stream into the buffers. `now_ns` timestamps the frames it finishes.
    pub fn take_stream<T: AsMut<[u8]>>(&mut self, assembler: &mut Assembler, mut data: &[u8], buffers: &mut [T], now_ns: u64) {
        while !data.is_empty() {
            let target = self.filling.map(|index| buffers[index].as_mut());
            let Some(used) = assembler.feed(data, target) else { return };
            data = &data[used..];
            self.sequence += 1;
            match self.filling {
                Some(index) => {
                    // The newest finished frame is the one a client gets: an older one not taken goes back.
                    for state in &mut self.states[..self.count] {
                        if matches!(state, State::Ready(..)) {
                            *state = State::Free;
                            self.replaced += 1;
                        }
                    }
                    self.states[index] = State::Ready(self.sequence, now_ns);
                }
                None => self.dropped += 1,
            }
            self.next();
        }
    }

    /// The newest finished frame not yet taken, now held: its buffer, sequence number and time.
    pub fn take(&mut self) -> Option<(usize, u64, u64)> {
        let index = (0..self.count).find(|&index| matches!(self.states[index], State::Ready(..)))?;
        let State::Ready(sequence, at) = self.states[index] else { unreachable!() };
        self.states[index] = State::Held;
        Some((index, sequence, at))
    }

    /// The buffer back from the client. The stream takes it at the next frame's start, not halfway through one.
    pub fn release(&mut self, index: usize) {
        if index < self.count && self.states[index] == State::Held {
            self.states[index] = State::Free;
        }
    }
}
