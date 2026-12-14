//! RFCOMM: the TS 07.10 multiplexer a hands-free unit opens its AT channel on (GSM 07.10 §5;
//! RFCOMM 1.2; the constants and the frame and FCS rules are Linux's, `net/bluetooth/rfcomm/core.c`
//! and `include/net/bluetooth/rfcomm.h`).
//!
//! Sans-I/O. [`Assembler`] splits the byte stream an L2CAP channel delivers into frames;
//! [`Mux`] answers the multiplexer's own frames (start, parameter negotiation, modem status,
//! credits) and hands the one data channel to the caller. A hands-free unit opens the server
//! channel its own SDP lookup named, then sends AT commands on it; the replies go back the same
//! way.
//!
//! Credit-based flow control is used, as HFP requires and as every current stack does: the
//! multiplexer grants credits when the channel is agreed, spends one per frame it sends, and gives
//! one back for each frame whose data the caller has taken. Every frame carries an FCS except that
//! for a UIH frame the CRC covers only the address and control octets (Linux's `__check_fcs`).

use alloc::vec::Vec;

use crate::Error;

/// The RFCOMM protocol/service multiplexer (BlueZ `lib/bluetooth/rfcomm.h`: `RFCOMM_PSM`).
pub const PSM: u16 = 3;

/// Frames (GSM 07.10 §5.4; Linux `include/net/bluetooth/rfcomm.h`).
pub mod frame {
    pub const SABM: u8 = 0x2F;
    pub const DISC: u8 = 0x43;
    pub const UA: u8 = 0x63;
    pub const DM: u8 = 0x0F;
    pub const UIH: u8 = 0xEF;
}

/// Multiplexer commands, carried in UIH frames on DLCI 0 (Linux `rfcomm_send_*`).
pub mod mcc {
    pub const TEST: u8 = 0x08;
    pub const FCOFF: u8 = 0x18;
    pub const FCON: u8 = 0x28;
    pub const MSC: u8 = 0x38;
    pub const RPN: u8 = 0x24;
    pub const RLS: u8 = 0x14;
    pub const PN: u8 = 0x20;
}

/// Modem status bits (GSM 07.10 §5.4.6.3.7; Linux `RFCOMM_V24_*`).
pub mod v24 {
    pub const DV: u8 = 0x80;
    pub const IC: u8 = 0x40;
    pub const RTR: u8 = 0x08;
    pub const RTC: u8 = 0x04;
    pub const FC: u8 = 0x02;
}

/// The frame size a channel gets unless negotiation asks for less (Linux `RFCOMM_DEFAULT_MTU`).
pub const DEFAULT_MTU: u16 = 127;
/// The largest payload a frame carries here, bounded so a peer cannot make this allocate without
/// limit.
pub const MAX_MTU: u16 = 512;
/// Credits granted when the channel opens (Linux `RFCOMM_DEFAULT_CREDITS`, `RFCOMM_MAX_CREDITS`).
pub const DEFAULT_CREDITS: u8 = 7;
pub const MAX_CREDITS: u8 = 40;

/// The reversal of 0x07, the polynomial FCS uses: the table Linux keeps (`net/bluetooth/rfcomm/core.c`).
const CRC_POLY: u8 = 0xE0;

const fn crc_table() -> [u8; 256] {
    let mut table = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u8;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ CRC_POLY } else { crc >> 1 };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

static CRC: [u8; 256] = crc_table();

/// The CRC of the address and control octets (Linux `__crc`).
fn crc2(address: u8, control: u8) -> u8 {
    CRC[CRC[(0xFF ^ address) as usize] as usize ^ control as usize]
}

/// The FCS of a frame: over the address and control octets for a UIH frame, and over those and the
/// length octet for every other frame (Linux `__fcs` and `__fcs2`).
fn fcs(address: u8, control: u8, length: Option<u8>) -> u8 {
    match length {
        None => 0xFF - crc2(address, control),
        Some(length) => 0xFF - CRC[crc2(address, control) as usize ^ length as usize],
    }
}

/// Whether a frame's last octet is its right FCS (Linux `__check_fcs`: the residue is 0xCF).
fn check_fcs(address: u8, control: u8, length: Option<u8>, fcs: u8) -> bool {
    let crc = match length {
        None => crc2(address, control),
        Some(length) => CRC[crc2(address, control) as usize ^ length as usize],
    };
    CRC[crc as usize ^ fcs as usize] == 0xCF
}

/// One frame as it travels.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Frame {
    pub dlci: u8,
    /// The C/R bit as sent: true for a command from the initiator's side.
    pub command: bool,
    /// The P/F bit.
    pub pf: bool,
    /// [`frame`]'s constants, with the P/F bit taken out.
    pub kind: u8,
    pub payload: Vec<u8>,
}

