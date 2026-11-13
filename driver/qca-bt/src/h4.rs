//! H4 framing: a packet-type byte, then the HCI packet.
//!
//! The receiver follows `h4_recv_buf` as `hci_qca.c` configures it (`qca_recv_pkts`,
//! hci_qca.c:1250-1257): ACL, SCO and event packets, and the three in-band sleep bytes, which are
//! one-byte "packets" and so are only recognised between packets.
//!
//! Where it differs is junk. Linux v6.12 `h4_recv_buf` returns `-EILSEQ` on a type byte it does
//! not know (hci_h4.c:176-193) and `-EMSGSIZE` on a length beyond the buffer (:228-246);
//! `qca_recv` then logs "Frame reassembly failed", drops the partial packet and returns
//! (hci_qca.c:1266-1273), so the rest of that read is lost too, and the next read starts as if at
//! a packet boundary. A partial packet is kept across reads whatever comes, so a stale partial
//! packet takes the first bytes of the next real one as its own. This receiver instead skips one
//! byte and looks again: an unknown type byte, a type the controller never sends (0x01, a
//! command; during start-up also ACL and SCO), or a header with a length that packet cannot have
//! is dropped, and the bytes after it are examined afresh. Bytes stay in order, so a real packet
//! behind junk is still found; skipped bytes are counted ([`Receiver::skipped`]). That is safe
//! here because nothing is lost that Linux would keep: every start-up answer is waited for with a
//! bound, and a real packet never begins with a byte the receiver rejects.
//!
//! During start-up ([`Receiver::set_strict`]) only events are expected, with the codes and sizes
//! the start-up gets, and a whole event that begins inside an unfinished one wins over it, so a
//! false header in junk cannot hold a real answer back.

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

/// What the receiver found.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Item {
    /// A whole packet; read it with [`Receiver::packet`] before the next push.
    Packet(PacketType),
    /// An in-band sleep byte outside any packet.
    Ibs(IbsByte),
}

/// Why bytes were skipped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RxError {
    /// A byte between packets that is no accepted packet type or sleep byte (Linux `-EILSEQ`).
    UnknownType(u8),
    /// A packet whose declared length exceeds [`RX_CAPACITY`] (Linux `-EMSGSIZE`).
    TooLong { kind: PacketType, len: usize },
    /// An event header that cannot be real: a parameter length its code cannot have, or, during
    /// start-up, a code the start-up never gets or more than [`STRICT_MAX_EVENT`] bytes.
    BadEvent { code: u8, len: Option<usize> },
    /// During start-up, a whole event began inside an unfinished one, which was dropped.
    Overtaken { len: usize },
    /// An unfinished packet dropped by [`Receiver::drop_partial`].
    Abandoned { len: usize },
}

/// Longest event parameters accepted during start-up. Its answers are 2 (baud reply), 3 (segment
/// reply), 4 (Command Complete) and 14 (version) bytes (`btqca.h` `struct edl_event_hdr`,
/// `struct tlv_seg_resp`, `struct qca_btsoc_version`).
pub const STRICT_MAX_EVENT: usize = 64;
/// Event codes accepted during start-up: Command Complete, Command Status, Hardware Error and
/// vendor events.
pub const STRICT_EVENTS: [u8; 4] = [0x0e, 0x0f, 0x10, 0xff];

/// Parameter lengths an event code can have, for the codes this crate and `bt-host` receive
/// (Linux v6.12 `include/net/bluetooth/hci.h`): Disconnection Complete 4 (:2197-2202), Command
/// Complete at least 3 (:2260-2264), Command Status 4 (:2266-2271), Hardware Error 1
/// (:2273-2276), Number Of Completed Packets 1 + 4 per handle (:2285-2294), LE Meta at least 1
/// (:2487-2490). Other codes: any length.
pub fn event_len_ok(code: u8, len: usize) -> bool {
    match code {
        0x05 | 0x0f => len == 4,
        0x0e => len >= 3,
        0x10 => len == 1,
        0x13 => len >= 1 && (len - 1).is_multiple_of(4),
        0x3e => len >= 1,
        _ => true,
    }
}

/// Bytes the receiver holds: the longest packet with its type byte.
const WINDOW: usize = 1 + RX_CAPACITY;

enum Candidate {
    Ibs(IbsByte),
    Junk(RxError),
    Partial,
    /// A whole packet of this many bytes, type byte included.
    Whole(PacketType, usize),
}

/// Streaming H4 receiver that skips junk. Holds at most one packet and the bytes after it.
pub struct Receiver {
    win: [u8; WINDOW],
    len: usize,
    /// Bytes at the front that the last item took; dropped on the next push.
    taken: usize,
    controller: bool,
    strict: bool,
    skipped: u64,
    drops: u32,
    last_drop: Option<RxError>,
}

impl Default for Receiver {
    fn default() -> Self {
        Self::new()
    }
}

impl Receiver {
    /// Host side: accepts ACL, SCO and event packets from the controller (`qca_recv_pkts`).
    pub const fn new() -> Self {
        Self {
            win: [0; WINDOW],
            len: 0,
            taken: 0,
            controller: false,
            strict: false,
            skipped: 0,
            drops: 0,
            last_drop: None,
        }
    }

    /// Controller side, for fakes: accepts command, ACL and SCO packets from the host.
    pub const fn controller() -> Self {
        let mut r = Self::new();
        r.controller = true;
        r
    }

