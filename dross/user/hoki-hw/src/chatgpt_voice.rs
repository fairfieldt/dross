// SPDX-License-Identifier: GPL-2.0-only
//! Pure `#![no_std]` + `alloc` OpenAI Official Device-Code Auth, Realtime Voice
//! Protocol, pure-integer 16 kHz <-> 24 kHz PCM16 resamplers, and compact
//! `oscar-watch` IPC codecs for Fossil Gen 6 (`hoki`).
//!
//! Zero external crate dependencies: uses a self-contained recursive-descent JSON
//! parser/builder and reuses `super::ws_client::{base64_encode, base64_decode}`.

extern crate alloc;

use alloc::{
    format,
    string::String,
    vec::Vec,
};
use core::fmt;

use super::ws_client::{base64_decode, base64_encode};

/// OpenAI OAuth issuer URL (official `openai/codex` device-code login flow).
pub const OPENAI_ISSUER: &str = "https://auth.openai.com";
/// OpenAI OAuth host for TLS / HTTP requests.
pub const OPENAI_AUTH_HOST: &str = "auth.openai.com";
/// OpenAI API host for Realtime WebSocket sessions.
pub const OPENAI_API_HOST: &str = "api.openai.com";
/// Official public OAuth client ID used by `openai/codex`.
pub const OPENAI_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
/// Verification URL displayed on the watch screen during device-code login.
pub const DEVICE_VERIFICATION_URL: &str = "https://auth.openai.com/codex/device";
/// Redirect URI required during the device-code `authorization_code` exchange.
pub const DEVICE_REDIRECT_URI: &str = "https://auth.openai.com/deviceauth/callback";

pub const DEVICE_USERCODE_PATH: &str = "/api/accounts/deviceauth/usercode";
pub const DEVICE_TOKEN_PATH: &str = "/api/accounts/deviceauth/token";
pub const OAUTH_TOKEN_PATH: &str = "/oauth/token";

pub const REALTIME_MODEL_DEFAULT: &str = "gpt-realtime";
pub const REALTIME_WS_PATH_DEFAULT: &str = "/v1/realtime?model=gpt-realtime";
/// Legacy beta header kept only for reference; GA Realtime API requires omitting this header.
pub const REALTIME_BETA_HEADER: (&str, &str) = ("OpenAI-Beta", "realtime=v1");

pub const GRANT_TYPE_AUTH_CODE: &str = "authorization_code";
pub const GRANT_TYPE_TOKEN_EXCHANGE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
pub const REQUESTED_TOKEN_API_KEY: &str = "openai-api-key";
pub const SUBJECT_TOKEN_TYPE_ID_TOKEN: &str = "urn:ietf:params:oauth:token-type:id_token";

/// Magic word for `hoki-chatd` <-> `oscar-watch` IPC packets (`"HCH1"`).
pub const CHAT_MAGIC: u32 = 0x4843_4831;
pub const CHAT_REQ_BYTES: usize = 12;
pub const CHAT_STATUS_BYTES: usize = 128;

const MAX_JSON_DEPTH: usize = 32;

/// Errors returned by OAuth or Realtime protocol parsers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoiceError {
    /// Non-2xx HTTP status code from OpenAI auth endpoint.
    HttpStatus(u16),
    /// Device-code login is not enabled (HTTP 404 from `/deviceauth/usercode`).
    DeviceCodeNotEnabled,
    /// Malformed JSON payload.
    InvalidJson(&'static str),
    /// Expected field was missing or had the wrong JSON type.
    MissingField(&'static str),
    /// Invalid Base64 audio payload in a Realtime event.
    InvalidBase64,
}

impl fmt::Display for VoiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HttpStatus(code) => write!(f, "http status {code}"),
            Self::DeviceCodeNotEnabled => f.write_str("device code login not enabled"),
            Self::InvalidJson(msg) => write!(f, "invalid json: {msg}"),
            Self::MissingField(field) => write!(f, "missing json field: {field}"),
            Self::InvalidBase64 => f.write_str("invalid base64 audio payload"),
        }
    }
}

// ============================================================================
// Portable HTTP request descriptor & RFC 3986 form encoding
// ============================================================================

/// Transport-independent HTTP request descriptor that maps 1:1 onto
/// `oscar_http::Request` or raw HTTP/1.1 bytes over `oscar_tls::TlsStream`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpReq {
    pub method: &'static str,
    pub host: String,
    pub path: String,
    pub content_type: &'static str,
    pub body: String,
}

impl HttpReq {
    /// Serialize as a complete HTTP/1.1 request with `Connection: close`.
    pub fn to_http1_bytes(&self) -> Vec<u8> {
        let mut s = format!(
            "{} {} HTTP/1.1\r\n\
             Host: {}\r\n\
             Connection: close\r\n\
             Content-Type: {}\r\n\
             Content-Length: {}\r\n\
             \r\n",
            self.method,
            self.path,
            self.host,
            self.content_type,
            self.body.len(),
        );
        s.push_str(&self.body);
        s.into_bytes()
    }
}