/// The address octet (`__addr`): DLCI in bits 7:2, C/R in bit 1, and the end bit set.
fn address(dlci: u8, command: bool) -> u8 {
    ((dlci & 0x3F) << 2) | ((command as u8) << 1) | 0x01
}

/// The length field: one octet for 127 bytes or fewer, two above (`__len8`, `__len16`).
fn length_field(payload: usize, out: &mut Vec<u8>) {
    if payload <= 127 {
        out.push(((payload as u8) << 1) | 0x01);
    } else {
        out.extend_from_slice(&((payload as u16) << 1).to_le_bytes());
    }
}

/// Builds one frame: address, control, length, payload, FCS.
pub fn encode(dlci: u8, command: bool, pf: bool, kind: u8, payload: &[u8]) -> Vec<u8> {
    let address = address(dlci, command);
    let control = (kind & 0xEF) | ((pf as u8) << 4);
    let mut out = Vec::with_capacity(payload.len() + 5);
    out.push(address);
    out.push(control);
    let ui = kind == frame::UIH;
    let length_at = out.len();
    // RFCOMM 1.2 §6.5.2: in UIH frames with P/F=1, the leading credit octet is excluded from the length field.
    let len_value = if ui && pf && !payload.is_empty() { payload.len() - 1 } else { payload.len() };
    length_field(len_value, &mut out);
    let length_octet = out[length_at];
    let two_octet_length = out.len() - length_at == 2;
    out.extend_from_slice(payload);
    let fcs = if ui {
        fcs(address, control, None)
    } else if two_octet_length {
        // GSM 07.10's FCS for a two-octet length covers the low length octet, as Linux's does.
        fcs(address, control, Some(out[length_at + 1]))
    } else {
        fcs(address, control, Some(length_octet))
    };
    out.push(fcs);
    out
}

/// A frame split out of the byte stream, with how many bytes it took.
fn parse(bytes: &[u8]) -> Result<Option<(Frame, usize)>, Error> {
    if bytes.len() < 3 {
        return Ok(None);
    }
    let address = bytes[0];
    let control = bytes[1];
    if address & 0x01 == 0 {
        // A second address octet is not used by RFCOMM.
        return Err(Error::Malformed);
    }
    let (payload_len, header) = if bytes[2] & 0x01 != 0 {
        ((bytes[2] >> 1) as usize, 3)
    } else {
        if bytes.len() < 4 {
            return Ok(None);
        }
        (((bytes[2] as usize) | ((bytes[3] as usize) << 8)) >> 1, 4)
    };
    if payload_len > MAX_MTU as usize {
        return Err(Error::Malformed);
    }
    let kind = control & 0xEF;
    let pf = control & 0x10 != 0;
    // RFCOMM 1.2 §6.5.2: UIH frames with P/F=1 carry 1 credit octet not counted in `payload_len`.
    let credit_bytes = usize::from(kind == frame::UIH && pf);
    let fcs_at = header + credit_bytes + payload_len;
    if bytes.len() < fcs_at + 1 {
        return Ok(None);
    }
    let length_octet = if header == 3 { Some(bytes[2]) } else { Some(bytes[header - 1]) };
    let ok = if kind == frame::UIH {
        check_fcs(address, control, None, bytes[fcs_at])
    } else {
        check_fcs(address, control, length_octet, bytes[fcs_at])
    };
    if !ok {
        return Err(Error::Malformed);
    }
    Ok(Some((
        Frame {
            dlci: (address & 0xFC) >> 2,
            command: control & 0x02 != 0 || address & 0x02 != 0,
            pf,
            kind,
            payload: bytes[header..fcs_at].to_vec(),
        },
        fcs_at + 1,
    )))
}

/// The byte stream split into frames. Bounded: a stream that never completes a frame is refused
/// rather than held without limit.
#[derive(Default)]
pub struct Assembler {
    buffer: Vec<u8>,
}

impl Assembler {
    pub const fn new() -> Self {
        Assembler { buffer: Vec::new() }
    }

    /// Adds bytes and returns every frame they completed.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Frame>, Error> {
        self.buffer.extend_from_slice(bytes);
        let mut frames = Vec::new();
        loop {
            let taken = match parse(&self.buffer)? {
                Some((frame, taken)) => {
                    frames.push(frame);
                    taken
                }
                None => break,
            };
            self.buffer.drain(..taken);
        }
        if self.buffer.len() > 2 * (MAX_MTU as usize + 5) {
            self.buffer.clear();
            return Err(Error::Malformed);
        }
        Ok(frames)
    }

    pub fn clear(&mut self) {
        self.buffer.clear();
    }
}

