// SPDX-License-Identifier: GPL-2.0-only
//! APR, as used by stock R11 apr.h/apr.c and Linux v6.12 apr.c/q6afe.
//! Sent packets are version 0 with the 5-word header; received ones may be
//! version 0 or 1 with a 5..15-word header, whose extra words are skipped.
//! One exclusive AFE endpoint, one in-flight command, no token reuse or retry.
use crate::{Error, Result};
use core::mem::ManuallyDrop;
pub const HEADER: usize = 20;
pub const MAX_PACKET: usize = 512;
pub const BASIC_RESULT: u32 = 0x0001_10e8;
const AFE: u8 = 4;
const ADSP: u8 = 4;
const APPS: u8 = 5;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub version: u8,
    /// Header length in bytes (hdr_len words x 4); the payload starts here.
    pub header_bytes: usize,
    pub message_type: u8,
    pub bytes: u16,
    pub source_service: u8,
    pub source_domain: u8,
    pub source_port: u16,
    pub destination_service: u8,
    pub destination_domain: u8,
    pub destination_port: u16,
    pub token: u32,
    pub opcode: u32,
}
fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
pub(crate) fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
impl Header {
    pub fn parse(packet: &[u8]) -> Result<Self> {
        if !(HEADER..=MAX_PACKET).contains(&packet.len()) {
            return Err(Error::Malformed);
        }
        let field = u16_at(packet, 0);
        // Linux apr_do_rx_callback and R11 apr_cb_func: version at most
        // APR_PKT_VER + 1, header APR_HDR_FIELD_SIZE_BYTES >= 20 bytes, and
        // the payload at that offset ("remote can include optional headers in
        // to apr_hdr which should be ignored"). The ADSP's GET_STATE reply has
        // version 1 and an 8-word header (results/oneplus-6/port-20261111/
        // adsp-apr-2). pkt_size must equal the packet length (Linux) and hold
        // the header (R11). Bits above the message type stay reserved here.
        let version = (field & 0xf) as u8;
        let header_bytes = usize::from((field >> 4) & 0xf) * 4;
        if field & 0xfc00 != 0
            || version > 1
            || header_bytes < HEADER
            || header_bytes > packet.len()
            || usize::from(u16_at(packet, 2)) != packet.len()
        {
            return Err(Error::Malformed);
        }
        Ok(Self {
            version,
            header_bytes,
            message_type: ((field >> 8) & 3) as u8,
            bytes: u16_at(packet, 2),
            source_service: packet[4],
            source_domain: packet[5],
            source_port: u16_at(packet, 6),
            destination_service: packet[8],
            destination_domain: packet[9],
            destination_port: u16_at(packet, 10),
            token: u32_at(packet, 12),
            opcode: u32_at(packet, 16),
        })
    }
    /// The bytes after this header, in the packet it was parsed from.
    pub fn payload<'a>(&self, packet: &'a [u8]) -> &'a [u8] {
        &packet[self.header_bytes..]
    }
    pub(crate) fn encode_command(opcode: u32, token: u32, bytes: usize, out: &mut [u8]) -> Result<()> {
        Self::encode_service_command::<AFE>(opcode, token, bytes, out)
    }
    pub(crate) fn encode_service_command<const SERVICE: u8>(opcode: u32, token: u32, bytes: usize, out: &mut [u8]) -> Result<()> {
        if bytes < HEADER || bytes > MAX_PACKET || out.len() != bytes || token == 0 {
            return Err(Error::Invalid);
        }
        out[..HEADER].fill(0);
        out[0..2].copy_from_slice(&0x0250u16.to_le_bytes()); // SEQ_CMD, five words, version0
        out[2..4].copy_from_slice(&(bytes as u16).to_le_bytes());
        out[4] = SERVICE;
        out[5] = APPS;
        out[8] = SERVICE;
        out[9] = ADSP;
        out[12..16].copy_from_slice(&token.to_le_bytes());
        out[16..20].copy_from_slice(&opcode.to_le_bytes());
        Ok(())
    }
    fn afe_reply(&self) -> bool {
        self.source_service == AFE
            && self.destination_service == AFE
            && self.source_domain == ADSP
            && self.destination_domain == APPS
            && self.source_port == 0
            && self.destination_port == 0
    }
}
/// A complete-packet AFE APR channel. Implementations must bound every send and
/// poll by the supplied monotonic deadline; never block on an unbounded peer.
/// The shared GLINK/SMEM owner supplies this transport; audio creates no link.
pub trait Transport {
    fn now_us(&self) -> u64;
    fn send(&mut self, packet: &[u8], deadline_us: u64) -> Result<()>;
    fn receive(&mut self, packet: &mut [u8], deadline_us: u64) -> Result<Option<usize>>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pending {
    token: u32,
    opcode: u32,
    deadline: u64,
}
pub struct Endpoint<T: Transport, P> {
    transport: ManuallyDrop<T>,
    _owners: ManuallyDrop<P>,
    next_token: u32,
    pending: Option<Pending>,
    last_now: u64,
    poisoned: bool,
    polls: u32,
}
impl<T: Transport, P> Endpoint<T, P> {
    /// # Safety
    /// `owners` must retain the actual acknowledged ADSP power/PAS session,
    /// live recovery guard, exclusive AFE APR channel/MI2S ports and shared-memory/DMA
    /// lifetime. ADSP must be authenticated/running and the channel handshake
    /// complete. A user flag, address or service name is not such proof.
    /// Owners and transport are retained until reset, including on errors.
    pub unsafe fn from_qualified_channel(transport: T, owners: P) -> Self {
        let now = transport.now_us();
        Self {
            transport: ManuallyDrop::new(transport),
            _owners: ManuallyDrop::new(owners),
            next_token: 1,
            pending: None,
            last_now: now,
            poisoned: false,
            polls: 0,
        }
    }
    fn fail<V>(&mut self, error: Error) -> Result<V> {
        self.poisoned = true;
        Err(error)
    }
    fn time(&mut self) -> Result<u64> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        let now = self.transport.now_us();
        if now < self.last_now {
            return self.fail(Error::Timeout);
        }
        self.last_now = now;
        Ok(now)
    }
    pub fn is_poisoned(&self) -> bool {
        self.poisoned
    }
    /// Submission is crate-private: callers cannot inject an arbitrary APR
    /// opcode, PA, calibration payload or playback command into this endpoint.
    pub(crate) fn submit(&mut self, opcode: u32, payload: &[u8], timeout_us: u64) -> Result<u32> {
        let now = self.time()?;
        if self.pending.is_some() {
            return Err(Error::Busy);
        }
        if timeout_us == 0 || timeout_us > 1_000_000 || payload.len() > MAX_PACKET - HEADER {
            return Err(Error::Invalid);
        }
        let deadline = now.checked_add(timeout_us).ok_or(Error::Invalid)?;
        let token = self.next_token;
        self.next_token = self.next_token.checked_add(1).ok_or(Error::Unsupported)?;
        let mut packet = [0u8; MAX_PACKET];
        let bytes = HEADER + payload.len();
        Header::encode_command(opcode, token, bytes, &mut packet[..bytes])?;
        packet[HEADER..bytes].copy_from_slice(payload);
        // Publish pending before send: partial publication has uncertain peer
        // state and can never be retried as a new request with another token.
        self.pending = Some(Pending { token, opcode, deadline });
        self.polls = 0;
        if let Err(error) = self.transport.send(&packet[..bytes], deadline) {
            return self.fail(error);
        }
        if self.time()? >= deadline {
            return self.fail(Error::Timeout);
        }
        Ok(token)
    }
    /// None means no definitive ACK yet. Only the matching BASIC_RSP_RESULT
    /// token AND original opcode completes a command; ACCEPTED is not success.
    pub(crate) fn poll(&mut self) -> Result<Option<u32>> {
        let now = self.time()?;
        let Some(pending) = self.pending else {
            return Err(Error::Invalid);
        };
        if now >= pending.deadline || self.polls >= 65_536 {
            return self.fail(Error::Timeout);
        }
        self.polls += 1;
        let mut packet = [0u8; MAX_PACKET];
        let bytes = match self.transport.receive(&mut packet, pending.deadline) {
            Ok(Some(n)) if n <= MAX_PACKET => n,
            Ok(Some(_)) => return self.fail(Error::Malformed),
            Ok(None) => {
                if self.time()? >= pending.deadline {
                    return self.fail(Error::Timeout);
                }
                return Ok(None);
            }
            Err(error) => return self.fail(error),
        };
        if self.time()? >= pending.deadline {
            return self.fail(Error::Timeout);
        }
        let header = match Header::parse(&packet[..bytes]) {
            Ok(h) => h,
            Err(e) => return self.fail(e),
        };
        if !header.afe_reply() {
            return self.fail(Error::Malformed);
        }
        if header.opcode == 0x0001_30d7 {
            return self.fail(Error::Poisoned);
        } // RESET_EVENTS
        if header.message_type == 0 {
            return Ok(None);
        } // unrelated AFE events do not ACK
        if header.message_type != 1 || header.token != pending.token {
            return self.fail(Error::Malformed);
        }
        if header.opcode == 0x0001_00be {
            return Ok(None);
        } // APR_RSP_ACCEPTED
        let payload = header.payload(&packet[..bytes]);
        if header.opcode != BASIC_RESULT || payload.len() != 8 || u32_at(payload, 0) != pending.opcode {
            return self.fail(Error::Malformed);
        }
        self.pending = None;
        let status = u32_at(payload, 4);
        if status != 0 {
            return Err(Error::Dsp(status));
        }
        Ok(Some(pending.token))
    }
}