/// RFC 3986 percent-encoding (matches `urlencoding::encode` used by `openai/codex`).
pub fn url_encode(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

/// Escape `s` and append it as a quoted JSON string to `out`.
pub fn json_push_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0C' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let code = c as u32;
                let _ = core::fmt::write(out, format_args!("\\u{code:04x}"));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

// ============================================================================
// Self-contained minimal recursive-descent JSON parser (no_std + alloc)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
enum JsonVal {
    Null,
    Bool(bool),
    Number(String),
    Str(String),
    Array(Vec<JsonVal>),
    Object(Vec<(String, JsonVal)>),
}

impl JsonVal {
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Number(n) => n.trim().parse::<u64>().ok(),
            Self::Str(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        }
    }

    fn get(&self, key: &str) -> Option<&JsonVal> {
        match self {
            Self::Object(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(JsonVal::as_str)
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn parse(src: &'a str) -> Result<JsonVal, VoiceError> {
        let mut p = Self::new(src);
        let val = p.parse_value(0)?;
        p.skip_ws();
        if p.pos != p.bytes.len() {
            return Err(VoiceError::InvalidJson("trailing tokens"));
        }
        Ok(val)
    }

    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonVal, VoiceError> {
        if depth > MAX_JSON_DEPTH {
            return Err(VoiceError::InvalidJson("nesting depth exceeded"));
        }
        self.skip_ws();
        let b = self.peek().ok_or(VoiceError::InvalidJson("unexpected eof"))?;
        match b {
            b'{' => self.parse_object(depth + 1),
            b'[' => self.parse_array(depth + 1),
            b'"' => self.parse_string().map(JsonVal::Str),
            b't' => self.expect_lit(b"true", JsonVal::Bool(true)),
            b'f' => self.expect_lit(b"false", JsonVal::Bool(false)),
            b'n' => self.expect_lit(b"null", JsonVal::Null),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(VoiceError::InvalidJson("unexpected token")),
        }
    }

    fn expect_lit(&mut self, lit: &[u8], val: JsonVal) -> Result<JsonVal, VoiceError> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(VoiceError::InvalidJson("invalid literal"))
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonVal, VoiceError> {
        self.pos += 1; // '{'
        let mut pairs = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonVal::Object(pairs));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(VoiceError::InvalidJson("expected object key string"));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(VoiceError::InvalidJson("expected ':' after object key"));
            }
            self.pos += 1;
            let val = self.parse_value(depth)?;
            pairs.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Object(pairs));
                }
                _ => return Err(VoiceError::InvalidJson("expected ',' or '}' in object")),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonVal, VoiceError> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonVal::Array(items));
        }
        loop {
            let val = self.parse_value(depth)?;
            items.push(val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Array(items));
                }
                _ => return Err(VoiceError::InvalidJson("expected ',' or ']' in array")),
            }
        }
    }

    fn parse_number(&mut self) -> Result<JsonVal, VoiceError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let digits_start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == digits_start {
            return Err(VoiceError::InvalidJson("invalid number"));
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            let frac_start = self.pos;
            while let Some(b) = self.peek() {
                if b.is_ascii_digit() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if self.pos == frac_start {
                return Err(VoiceError::InvalidJson("invalid fraction"));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while let Some(b) = self.peek() {
                if b.is_ascii_digit() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if self.pos == exp_start {
                return Err(VoiceError::InvalidJson("invalid exponent"));
            }
        }
        let s = core::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| VoiceError::InvalidJson("non-utf8 number"))?;
        Ok(JsonVal::Number(String::from(s)))
    }

    fn parse_hex4(&mut self) -> Result<u16, VoiceError> {
        if self.pos + 4 > self.bytes.len() {
            return Err(VoiceError::InvalidJson("truncated unicode escape"));
        }
        let mut val = 0u16;
        for &b in &self.bytes[self.pos..self.pos + 4] {
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => return Err(VoiceError::InvalidJson("invalid hex digit in \\u escape")),
            };
            val = (val << 4) | d;
        }
        self.pos += 4;
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String, VoiceError> {
        self.pos += 1; // opening '"'
        let mut out = String::new();
        let mut chunk_start = self.pos;

        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                let slice = core::str::from_utf8(&self.bytes[chunk_start..self.pos])
                    .map_err(|_| VoiceError::InvalidJson("invalid utf-8 in string"))?;
                out.push_str(slice);
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                let slice = core::str::from_utf8(&self.bytes[chunk_start..self.pos])
                    .map_err(|_| VoiceError::InvalidJson("invalid utf-8 in string"))?;
                out.push_str(slice);
                self.pos += 1;
                let esc = *self
                    .bytes
                    .get(self.pos)
                    .ok_or(VoiceError::InvalidJson("unterminated escape"))?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0C'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            // High surrogate: consume paired low surrogate if present.
                            if self.bytes[self.pos..].starts_with(b"\\u") {
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let combined = 0x10000
                                        + (((code as u32) - 0xD800) << 10)
                                        + ((low as u32) - 0xDC00);
                                    out.push(char::from_u32(combined).unwrap_or('\u{FFFD}'));
                                } else {
                                    out.push('\u{FFFD}');
                                }
                            } else {
                                out.push('\u{FFFD}');
                            }
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            out.push('\u{FFFD}');
                        } else {
                            out.push(char::from_u32(code as u32).unwrap_or('\u{FFFD}'));
                        }
                    }
                    _ => return Err(VoiceError::InvalidJson("invalid escape sequence")),
                }
                chunk_start = self.pos;
            } else if b < 0x20 {
                return Err(VoiceError::InvalidJson("unescaped control character"));
            } else {
                self.pos += 1;
            }
        }
        Err(VoiceError::InvalidJson("unterminated string"))
    }
}

// ============================================================================
// (a) Official OpenAI Device Code OAuth (exact match to openai/codex)
// ============================================================================

/// Result of Step 1 (`POST /api/accounts/deviceauth/usercode`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceCode {
    pub device_auth_id: String,
    pub user_code: String,
    pub interval_secs: u64,
    pub verification_url: String,
}

/// Result of Step 2 (`POST /api/accounts/deviceauth/token`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PollResult {
    /// User has not yet finished authorizing on `auth.openai.com/codex/device`
    /// (HTTP 403 or 404). Wait `interval_secs` and poll again.
    Pending,
    /// User approved the device code; ready to exchange for OAuth tokens.
    Authorized {
        authorization_code: String,
        code_verifier: String,
    },
}

/// Result of Step 3 (`POST /oauth/token`, `grant_type=authorization_code`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OAuthTokens {
    pub id_token: String,
    pub access_token: String,
    pub refresh_token: String,
}

/// Step 1 request builder: `POST /api/accounts/deviceauth/usercode`.
pub fn build_usercode_request(client_id: &str) -> HttpReq {
    let mut body = String::from("{\"client_id\":");
    json_push_str(&mut body, client_id);
    body.push('}');
    HttpReq {
        method: "POST",
        host: String::from(OPENAI_AUTH_HOST),
        path: String::from(DEVICE_USERCODE_PATH),
        content_type: "application/json",
        body,
    }
}

/// Step 1 response parser: parses `DeviceCode` from `/api/accounts/deviceauth/usercode`.
pub fn parse_device_code_response(status: u16, body: &str) -> Result<DeviceCode, VoiceError> {
    if status == 404 {
        return Err(VoiceError::DeviceCodeNotEnabled);
    }
    if !(200..300).contains(&status) {
        return Err(VoiceError::HttpStatus(status));
    }
    let json = JsonParser::parse(body)?;
    let device_auth_id = json
        .get_str("device_auth_id")
        .ok_or(VoiceError::MissingField("device_auth_id"))?;
    let user_code = json
        .get_str("user_code")
        .or_else(|| json.get_str("usercode"))
        .ok_or(VoiceError::MissingField("user_code"))?;
    let interval_secs = json
        .get("interval")
        .and_then(JsonVal::as_u64)
        .filter(|&v| v > 0)
        .unwrap_or(5);

    Ok(DeviceCode {
        device_auth_id: String::from(device_auth_id),
        user_code: String::from(user_code),
        interval_secs,
        verification_url: String::from(DEVICE_VERIFICATION_URL),
    })
}