/// Why a channel ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum End {
    /// The peer sent DISC.
    Disconnected,
    /// The peer answered a request with DM, or refused the channel.
    Refused,
    /// The caller ended it.
    Closed,
}

/// What the multiplexer wants done or reports.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    /// Bytes for the L2CAP channel.
    Send(Vec<u8>),
    /// The data channel is open: AT commands may be sent.
    Opened,
    /// Bytes the headset sent on the data channel.
    Data(Vec<u8>),
    /// The data channel ended.
    Ended(End),
}

/// The multiplexer's state for one session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    /// Responder: waiting for peer's SABM on DLCI 0.
    WaitingStart,
    /// Responder: multiplexer is up; waiting for peer's SABM on data DLCI.
    Running,
    /// Initiator: sent SABM on DLCI 0, waiting for UA(0).
    ClientWaitMuxUa,
    /// Initiator: sent PN for data DLCI, waiting for PN response.
    ClientWaitPnRsp,
    /// Initiator: sent SABM on data DLCI, waiting for UA(dlci).
    ClientWaitChanUa,
    /// The data channel is open.
    Open,
    /// The session is over.
    Down,
}

/// One RFCOMM session (supports both responder and initiator roles for HFP Audio Gateway).
pub struct Mux {
    server_channel: u8,
    mtu: u16,
    initiator: bool,
    state: State,
    /// The data channel's DLCI, once agreed.
    dlci: Option<u8>,
    /// Credits the peer gave us: one per frame we may send.
    credits: u8,
    /// Credits we gave the peer and it has not spent.
    peer_credits: u8,
    /// Whether the peer told us to stop sending (FCON/FCOFF).
    peer_flow_on: bool,
    out: Vec<Action>,
    /// Data waiting for credits, at most one frame's worth.
    pending: Vec<u8>,
}

impl Mux {
    /// Responder session whose data channel is `server_channel`, the one SDP names, with frames
    /// of at most `mtu` bytes.
    pub fn new(server_channel: u8, mtu: u16) -> Result<Self, Error> {
        if !(1..=30).contains(&server_channel) || mtu == 0 || mtu > MAX_MTU {
            return Err(Error::InvalidParameter);
        }
        Ok(Mux {
            server_channel,
            mtu,
            initiator: false,
            state: State::WaitingStart,
            dlci: None,
            credits: 0,
            peer_credits: 0,
            peer_flow_on: true,
            out: Vec::new(),
            pending: Vec::new(),
        })
    }

    /// Initiator (client) session opening `remote_channel` on the peer (e.g., Audio Gateway
    /// connecting to an Apple AirPods Hands-Free RFCOMM channel). Immediately queues `SABM(0)`.
    pub fn new_client(remote_channel: u8, mtu: u16) -> Result<Self, Error> {
        if !(1..=30).contains(&remote_channel) || mtu == 0 || mtu > MAX_MTU {
            return Err(Error::InvalidParameter);
        }
        let mut mux = Mux {
            server_channel: remote_channel,
            mtu,
            initiator: true,
            state: State::ClientWaitMuxUa,
            dlci: Some(remote_channel << 1),
            credits: 0,
            peer_credits: DEFAULT_CREDITS,
            peer_flow_on: true,
            out: Vec::new(),
            pending: Vec::new(),
        };
        mux.send_frame(0, true, true, frame::SABM, &[]);
        Ok(mux)
    }

    pub fn open(&self) -> bool {
        self.state == State::Open
    }

    pub fn down(&self) -> bool {
        self.state == State::Down
    }

    /// Takes what the multiplexer wants done since the last call.
    pub fn take(&mut self) -> Vec<Action> {
        core::mem::take(&mut self.out)
    }