    /// Start-up rules: events only, with [`STRICT_EVENTS`] codes and at most
    /// [`STRICT_MAX_EVENT`] parameter bytes; a whole event beginning inside an unfinished one
    /// wins over it.
    pub fn set_strict(&mut self, strict: bool) {
        self.strict = strict;
    }

    pub fn strict(&self) -> bool {
        self.strict
    }

    /// Bytes skipped as junk so far.
    pub fn skipped(&self) -> u64 {
        self.skipped
    }

    /// Times bytes were skipped.
    pub fn drops(&self) -> u32 {
        self.drops
    }

    /// Why bytes were skipped last.
    pub fn last_drop(&self) -> Option<RxError> {
        self.last_drop
    }

    fn accepts(&self, kind: PacketType) -> bool {
        match kind {
            PacketType::Acl | PacketType::Sco => !self.strict,
            PacketType::Command => self.controller,
            PacketType::Event => !self.controller,
        }
    }

    /// Drop everything held, uncounted (a flush or a port reopen).
    pub fn reset(&mut self) {
        self.len = 0;
        self.taken = 0;
    }

    /// Drop what is held after the last item, counted as skipped. Returns the bytes dropped.
    pub fn drop_partial(&mut self) -> usize {
        self.release();
        let n = self.len;
        if n > 0 {
            self.skip(n, RxError::Abandoned { len: n });
        }
        n
    }

    /// True while bytes are held that are not yet a whole packet.
    pub fn in_packet(&self) -> bool {
        self.len > self.taken
    }

    /// The packet the last item was, without its type byte (empty after a sleep byte).
    pub fn packet(&self) -> &[u8] {
        &self.win[1.min(self.taken)..self.taken]
    }

    /// Add a byte and return the first item it completes, if any. Then call
    /// [`Receiver::next_item`] until `None`: skipping junk can leave more than one item.
    pub fn push(&mut self, byte: u8) -> Option<Item> {
        self.release();
        if self.len == WINDOW {
            // Not reached: nothing longer than the window is ever waited for.
            self.skip(1, RxError::UnknownType(self.win[0]));
        }
        self.win[self.len] = byte;
        self.len += 1;
        self.parse()
    }

    /// The next item the bytes already held complete, if any.
    pub fn next_item(&mut self) -> Option<Item> {
        self.release();
        self.parse()
    }

    fn release(&mut self) {
        if self.taken > 0 {
            self.win.copy_within(self.taken..self.len, 0);
            self.len -= self.taken;
            self.taken = 0;
        }
    }

    fn skip(&mut self, n: usize, why: RxError) {
        self.win.copy_within(n..self.len, 0);
        self.len -= n;
        self.skipped += n as u64;
        self.drops += 1;
        self.last_drop = Some(why);
    }

    fn parse(&mut self) -> Option<Item> {
        while self.len > 0 {
            match self.candidate(0) {
                Candidate::Ibs(b) => {
                    self.taken = 1;
                    return Some(Item::Ibs(b));
                }
                Candidate::Whole(kind, n) => {
                    self.taken = n;
                    return Some(Item::Packet(kind));
                }
                Candidate::Junk(why) => self.skip(1, why),
                Candidate::Partial => return self.overtake(),
            }
        }
        None
    }

    /// Start-up only: the first whole event that begins inside the unfinished one at the front.
    fn overtake(&mut self) -> Option<Item> {
        if !self.strict {
            return None;
        }
        for at in 1..self.len {
            if let Candidate::Whole(kind, n) = self.candidate(at) {
                self.skip(at, RxError::Overtaken { len: at });
                self.taken = n;
                return Some(Item::Packet(kind));
            }
        }
        None
    }

    fn candidate(&self, at: usize) -> Candidate {
        let w = &self.win[at..self.len];
        let first = w[0];
        if let Some(ibs) = IbsByte::from_byte(first) {
            return Candidate::Ibs(ibs);
        }
        let kind = match PacketType::from_byte(first) {
            Some(kind) if self.accepts(kind) => kind,
            _ => return Candidate::Junk(RxError::UnknownType(first)),
        };
        if kind == PacketType::Event && self.strict && w.len() >= 2 && !STRICT_EVENTS.contains(&w[1]) {
            return Candidate::Junk(RxError::BadEvent { code: w[1], len: None });
        }
        let hlen = kind.header().0;
        if w.len() < 1 + hlen {
            return Candidate::Partial;
        }
        let header = &w[1..1 + hlen];
        let plen = kind.payload_len(header);
        if hlen + plen > RX_CAPACITY {
            return Candidate::Junk(RxError::TooLong { kind, len: hlen + plen });
        }
        if kind == PacketType::Event {
            let code = header[0];
            let strict_bad = self.strict && (plen > STRICT_MAX_EVENT || (code == 0xff && plen == 0));
            if strict_bad || !event_len_ok(code, plen) {
                return Candidate::Junk(RxError::BadEvent { code, len: Some(plen) });
            }
        }
        let total = 1 + hlen + plen;
        if w.len() < total { Candidate::Partial } else { Candidate::Whole(kind, total) }
    }
}

/// Event code and parameters of an event packet (without its type byte).
pub fn event(packet: &[u8]) -> Option<(u8, &[u8])> {
    let (&code, rest) = packet.split_first()?;
    let (&len, params) = rest.split_first()?;
    (params.len() == usize::from(len)).then_some((code, params))
}