/// Step 2 request builder: `POST /api/accounts/deviceauth/token`.
pub fn build_poll_token_request(device_auth_id: &str, user_code: &str) -> HttpReq {
    let mut body = String::from("{\"device_auth_id\":");
    json_push_str(&mut body, device_auth_id);
    body.push_str(",\"user_code\":");
    json_push_str(&mut body, user_code);
    body.push('}');
    HttpReq {
        method: "POST",
        host: String::from(OPENAI_AUTH_HOST),
        path: String::from(DEVICE_TOKEN_PATH),
        content_type: "application/json",
        body,
    }
}

/// Step 2 response parser: parses `PollResult` from `/api/accounts/deviceauth/token`.
///
/// Per `openai/codex` `device_code_auth.rs`, HTTP 403 and 404 both indicate the
/// user has not yet completed authorization (`PollResult::Pending`).
pub fn parse_poll_token_response(status: u16, body: &str) -> Result<PollResult, VoiceError> {
    if status == 403 || status == 404 {
        return Ok(PollResult::Pending);
    }
    if !(200..300).contains(&status) {
        return Err(VoiceError::HttpStatus(status));
    }
    let json = JsonParser::parse(body)?;
    let authorization_code = json
        .get_str("authorization_code")
        .ok_or(VoiceError::MissingField("authorization_code"))?;
    let code_verifier = json
        .get_str("code_verifier")
        .ok_or(VoiceError::MissingField("code_verifier"))?;
    Ok(PollResult::Authorized {
        authorization_code: String::from(authorization_code),
        code_verifier: String::from(code_verifier),
    })
}

/// Step 3 request builder: `POST /oauth/token` (`grant_type=authorization_code` + PKCE).
pub fn build_oauth_token_request(
    client_id: &str,
    authorization_code: &str,
    code_verifier: &str,
    redirect_uri: &str,
) -> HttpReq {
    let body = format!(
        "grant_type={}&code={}&redirect_uri={}&client_id={}&code_verifier={}",
        url_encode(GRANT_TYPE_AUTH_CODE),
        url_encode(authorization_code),
        url_encode(redirect_uri),
        url_encode(client_id),
        url_encode(code_verifier),
    );
    HttpReq {
        method: "POST",
        host: String::from(OPENAI_AUTH_HOST),
        path: String::from(OAUTH_TOKEN_PATH),
        content_type: "application/x-www-form-urlencoded",
        body,
    }
}

/// Convenience Step 3 request builder using `OPENAI_CLIENT_ID` and `DEVICE_REDIRECT_URI`.
pub fn build_device_oauth_token_request(authorization_code: &str, code_verifier: &str) -> HttpReq {
    build_oauth_token_request(
        OPENAI_CLIENT_ID,
        authorization_code,
        code_verifier,
        DEVICE_REDIRECT_URI,
    )
}

/// Step 3 response parser: parses `OAuthTokens` from `/oauth/token`.
pub fn parse_oauth_tokens_response(status: u16, body: &str) -> Result<OAuthTokens, VoiceError> {
    if !(200..300).contains(&status) {
        return Err(VoiceError::HttpStatus(status));
    }
    let json = JsonParser::parse(body)?;
    let id_token = json
        .get_str("id_token")
        .ok_or(VoiceError::MissingField("id_token"))?;
    let access_token = json
        .get_str("access_token")
        .ok_or(VoiceError::MissingField("access_token"))?;
    let refresh_token = json.get_str("refresh_token").unwrap_or("");
    Ok(OAuthTokens {
        id_token: String::from(id_token),
        access_token: String::from(access_token),
        refresh_token: String::from(refresh_token),
    })
}

/// Step 4 request builder: `POST /oauth/token` RFC 8693 token exchange (`id_token` -> OpenAI API key).
///
/// Exact match to `obtain_api_key` in `openai/codex` `codex_server.rs`.
pub fn build_api_key_exchange_request(client_id: &str, id_token: &str) -> HttpReq {
    let body = format!(
        "grant_type={}&client_id={}&requested_token={}&subject_token={}&subject_token_type={}",
        url_encode(GRANT_TYPE_TOKEN_EXCHANGE),
        url_encode(client_id),
        url_encode(REQUESTED_TOKEN_API_KEY),
        url_encode(id_token),
        url_encode(SUBJECT_TOKEN_TYPE_ID_TOKEN),
    );
    HttpReq {
        method: "POST",
        host: String::from(OPENAI_AUTH_HOST),
        path: String::from(OAUTH_TOKEN_PATH),
        content_type: "application/x-www-form-urlencoded",
        body,
    }
}

/// Step 4 response parser: extracts `access_token` (OpenAI API key `sk-...`).
pub fn parse_api_key_exchange_response(status: u16, body: &str) -> Result<String, VoiceError> {
    if !(200..300).contains(&status) {
        return Err(VoiceError::HttpStatus(status));
    }
    let json = JsonParser::parse(body)?;
    let api_key = json
        .get_str("access_token")
        .ok_or(VoiceError::MissingField("access_token"))?;
    Ok(String::from(api_key))
}

// ============================================================================
// (b) OpenAI Realtime Voice Protocol (wss://api.openai.com/v1/realtime)
// ============================================================================

/// Format the `Authorization` header value for the Realtime WebSocket handshake.
pub fn realtime_auth_header(api_key: &str) -> String {
    format!("Bearer {api_key}")
}

/// Format the Realtime WebSocket request path for a given model name.
pub fn realtime_ws_path(model: &str) -> String {
    format!("/v1/realtime?model={}", url_encode(model))
}

/// Build GA `session.update` configuring 24 kHz PCM16 I/O, server VAD, and `gpt-4o-mini-transcribe`.
pub fn session_update_json(voice: &str) -> String {
    session_update_json_with_instructions(voice, None)
}

/// Build OpenAI Realtime API GA `session.update` with optional system instructions (24 kHz PCM16).
pub fn session_update_json_with_instructions(voice: &str, instructions: Option<&str>) -> String {
    session_update_with_format(voice, instructions, false)
}

/// Build OpenAI Realtime API GA `session.update` configured for 8 kHz G.711 μ-law (`audio/pcmu`).
///
/// Uses 6x less bidirectional Wi-Fi bandwidth than 24 kHz PCM16 (`8 KB/s` vs `48 KB/s` raw)
/// and matches Bluetooth HFP CVSD's native 8 kHz rate without wasting 2.4 GHz airtime.
pub fn session_update_pcmu_json_with_instructions(
    voice: &str,
    instructions: Option<&str>,
) -> String {
    session_update_with_format(voice, instructions, true)
}

