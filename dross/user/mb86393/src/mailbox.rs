//! Commands to the firmware and its answers (XP 0x166d0 sends, 0x17300 receives, 0x16b8f and 0x16e5a pace them).
//!
//! A packet is bytes, written to the window as big-endian dwords: the command's (or answer's) kind, a second byte,
//! whether a body follows, a sequence number. A body adds the sequence number again, its length (big-endian, two
//! bytes) and the body itself. The host waits for `BUSY` to read zero, writes the packet to `COMMAND` and rings
//! `TO_CHIP`; the firmware rings back (status bit 0, `TO_HOST`) with its answer in `ANSWER`, and the host writes
//! `BUSY` zero again. Some messages come unasked (a capture's end, an error); the host acknowledges those with a
//! packet of kind 0xf1 carrying their sequence number.
use crate::Fault;
use crate::chip::{Bus, Chip, window};

/// The longest body the driver sends or reads.
pub const BODY: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet {
    pub kind: u8,
    pub sub: u8,
    pub sequence: u8,
    pub length: usize,
    pub body: [u8; BODY],
}

impl Packet {
    pub fn new(kind: u8, sub: u8, body: &[u8]) -> Self {
        let mut packet = Self { kind, sub, sequence: 0, length: body.len(), body: [0; BODY] };
        packet.body[..body.len()].copy_from_slice(body);
        packet
    }

    pub fn body(&self) -> &[u8] {
        &self.body[..self.length]
    }

    /// The packet as the dwords written from `COMMAND` on.
    pub fn encode(&self, out: &mut [u32; 2 + BODY / 4]) -> usize {
        let mut bytes = [0u8; 8 + BODY];
        bytes[..4].copy_from_slice(&[self.kind, self.sub, (self.length != 0) as u8, self.sequence]);
        let mut end = 4;
        if self.length != 0 {
            // The length's high byte is always zero in what XP sends: bodies are short.
            bytes[4..7].copy_from_slice(&[self.sequence, 0, self.length as u8]);
            bytes[7..7 + self.length].copy_from_slice(self.body());
            end = 7 + self.length;
        }
        let words = end.div_ceil(4);
        for (word, chunk) in out.iter_mut().zip(bytes.chunks(4)).take(words) {
            *word = u32::from_be_bytes(chunk.try_into().unwrap());
        }
        words
    }
}

/// What kind of message a packet from the firmware is (XP 0x17300).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// No message yet: the mailbox still reads zero.
    Empty,
    /// The answer to the command in hand.
    Answer,
    /// The firmware refused the command in hand; its body says why.
    Refused,
    /// A message of its own, which the host acknowledges.
    Unasked,
    /// One XP ignores.
    Other,
}

pub fn kind(kind: u8) -> Kind {
    match kind {
        0 => Kind::Empty,
        0x01 | 0x11..=0x13 | 0x16 | 0x21 | 0x31 | 0xf1 => Kind::Answer,
        0xf2 => Kind::Refused,
        0x14 | 0x15 | 0x22 | 0x32 => Kind::Unasked,
        _ => Kind::Other,
    }
}

/// Commands the driver sends.
pub mod command {
    /// Stops whatever the firmware is doing (XP sends it after the microcode starts and to end a raw capture).
    pub const IDLE: (u8, u8) = (0x01, 0x01);
    /// Reads (body: two bytes naming what, then its arguments) and writes (the same, then the value).
    pub const GET: (u8, u8) = (0x03, 0x00);
    pub const SET: (u8, u8) = (0x04, 0x00);
    /// Starts a raw (uncompressed) capture, which streams through the DMA engine.
    pub const RAW_START: (u8, u8) = (0x90, 0x00);
    /// The host's acknowledgement of a message the firmware sent unasked.
    pub const ACKNOWLEDGE: (u8, u8) = (0xf1, 0x00);
    /// What `GET` and `SET` name for a register on the chip's I2C bus: then the device's address, the register
    /// and, to write, the value.
    pub const I2C: u16 = 0x0066;
}

