//! H4 framing: a packet-type byte, then the HCI packet.
//!
//! The receiver follows `h4_recv_buf` as `hci_qca.c` configures it (`qca_recv_pkts`): ACL, SCO
//! and event packets, and the three in-band sleep bytes, which are one-byte "packets" and so are
//! only recognised between packets. A type byte that is none of these is an error; the receiver
//! then starts again at the next byte, as Linux drops the partial frame.

/// HCI command packet type.
pub const COMMAND: u8 = 0x01;
/// HCI ACL data packet type.
pub const ACL: u8 = 0x02;
/// HCI synchronous (SCO) data packet type.
pub const SCO: u8 = 0x03;
/// HCI event packet type.
pub const EVENT: u8 = 0x04;

/// In-band sleep: the sender is going to sleep (`HCI_IBS_SLEEP_IND`).
pub const IBS_SLEEP: u8 = 0xFE;
/// In-band sleep: the sender wants the other side awake (`HCI_IBS_WAKE_IND`).
pub const IBS_WAKE: u8 = 0xFD;
/// In-band sleep: answer to a wake indication (`HCI_IBS_WAKE_ACK`).
pub const IBS_WAKE_ACK: u8 = 0xFC;

/// Largest ACL payload the receiver accepts. The controller's own limit is reported by
/// Read_Buffer_Size; this bound only sizes the buffer.
pub const MAX_ACL_PAYLOAD: usize = 1024;
/// Receive buffer size: the largest packet without its type byte.
pub const RX_CAPACITY: usize = 4 + MAX_ACL_PAYLOAD;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PacketType {
    Command,
    Acl,
    Sco,
    Event,
}

impl PacketType {
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            COMMAND => Some(Self::Command),
            ACL => Some(Self::Acl),
            SCO => Some(Self::Sco),
            EVENT => Some(Self::Event),
            _ => None,
        }
    }

    pub const fn byte(self) -> u8 {
        match self {
            Self::Command => COMMAND,
            Self::Acl => ACL,
            Self::Sco => SCO,
            Self::Event => EVENT,
        }
    }

    /// Header length, and where the payload length sits in it (offset, size in bytes).
    pub const fn header(self) -> (usize, usize, usize) {
        match self {
            Self::Command => (3, 2, 1),
            Self::Acl => (4, 2, 2),
            Self::Sco => (3, 2, 1),
            Self::Event => (2, 1, 1),
        }
    }

    /// Payload length declared by a complete header.
    pub fn payload_len(self, header: &[u8]) -> usize {
        let (_, at, size) = self.header();
        if size == 2 { usize::from(crate::le16(header, at)) } else { usize::from(header[at]) }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IbsByte {
    Sleep,
    Wake,
    WakeAck,
}

impl IbsByte {
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            IBS_SLEEP => Some(Self::Sleep),
            IBS_WAKE => Some(Self::Wake),
            IBS_WAKE_ACK => Some(Self::WakeAck),
            _ => None,
        }
    }

    pub const fn byte(self) -> u8 {
        match self {
            Self::Sleep => IBS_SLEEP,
            Self::Wake => IBS_WAKE,
            Self::WakeAck => IBS_WAKE_ACK,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameError {
    /// Output buffer too small.
    Space,
    /// Command parameters longer than 255 bytes.
    TooLong,
    /// Packet shorter than its header or not matching its length field.
    Length,
}

/// Write an H4 command frame: `01, opcode (LE), length, parameters`. Returns the frame length.
pub fn command(opcode: u16, params: &[u8], out: &mut [u8]) -> Result<usize, FrameError> {
    let plen = u8::try_from(params.len()).map_err(|_| FrameError::TooLong)?;
    let n = 4 + params.len();
    let out = out.get_mut(..n).ok_or(FrameError::Space)?;
    out[0] = COMMAND;
    out[1..3].copy_from_slice(&opcode.to_le_bytes());
    out[3] = plen;
    out[4..].copy_from_slice(params);
    Ok(n)
}

/// Check that `packet` (without its type byte) is one whole packet of `kind`.
pub fn check(kind: PacketType, packet: &[u8]) -> Result<(), FrameError> {
    let (hlen, _, _) = kind.header();
    if packet.len() < hlen || packet.len() != hlen + kind.payload_len(packet) {
        return Err(FrameError::Length);
    }
    Ok(())
}

/// What a receiver byte completed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Item {
    /// A whole packet; read it with [`Receiver::packet`] before the next push.
    Packet(PacketType),
    /// An in-band sleep byte outside any packet.
    Ibs(IbsByte),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RxError {
    /// A byte between packets that is no accepted packet type or sleep byte (Linux `-EILSEQ`).
    UnknownType(u8),
    /// A packet whose declared length exceeds [`RX_CAPACITY`] (Linux `-EMSGSIZE`).
    TooLong { kind: PacketType, len: usize },
}

/// Streaming H4 receiver. Holds at most one packet.
pub struct Receiver {
    buf: [u8; RX_CAPACITY],
    len: usize,
    need: usize,
    kind: Option<PacketType>,
    complete: bool,
    controller: bool,
}

impl Default for Receiver {
    fn default() -> Self {
        Self::new()
    }
}

impl Receiver {
    /// Host side: accepts ACL, SCO and event packets from the controller (`qca_recv_pkts`).
    pub const fn new() -> Self {
        Self { buf: [0; RX_CAPACITY], len: 0, need: 0, kind: None, complete: false, controller: false }
    }

    /// Controller side, for fakes: accepts command, ACL and SCO packets from the host.
    pub const fn controller() -> Self {
        let mut r = Self::new();
        r.controller = true;
        r
    }

    fn accepts(&self, kind: PacketType) -> bool {
        match kind {
            PacketType::Acl | PacketType::Sco => true,
            PacketType::Command => self.controller,
            PacketType::Event => !self.controller,
        }
    }

    /// Drop any partial packet.
    pub fn reset(&mut self) {
        self.len = 0;
        self.need = 0;
        self.kind = None;
        self.complete = false;
    }

    /// True while a packet has started but not finished.
    pub fn in_packet(&self) -> bool {
        self.kind.is_some() && !self.complete
    }

    /// The packet completed by the last push, without its type byte.
    pub fn packet(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    pub fn push(&mut self, byte: u8) -> Result<Option<Item>, RxError> {
        if self.complete {
            self.reset();
        }
        let Some(kind) = self.kind else {
            if let Some(ibs) = IbsByte::from_byte(byte) {
                return Ok(Some(Item::Ibs(ibs)));
            }
            return match PacketType::from_byte(byte) {
                Some(kind) if self.accepts(kind) => {
                    self.kind = Some(kind);
                    self.need = kind.header().0;
                    Ok(None)
                }
                _ => Err(RxError::UnknownType(byte)),
            };
        };
        self.buf[self.len] = byte;
        self.len += 1;
        let hlen = kind.header().0;
        if self.len == hlen {
            let total = hlen + kind.payload_len(&self.buf[..hlen]);
            if total > RX_CAPACITY {
                self.reset();
                return Err(RxError::TooLong { kind, len: total });
            }
            self.need = total;
        }
        if self.len == self.need {
            self.complete = true;
            return Ok(Some(Item::Packet(kind)));
        }
        Ok(None)
    }
}

/// Event code and parameters of an event packet (without its type byte).
pub fn event(packet: &[u8]) -> Option<(u8, &[u8])> {
    let (&code, rest) = packet.split_first()?;
    let (&len, params) = rest.split_first()?;
    (params.len() == usize::from(len)).then_some((code, params))
}