fn session_update_with_format(voice: &str, instructions: Option<&str>, pcmu: bool) -> String {
    let mut out = String::with_capacity(440);
    out.push_str("{\"type\":\"session.update\",\"session\":{\"type\":\"realtime\",\"output_modalities\":[\"audio\"]");
    if let Some(inst) = instructions {
        out.push_str(",\"instructions\":");
        json_push_str(&mut out, inst);
    }
    let fmt = if pcmu {
        "{\"type\":\"audio/pcmu\"}"
    } else {
        "{\"type\":\"audio/pcm\",\"rate\":24000}"
    };
    out.push_str(",\"audio\":{\"input\":{\"format\":");
    out.push_str(fmt);
    out.push_str(
        ",\"transcription\":{\"model\":\"gpt-4o-mini-transcribe\",\"language\":\"en\"},\
         \"turn_detection\":{\"type\":\"server_vad\",\"threshold\":0.45,\"prefix_padding_ms\":200,\"silence_duration_ms\":300,\"create_response\":true}},\
         \"output\":{\"format\":",
    );
    out.push_str(fmt);
    out.push_str(",\"voice\":");
    json_push_str(&mut out, voice);
    out.push_str("}}}}");
    out
}

/// Encode one 16-bit signed linear PCM sample into an ITU-T G.711 μ-law byte (`audio/pcmu`).
#[inline]
pub fn pcm16_to_ulaw(sample: i16) -> u8 {
    const BIAS: i32 = 0x84;
    const CLIP: i32 = 32_635;
    let mut s = sample as i32;
    let sign = if s < 0 {
        s = (-s).min(CLIP);
        0x80u8
    } else {
        s = s.min(CLIP);
        0x00u8
    };
    s += BIAS;
    let mut exponent = 7u8;
    let mut mask = 0x4000;
    while exponent > 0 && (s & mask) == 0 {
        exponent -= 1;
        mask >>= 1;
    }
    let mantissa = ((s >> (exponent + 3)) & 0x0F) as u8;
    !(sign | (exponent << 4) | mantissa)
}

/// Decode one ITU-T G.711 μ-law byte (`audio/pcmu`) into a 16-bit signed linear PCM sample.
#[inline]
pub fn ulaw_to_pcm16(u: u8) -> i16 {
    let inv = !u;
    let sign = inv & 0x80;
    let exponent = ((inv >> 4) & 0x07) as i32;
    let mantissa = (inv & 0x0F) as i32;
    let t = ((mantissa << 3) + 0x84) << exponent;
    let val = t - 0x84;
    if sign != 0 {
        (-val) as i16
    } else {
        val as i16
    }
}

/// Decimate 16 kHz mono PCM16 to 8 kHz G.711 μ-law and wrap in `input_audio_buffer.append`.
pub fn input_audio_append_ulaw_from_16k(samples_16k: &[i16]) -> String {
    let mut ulaw = Vec::with_capacity(samples_16k.len() / 2);
    for pair in samples_16k.chunks_exact(2) {
        let avg = ((pair[0] as i32 + pair[1] as i32) / 2) as i16;
        ulaw.push(pcm16_to_ulaw(avg));
    }
    input_audio_append_json(&ulaw)
}

/// Build `input_audio_buffer.append` with Base64-encoded 24 kHz little-endian PCM16 bytes.
pub fn input_audio_append_json(pcm16_24k_bytes: &[u8]) -> String {
    let b64 = base64_encode(pcm16_24k_bytes);
    let mut out = String::with_capacity(48 + b64.len());
    out.push_str("{\"type\":\"input_audio_buffer.append\",\"audio\":\"");
    out.push_str(&b64);
    out.push_str("\"}");
    out
}

/// Convenience helper: convert 24 kHz `i16` PCM samples to LE bytes and wrap in `input_audio_buffer.append`.
pub fn input_audio_append_samples_json(samples_24k: &[i16]) -> String {
    let mut bytes = Vec::with_capacity(samples_24k.len() * 2);
    for &s in samples_24k {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    input_audio_append_json(&bytes)
}

/// Build `input_audio_buffer.commit`.
pub fn input_audio_commit_json() -> String {
    String::from("{\"type\":\"input_audio_buffer.commit\"}")
}

/// Build `input_audio_buffer.clear`.
pub fn input_audio_clear_json() -> String {
    String::from("{\"type\":\"input_audio_buffer.clear\"}")
}

/// Build `response.create`.
pub fn response_create_json() -> String {
    String::from("{\"type\":\"response.create\"}")
}

/// Build `response.cancel`.
pub fn response_cancel_json() -> String {
    String::from("{\"type\":\"response.cancel\"}")
}

/// Parsed server event from the OpenAI Realtime WebSocket stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RealtimeEvent {
    SessionCreated,
    SessionUpdated,
    SpeechStarted,
    SpeechStopped,
    /// Decoded 24 kHz signed 16-bit mono PCM audio delta.
    AudioDelta(Vec<i16>),
    /// Incremental assistant transcript / text delta.
    TranscriptDelta(String),
    /// Completed user speech transcription (`whisper-1`).
    UserTranscript(String),
    ResponseDone,
    Error(String),
    Other(String),
}

/// Decode a JSON text frame received from OpenAI Realtime into a `RealtimeEvent` (24 kHz PCM16).
pub fn parse_realtime_event(json_text: &str) -> Result<RealtimeEvent, VoiceError> {
    parse_realtime_event_with_format(json_text, false)
}

