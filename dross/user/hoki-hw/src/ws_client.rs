// SPDX-License-Identifier: GPL-2.0-only
//! Pure `#![no_std]` + `alloc` RFC 6455 WebSocket client over any `WsStream`.
//!
//! Includes self-contained RFC 3174 SHA-1 and RFC 4648 Base64 codecs so it builds
//! inside `hoki-hw` with zero external crypto dependencies and plugs directly into
//! `oscar_http::Transport` / `oscar_tls::TlsStream`.

extern crate alloc;

use alloc::{
    format,
    string::String,
    vec::Vec,
};
use core::fmt;

/// RFC 6455 WebSocket handshake GUID (`258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).
pub const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Default maximum WebSocket message payload size (4 MiB).
pub const DEFAULT_MAX_PAYLOAD_LEN: usize = 4 * 1024 * 1024;

const MAX_HANDSHAKE_BYTES: usize = 16 * 1024;
const READ_CHUNK_BYTES: usize = 4096;

/// WebSocket client error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsError {
    /// Underlying stream would block (non-blocking mode).
    WouldBlock,
    /// Underlying stream reached EOF / closed unexpectedly.
    Closed,
    /// HTTP 101 Upgrade handshake failed.
    HandshakeFailed(&'static str),
    /// Server `Sec-WebSocket-Accept` header did not match the expected SHA-1 digest.
    BadAcceptKey,
    /// Malformed RFC 6455 frame or invalid Base64 input.
    Protocol(&'static str),
    /// Frame or reassembled message exceeded the configured payload limit.
    PayloadTooLarge,
    /// Text frame or close reason was not valid UTF-8.
    InvalidUtf8,
    /// Transport I/O error.
    Io(&'static str),
}

impl fmt::Display for WsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WouldBlock => f.write_str("would block"),
            Self::Closed => f.write_str("websocket stream closed"),
            Self::HandshakeFailed(msg) => write!(f, "websocket handshake failed: {msg}"),
            Self::BadAcceptKey => f.write_str("websocket Sec-WebSocket-Accept mismatch"),
            Self::Protocol(msg) => write!(f, "websocket protocol error: {msg}"),
            Self::PayloadTooLarge => f.write_str("websocket payload too large"),
            Self::InvalidUtf8 => f.write_str("websocket invalid utf-8"),
            Self::Io(msg) => write!(f, "websocket io error: {msg}"),
        }
    }
}

/// Minimal byte-stream abstraction for WebSocket I/O (maps directly onto
/// `oscar_http::Transport`, `oscar_tls::TlsStream`, or in-memory test pipes).
pub trait WsStream {
    /// Read up to `buf.len()` bytes. Returns `Ok(0)` on EOF, or `Err(WsError::WouldBlock)`
    /// if no bytes are immediately available on a non-blocking stream.
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, WsError>;

    /// Write all bytes in `buf` to the underlying stream.
    fn write_all(&mut self, buf: &[u8]) -> Result<(), WsError>;
}

/// RFC 6455 frame opcodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum WsOpcode {
    Continuation = 0x0,
    Text = 0x1,
    Binary = 0x2,
    Close = 0x8,
    Ping = 0x9,
    Pong = 0xA,
}

impl WsOpcode {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0x0 => Some(Self::Continuation),
            0x1 => Some(Self::Text),
            0x2 => Some(Self::Binary),
            0x8 => Some(Self::Close),
            0x9 => Some(Self::Ping),
            0xA => Some(Self::Pong),
            _ => None,
        }
    }

    pub const fn is_control(self) -> bool {
        (self as u8) >= 0x8
    }
}

/// Decoded high-level WebSocket frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsFrame {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close { code: u16, reason: String },
}

/// Low-level decoded RFC 6455 wire frame (before fragmentation reassembly).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawFrame {
    pub fin: bool,
    pub opcode: WsOpcode,
    pub masked: bool,
    pub payload: Vec<u8>,
}