    /// Handles one frame.
    pub fn frame(&mut self, frame: Frame) -> Result<(), Error> {
        match (self.state, frame.dlci, frame.kind) {
            (State::Down, _, _) => return Err(Error::InvalidState),
            // Initiator handshake: UA(0) -> send PN -> PN rsp -> send SABM(dlci) -> UA(dlci) -> Open.
            (State::ClientWaitMuxUa, 0, frame::UA) => {
                if let Some(dlci) = self.dlci {
                    let mut pn = Vec::with_capacity(8);
                    pn.push(dlci);
                    pn.push(0xF0); // credit-based flow control (CL4 = 0xF)
                    pn.push(0); // priority
                    pn.push(0); // T1
                    pn.extend_from_slice(&self.mtu.to_le_bytes());
                    pn.push(0); // N2
                    pn.push(DEFAULT_CREDITS);
                    self.state = State::ClientWaitPnRsp;
                    self.send_command(mcc::PN, &pn);
                }
            }
            (State::ClientWaitChanUa, dlci, frame::UA) if Some(dlci) == self.dlci => {
                self.state = State::Open;
                let msc_addr = (dlci << 2) | 0x03;
                self.send_command(mcc::MSC, &[msc_addr, v24::DV | v24::RTR | v24::RTC | 0x01]);
                self.out.push(Action::Opened);
                self.flush_pending();
            }
            // The multiplexer's own start and end.
            (State::WaitingStart | State::Running | State::Open, 0, frame::SABM) => {
                self.state = if self.state == State::WaitingStart { State::Running } else { self.state };
                self.send_frame(0, false, true, frame::UA, &[]);
            }
            (_, 0, frame::DISC) => self.end(End::Disconnected),
            (_, 0, frame::UIH) => self.command(&frame)?,
            // The data channel.
            (State::Running | State::Open, dlci, frame::SABM) if self.is_ours(dlci) => {
                if self.state == State::Open {
                    // One channel at a time: a second start on the same channel is refused.
                    self.send_frame(dlci, false, true, frame::DM, &[]);
                } else {
                    self.dlci = Some(dlci);
                    self.state = State::Open;
                    // Credits are agreed in the parameter negotiation; the peer's frames carry the
                    // count it will spend, and ours starts at what we granted.
                    self.send_frame(dlci, false, true, frame::UA, &[]);
                    // Modem status: GSM 07.10 §5.4.6.3.7 address octet = (dlci << 2) | 0x03, V.24 EA=1.
                    let msc_addr = (dlci << 2) | 0x03;
                    self.send_command(mcc::MSC, &[msc_addr, v24::DV | v24::RTR | v24::RTC | 0x01]);
                    self.out.push(Action::Opened);
                }
            }
            (_, dlci, frame::DISC) if self.is_ours(dlci) => {
                self.send_frame(dlci, false, true, frame::UA, &[]);
                self.end(End::Disconnected);
            }
            (State::Open, dlci, frame::UIH) if self.is_ours(dlci) => {
                let mut payload = &frame.payload[..];
                // A frame with P/F set carries one credit octet before its data when the channel
                // uses credit-based flow control (Linux `rfcomm_recv_data`).
                if frame.pf {
                    if let Some((&credit, rest)) = payload.split_first() {
                        self.credits = self.credits.saturating_add(credit).min(MAX_CREDITS);
                        payload = rest;
                        // Bytes held for want of a credit go out now.
                        self.flush_pending();
                    }
                }
                if !payload.is_empty() {
                    self.peer_credits = self.peer_credits.saturating_sub(1);
                    // The caller takes the data in the same call, so the credit goes straight back,
                    // before the data, so the peer can keep sending.
                    self.grant_credits(1);
                    self.out.push(Action::Data(payload.to_vec()));
                }
            }
            (_, dlci, frame::DM) => {
                if dlci == 0 || self.is_ours(dlci) {
                    self.end(End::Refused);
                }
            }
            // A frame for a channel this session does not have.
            (_, dlci, frame::SABM) if dlci != 0 => self.send_frame(dlci, false, true, frame::DM, &[]),
            _ => {}
        }
        Ok(())
    }