/// Decode a JSON text frame received from OpenAI Realtime into a `RealtimeEvent`.
///
/// When `pcmu` is `true`, `response.output_audio.delta` payloads are decoded from 8 kHz
/// G.711 μ-law bytes into 8 kHz `i16` PCM samples; otherwise 24 kHz little-endian PCM16.
pub fn parse_realtime_event_with_format(
    json_text: &str,
    pcmu: bool,
) -> Result<RealtimeEvent, VoiceError> {
    let json = JsonParser::parse(json_text)?;
    let event_type = json
        .get_str("type")
        .ok_or(VoiceError::MissingField("type"))?;

    match event_type {
        "session.created" => Ok(RealtimeEvent::SessionCreated),
        "session.updated" => Ok(RealtimeEvent::SessionUpdated),
        "input_audio_buffer.speech_started" => Ok(RealtimeEvent::SpeechStarted),
        "input_audio_buffer.speech_stopped" => Ok(RealtimeEvent::SpeechStopped),
        "response.audio.delta" | "response.output_audio.delta" => {
            let b64 = json
                .get_str("delta")
                .ok_or(VoiceError::MissingField("delta"))?;
            let raw = base64_decode(b64).map_err(|_| VoiceError::InvalidBase64)?;
            let mut samples = if pcmu {
                let mut v = Vec::with_capacity(raw.len());
                for &u in &raw {
                    v.push(ulaw_to_pcm16(u));
                }
                v
            } else {
                let mut v = Vec::with_capacity(raw.len() / 2);
                for pair in raw.chunks_exact(2) {
                    v.push(i16::from_le_bytes([pair[0], pair[1]]));
                }
                v
            };
            let _ = &mut samples;
            Ok(RealtimeEvent::AudioDelta(samples))
        }
        "response.audio_transcript.delta"
        | "response.output_audio_transcript.delta"
        | "response.text.delta"
        | "response.output_text.delta" => {
            let delta = json
                .get_str("delta")
                .ok_or(VoiceError::MissingField("delta"))?;
            Ok(RealtimeEvent::TranscriptDelta(String::from(delta)))
        }
        "conversation.item.input_audio_transcription.completed" => {
            let transcript = json
                .get_str("transcript")
                .ok_or(VoiceError::MissingField("transcript"))?;
            Ok(RealtimeEvent::UserTranscript(String::from(transcript)))
        }
        "response.done" => Ok(RealtimeEvent::ResponseDone),
        "error" => {
            let msg = json
                .get("error")
                .and_then(|e| e.get_str("message").or_else(|| e.get_str("code")))
                .or_else(|| json.get_str("message"))
                .unwrap_or("unknown realtime error");
            Ok(RealtimeEvent::Error(String::from(msg)))
        }
        _ => Ok(RealtimeEvent::Other(String::from(event_type))),
    }
}

// ============================================================================
// (c) Pure-integer 16 kHz <-> 24 kHz PCM16 Audio Resamplers (zero floats)
// ============================================================================

#[inline]
fn div3_round(v: i32) -> i16 {
    let biased = if v >= 0 { v + 1 } else { v - 1 };
    (biased / 3).clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

#[inline]
fn div2_round(v: i32) -> i16 {
    let biased = if v >= 0 { v + 1 } else { v - 1 };
    (biased / 2).clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

/// Upsample 16 kHz mono PCM16 to 24 kHz mono PCM16 via exact 2:3 linear interpolation.
///
/// Watch DMIC0 (16 kHz) -> OpenAI Realtime (24 kHz). Appends samples to `out`.
/// Every 2 input samples `(s0, s1)` with lookahead `s2` produce 3 output samples at
/// input phases `0`, `2/3`, and `4/3`:
/// - `y0 = s0`
/// - `y1 = round((s0 + 2*s1) / 3)`
/// - `y2 = round((2*s1 + s2) / 3)`
pub fn resample_16k_to_24k(src: &[i16], out: &mut Vec<i16>) {
    if src.is_empty() {
        return;
    }
    out.reserve((src.len() * 3) / 2 + 1);
    let pairs = src.len() / 2;
    for k in 0..pairs {
        let i = k * 2;
        let s0 = src[i] as i32;
        let s1 = src[i + 1] as i32;
        let s2 = src.get(i + 2).copied().map_or(s1, |v| v as i32);
        out.push(src[i]);
        out.push(div3_round(s0 + 2 * s1));
        out.push(div3_round(2 * s1 + s2));
    }
    if (src.len() & 1) != 0 {
        out.push(src[src.len() - 1]);
    }
}

/// Downsample 24 kHz mono PCM16 to 16 kHz mono PCM16 via exact 3:2 linear decimation.
///
/// OpenAI Realtime (24 kHz) -> watch TFA9897 speaker (16 kHz). Appends samples to `out`.
/// Every 3 input samples `(s0, s1, s2)` produce 2 output samples at input phases `0` and `3/2`:
/// - `y0 = s0`
/// - `y1 = round((s1 + s2) / 2)`
pub fn resample_24k_to_16k(src: &[i16], out: &mut Vec<i16>) {
    if src.is_empty() {
        return;
    }
    out.reserve((src.len() * 2) / 3 + 1);
    let triples = src.len() / 3;
    for k in 0..triples {
        let i = k * 3;
        let s1 = src[i + 1] as i32;
        let s2 = src[i + 2] as i32;
        out.push(src[i]);
        out.push(div2_round(s1 + s2));
    }
    let rem = src.len() % 3;
    if rem > 0 {
        out.push(src[triples * 3]);
    }
}

/// Upsample 8 kHz mono PCM16 to 16 kHz mono PCM16 via exact 1:2 linear interpolation.
pub fn upsample_8k_to_16k(src: &[i16], out: &mut Vec<i16>) {
    if src.is_empty() {
        return;
    }
    out.reserve(src.len() * 2);
    for i in 0..src.len() {
        let s0 = src[i];
        let s1 = src.get(i + 1).copied().unwrap_or(s0);
        out.push(s0);
        out.push(div2_round(s0 as i32 + s1 as i32));
    }
}

// ============================================================================
// (d) Compact binary IPC types for oscar-watch <-> ChatGPT Voice daemon
// ============================================================================

/// High-level state of the ChatGPT Voice session displayed in `oscar-watch`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum ChatState {
    #[default]
    Idle = 0,
    RequestingCode = 1,
    WaitingForUser = 2,
    Connecting = 3,
    Listening = 4,
    Thinking = 5,
    Speaking = 6,
    Error = 7,
}

impl ChatState {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Idle),
            1 => Some(Self::RequestingCode),
            2 => Some(Self::WaitingForUser),
            3 => Some(Self::Connecting),
            4 => Some(Self::Listening),
            5 => Some(Self::Thinking),
            6 => Some(Self::Speaking),
            7 => Some(Self::Error),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::RequestingCode => "Requesting Code",
            Self::WaitingForUser => "Enter Code",
            Self::Connecting => "Connecting",
            Self::Listening => "Listening",
            Self::Thinking => "Thinking",
            Self::Speaking => "Speaking",
            Self::Error => "Error",
        }
    }
}

/// Active audio output/input route for ChatGPT Voice on the watch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum AudioRoute {
    /// On-watch DMIC0 microphone + NXP TFA9897 speaker.
    #[default]
    Watch = 0,
    /// Bluetooth HFP/SCO headset.
    BtHeadset = 1,
}

impl AudioRoute {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Watch),
            1 => Some(Self::BtHeadset),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Watch => "Watch",
            Self::BtHeadset => "BT Headset",
        }
    }
}

/// Request from `oscar-watch` UI to the ChatGPT Voice service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatRequest {
    GetStatus,
    StartLogin,
    CancelLogin,
    StartVoice,
    StopVoice,
    SetAudioRoute(AudioRoute),
    SignOut,
}