/// The command channel's state: the next sequence number and what came unasked.
#[derive(Debug, Default)]
pub struct Mailbox {
    pub sequence: u8,
    /// Messages the firmware sent unasked, and the last one.
    pub unasked: u32,
    pub last_unasked: Option<(u8, u8)>,
    /// Packets that weren't any kind expected.
    pub strays: u32,
}

/// One second for an answer (XP's ack timer), three for `BUSY` (its command timer).
const ANSWER_US: u64 = 1_000_000;
const BUSY_US: u64 = 3_000_000;

impl Mailbox {
    fn send<B: Bus>(&mut self, chip: &mut Chip<B>, packet: &Packet) {
        let mut packet = *packet;
        packet.sequence = self.sequence;
        self.sequence = self.sequence.wrapping_add(1);
        let mut words = [0u32; 2 + BODY / 4];
        let count = packet.encode(&mut words);
        for (index, word) in words[..count].iter().enumerate() {
            chip.write(window::COMMAND + index as u32 * 4, *word);
        }
        chip.write(window::TO_CHIP, 1);
    }

    /// The packet in `ANSWER`, read again up to ten times 300 us apart while it is empty.
    pub fn receive<B: Bus>(chip: &mut Chip<B>) -> Packet {
        let mut first = 0;
        for attempt in 0..10 {
            first = chip.read(window::ANSWER);
            if first >> 24 != 0 {
                break;
            }
            if attempt < 9 {
                chip.pause(300);
            }
        }
        let [kind, sub, has_body, sequence] = first.to_be_bytes();
        let mut packet = Packet { kind, sub, sequence, length: 0, body: [0; BODY] };
        if has_body != 0 {
            let [_, high, low, body0] = chip.read(window::ANSWER + 4).to_be_bytes();
            packet.length = (u16::from_be_bytes([high, low]) as usize).min(BODY);
            packet.body[0] = body0;
            let mut at = 1;
            let mut offset = window::ANSWER + 8;
            while at < packet.length {
                for byte in chip.read(offset).to_be_bytes() {
                    if at < packet.length {
                        packet.body[at] = byte;
                        at += 1;
                    }
                }
                offset += 4;
            }
        }
        packet
    }

    /// Acknowledges a message the firmware sent unasked: its sequence number goes back, and the next command's
    /// follows it (XP 0x16fc8).
    fn acknowledge<B: Bus>(&mut self, chip: &mut Chip<B>, message: &Packet) {
        self.unasked += 1;
        self.last_unasked = Some((message.kind, message.sub));
        self.sequence = message.sequence;
        let (kind, sub) = command::ACKNOWLEDGE;
        self.send(chip, &Packet::new(kind, sub, &[]));
    }

    /// Handles a message that came while no command was in hand: acknowledged if the firmware wants that.
    pub fn service<B: Bus>(&mut self, chip: &mut Chip<B>) -> Option<Packet> {
        if !chip.take_message() {
            return None;
        }
        let packet = Self::receive(chip);
        match kind(packet.kind) {
            Kind::Unasked => self.acknowledge(chip, &packet),
            Kind::Empty => return None,
            _ => self.strays += 1,
        }
        Some(packet)
    }