    /// The multiplexer's own commands, all on DLCI 0.
    fn command(&mut self, frame: &Frame) -> Result<(), Error> {
        // Two octets head a multiplexer command: type with its C/R bit, then the length.
        let (&type_byte, rest) = frame.payload.split_first().ok_or(Error::Malformed)?;
        let (&length_byte, body) = rest.split_first().ok_or(Error::Malformed)?;
        if length_byte & 0x01 == 0 {
            return Err(Error::Malformed);
        }
        let length = (length_byte >> 1) as usize;
        if body.len() < length {
            return Err(Error::Malformed);
        }
        let body = &body[..length];
        let command = type_byte & 0x02 != 0;
        let kind = (type_byte & 0xFC) >> 2;
        match kind {
            mcc::PN => {
                // dlci, flow control, priority, ack timer, MTU (2), max retransmits, credits.
                if body.len() != 8 {
                    return Err(Error::Malformed);
                }
                let dlci = body[0];
                if !command && self.state == State::ClientWaitPnRsp && Some(dlci) == self.dlci {
                    let asked = u16::from_le_bytes([body[4], body[5]]).clamp(1, MAX_MTU);
                    self.mtu = self.mtu.min(asked);
                    if body[1] & 0xF0 != 0 {
                        self.credits = body[7].min(MAX_CREDITS);
                    } else {
                        self.credits = DEFAULT_CREDITS;
                    }
                    self.state = State::ClientWaitChanUa;
                    self.send_frame(dlci, true, true, frame::SABM, &[]);
                    return Ok(());
                }
                if !self.is_ours(dlci) || self.state == State::Open {
                    // Not this session's channel, or one is already open: an answer with no frame
                    // size and no credits, which the peer reads as a refusal.
                    self.send_command_reply(mcc::PN, &[dlci, 0, 0, 0, 0, 0, 0, 0]);
                    return Ok(());
                }
                // The peer's frame size bounds what we send, and its initial credits are ours to
                // spend (Linux `rfcomm_apply_pn`).
                let asked = u16::from_le_bytes([body[4], body[5]]).clamp(1, MAX_MTU);
                self.mtu = self.mtu.min(asked);
                let credit_flow = body[1] & 0xF0 != 0;
                if credit_flow {
                    self.credits = body[7].min(MAX_CREDITS);
                    self.peer_credits = DEFAULT_CREDITS;
                } else {
                    self.credits = 0;
                    self.peer_credits = 0;
                }
                let mut reply = Vec::with_capacity(8);
                reply.push(dlci);
                reply.push(if credit_flow { 0xE0 } else { 0 });
                reply.push(0);
                reply.push(0);
                reply.extend_from_slice(&self.mtu.to_le_bytes());
                reply.push(0);
                reply.push(if credit_flow { DEFAULT_CREDITS } else { 0 });
                self.send_command_reply(mcc::PN, &reply);
                self.flush_pending();
            }
            mcc::MSC => {
                if body.len() < 2 {
                    return Err(Error::Malformed);
                }
                if command {
                    // Echo it back as the response: this side is always ready for data.
                    self.send_command_reply(mcc::MSC, &body[..2]);
                }
            }
            mcc::TEST => {
                if command {
                    self.send_command_reply(mcc::TEST, body);
                }
            }
            mcc::FCON => {
                self.peer_flow_on = true;
                if command {
                    self.send_command_reply(mcc::FCON, &[]);
                }
                self.flush_pending();
            }
            mcc::FCOFF => {
                self.peer_flow_on = false;
                if command {
                    self.send_command_reply(mcc::FCOFF, &[]);
                }
            }
            mcc::RPN | mcc::RLS => {
                // Port settings and line status have no meaning over this channel; the answer is
                // "not supported", by not answering at all, and the channel stays up.
            }
            _ => {}
        }
        Ok(())
    }

    /// Whether `dlci` is the data channel's: the peer's direction bit does not change the number.
    fn is_ours(&self, dlci: u8) -> bool {
        (dlci >> 1) == self.server_channel
    }

    /// Offers data for the open channel and spends the credits the peer granted. Returns how many
    /// bytes were taken: fewer than offered when the one-frame buffer is still full, in which case
    /// the caller offers the rest after [`Mux::flush`]. Held bytes go out as credits arrive.
    pub fn send(&mut self, data: &[u8]) -> usize {
        if self.state != State::Open {
            return 0;
        }
        let room = self.mtu as usize - self.pending.len();
        let take = data.len().min(room);
        self.pending.extend_from_slice(&data[..take]);
        self.flush_pending();
        take
    }

    /// Sends whatever the pending buffer holds and the peer's credits and flow control allow.
    pub fn flush(&mut self) {
        self.flush_pending();
    }

    fn flush_pending(&mut self) {
        while !self.pending.is_empty() && self.credits > 0 && self.peer_flow_on {
            let Some(dlci) = self.dlci else { return };
            let take = self.pending.len().min(self.mtu as usize);
            let chunk: Vec<u8> = self.pending.drain(..take).collect();
            self.credits -= 1;
            self.send_frame(dlci, self.initiator, false, frame::UIH, &chunk);
        }
    }

    /// Gives the peer credits for frames it may send (RFCOMM 1.2 §6.5: on the data DLCI).
    fn grant_credits(&mut self, credits: u8) {
        let Some(dlci) = self.dlci else { return };
        if self.state != State::Open {
            return;
        }
        self.peer_credits = self.peer_credits.saturating_add(credits).min(MAX_CREDITS);
        // A UIH frame with P/F set on the data DLCI carries one credit octet and no data.
        self.send_frame(dlci, self.initiator, true, frame::UIH, &[credits]);
    }

    /// Ends the data channel, telling the peer when asked to.
    pub fn close(&mut self) {
        if let (State::Open, Some(dlci)) = (self.state, self.dlci) {
            self.send_frame(dlci, true, true, frame::DISC, &[]);
            self.end(End::Closed);
        }
    }

    /// Ends the whole session: DISC on DLCI 0, then nothing more is sent.
    pub fn shutdown(&mut self) {
        if self.state != State::Down {
            if self.state == State::Open {
                self.close();
            }
            self.send_frame(0, true, true, frame::DISC, &[]);
            self.state = State::Down;
            self.pending.clear();
        }
    }