/// Self-contained RFC 3174 SHA-1 hash (used solely for RFC 6455 `Sec-WebSocket-Accept`).
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(((data.len() + 9 + 63) / 64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for chunk in padded.chunks_exact(64) {
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC_u32),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard RFC 4648 Base64 encoder (with `=` padding).
pub fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(((input.len() + 2) / 3) * 4);
    let mut chunks = input.chunks_exact(3);
    for c in &mut chunks {
        let n = ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | (c[2] as u32);
        out.push(B64_TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(B64_TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(B64_TABLE[((n >> 6) & 0x3F) as usize] as char);
        out.push(B64_TABLE[(n & 0x3F) as usize] as char);
    }
    let rem = chunks.remainder();
    if rem.len() == 1 {
        let n = (rem[0] as u32) << 16;
        out.push(B64_TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(B64_TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rem.len() == 2 {
        let n = ((rem[0] as u32) << 16) | ((rem[1] as u32) << 8);
        out.push(B64_TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(B64_TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(B64_TABLE[((n >> 6) & 0x3F) as usize] as char);
        out.push('=');
    }
    out
}

#[inline]
fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Standard RFC 4648 Base64 decoder (ignores ASCII whitespace, accepts optional `=` padding).
pub fn base64_decode(input: &str) -> Result<Vec<u8>, WsError> {
    let mut out = Vec::with_capacity((input.len() / 4) * 3);
    let mut quartet = [0u8; 4];
    let mut qlen = 0usize;
    let mut pad = 0usize;
    let mut seen_pad = false;

    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            if qlen < 2 {
                return Err(WsError::Protocol("invalid base64 padding"));
            }
            seen_pad = true;
            pad += 1;
            quartet[qlen] = 0;
            qlen += 1;
        } else {
            if seen_pad {
                return Err(WsError::Protocol("base64 data after padding"));
            }
            let v = b64_val(b).ok_or(WsError::Protocol("invalid base64 character"))?;
            quartet[qlen] = v;
            qlen += 1;
        }

        if qlen == 4 {
            let n = ((quartet[0] as u32) << 18)
                | ((quartet[1] as u32) << 12)
                | ((quartet[2] as u32) << 6)
                | (quartet[3] as u32);
            out.push(((n >> 16) & 0xFF) as u8);
            if pad < 2 {
                out.push(((n >> 8) & 0xFF) as u8);
            }
            if pad == 0 {
                out.push((n & 0xFF) as u8);
            }
            if pad > 2 {
                return Err(WsError::Protocol("invalid base64 padding"));
            }
            qlen = 0;
            pad = 0;
        }
    }

    if qlen != 0 {
        if seen_pad || qlen == 1 {
            return Err(WsError::Protocol("truncated base64 input"));
        }
        let n = ((quartet[0] as u32) << 18)
            | ((quartet[1] as u32) << 12)
            | ((quartet[2] as u32) << 6);
        out.push(((n >> 16) & 0xFF) as u8);
        if qlen == 3 {
            out.push(((n >> 8) & 0xFF) as u8);
        }
    }

    Ok(out)
}

/// Compute RFC 6455 `Sec-WebSocket-Accept` for a given `Sec-WebSocket-Key`.
pub fn compute_accept_key(sec_websocket_key: &str) -> String {
    let mut combined = Vec::with_capacity(sec_websocket_key.len() + WS_GUID.len());
    combined.extend_from_slice(sec_websocket_key.as_bytes());
    combined.extend_from_slice(WS_GUID.as_bytes());
    base64_encode(&sha1(&combined))
}

/// Encode a single RFC 6455 wire frame.
///
/// Client-to-server frames MUST pass `Some(mask_key)`. Passing `None` produces an
/// unmasked (server-style) frame.
pub fn encode_frame(
    fin: bool,
    opcode: WsOpcode,
    payload: &[u8],
    mask_key: Option<[u8; 4]>,
) -> Vec<u8> {
    let len = payload.len();
    let header_extra = if len < 126 {
        0
    } else if len <= 0xFFFF {
        2
    } else {
        8
    };
    let mask_extra = if mask_key.is_some() { 4 } else { 0 };
    let mut out = Vec::with_capacity(2 + header_extra + mask_extra + len);

    let b0 = (if fin { 0x80 } else { 0x00 }) | (opcode as u8 & 0x0F);
    out.push(b0);

    let mask_bit = if mask_key.is_some() { 0x80 } else { 0x00 };
    if len < 126 {
        out.push(mask_bit | (len as u8));
    } else if len <= 0xFFFF {
        out.push(mask_bit | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(mask_bit | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }

    if let Some(mask) = mask_key {
        out.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            out.push(b ^ mask[i & 3]);
        }
    } else {
        out.extend_from_slice(payload);
    }

    out
}

/// Try to decode one complete RFC 6455 wire frame from `buf`.
///
/// Returns `Ok(None)` if `buf` does not yet contain a complete frame, or
/// `Ok(Some((frame, consumed_bytes)))` once decoded.
pub fn decode_frame(
    buf: &[u8],
    max_payload_len: usize,
) -> Result<Option<(RawFrame, usize)>, WsError> {
    if buf.len() < 2 {
        return Ok(None);
    }

    let b0 = buf[0];
    let b1 = buf[1];

    if (b0 & 0x70) != 0 {
        return Err(WsError::Protocol("unsupported RSV bits set"));
    }

    let fin = (b0 & 0x80) != 0;
    let opcode =
        WsOpcode::from_u8(b0 & 0x0F).ok_or(WsError::Protocol("unknown websocket opcode"))?;
    let masked = (b1 & 0x80) != 0;
    let len7 = (b1 & 0x7F) as usize;

    let mut pos = 2usize;
    let payload_len: usize = if len7 < 126 {
        len7
    } else if len7 == 126 {
        if buf.len() < pos + 2 {
            return Ok(None);
        }
        let n = u16::from_be_bytes([buf[pos], buf[pos + 1]]) as usize;
        pos += 2;
        n
    } else {
        if buf.len() < pos + 8 {
            return Ok(None);
        }
        let n = u64::from_be_bytes([
            buf[pos],
            buf[pos + 1],
            buf[pos + 2],
            buf[pos + 3],
            buf[pos + 4],
            buf[pos + 5],
            buf[pos + 6],
            buf[pos + 7],
        ]);
        if (n >> 63) != 0 {
            return Err(WsError::Protocol("64-bit payload length has MSB set"));
        }
        pos += 8;
        usize::try_from(n).map_err(|_| WsError::PayloadTooLarge)?
    };

    if opcode.is_control() {
        if !fin {
            return Err(WsError::Protocol("fragmented control frame"));
        }
        if payload_len > 125 {
            return Err(WsError::Protocol("control frame payload exceeds 125 bytes"));
        }
    }

    if payload_len > max_payload_len {
        return Err(WsError::PayloadTooLarge);
    }

    let mask_key = if masked {
        if buf.len() < pos + 4 {
            return Ok(None);
        }
        let key = [buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]];
        pos += 4;
        Some(key)
    } else {
        None
    };

    let total = pos
        .checked_add(payload_len)
        .ok_or(WsError::PayloadTooLarge)?;
    if buf.len() < total {
        return Ok(None);
    }

    let mut payload = Vec::with_capacity(payload_len);
    if let Some(mask) = mask_key {
        for (i, &b) in buf[pos..total].iter().enumerate() {
            payload.push(b ^ mask[i & 3]);
        }
    } else {
        payload.extend_from_slice(&buf[pos..total]);
    }

    Ok(Some((
        RawFrame {
            fin,
            opcode,
            masked,
            payload,
        },
        total,
    )))
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

fn header_contains_token(value: &str, token: &str) -> bool {
    value
        .split(',')
        .any(|part| part.trim().eq_ignore_ascii_case(token))
}

fn verify_handshake_response(head: &[u8], expected_accept: &str) -> Result<(), WsError> {
    let text = core::str::from_utf8(head)
        .map_err(|_| WsError::HandshakeFailed("non-utf8 response header"))?;
    let mut lines = text.split("\r\n");
    let status_line = lines
        .next()
        .ok_or(WsError::HandshakeFailed("empty response"))?;

    let mut parts = status_line.split_ascii_whitespace();
    let version = parts
        .next()
        .ok_or(WsError::HandshakeFailed("missing http version"))?;
    let code = parts
        .next()
        .ok_or(WsError::HandshakeFailed("missing status code"))?;
    if !version.starts_with("HTTP/1.") || code != "101" {
        return Err(WsError::HandshakeFailed("expected HTTP 101 Switching Protocols"));
    }

    let mut has_upgrade = false;
    let mut has_connection = false;
    let mut accept_value: Option<&str> = None;

    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim();
            let value = value.trim();
            if name.eq_ignore_ascii_case("upgrade") && header_contains_token(value, "websocket") {
                has_upgrade = true;
            } else if name.eq_ignore_ascii_case("connection")
                && header_contains_token(value, "upgrade")
            {
                has_connection = true;
            } else if name.eq_ignore_ascii_case("sec-websocket-accept") {
                accept_value = Some(value);
            }
        }
    }

    if !has_upgrade {
        return Err(WsError::HandshakeFailed("missing Upgrade: websocket header"));
    }
    if !has_connection {
        return Err(WsError::HandshakeFailed("missing Connection: Upgrade header"));
    }
    match accept_value {
        Some(actual) if actual == expected_accept => Ok(()),
        Some(_) => Err(WsError::BadAcceptKey),
        None => Err(WsError::HandshakeFailed("missing Sec-WebSocket-Accept header")),
    }
}

/// RFC 6455 WebSocket client over any `WsStream`.
pub struct WsClient<S> {
    stream: S,
    rx_buf: Vec<u8>,
    rx_at: usize,
    max_payload_len: usize,
    mask_state: u64,
    frag_opcode: Option<WsOpcode>,
    frag_buf: Vec<u8>,
}

impl<S: WsStream> WsClient<S> {
    /// Perform an RFC 6455 HTTP/1.1 Upgrade handshake over `stream`.
    ///
    /// `nonce_16` should be 16 random bytes (used to construct `Sec-WebSocket-Key`
    /// and seed the per-frame client masking PRNG). Any bytes arriving after the
    /// `\r\n\r\n` response header terminator are preserved for `recv_frame()`.
    pub fn connect(
        mut stream: S,
        host: &str,
        path: &str,
        extra_headers: &[(&str, &str)],
        nonce_16: [u8; 16],
    ) -> Result<Self, WsError> {
        let ws_key = base64_encode(&nonce_16);
        let expected_accept = compute_accept_key(&ws_key);
        let req_path = if path.is_empty() { "/" } else { path };

        let mut req = format!(
            "GET {req_path} HTTP/1.1\r\n\
             Host: {host}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             Sec-WebSocket-Version: 13\r\n"
        );
        for &(name, value) in extra_headers {
            req.push_str(name);
            req.push_str(": ");
            req.push_str(value);
            req.push_str("\r\n");
        }
        req.push_str("\r\n");

        stream.write_all(req.as_bytes())?;

        let mut raw = Vec::with_capacity(512);
        let mut chunk = [0u8; 512];
        let head_end = loop {
            if let Some(end) = find_header_end(&raw) {
                break end;
            }
            if raw.len() >= MAX_HANDSHAKE_BYTES {
                return Err(WsError::HandshakeFailed("response header too large"));
            }
            let n = stream.read(&mut chunk)?;
            if n == 0 {
                return Err(WsError::Closed);
            }
            raw.extend_from_slice(&chunk[..n]);
        };

        verify_handshake_response(&raw[..head_end], &expected_accept)?;

        let leftover = raw[head_end..].to_vec();
        let seed_lo = u64::from_le_bytes([
            nonce_16[0], nonce_16[1], nonce_16[2], nonce_16[3],
            nonce_16[4], nonce_16[5], nonce_16[6], nonce_16[7],
        ]);
        let seed_hi = u64::from_le_bytes([
            nonce_16[8], nonce_16[9], nonce_16[10], nonce_16[11],
            nonce_16[12], nonce_16[13], nonce_16[14], nonce_16[15],
        ]);
        let mask_state = (seed_lo ^ seed_hi.rotate_left(17)) | 1;

        Ok(Self {
            stream,
            rx_buf: leftover,
            rx_at: 0,
            max_payload_len: DEFAULT_MAX_PAYLOAD_LEN,
            mask_state,
            frag_opcode: None,
            frag_buf: Vec::new(),
        })
    }

    /// Wrap an already-upgraded stream (useful for testing or custom handshakes).
    pub fn from_upgraded(stream: S, mask_seed: u64) -> Self {
        Self {
            stream,
            rx_buf: Vec::new(),
            rx_at: 0,
            max_payload_len: DEFAULT_MAX_PAYLOAD_LEN,
            mask_state: mask_seed | 1,
            frag_opcode: None,
            frag_buf: Vec::new(),
        }
    }

    /// Configure the maximum accepted incoming frame / message payload size.
    pub fn set_max_payload_len(&mut self, max_payload_len: usize) {
        self.max_payload_len = max_payload_len;
    }

    /// Borrow the underlying transport stream.
    pub fn stream(&self) -> &S {
        &self.stream
    }

    /// Number of unconsumed bytes currently buffered awaiting frame completion.
    pub fn rx_buffered(&self) -> usize {
        self.rx_buf.len().saturating_sub(self.rx_at)
    }

    /// Mutably borrow the underlying transport stream.
    pub fn stream_mut(&mut self) -> &mut S {
        &mut self.stream
    }

    /// Consume the client and return the underlying stream.
    pub fn into_stream(self) -> S {
        self.stream
    }

    /// Generate the next 4-byte client masking key (SplitMix64).
    fn next_mask(&mut self) -> [u8; 4] {
        self.mask_state = self.mask_state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.mask_state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z as u32).to_be_bytes()
    }

    fn send_raw(&mut self, opcode: WsOpcode, payload: &[u8]) -> Result<(), WsError> {
        let mask = self.next_mask();
        let frame = encode_frame(true, opcode, payload, Some(mask));
        self.stream.write_all(&frame)
    }

    /// Send a masked UTF-8 text frame.
    pub fn send_text(&mut self, text: &str) -> Result<(), WsError> {
        self.send_raw(WsOpcode::Text, text.as_bytes())
    }

    /// Send a masked binary frame.
    pub fn send_binary(&mut self, data: &[u8]) -> Result<(), WsError> {
        self.send_raw(WsOpcode::Binary, data)
    }

    /// Send a masked Ping control frame (payload truncated to 125 bytes per RFC 6455).
    pub fn send_ping(&mut self, data: &[u8]) -> Result<(), WsError> {
        let end = data.len().min(125);
        self.send_raw(WsOpcode::Ping, &data[..end])
    }

    /// Send a masked Pong control frame (payload truncated to 125 bytes per RFC 6455).
    pub fn send_pong(&mut self, data: &[u8]) -> Result<(), WsError> {
        let end = data.len().min(125);
        self.send_raw(WsOpcode::Pong, &data[..end])
    }

    /// Send a masked Close frame with status code `1000` (normal closure).
    pub fn send_close(&mut self) -> Result<(), WsError> {
        self.send_close_with(1000, "")
    }

    /// Send a masked Close frame with an explicit status code and optional reason.
    pub fn send_close_with(&mut self, code: u16, reason: &str) -> Result<(), WsError> {
        let mut payload = Vec::with_capacity(2 + reason.len().min(123));
        payload.extend_from_slice(&code.to_be_bytes());
        let mut end = reason.len().min(123);
        while end > 0 && !reason.is_char_boundary(end) {
            end -= 1;
        }
        payload.extend_from_slice(&reason.as_bytes()[..end]);
        self.send_raw(WsOpcode::Close, &payload)
    }

    fn compact_rx(&mut self) {
        if self.rx_at == self.rx_buf.len() {
            self.rx_buf.clear();
            self.rx_at = 0;
        } else if self.rx_at >= READ_CHUNK_BYTES {
            let remaining = self.rx_buf.len() - self.rx_at;
            self.rx_buf.copy_within(self.rx_at.., 0);
            self.rx_buf.truncate(remaining);
            self.rx_at = 0;
        }
    }

    /// Receive the next complete WebSocket frame.
    ///
    /// - Returns `Ok(None)` when the underlying stream returns `WsError::WouldBlock`
    ///   before a full frame has arrived (buffered bytes are preserved).
    /// - Automatically replies with a masked `Pong` upon receiving a `Ping` frame,
    ///   and also yields `Ok(Some(WsFrame::Ping(payload)))` to the caller.
    /// - Reassembles fragmented `Text`/`Binary` messages transparently.
    pub fn recv_frame(&mut self) -> Result<Option<WsFrame>, WsError> {
        loop {
            if let Some((raw, consumed)) =
                decode_frame(&self.rx_buf[self.rx_at..], self.max_payload_len)?
            {
                self.rx_at += consumed;
                self.compact_rx();

                match raw.opcode {
                    WsOpcode::Ping => {
                        self.send_pong(&raw.payload)?;
                        return Ok(Some(WsFrame::Ping(raw.payload)));
                    }
                    WsOpcode::Pong => {
                        return Ok(Some(WsFrame::Pong(raw.payload)));
                    }
                    WsOpcode::Close => {
                        if raw.payload.len() == 1 {
                            return Err(WsError::Protocol("close payload of 1 byte is invalid"));
                        }
                        let (code, reason) = if raw.payload.len() >= 2 {
                            let code = u16::from_be_bytes([raw.payload[0], raw.payload[1]]);
                            let reason = String::from_utf8(raw.payload[2..].to_vec())
                                .map_err(|_| WsError::InvalidUtf8)?;
                            (code, reason)
                        } else {
                            (1005, String::new())
                        };
                        return Ok(Some(WsFrame::Close { code, reason }));
                    }
                    WsOpcode::Text | WsOpcode::Binary => {
                        if self.frag_opcode.is_some() {
                            return Err(WsError::Protocol(
                                "new data frame started before fragmented message finished",
                            ));
                        }
                        if raw.fin {
                            return Self::finish_data_frame(raw.opcode, raw.payload).map(Some);
                        }
                        self.frag_opcode = Some(raw.opcode);
                        self.frag_buf = raw.payload;
                        continue;
                    }
                    WsOpcode::Continuation => {
                        let Some(op) = self.frag_opcode else {
                            return Err(WsError::Protocol("unexpected continuation frame"));
                        };
                        if self.frag_buf.len().saturating_add(raw.payload.len())
                            > self.max_payload_len
                        {
                            self.frag_opcode = None;
                            self.frag_buf.clear();
                            return Err(WsError::PayloadTooLarge);
                        }
                        self.frag_buf.extend_from_slice(&raw.payload);
                        if raw.fin {
                            self.frag_opcode = None;
                            let full = core::mem::take(&mut self.frag_buf);
                            return Self::finish_data_frame(op, full).map(Some);
                        }
                        continue;
                    }
                }
            }

            let mut chunk = [0u8; READ_CHUNK_BYTES];
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err(WsError::Closed),
                Ok(n) => self.rx_buf.extend_from_slice(&chunk[..n]),
                Err(WsError::WouldBlock) => return Ok(None),
                Err(e) => return Err(e),
            }
        }
    }

    fn finish_data_frame(opcode: WsOpcode, payload: Vec<u8>) -> Result<WsFrame, WsError> {
        match opcode {
            WsOpcode::Text => {
                let text = String::from_utf8(payload).map_err(|_| WsError::InvalidUtf8)?;
                Ok(WsFrame::Text(text))
            }
            WsOpcode::Binary => Ok(WsFrame::Binary(payload)),
            _ => Err(WsError::Protocol("unexpected data opcode")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Mock stream that delivers `incoming` in configurable chunk sizes and records writes.
    struct MockStream {
        incoming: Vec<u8>,
        pos: usize,
        step: usize,
        would_block_every: usize,
        reads: usize,
        written: Vec<u8>,
        eof_as_would_block: bool,
    }

    impl MockStream {
        fn new(incoming: Vec<u8>) -> Self {
            Self {
                incoming,
                pos: 0,
                step: usize::MAX,
                would_block_every: 0,
                reads: 0,
                written: Vec::new(),
                eof_as_would_block: false,
            }
        }
    }

    impl WsStream for MockStream {
        fn read(&mut self, buf: &mut [u8]) -> Result<usize, WsError> {
            self.reads += 1;
            if self.would_block_every > 0 && (self.reads % self.would_block_every) == 1 {
                return Err(WsError::WouldBlock);
            }
            if self.pos >= self.incoming.len() {
                if self.eof_as_would_block {
                    return Err(WsError::WouldBlock);
                }
                return Ok(0);
            }
            let avail = self.incoming.len() - self.pos;
            let n = buf.len().min(self.step).min(avail);
            buf[..n].copy_from_slice(&self.incoming[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }

        fn write_all(&mut self, buf: &[u8]) -> Result<(), WsError> {
            self.written.extend_from_slice(buf);
            Ok(())
        }
    }

    #[test]
    fn rfc6455_accept_key_test_vector() {
        // Exact RFC 6455 Section 1.3 & 4.2.2 test vector.
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        assert_eq!(compute_accept_key(key), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn sha1_standard_vectors() {
        assert_eq!(
            sha1(b""),
            [
                0xda, 0x39, 0xa3, 0xee, 0x5e, 0x6b, 0x4b, 0x0d, 0x32, 0x55,
                0xbf, 0xef, 0x95, 0x60, 0x18, 0x90, 0xaf, 0xd8, 0x07, 0x09,
            ]
        );
        assert_eq!(
            sha1(b"abc"),
            [
                0xa9, 0x99, 0x3e, 0x36, 0x47, 0x06, 0x81, 0x6a, 0xba, 0x3e,
                0x25, 0x71, 0x78, 0x50, 0xc2, 0x6c, 0x9c, 0xd0, 0xd8, 0x9d,
            ]
        );
        // 56-byte boundary (forces an extra SHA-1 padding block)
        assert_eq!(
            sha1(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            [
                0x84, 0x98, 0x3e, 0x44, 0x1c, 0x3b, 0xd2, 0x6e, 0xba, 0xae,
                0x4a, 0xa1, 0xf9, 0x51, 0x29, 0xe5, 0xe5, 0x46, 0x70, 0xf1,
            ]
        );
    }

    #[test]
    fn base64_roundtrip_and_padding() {
        for (plain, b64) in [
            (&b""[..], ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64_encode(plain), b64);
            assert_eq!(base64_decode(b64).unwrap(), plain);
        }
        // Whitespace tolerance and invalid input rejection
        assert_eq!(base64_decode("Zm 9v\r\nYmFy").unwrap(), b"foobar");
        assert!(base64_decode("abc$").is_err());
        assert!(base64_decode("A").is_err());
    }

    #[test]
    fn masked_frame_encode_decode_small_medium_large() {
        let mask = [0x37, 0xFA, 0x21, 0x3D];

        // 1) Small payload (<126 bytes) — RFC 6455 Section 5.7 "Hello" masked vector
        let small = encode_frame(true, WsOpcode::Text, b"Hello", Some(mask));
        assert_eq!(
            small,
            [0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58]
        );
        let (decoded, consumed) = decode_frame(&small, DEFAULT_MAX_PAYLOAD_LEN)
            .unwrap()
            .unwrap();
        assert_eq!(consumed, small.len());
        assert!(decoded.fin);
        assert!(decoded.masked);
        assert_eq!(decoded.opcode, WsOpcode::Text);
        assert_eq!(decoded.payload, b"Hello");

        // 2) Medium payload (126..=65535 bytes -> 16-bit extended length)
        for &len in &[126usize, 1024, 65535] {
            let payload: Vec<u8> = (0..len).map(|i| (i & 0xFF) as u8).collect();
            let wire = encode_frame(true, WsOpcode::Binary, &payload, Some(mask));
            assert_eq!(wire[1], 0x80 | 126);
            assert_eq!(u16::from_be_bytes([wire[2], wire[3]]) as usize, len);
            let (decoded, consumed) = decode_frame(&wire, DEFAULT_MAX_PAYLOAD_LEN)
                .unwrap()
                .unwrap();
            assert_eq!(consumed, wire.len());
            assert_eq!(decoded.opcode, WsOpcode::Binary);
            assert_eq!(decoded.payload, payload);
        }

        // 3) Large payload (>65535 bytes -> 64-bit extended length)
        let large_len = 70_000usize;
        let large_payload: Vec<u8> = (0..large_len).map(|i| ((i * 7) & 0xFF) as u8).collect();
        let wire = encode_frame(true, WsOpcode::Binary, &large_payload, Some(mask));
        assert_eq!(wire[1], 0x80 | 127);
        assert_eq!(
            u64::from_be_bytes(wire[2..10].try_into().unwrap()) as usize,
            large_len
        );
        let (decoded, consumed) = decode_frame(&wire, DEFAULT_MAX_PAYLOAD_LEN)
            .unwrap()
            .unwrap();
        assert_eq!(consumed, wire.len());
        assert_eq!(decoded.payload, large_payload);
    }

    #[test]
    fn connect_handshake_verifies_accept_and_preserves_pipelined_frame() {
        // Nonce matching RFC 6455 test vector ("the sample nonce")
        let nonce: [u8; 16] = *b"the sample nonce";
        assert_eq!(base64_encode(&nonce), "dGhlIHNhbXBsZSBub25jZQ==");

        let mut incoming = b"HTTP/1.1 101 Switching Protocols\r\n\
            Upgrade: websocket\r\n\
            Connection: keep-alive, Upgrade\r\n\
            Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\
            \r\n"
            .to_vec();
        // Server immediately pipelines a Text frame right after \r\n\r\n
        incoming.extend_from_slice(&encode_frame(
            true,
            WsOpcode::Text,
            br#"{"type":"session.created"}"#,
            None,
        ));

        let mut stream = MockStream::new(incoming);
        stream.eof_as_would_block = true;

        let mut client = WsClient::connect(
            stream,
            "api.openai.com",
            "/v1/realtime?model=gpt-4o-realtime-preview",
            &[
                ("Authorization", "Bearer sk-test"),
                ("OpenAI-Beta", "realtime=v1"),
            ],
            nonce,
        )
        .unwrap();

        let sent = core::str::from_utf8(&client.stream().written).unwrap();
        assert!(sent.starts_with("GET /v1/realtime?model=gpt-4o-realtime-preview HTTP/1.1\r\n"));
        assert!(sent.contains("Host: api.openai.com\r\n"));
        assert!(sent.contains("Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"));
        assert!(sent.contains("Authorization: Bearer sk-test\r\n"));
        assert!(sent.contains("OpenAI-Beta: realtime=v1\r\n"));

        // Pipelined frame arrives immediately without reading further bytes.
        assert_eq!(
            client.recv_frame().unwrap(),
            Some(WsFrame::Text(String::from(r#"{"type":"session.created"}"#)))
        );
        // Subsequent poll yields None on WouldBlock.
        assert_eq!(client.recv_frame().unwrap(), None);
    }

    #[test]
    fn connect_rejects_bad_accept_key_and_non_101() {
        let nonce = [1u8; 16];
        let bad_accept = MockStream::new(
            b"HTTP/1.1 101 Switching Protocols\r\n\
              Upgrade: websocket\r\n\
              Connection: Upgrade\r\n\
              Sec-WebSocket-Accept: AAAAAAAAAAAAAAAAAAAAAAAAAAAA\r\n\r\n"
                .to_vec(),
        );
        assert!(matches!(
            WsClient::connect(bad_accept, "h", "/", &[], nonce),
            Err(WsError::BadAcceptKey)
        ));

        let unauthorized = MockStream::new(b"HTTP/1.1 401 Unauthorized\r\n\r\n".to_vec());
        assert!(matches!(
            WsClient::connect(unauthorized, "h", "/", &[], nonce),
            Err(WsError::HandshakeFailed(_))
        ));
    }

    #[test]
    fn ping_auto_pong_fragmentation_and_would_block() {
        let mut wire = Vec::new();
        // Fragment 1 of a Text message
        wire.extend_from_slice(&encode_frame(false, WsOpcode::Text, b"hello ", None));
        // Interleaved Ping control frame (allowed by RFC 6455 Section 5.4)
        wire.extend_from_slice(&encode_frame(true, WsOpcode::Ping, b"hb-1", None));
        // Final continuation fragment
        wire.extend_from_slice(&encode_frame(true, WsOpcode::Continuation, b"watch!", None));
        // Close frame
        let mut close_body = vec![0x03, 0xE8]; // 1000
        close_body.extend_from_slice(b"bye");
        wire.extend_from_slice(&encode_frame(true, WsOpcode::Close, &close_body, None));

        // Deliver 3 bytes at a time with WouldBlock on every other read!
        let mut stream = MockStream::new(wire);
        stream.step = 3;
        stream.would_block_every = 2;

        let mut client = WsClient::from_upgraded(stream, 42);
        let mut frames = Vec::new();
        loop {
            match client.recv_frame() {
                Ok(Some(f)) => {
                    let is_close = matches!(f, WsFrame::Close { .. });
                    frames.push(f);
                    if is_close {
                        break;
                    }
                }
                Ok(None) => continue,
                Err(e) => panic!("unexpected error: {e:?}"),
            }
        }

        assert_eq!(
            frames,
            vec![
                WsFrame::Ping(b"hb-1".to_vec()),
                WsFrame::Text(String::from("hello watch!")),
                WsFrame::Close {
                    code: 1000,
                    reason: String::from("bye"),
                },
            ]
        );

        // Verify client automatically sent a masked Pong with payload "hb-1".
        let (pong, consumed) = decode_frame(&client.stream().written, DEFAULT_MAX_PAYLOAD_LEN)
            .unwrap()
            .unwrap();
        assert_eq!(consumed, client.stream().written.len());
        assert!(pong.fin);
        assert!(pong.masked);
        assert_eq!(pong.opcode, WsOpcode::Pong);
        assert_eq!(pong.payload, b"hb-1");
    }

    #[test]
    fn client_send_methods_mask_frames() {
        let stream = MockStream::new(Vec::new());
        let mut client = WsClient::from_upgraded(stream, 99);
        client.send_text("hi").unwrap();
        client.send_binary(&[1, 2, 3, 4]).unwrap();
        client.send_close().unwrap();

        let buf = &client.stream().written;
        let (f1, n1) = decode_frame(buf, DEFAULT_MAX_PAYLOAD_LEN).unwrap().unwrap();
        assert!(f1.masked);
        assert_eq!(f1.opcode, WsOpcode::Text);
        assert_eq!(f1.payload, b"hi");

        let (f2, n2) = decode_frame(&buf[n1..], DEFAULT_MAX_PAYLOAD_LEN)
            .unwrap()
            .unwrap();
        assert!(f2.masked);
        assert_eq!(f2.opcode, WsOpcode::Binary);
        assert_eq!(f2.payload, &[1, 2, 3, 4]);

        let (f3, n3) = decode_frame(&buf[n1 + n2..], DEFAULT_MAX_PAYLOAD_LEN)
            .unwrap()
            .unwrap();
        assert!(f3.masked);
        assert_eq!(f3.opcode, WsOpcode::Close);
        assert_eq!(f3.payload, 1000u16.to_be_bytes());
        assert_eq!(n1 + n2 + n3, buf.len());
    }
}