    /// Sends a command and waits for its answer, acknowledging what comes unasked meanwhile.
    pub fn exchange<B: Bus>(&mut self, chip: &mut Chip<B>, packet: &Packet) -> Result<Packet, Fault> {
        let free = chip.poll(BUSY_US, 10_000, |chip| (chip.read(window::BUSY) == 0).then_some(()));
        if free.is_none() {
            return Err(Fault::MailboxBusy);
        }
        // A message from before is no answer to this command.
        if chip.take_message() {
            let _ = Self::receive(chip);
            self.strays += 1;
        }
        self.send(chip, packet);
        let until = chip.bus.now_us() + ANSWER_US;
        let answer = loop {
            // The doorbell is read here too, in case the chip's interrupt is off.
            chip.service();
            if chip.take_message() || chip.doorbell() {
                let answer = Self::receive(chip);
                match kind(answer.kind) {
                    Kind::Answer | Kind::Refused => break Some(answer),
                    Kind::Unasked => self.acknowledge(chip, &answer),
                    Kind::Empty => {}
                    Kind::Other => self.strays += 1,
                }
            }
            if chip.bus.now_us() >= until || chip.bus.stopping() {
                break None;
            }
            chip.pause(1_000);
        };
        // The next command may go (XP 0x16a75), answered or not.
        chip.write(window::BUSY, 0);
        let Some(answer) = answer else {
            return Err(Fault::NoAnswer { command: packet.kind, debug: chip.read(window::DEBUG) });
        };
        // The firmware's numbering wins (XP 0x16e5a).
        self.sequence = answer.sequence.wrapping_add(1);
        if kind(answer.kind) == Kind::Refused {
            let body = answer.body();
            let error = if body.len() >= 6 { u16::from_be_bytes([body[4], body[5]]) } else { 0 };
            return Err(Fault::Refused { command: packet.kind, error });
        }
        Ok(answer)
    }

    /// Sends a command without a body and waits for its answer.
    pub fn command<B: Bus>(&mut self, chip: &mut Chip<B>, (kind, sub): (u8, u8)) -> Result<Packet, Fault> {
        self.exchange(chip, &Packet::new(kind, sub, &[]))
    }

    /// Sets one of the firmware's parameters (XP 0x1ca64's and 0x1d959's settings): a 16-bit name, a 32-bit value.
    pub fn set<B: Bus>(&mut self, chip: &mut Chip<B>, name: u16, value: u32) -> Result<(), Fault> {
        let mut body = [0u8; 6];
        body[..2].copy_from_slice(&name.to_be_bytes());
        body[2..].copy_from_slice(&value.to_be_bytes());
        let (kind, sub) = command::SET;
        self.exchange(chip, &Packet::new(kind, sub, &body)).map(|_| ())
    }

    /// Reads a register of a device on the chip's I2C bus (XP 0x219aa: the decoder at 0x42).
    pub fn i2c_read<B: Bus>(&mut self, chip: &mut Chip<B>, address: u8, register: u8) -> Result<u8, Fault> {
        let [high, low] = command::I2C.to_be_bytes();
        let (kind, sub) = command::GET;
        let answer = self.exchange(chip, &Packet::new(kind, sub, &[high, low, address, register]))?;
        match (answer.kind, answer.body()) {
            (0x01, body) if body.len() >= 3 => Ok(body[2]),
            (kind, _) => Err(Fault::Unexpected { command: command::GET.0, kind }),
        }
    }

    /// Writes a register of a device on the chip's I2C bus (XP 0x21ac0).
    pub fn i2c_write<B: Bus>(&mut self, chip: &mut Chip<B>, address: u8, register: u8, value: u8) -> Result<(), Fault> {
        let [high, low] = command::I2C.to_be_bytes();
        let (kind, sub) = command::SET;
        self.exchange(chip, &Packet::new(kind, sub, &[high, low, address, register, value])).map(|_| ())
    }
}

/// The video decoder's I2C address (XP's reads and writes use it; a SAA7114 strapped the other way would be 0x40).
pub const DECODER: u8 = 0x42;

/// Reads the decoder's identity as XP does (XP 0x1e054): register 0 written with 0 to 8 and read back each
/// time; the low nibbles spell "f7114d0e" for a SAA7114 and "f7115d0e" for a SAA7115.
pub fn decoder_identity<B: Bus>(mailbox: &mut Mailbox, chip: &mut Chip<B>) -> Result<u64, Fault> {
    let mut identity = 0u64;
    for index in 0..9u8 {
        mailbox.i2c_write(chip, DECODER, 0, index)?;
        let value = mailbox.i2c_read(chip, DECODER, 0)?;
        identity = identity << 4 | (value & 0x0f) as u64;
    }
    Ok(identity)
}

pub const SAA7114: u64 = 0x1_f711_4d0e;
pub const SAA7115: u64 = 0x1_f711_5d0e;