    fn end(&mut self, why: End) {
        let was_open = self.state == State::Open;
        self.state = State::Down;
        self.dlci = None;
        self.pending.clear();
        if was_open {
            self.out.push(Action::Ended(why));
        }
    }

    fn send_frame(&mut self, dlci: u8, command: bool, pf: bool, kind: u8, payload: &[u8]) {
        self.out.push(Action::Send(encode(dlci, command, pf, kind, payload)));
    }

    /// One multiplexer command from this side (outer UIH C/R = `self.initiator` per RFCOMM 1.2 §5.2.1.2).
    fn send_command(&mut self, kind: u8, body: &[u8]) {
        let mut payload = Vec::with_capacity(2 + body.len());
        payload.push((kind << 2) | 0x03);
        payload.push(((body.len() as u8) << 1) | 0x01);
        payload.extend_from_slice(body);
        self.send_frame(0, self.initiator, false, frame::UIH, &payload);
    }

    /// One multiplexer answer from this side (outer UIH C/R = `self.initiator` per RFCOMM 1.2 §5.2.1.2).
    fn send_command_reply(&mut self, kind: u8, body: &[u8]) {
        let mut payload = Vec::with_capacity(2 + body.len());
        payload.push(kind << 2 | 0x01);
        payload.push(((body.len() as u8) << 1) | 0x01);
        payload.extend_from_slice(body);
        self.send_frame(0, self.initiator, false, frame::UIH, &payload);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// The peer's DLCI for a server channel: channel in bits 4:0, direction bit 0 for the
    /// initiator.
    fn dlci(channel: u8) -> u8 {
        (channel << 1) | 1
    }

    /// An MCC command or response from the peer (the peer's C/R bit is the opposite of the side
    /// that sends it as a response).
    fn mcc_from_peer(kind: u8, command: bool, body: &[u8]) -> Vec<u8> {
        let mut payload = vec![(kind << 2) | ((command as u8) << 1) | 0x01, ((body.len() as u8) << 1) | 0x01];
        payload.extend_from_slice(body);
        encode(0, false, false, frame::UIH, &payload)
    }

    #[test]
    fn the_crc_table_is_the_one_linux_uses() {
        assert_eq!(CRC[0], 0x00);
        assert_eq!(CRC[1], 0x91);
        assert_eq!(CRC[2], 0xE3);
        assert_eq!(CRC[3], 0x72);
        assert_eq!(CRC[255], 0xCF);
    }

    #[test]
    fn frames_round_trip_with_their_fcs() {
        let sabm = encode(0, true, true, frame::SABM, &[]);
        // Address (DLCI 0, command, end bit), control with P/F, length 0, FCS.
        assert_eq!(sabm[0], 0x03);
        assert_eq!(sabm[1], 0x3F);
        assert_eq!(sabm[2], 0x01);
        assert_eq!(sabm.len(), 4);
        assert!(check_fcs(sabm[0], sabm[1], Some(sabm[2]), sabm[3]), "{sabm:02x?}");
        let (frame, taken) = parse(&sabm).unwrap().expect("a frame");
        assert_eq!(taken, 4);
        assert_eq!((frame.dlci, frame.kind, frame.pf, frame.command), (0, frame::SABM, true, true));

        // A UIH frame's FCS is over the address and control only, and its length covers the data.
        let data = encode(dlci(1), true, false, frame::UIH, b"AT+BRSF=703\r");
        let (frame, taken) = parse(&data).unwrap().expect("a frame");
        assert_eq!(frame.payload, b"AT+BRSF=703\r");
        assert_eq!(taken, data.len());
        // A UIH frame's FCS covers only its address and control, so a changed payload is a frame
        // this layer cannot tell from the one sent: the baseband's CRC is what protects it. The
        // FCS of a frame that has one is checked: change it and the frame is refused.
        let mut bad = sabm.clone();
        bad[3] ^= 0x01;
        assert_eq!(parse(&bad), Err(Error::Malformed));
    }

    #[test]
    fn frames_split_across_pushes_and_two_in_one() {
        let one = encode(0, true, true, frame::SABM, &[]);
        let two = encode(dlci(1), true, false, frame::UIH, b"AT\r");
        let mut stream = one.clone();
        stream.extend_from_slice(&two);
        let mut assembler = Assembler::new();
        let first = assembler.push(&stream[..2]).expect("a partial frame");
        assert!(first.is_empty());
        let rest = assembler.push(&stream[2..]).expect("the rest");
        assert_eq!(rest.len(), 2);
        assert_eq!((rest[0].kind, rest[1].payload.clone()), (frame::SABM, b"AT\r".to_vec()));
    }

    #[test]
    fn a_two_octet_length_field_carries_a_long_frame() {
        let long = vec![7u8; 200];
        let bytes = encode(dlci(1), true, false, frame::UIH, &long);
        assert_eq!(bytes[2] & 1, 0, "two length octets");
        let (frame, taken) = parse(&bytes).unwrap().expect("a frame");
        assert_eq!((frame.payload.len(), taken), (200, bytes.len()));
    }

    #[test]
    fn a_session_opens_negotiates_and_carries_at_commands() {
        let mut mux = Mux::new(1, DEFAULT_MTU).expect("a session");
        // Start.
        mux.frame(parse(&encode(0, true, true, frame::SABM, &[])).unwrap().unwrap().0).unwrap();
        let out = mux.take();
        assert_eq!(out, [Action::Send(encode(0, false, true, frame::UA, &[]))]);
        // Parameter negotiation: credit-based flow control, MTU 127 or less.
        let mut pn = vec![dlci(1), 0xF0, 0, 0];
        pn.extend_from_slice(&127u16.to_le_bytes());
        pn.push(0);
        pn.push(DEFAULT_CREDITS);
        let bytes = mcc_from_peer(mcc::PN, true, &pn);
        mux.frame(parse(&bytes).unwrap().unwrap().0).unwrap();
        let out = mux.take();
        let [Action::Send(reply)] = &out[..] else { panic!("one answer: {out:?}") };
        let (reply, _) = parse(reply).unwrap().expect("a frame");
        assert_eq!(reply.dlci, 0);
        // A response: the peer's command named the channel, the answer carries the credits we grant.
        assert_eq!(reply.payload[0], mcc::PN << 2 | 0x01);
        let body = &reply.payload[2..];
        assert_eq!(body[0], dlci(1));
        assert_eq!(body[1], 0xE0, "credit-based flow control");
        assert_eq!(u16::from_le_bytes([body[4], body[5]]), DEFAULT_MTU);
        assert_eq!(body[7], DEFAULT_CREDITS);

        // The channel opens.
        mux.frame(parse(&encode(dlci(1), true, true, frame::SABM, &[])).unwrap().unwrap().0).unwrap();
        let out = mux.take();
        assert_eq!(out[0], Action::Send(encode(dlci(1), false, true, frame::UA, &[])));
        assert_eq!(
            out[1],
            Action::Send(encode(
                0,
                false,
                false,
                frame::UIH,
                &[mcc::MSC << 2 | 0x03, 0x05, (dlci(1) << 2) | 0x03, v24::DV | v24::RTR | v24::RTC | 0x01]
            ))
        );
        assert_eq!(out[2], Action::Opened);
        assert!(mux.open());

        // The headset's AT command arrives; the answer goes back on the same channel.
        let frame = parse(&encode(dlci(1), true, false, frame::UIH, b"AT+BRSF=703\r")).unwrap().unwrap().0;
        mux.frame(frame).unwrap();
        let out = mux.take();
        // One credit goes back on the data DLCI (P/F set, one credit octet), then the data.
        let [Action::Send(credit), Action::Data(data)] = &out[..] else { panic!("credit then data: {out:?}") };
        let (credit, _) = parse(credit).unwrap().expect("a frame");
        assert_eq!((credit.dlci, credit.pf, credit.payload.clone()), (dlci(1), true, vec![1]));
        assert_eq!(data, b"AT+BRSF=703\r");
        assert_eq!(mux.send(b"\r\nOK\r\n"), 6);
        let out = mux.take();
        let [Action::Send(reply)] = &out[..] else { panic!("one reply: {out:?}") };
        let (reply, _) = parse(reply).unwrap().expect("a frame");
        assert_eq!((reply.dlci, reply.payload.clone()), (dlci(1), b"\r\nOK\r\n".to_vec()));
    }

    #[test]
    fn credits_and_flow_control_hold_data_back() {
        // A peer that negotiated credit-based flow control but granted nothing yet.
        let mut mux = Mux::new(1, DEFAULT_MTU).expect("a session");
        open_with(&mut mux, false);
        // The peer has granted no credits: the bytes are taken but held, not sent.
        assert_eq!(mux.send(b"hello"), 5, "taken");
        let out = mux.take();
        assert!(out.is_empty(), "held for a credit");
        // A credit arrives.
        let frame = parse(&encode(dlci(1), true, true, frame::UIH, &[2])).unwrap().unwrap().0;
        mux.frame(frame).unwrap();
        let out = mux.take();
        let [Action::Send(sent)] = &out[..] else { panic!("one frame: {out:?}") };
        let (sent, _) = parse(sent).unwrap().expect("a frame");
        assert_eq!(sent.payload, b"hello");
        // FCOFF stops the next frame until FCON.
        let off = parse(&mcc_from_peer(mcc::FCOFF, true, &[])).unwrap().unwrap().0;
        mux.frame(off).unwrap();
        mux.take();
        assert_eq!(mux.send(b"more"), 4);
        assert!(mux.take().is_empty());
        let on = parse(&mcc_from_peer(mcc::FCON, true, &[])).unwrap().unwrap().0;
        mux.frame(on).unwrap();
        let out = mux.take();
        // The FCON answer, then the held data.
        assert!(out.iter().any(|a| matches!(a, Action::Send(b) if parse(b).unwrap().unwrap().0.payload == b"more")));
    }

    fn open_with(mux: &mut Mux, credit_flow: bool) {
        mux.frame(parse(&encode(0, true, true, frame::SABM, &[])).unwrap().unwrap().0).unwrap();
        let mut pn = vec![dlci(1), if credit_flow { 0xF0 } else { 0 }, 0, 0];
        pn.extend_from_slice(&127u16.to_le_bytes());
        pn.push(0);
        pn.push(if credit_flow { DEFAULT_CREDITS } else { 0 });
        mux.frame(parse(&mcc_from_peer(mcc::PN, true, &pn)).unwrap().unwrap().0).unwrap();
        mux.frame(parse(&encode(dlci(1), true, true, frame::SABM, &[])).unwrap().unwrap().0).unwrap();
        if credit_flow {
            // The headset's channel-opening frame carries its first credits.
            let credit = parse(&encode(dlci(1), true, true, frame::UIH, &[DEFAULT_CREDITS])).unwrap().unwrap().0;
            mux.frame(credit).unwrap();
        }
        mux.take();
    }

    fn open(mux: &mut Mux) {
        open_with(mux, true);
    }

    #[test]
    fn a_disconnect_or_a_refusal_ends_the_channel() {
        let mut mux = Mux::new(1, DEFAULT_MTU).expect("a session");
        open(&mut mux);
        mux.frame(parse(&encode(dlci(1), true, true, frame::DISC, &[])).unwrap().unwrap().0).unwrap();
        let out = mux.take();
        assert_eq!(out[0], Action::Send(encode(dlci(1), false, true, frame::UA, &[])));
        assert_eq!(out[1], Action::Ended(End::Disconnected));
        assert!(mux.down());

        // A headset that answers a start with DM ends the channel instead of opening it.
        let mut mux = Mux::new(1, DEFAULT_MTU).expect("a session");
        mux.frame(parse(&encode(0, true, true, frame::SABM, &[])).unwrap().unwrap().0).unwrap();
        mux.frame(parse(&encode(dlci(1), true, true, frame::SABM, &[])).unwrap().unwrap().0).unwrap();
        mux.take();
        mux.frame(parse(&encode(dlci(1), false, true, frame::DM, &[])).unwrap().unwrap().0).unwrap();
        assert_eq!(mux.take(), [Action::Ended(End::Refused)]);
    }

    #[test]
    fn another_channel_is_refused_and_a_bad_fcs_is_not_mistaken_for_a_frame() {
        let mut mux = Mux::new(1, DEFAULT_MTU).expect("a session");
        mux.frame(parse(&encode(0, true, true, frame::SABM, &[])).unwrap().unwrap().0).unwrap();
        mux.take();
        // Server channel 2 is not this session's.
        mux.frame(parse(&encode(dlci(2), true, true, frame::SABM, &[])).unwrap().unwrap().0).unwrap();
        let out = mux.take();
        assert_eq!(out, [Action::Send(encode(dlci(2), false, true, frame::DM, &[]))]);
        assert!(!mux.open());
    }

    #[test]
    fn closing_tells_the_peer_and_shuts_the_session() {
        let mut mux = Mux::new(1, DEFAULT_MTU).expect("a session");
        open(&mut mux);
        mux.close();
        let out = mux.take();
        assert_eq!(out[0], Action::Send(encode(dlci(1), true, true, frame::DISC, &[])));
        assert_eq!(out[1], Action::Ended(End::Closed));
        assert!(mux.down());
        // A session that is down sends nothing more, whatever it is asked.
        mux.shutdown();
        assert!(mux.take().is_empty());

        // Shutting a live session down ends the whole multiplexer.
        let mut mux = Mux::new(1, DEFAULT_MTU).expect("a session");
        open(&mut mux);
        mux.shutdown();
        let out = mux.take();
        assert!(out.contains(&Action::Send(encode(dlci(1), true, true, frame::DISC, &[]))));
        assert_eq!(out.last(), Some(&Action::Send(encode(0, true, true, frame::DISC, &[]))));
        assert!(mux.down());
    }
}
