//! Bounded Qualcomm TFTP primitives, linux-msm/tqftpserv eb4b9a04: reads of
//! one firmware asset and the one write the modem makes, its server check.
//! No sockets, filesystem, packet publication or firmware-start authority.
use crate::{Error, Result};
use alloc::{string::ToString, vec::Vec};
pub const SERVICE: u32 = 4096;
pub const VERSION: u8 = 1;
pub const FIRMWARE_PATH: &[u8] = b"/readonly/firmware/image/wlanmdsp.mbn";
/// The modem writes this before using the server (results/oneplus-6/
/// port-20261111/rfsa-files-11); tqftpserv stores it in its readwrite directory.
pub const SERVER_CHECK_PATH: &[u8] = b"/readwrite/server_check.txt";
const WRITE_LIMIT: usize = 4096;
const WINDOW_BYTES: usize = 512 * 1024;
const WINDOW_BLOCKS: usize = 64;
#[derive(Clone, Copy, Debug)]
pub struct ReadRequest {
    block: usize,
    window: usize,
    timeout_ms: u32,
    seek: u64,
    seek_option: bool,
    read_size: Option<u64>,
    total_size: Option<u64>,
    options: bool,
}
fn field<'a>(bytes: &'a [u8], at: &mut usize) -> Result<&'a [u8]> {
    let rest = bytes.get(*at..).ok_or(Error::Length)?;
    let end = rest.iter().position(|b| *b == 0).ok_or(Error::Length)?;
    *at = at.checked_add(end + 1).ok_or(Error::Range)?;
    Ok(&rest[..end])
}
fn number(bytes: &[u8]) -> Result<u64> {
    if bytes.is_empty() {
        return Err(Error::Malformed);
    }
    bytes.iter().try_fold(0u64, |n, b| {
        if !b.is_ascii_digit() {
            return Err(Error::Malformed);
        }
        n.checked_mul(10).and_then(|n| n.checked_add((b - b'0') as u64)).ok_or(Error::Range)
    })
}
impl ReadRequest {
    /// A typed single public OEM asset; no path traversal, WRQ or arbitrary file.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        Self::parse_for(bytes, 1, FIRMWARE_PATH)
    }
    fn parse_for(bytes: &[u8], opcode: u8, path: &[u8]) -> Result<Self> {
        if bytes.len() > 1024 || bytes.len() < 4 {
            return Err(Error::Length);
        }
        if bytes[..2] != [0, opcode] {
            return Err(Error::Unsupported);
        }
        let mut at = 2;
        if field(bytes, &mut at)? != path {
            return Err(Error::Missing);
        }
        if !field(bytes, &mut at)?.eq_ignore_ascii_case(b"octet") {
            return Err(Error::Unsupported);
        }
        let mut r = Self {
            block: 512,
            window: 1,
            timeout_ms: 1000,
            seek: 0,
            seek_option: false,
            read_size: None,
            total_size: None,
            options: at < bytes.len(),
        };
        while at < bytes.len() {
            let opt = field(bytes, &mut at)?;
            let value = field(bytes, &mut at)?;
            match opt {
                b"blksize" => {
                    let n = number(value)?;
                    if !(8..=65464).contains(&n) {
                        return Err(Error::Range);
                    }
                    r.block = n as usize
                }
                b"wsize" => {
                    let n = number(value)?;
                    if !(1..=65535).contains(&n) {
                        return Err(Error::Range);
                    }
                    r.window = n as usize
                }
                b"timeoutms" => {
                    let n = number(value)?;
                    if !(1..=255000).contains(&n) {
                        return Err(Error::Range);
                    }
                    r.timeout_ms = n as u32
                }
                b"tsize" => {
                    let n = number(value)?;
                    if n > i64::MAX as u64 {
                        return Err(Error::Range);
                    }
                    r.total_size = Some(n)
                }
                b"rsize" => {
                    let n = number(value)?;
                    if !(1..=100 * 1024 * 1024).contains(&n) {
                        return Err(Error::Range);
                    }
                    r.read_size = Some(n)
                }
                b"seek" => {
                    let n = number(value)?;
                    if n > i64::MAX as u64 {
                        return Err(Error::Range);
                    }
                    r.seek = n;
                    r.seek_option = true
                }
                _ => {} // Upstream ignores unknown extension options.
            }
        }
        if r.window > WINDOW_BLOCKS || r.block.checked_mul(r.window).is_none_or(|n| n > WINDOW_BYTES) {
            return Err(Error::Range);
        }
        Ok(r)
    }
    pub fn oack(&self, file_bytes: u64) -> Result<Vec<u8>> {
        if !self.options {
            return Err(Error::Correlation);
        }
        let mut b = alloc::vec![0, 6];
        fn option(b: &mut Vec<u8>, name: &[u8], value: u64) {
            b.extend_from_slice(name);
            b.push(0);
            b.extend_from_slice(value.to_string().as_bytes());
            b.push(0)
        }
        // Matched server always acknowledges its effective defaults as well.
        option(&mut b, b"blksize", self.block as u64);
        option(&mut b, b"timeoutms", self.timeout_ms as u64);
        if self.total_size.is_some() {
            option(&mut b, b"tsize", file_bytes)
        }
        option(&mut b, b"wsize", self.window as u64);
        if let Some(n) = self.read_size {
            option(&mut b, b"rsize", n)
        }
        if self.seek_option {
            option(&mut b, b"seek", self.seek)
        }
        Ok(b)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Block {
    pub number: u16,
    pub offset: u64,
    pub bytes: usize,
}
impl Block {
    /// Payload must be read from the retained immutable asset at this exact
    /// offset by the kernel owner. It is not a writable remote memory address.
    pub fn encode(self, payload: &[u8]) -> Result<Vec<u8>> {
        if payload.len() != self.bytes {
            return Err(Error::Length);
        }
        let mut b = Vec::with_capacity(4 + payload.len());
        b.extend_from_slice(&[0, 3]);
        b.extend_from_slice(&self.number.to_be_bytes());
        b.extend_from_slice(payload);
        Ok(b)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Fresh,
    PreparedOack,
    PreparedData,
    Published,
    Complete,
    Uncertain,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ack {
    Next,
    Duplicate,
    Complete,
}
/// One current peer transfer, retained by its real QRTR/process/firmware owner.
/// File read plans are not permission to publish a server or release an asset.
pub struct Reader {
    request: ReadRequest,
    file_bytes: u64,
    limit: u64,
    state: State,
    acknowledged: u32,
    prepared_last: u32,
    published_last: u32,
    sent_last: u32,
    emission_next: u32,
    oack_sent: bool,
    final_block: Option<u32>,
    oack: bool,
}
impl Reader {
    pub fn new(request: ReadRequest, file_bytes: u64) -> Result<Self> {
        let remaining = file_bytes.checked_sub(request.seek).ok_or(Error::Range)?;
        let limit = request.read_size.unwrap_or(remaining).min(remaining);
        // No block-number rollover in a bounded signed-asset transfer.
        if limit / request.block as u64 + 1 > u16::MAX as u64 {
            return Err(Error::Range);
        }
        Ok(Self {
            request,
            file_bytes,
            limit,
            state: State::Fresh,
            acknowledged: 0,
            prepared_last: 0,
            published_last: 0,
            sent_last: 0,
            emission_next: 1,
            oack_sent: false,
            final_block: None,
            oack: false,
        })
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn prepare_oack(&mut self) -> Result<Vec<u8>> {
        if self.state != State::Fresh || !self.request.options {
            return Err(Error::Correlation);
        }
        let bytes = self.request.oack(self.file_bytes)?;
        self.state = State::PreparedOack;
        Ok(bytes)
    }
    pub fn prepare_window(&mut self) -> Result<Vec<Block>> {
        if self.state != State::Fresh || self.request.options && !self.oack {
            return Err(Error::Correlation);
        }
        let mut blocks = Vec::with_capacity(self.request.window);
        for n in self.acknowledged + 1..=self.acknowledged + self.request.window as u32 {
            if n > u16::MAX as u32 {
                return Err(Error::Range);
            }
            let offset = (n as u64 - 1).checked_mul(self.request.block as u64).ok_or(Error::Range)?;
            if offset > self.limit {
                return Err(Error::Correlation);
            }
            let bytes = (self.limit - offset).min(self.request.block as u64) as usize;
            blocks.push(Block { number: n as u16, offset: self.request.seek + offset, bytes });
            if bytes < self.request.block {
                self.final_block = Some(n);
                break;
            }
        }
        self.prepared_last = blocks.last().ok_or(Error::Missing)?.number as u32;
        self.state = State::PreparedData;
        Ok(blocks)
    }
    /// Called BEFORE the real first GLINK/FIFO publication. An uncertain write
    /// cannot roll back or reconstruct this transfer; quarantine until reset.
    pub fn publish(&mut self) -> Result<()> {
        match self.state {
            State::PreparedOack => {
                self.published_last = 0;
                self.oack_sent = false
            }
            State::PreparedData => {
                self.published_last = self.prepared_last;
                self.emission_next = self.acknowledged + 1
            }
            _ => return Err(Error::Correlation),
        }
        self.state = State::Published;
        Ok(())
    }
    /// The trusted transport owner calls this only AFTER every GLINK fragment
    /// of that exact packet was published successfully. ACK cannot retire a
    /// merely queued/OACK-prepared packet. An unknown write requires quarantine.
    pub fn sent(&mut self, block: u16) -> Result<()> {
        if self.state != State::Published {
            return Err(Error::Correlation);
        }
        if !self.oack && self.request.options {
            if block != 0 || self.oack_sent {
                return Err(Error::Correlation);
            }
            self.oack_sent = true;
            return Ok(());
        }
        if block as u32 != self.emission_next || block as u32 > self.published_last {
            return Err(Error::Correlation);
        }
        self.sent_last = self.sent_last.max(block as u32);
        self.emission_next += 1;
        Ok(())
    }
    /// Only an unpublished preparation can be canceled without a peer response.
    pub fn cancel_prepared(&mut self) -> Result<()> {
        if !matches!(self.state, State::PreparedData | State::PreparedOack) {
            return Err(Error::Uncertain);
        }
        self.state = State::Fresh;
        Ok(())
    }
    pub fn quarantine(&mut self) {
        self.state = State::Uncertain
    }
    /// The platform must first correlate the actual current peer node/port and
    /// local transfer port. TFTP ACK is never firmware-authentication evidence.
    pub fn accept(&mut self, bytes: &[u8]) -> Result<Ack> {
        if self.state != State::Published {
            return Err(Error::Correlation);
        }
        if bytes.len() < 4 {
            return Err(Error::Length);
        }
        match u16::from_be_bytes([bytes[0], bytes[1]]) {
            5 => {
                if !self.oack && self.request.options && !self.oack_sent {
                    return Err(Error::Correlation);
                }
                if u16::from_be_bytes([bytes[2], bytes[3]]) == 9 {
                    self.state = State::Complete;
                    return Ok(Ack::Complete);
                }
                self.quarantine();
                return Err(Error::Remote { result: 1, error: u16::from_be_bytes([bytes[2], bytes[3]]) });
            }
            4 if bytes.len() == 4 => {}
            _ => return Err(Error::Malformed),
        }
        let block = u16::from_be_bytes([bytes[2], bytes[3]]) as u32;
        if block > self.sent_last || block < self.acknowledged {
            return Err(Error::Correlation);
        }
        if !self.oack && self.request.options {
            if block != 0 || !self.oack_sent {
                return Err(Error::Correlation);
            }
            self.oack = true;
            self.state = State::Fresh;
            return Ok(Ack::Next);
        }
        if block == self.acknowledged {
            return Ok(Ack::Duplicate);
        }
        self.acknowledged = block;
        if self.final_block == Some(block) {
            self.state = State::Complete;
            Ok(Ack::Complete)
        } else {
            self.state = State::Fresh;
            Ok(Ack::Next)
        }
    }
}

fn ack(block: u16) -> Vec<u8> {
    let mut b = alloc::vec![0, 4];
    b.extend_from_slice(&block.to_be_bytes());
    b
}
/// The modem's server-check write, kept in memory up to 4 KiB and never stored.
/// As tqftpserv eb4b9a04 handle_wrq/handle_writer: OACK of the options (tsize
/// echoes the request), then an ACK per full window or short final block.
pub struct Writer {
    request: ReadRequest,
    expected: u16,
    kept: Vec<u8>,
    complete: bool,
}
impl Writer {
    pub fn new(bytes: &[u8]) -> Result<Self> {
        let request = ReadRequest::parse_for(bytes, 2, SERVER_CHECK_PATH)?;
        if request.seek_option || request.read_size.is_some() {
            return Err(Error::Unsupported);
        }
        Ok(Self { request, expected: 1, kept: Vec::new(), complete: false })
    }
    /// OACK when the request carried options, else ACK of block 0.
    pub fn first_reply(&self) -> Result<Vec<u8>> {
        if self.request.options {
            self.request.oack(self.request.total_size.unwrap_or(0))
        } else {
            Ok(ack(0))
        }
    }
    /// One DATA packet from the correlated peer; returns the ACK to send, if any.
    pub fn accept(&mut self, bytes: &[u8]) -> Result<Option<Vec<u8>>> {
        if bytes.len() < 4 || u16::from_be_bytes([bytes[0], bytes[1]]) != 3 {
            return Err(Error::Malformed);
        }
        let block = u16::from_be_bytes([bytes[2], bytes[3]]);
        let payload = &bytes[4..];
        if payload.len() > self.request.block {
            return Err(Error::Length);
        }
        if block != self.expected {
            // A retransmission after a lost ACK is acknowledged again.
            if block != 0 && block < self.expected {
                return Ok(Some(ack(self.expected - 1)));
            }
            return Err(Error::Correlation);
        }
        if self.complete {
            return Err(Error::Correlation);
        }
        if self.kept.len() + payload.len() > WRITE_LIMIT {
            return Err(Error::Range);
        }
        self.kept.try_reserve(payload.len()).map_err(|_| Error::Busy)?;
        self.kept.extend_from_slice(payload);
        self.expected = self.expected.checked_add(1).ok_or(Error::Range)?;
        let last = payload.len() < self.request.block;
        self.complete = last;
        Ok((last || block as usize % self.request.window == 0).then(|| ack(block)))
    }
    pub fn complete(&self) -> bool {
        self.complete
    }
    pub fn bytes(&self) -> &[u8] {
        &self.kept
    }
}