impl ChatRequest {
    pub fn encode(self) -> [u8; CHAT_REQ_BYTES] {
        let mut out = [0u8; CHAT_REQ_BYTES];
        out[0..4].copy_from_slice(&CHAT_MAGIC.to_le_bytes());
        match self {
            Self::GetStatus => out[4] = 1,
            Self::StartLogin => out[4] = 2,
            Self::CancelLogin => out[4] = 3,
            Self::StartVoice => out[4] = 4,
            Self::StopVoice => out[4] = 5,
            Self::SetAudioRoute(route) => {
                out[4] = 6;
                out[5] = route as u8;
            }
            Self::SignOut => out[4] = 7,
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < CHAT_REQ_BYTES {
            return None;
        }
        if u32::from_le_bytes(bytes[0..4].try_into().ok()?) != CHAT_MAGIC {
            return None;
        }
        match bytes[4] {
            1 => Some(Self::GetStatus),
            2 => Some(Self::StartLogin),
            3 => Some(Self::CancelLogin),
            4 => Some(Self::StartVoice),
            5 => Some(Self::StopVoice),
            6 => Some(Self::SetAudioRoute(AudioRoute::from_u8(bytes[5])?)),
            7 => Some(Self::SignOut),
            _ => None,
        }
    }
}

/// Fixed-size status snapshot sent to `oscar-watch` (128 bytes on wire, zero heap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChatStatus {
    pub state: ChatState,
    pub audio_route: AudioRoute,
    pub logged_in: bool,
    pub user_code_len: u8,
    pub user_code: [u8; 16],
    pub preview_len: u8,
    pub preview: [u8; 96],
}

impl Default for ChatStatus {
    fn default() -> Self {
        Self {
            state: ChatState::Idle,
            audio_route: AudioRoute::Watch,
            logged_in: false,
            user_code_len: 0,
            user_code: [0u8; 16],
            preview_len: 0,
            preview: [0u8; 96],
        }
    }
}

fn copy_utf8_truncated(dst: &mut [u8], src: &str) -> u8 {
    dst.fill(0);
    let mut end = src.len().min(dst.len());
    while end > 0 && !src.is_char_boundary(end) {
        end -= 1;
    }
    dst[..end].copy_from_slice(&src.as_bytes()[..end]);
    end as u8
}

impl ChatStatus {
    /// Device-login one-time user code (e.g. `"ABCD-EFGH"`), empty when idle.
    pub fn user_code_str(&self) -> &str {
        let len = (self.user_code_len as usize).min(self.user_code.len());
        core::str::from_utf8(&self.user_code[..len]).unwrap_or("")
    }

    /// Set the device-login user code (UTF-8 char-boundary truncated to 16 bytes).
    pub fn set_user_code(&mut self, code: &str) {
        self.user_code_len = copy_utf8_truncated(&mut self.user_code, code);
    }

    /// Short transcript or error preview for the watch face (up to 96 UTF-8 bytes).
    pub fn preview_str(&self) -> &str {
        let len = (self.preview_len as usize).min(self.preview.len());
        core::str::from_utf8(&self.preview[..len]).unwrap_or("")
    }

    /// Set the transcript or error preview (UTF-8 char-boundary truncated to 96 bytes).
    pub fn set_preview(&mut self, text: &str) {
        self.preview_len = copy_utf8_truncated(&mut self.preview, text);
    }

    /// Encode to a fixed 128-byte wire packet.
    pub fn encode(&self) -> [u8; CHAT_STATUS_BYTES] {
        let mut out = [0u8; CHAT_STATUS_BYTES];
        out[0..4].copy_from_slice(&CHAT_MAGIC.to_le_bytes());
        out[4] = self.state as u8;
        out[5] = self.audio_route as u8;
        out[6] = u8::from(self.logged_in);
        let code_len = (self.user_code_len as usize).min(16);
        out[7] = code_len as u8;
        out[8..8 + code_len].copy_from_slice(&self.user_code[..code_len]);
        let prev_len = (self.preview_len as usize).min(96);
        out[24] = prev_len as u8;
        out[25..25 + prev_len].copy_from_slice(&self.preview[..prev_len]);
        out
    }

    /// Decode from a 128-byte wire packet (validates UTF-8 strings).
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < CHAT_STATUS_BYTES {
            return None;
        }
        if u32::from_le_bytes(bytes[0..4].try_into().ok()?) != CHAT_MAGIC {
            return None;
        }
        let state = ChatState::from_u8(bytes[4])?;
        let audio_route = AudioRoute::from_u8(bytes[5])?;
        let logged_in = (bytes[6] & 1) != 0;
        let code_len = bytes[7] as usize;
        let prev_len = bytes[24] as usize;
        if code_len > 16 || prev_len > 96 {
            return None;
        }
        core::str::from_utf8(&bytes[8..8 + code_len]).ok()?;
        core::str::from_utf8(&bytes[25..25 + prev_len]).ok()?;

        let mut user_code = [0u8; 16];
        user_code[..code_len].copy_from_slice(&bytes[8..8 + code_len]);
        let mut preview = [0u8; 96];
        preview[..prev_len].copy_from_slice(&bytes[25..25 + prev_len]);

        Some(Self {
            state,
            audio_route,
            logged_in,
            user_code_len: code_len as u8,
            user_code,
            preview_len: prev_len as u8,
            preview,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn device_code_request_and_response_parsing() {
        let req = build_usercode_request(OPENAI_CLIENT_ID);
        assert_eq!(req.method, "POST");
        assert_eq!(req.host, "auth.openai.com");
        assert_eq!(req.path, "/api/accounts/deviceauth/usercode");
        assert_eq!(req.content_type, "application/json");
        assert_eq!(
            req.body,
            r#"{"client_id":"app_EMoamEEZ73f0CkXaXp7hrann"}"#
        );

        // OpenAI returns interval as a quoted string ("5")
        let dc = parse_device_code_response(
            200,
            r#"{"device_auth_id":"da_12345","user_code":"WXYZ-1234","interval":"5"}"#,
        )
        .unwrap();
        assert_eq!(dc.device_auth_id, "da_12345");
        assert_eq!(dc.user_code, "WXYZ-1234");
        assert_eq!(dc.interval_secs, 5);
        assert_eq!(dc.verification_url, DEVICE_VERIFICATION_URL);

        // Alias "usercode" + numeric interval
        let dc2 = parse_device_code_response(
            200,
            r#"{"device_auth_id":"da_99","usercode":"ABCD-5678","interval":7}"#,
        )
        .unwrap();
        assert_eq!(dc2.user_code, "ABCD-5678");
        assert_eq!(dc2.interval_secs, 7);

        // 404 maps to DeviceCodeNotEnabled
        assert_eq!(
            parse_device_code_response(404, ""),
            Err(VoiceError::DeviceCodeNotEnabled)
        );
    }

    #[test]
    fn poll_token_pending_and_authorized() {
        let req = build_poll_token_request("da_123", "WXYZ-1234");
        assert_eq!(req.path, "/api/accounts/deviceauth/token");
        assert_eq!(
            req.body,
            r#"{"device_auth_id":"da_123","user_code":"WXYZ-1234"}"#
        );

        assert_eq!(
            parse_poll_token_response(403, r#"{"error":"pending"}"#).unwrap(),
            PollResult::Pending
        );
        assert_eq!(
            parse_poll_token_response(404, "").unwrap(),
            PollResult::Pending
        );

        let auth = parse_poll_token_response(
            200,
            r#"{"authorization_code":"ac_secret","code_challenge":"cc","code_verifier":"cv_secret"}"#,
        )
        .unwrap();
        assert_eq!(
            auth,
            PollResult::Authorized {
                authorization_code: String::from("ac_secret"),
                code_verifier: String::from("cv_secret"),
            }
        );

        assert_eq!(
            parse_poll_token_response(500, ""),
            Err(VoiceError::HttpStatus(500))
        );
    }

    #[test]
    fn oauth_code_and_api_key_token_exchange_form_encoding() {
        let oauth_req = build_device_oauth_token_request("code+1/2=", "verif_xyz");
        assert_eq!(oauth_req.path, "/oauth/token");
        assert_eq!(oauth_req.content_type, "application/x-www-form-urlencoded");
        assert_eq!(
            oauth_req.body,
            "grant_type=authorization_code\
             &code=code%2B1%2F2%3D\
             &redirect_uri=https%3A%2F%2Fauth.openai.com%2Fdeviceauth%2Fcallback\
             &client_id=app_EMoamEEZ73f0CkXaXp7hrann\
             &code_verifier=verif_xyz"
        );

        let tokens = parse_oauth_tokens_response(
            200,
            r#"{"id_token":"eyJ.id.tok","access_token":"eyJ.acc.tok","refresh_token":"rt_123"}"#,
        )
        .unwrap();
        assert_eq!(tokens.id_token, "eyJ.id.tok");
        assert_eq!(tokens.access_token, "eyJ.acc.tok");
        assert_eq!(tokens.refresh_token, "rt_123");

        // Exact RFC 8693 token exchange matching codex_server.rs obtain_api_key()
        let ex_req = build_api_key_exchange_request(OPENAI_CLIENT_ID, "eyJ.id+tok/1=");
        assert_eq!(ex_req.path, "/oauth/token");
        assert_eq!(ex_req.content_type, "application/x-www-form-urlencoded");
        assert_eq!(
            ex_req.body,
            "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Atoken-exchange\
             &client_id=app_EMoamEEZ73f0CkXaXp7hrann\
             &requested_token=openai-api-key\
             &subject_token=eyJ.id%2Btok%2F1%3D\
             &subject_token_type=urn%3Aietf%3Aparams%3Aoauth%3Atoken-type%3Aid_token"
        );

        let api_key =
            parse_api_key_exchange_response(200, r#"{"access_token":"sk-proj-watch-123"}"#)
                .unwrap();
        assert_eq!(api_key, "sk-proj-watch-123");
    }

    #[test]
    fn realtime_encoders_produce_valid_json() {
        let su = session_update_json("alloy");
        let parsed = JsonParser::parse(&su).unwrap();
        assert_eq!(parsed.get_str("type"), Some("session.update"));
        let sess = parsed.get("session").unwrap();
        assert_eq!(sess.get_str("type"), Some("realtime"));
        let audio = sess.get("audio").unwrap();
        let inp = audio.get("input").unwrap();
        assert_eq!(inp.get("format").unwrap().get_str("type"), Some("audio/pcm"));
        assert_eq!(
            inp.get("transcription").unwrap().get_str("model"),
            Some("gpt-4o-mini-transcribe")
        );
        let out = audio.get("output").unwrap();
        assert_eq!(out.get("format").unwrap().get_str("type"), Some("audio/pcm"));
        assert_eq!(out.get_str("voice"), Some("alloy"));
        assert_eq!(
            inp.get("turn_detection").unwrap().get_str("type"),
            Some("server_vad")
        );

        let pcm = [0x01u8, 0x02, 0xFF, 0x7F];
        let append = input_audio_append_json(&pcm);
        let parsed_append = JsonParser::parse(&append).unwrap();
        assert_eq!(parsed_append.get_str("type"), Some("input_audio_buffer.append"));
        let decoded = base64_decode(parsed_append.get_str("audio").unwrap()).unwrap();
        assert_eq!(decoded, pcm);

        assert_eq!(
            JsonParser::parse(&input_audio_commit_json())
                .unwrap()
                .get_str("type"),
            Some("input_audio_buffer.commit")
        );
        assert_eq!(
            JsonParser::parse(&response_create_json())
                .unwrap()
                .get_str("type"),
            Some("response.create")
        );

        let su_pcmu = session_update_pcmu_json_with_instructions("alloy", Some("Brief."));
        let parsed_pcmu = JsonParser::parse(&su_pcmu).unwrap();
        let audio_p = parsed_pcmu.get("session").unwrap().get("audio").unwrap();
        assert_eq!(
            audio_p.get("input").unwrap().get("format").unwrap().get_str("type"),
            Some("audio/pcmu")
        );
        assert_eq!(
            audio_p.get("output").unwrap().get("format").unwrap().get_str("type"),
            Some("audio/pcmu")
        );
    }

    #[test]
    fn ulaw_codec_and_pcmu_realtime_event_roundtrip() {
        for &s in &[0i16, 128, -128, 1024, -1024, 8192, -8192, 24000, -24000] {
            let u = pcm16_to_ulaw(s);
            let back = ulaw_to_pcm16(u);
            let tol = (s.abs() / 16).max(64);
            assert!(
                (back as i32 - s as i32).abs() <= tol as i32,
                "ulaw roundtrip mismatch for {s}: u={u:#x} back={back}"
            );
        }
        let pcm16 = [1000i16, 1000, -2000, -2000, 8000, 8000];
        let msg = input_audio_append_ulaw_from_16k(&pcm16);
        let parsed = JsonParser::parse(&msg).unwrap();
        let raw_ulaw = base64_decode(parsed.get_str("audio").unwrap()).unwrap();
        assert_eq!(raw_ulaw.len(), 3);
        let ev_json = format!(
            "{{\"type\":\"response.output_audio.delta\",\"delta\":\"{}\"}}",
            base64_encode(&raw_ulaw)
        );
        let ev = parse_realtime_event_with_format(&ev_json, true).unwrap();
        let RealtimeEvent::AudioDelta(samples_8k) = ev else {
            panic!("expected AudioDelta");
        };
        assert_eq!(samples_8k.len(), 3);
        let mut up = Vec::new();
        upsample_8k_to_16k(&samples_8k, &mut up);
        assert_eq!(up.len(), 6);
    }

    #[test]
    fn realtime_event_parsing_including_audio_delta_and_escapes() {
        assert_eq!(
            parse_realtime_event(r#"{"type":"session.created","session":{"id":"sess_1"}}"#).unwrap(),
            RealtimeEvent::SessionCreated
        );
        assert_eq!(
            parse_realtime_event(r#"{"type":"session.updated","session":{"type":"realtime"}}"#).unwrap(),
            RealtimeEvent::SessionUpdated
        );
        assert_eq!(
            parse_realtime_event(r#"{"type":"input_audio_buffer.speech_started"}"#).unwrap(),
            RealtimeEvent::SpeechStarted
        );
        assert_eq!(
            parse_realtime_event(r#"{"type":"input_audio_buffer.speech_stopped"}"#).unwrap(),
            RealtimeEvent::SpeechStopped
        );

        // response.audio.delta with Base64-encoded PCM16 little-endian samples
        let expected_samples: [i16; 4] = [0, 1024, -2048, i16::MAX];
        let mut raw = Vec::new();
        for s in expected_samples {
            raw.extend_from_slice(&s.to_le_bytes());
        }
        let delta_json = format!(
            r#"{{"type":"response.audio.delta","response_id":"r1","delta":"{}"}}"#,
            base64_encode(&raw)
        );
        assert_eq!(
            parse_realtime_event(&delta_json).unwrap(),
            RealtimeEvent::AudioDelta(expected_samples.to_vec())
        );

        // Escaped quotes, newlines, and UTF-16 surrogate pair emoji
        assert_eq!(
            parse_realtime_event(
                r#"{"type":"response.audio_transcript.delta","delta":"Hi \"watch\"\n\uD83D\uDE00"}"#
            )
            .unwrap(),
            RealtimeEvent::TranscriptDelta(String::from("Hi \"watch\"\n\u{1F600}"))
        );

        assert_eq!(
            parse_realtime_event(
                r#"{"type":"conversation.item.input_audio_transcription.completed","transcript":"What time is it?"}"#
            )
            .unwrap(),
            RealtimeEvent::UserTranscript(String::from("What time is it?"))
        );

        assert_eq!(
            parse_realtime_event(r#"{"type":"response.done","response":{"status":"completed"}}"#)
                .unwrap(),
            RealtimeEvent::ResponseDone
        );

        assert_eq!(
            parse_realtime_event(
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"bad api key"}}"#
            )
            .unwrap(),
            RealtimeEvent::Error(String::from("bad api key"))
        );

        assert_eq!(
            parse_realtime_event(r#"{"type":"rate_limits.updated","rate_limits":[]}"#).unwrap(),
            RealtimeEvent::Other(String::from("rate_limits.updated"))
        );
    }

    #[test]
    fn resample_16k_and_24k_exact_ratios_and_signals() {
        // Linear ramp: 16 kHz step 300 -> 24 kHz step 200 (exact linear interpolation)
        let ramp_16k = [0i16, 300, 600, 900, 1200, 1500];
        let mut up = Vec::new();
        resample_16k_to_24k(&ramp_16k, &mut up);
        assert_eq!(up.len(), 9);
        assert_eq!(up, vec![0, 200, 400, 600, 800, 1000, 1200, 1400, 1500]);

        // Downsample 24 kHz ramp (step 200) -> 16 kHz (step 300)
        let ramp_24k = [0i16, 200, 400, 600, 800, 1000, 1200, 1400, 1600];
        let mut down = Vec::new();
        resample_24k_to_16k(&ramp_24k, &mut down);
        assert_eq!(down.len(), 6);
        assert_eq!(down, vec![0, 300, 600, 900, 1200, 1500]);

        // DC & extreme saturation bounds (-32768, 32767) never overflow
        for dc in [i16::MIN, -12345, 0, 12345, i16::MAX] {
            let src16 = vec![dc; 160]; // 10 ms @ 16 kHz
            let mut out24 = Vec::new();
            resample_16k_to_24k(&src16, &mut out24);
            assert_eq!(out24.len(), 240); // 10 ms @ 24 kHz
            assert!(out24.iter().all(|&s| s == dc));

            let mut out16 = Vec::new();
            resample_24k_to_16k(&out24, &mut out16);
            assert_eq!(out16.len(), 160);
            assert!(out16.iter().all(|&s| s == dc));
        }

        // Odd / non-multiple lengths handled safely without panic
        let mut odd_up = Vec::new();
        resample_16k_to_24k(&[100], &mut odd_up);
        assert_eq!(odd_up, vec![100]);

        let mut odd_down = Vec::new();
        resample_24k_to_16k(&[100, 200], &mut odd_down);
        assert_eq!(odd_down, vec![100]);
    }

    #[test]
    fn ipc_chat_request_and_status_roundtrip() {
        for req in [
            ChatRequest::GetStatus,
            ChatRequest::StartLogin,
            ChatRequest::CancelLogin,
            ChatRequest::StartVoice,
            ChatRequest::StopVoice,
            ChatRequest::SetAudioRoute(AudioRoute::Watch),
            ChatRequest::SetAudioRoute(AudioRoute::BtHeadset),
            ChatRequest::SignOut,
        ] {
            assert_eq!(ChatRequest::decode(&req.encode()), Some(req));
        }
        assert_eq!(ChatRequest::decode(&[0; 4]), None);

        let mut st = ChatStatus {
            state: ChatState::WaitingForUser,
            audio_route: AudioRoute::BtHeadset,
            logged_in: false,
            ..ChatStatus::default()
        };
        st.set_user_code("WXYZ-1234");
        st.set_preview("Go to auth.openai.com/codex/device");
        let enc = st.encode();
        let dec = ChatStatus::decode(&enc).unwrap();
        assert_eq!(dec, st);
        assert_eq!(dec.user_code_str(), "WXYZ-1234");
        assert_eq!(dec.preview_str(), "Go to auth.openai.com/codex/device");

        // UTF-8 multi-byte truncation safety (never splits a code point)
        let long_utf8 = "😀".repeat(30); // 120 bytes > 96-byte preview buffer
        st.set_preview(&long_utf8);
        assert_eq!(st.preview_str().len(), 96);
        assert_eq!(st.preview_str().chars().count(), 24);
        assert_eq!(ChatStatus::decode(&st.encode()), Some(st));
    }
}
