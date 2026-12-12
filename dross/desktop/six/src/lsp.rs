//! Talking to a language server over its pipes: JSON-RPC with `Content-Length` frames. What comes back is someone else's program's
//! output, so nothing here trusts it: depth is bounded and anything malformed is dropped. Only diagnostics are used so far.
use alloc::{boxed::Box, format, string::String, vec::Vec};

const MOST_DEPTH: usize = 64;
/// A message can't be more than this. A server that says so has gone wrong. Less on a 32-bit machine, which may have
/// 112 MB in all.
#[cfg(target_pointer_width = "64")]
const MOST_MESSAGE: usize = 128 << 20;
#[cfg(target_pointer_width = "32")]
const MOST_MESSAGE: usize = 8 << 20;

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(i64),
    Text(String),
    List(Vec<Json>),
    Map(Vec<(String, Json)>),
}

impl Json {
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Map(entries) => entries.iter().find(|(name, _)| name == key).map(|(_, value)| value),
            _ => None,
        }
    }
    pub fn text(&self) -> Option<&str> {
        match self {
            Json::Text(text) => Some(text),
            _ => None,
        }
    }
    pub fn number(&self) -> Option<i64> {
        match self {
            Json::Number(number) => Some(*number),
            _ => None,
        }
    }
    pub fn list(&self) -> &[Json] {
        match self {
            Json::List(list) => list,
            _ => &[],
        }
    }
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn skip_white(&mut self) {
        while matches!(self.bytes.get(self.at), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.at += 1;
        }
    }
    fn literal(&mut self, word: &[u8], value: Json) -> Option<Json> {
        if self.bytes[self.at..].starts_with(word) {
            self.at += word.len();
            Some(value)
        } else {
            None
        }
    }
    fn value(&mut self, depth: usize) -> Option<Json> {
        if depth > MOST_DEPTH {
            return None;
        }
        self.skip_white();
        match self.bytes.get(self.at)? {
            b'n' => self.literal(b"null", Json::Null),
            b't' => self.literal(b"true", Json::Bool(true)),
            b'f' => self.literal(b"false", Json::Bool(false)),
            b'"' => self.string().map(Json::Text),
            b'[' => {
                self.at += 1;
                let mut list = Vec::new();
                loop {
                    self.skip_white();
                    if self.bytes.get(self.at) == Some(&b']') {
                        self.at += 1;
                        return Some(Json::List(list));
                    }
                    list.push(self.value(depth + 1)?);
                    self.skip_white();
                    match self.bytes.get(self.at)? {
                        b',' => self.at += 1,
                        b']' => {}
                        _ => return None,
                    }
                }
            }
            b'{' => {
                self.at += 1;
                let mut entries = Vec::new();
                loop {
                    self.skip_white();
                    if self.bytes.get(self.at) == Some(&b'}') {
                        self.at += 1;
                        return Some(Json::Map(entries));
                    }
                    let key = self.string()?;
                    self.skip_white();
                    if self.bytes.get(self.at) != Some(&b':') {
                        return None;
                    }
                    self.at += 1;
                    entries.push((key, self.value(depth + 1)?));
                    self.skip_white();
                    match self.bytes.get(self.at)? {
                        b',' => self.at += 1,
                        b'}' => {}
                        _ => return None,
                    }
                }
            }
            _ => self.number(),
        }
    }
    fn number(&mut self) -> Option<Json> {
        let start = self.at;
        while matches!(self.bytes.get(self.at), Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')) {
            self.at += 1;
        }
        let text = core::str::from_utf8(&self.bytes[start..self.at]).ok()?;
        // Only whole numbers are looked at: others come out as their integer part.
        let whole = text.split(['.', 'e', 'E']).next()?;
        Some(Json::Number(whole.parse().ok()?))
    }
    fn string(&mut self) -> Option<String> {
        if self.bytes.get(self.at) != Some(&b'"') {
            return None;
        }
        self.at += 1;
        let mut out = Vec::new();
        loop {
            let byte = *self.bytes.get(self.at)?;
            self.at += 1;
            match byte {
                b'"' => return String::from_utf8(out).ok(),
                b'\\' => {
                    let escape = *self.bytes.get(self.at)?;
                    self.at += 1;
                    match escape {
                        b'n' => out.push(b'\n'),
                        b't' => out.push(b'\t'),
                        b'r' => out.push(b'\r'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'u' => {
                            let mut unit = self.hex4()?;
                            // A pair of surrogates makes one scalar.
                            if (0xd800..0xdc00).contains(&unit) && self.bytes[self.at..].starts_with(b"\\u") {
                                self.at += 2;
                                let low = self.hex4()?;
                                unit = 0x10000 + ((unit - 0xd800) << 10) + (low.wrapping_sub(0xdc00) & 0x3ff);
                            }
                            let c = char::from_u32(unit).unwrap_or('\u{fffd}');
                            let mut one = [0; 4];
                            out.extend_from_slice(c.encode_utf8(&mut one).as_bytes());
                        }
                        other => out.push(other),
                    }
                }
                other => out.push(other),
            }
        }
    }
    fn hex4(&mut self) -> Option<u32> {
        let digits = self.bytes.get(self.at..self.at + 4)?;
        self.at += 4;
        u32::from_str_radix(core::str::from_utf8(digits).ok()?, 16).ok()
    }
}

/// Reads one JSON value.
pub fn parse(bytes: &[u8]) -> Option<Json> {
    let mut parser = Parser { bytes, at: 0 };
    let value = parser.value(0)?;
    parser.skip_white();
    (parser.at == bytes.len()).then_some(value)
}

/// Writes a string as JSON.
pub fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// One thing a server said is wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// From zero.
    pub line: usize,
    /// In what the protocol calls characters, which this asks to be bytes.
    pub col: usize,
    /// 1 is an error, 2 a warning, and so on.
    pub severity: u8,
    pub message: String,
}

/// What's come of what a server sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Heard {
    /// It answered `initialize`.
    Ready,
    /// What's wrong in this file now, by its path.
    Diagnostics { uri: String, diagnostics: Vec<Diagnostic> },
}

/// One language server, as far as its messages go. The program carries them.
#[derive(Default)]
pub struct Client {
    /// How much more of a message too long to hold is still to come.
    skipping: u64,
    incoming: Vec<u8>,
    next_id: i64,
    /// `initialize` has been answered.
    ready: bool,
    /// What's waiting for that, already framed.
    held: Vec<Vec<u8>>,
}

fn frame(body: &str) -> Vec<u8> {
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(body.as_bytes());
    out
}

impl Client {
    pub fn new() -> Self {
        Self::default()
    }

    /// What to send first, for a project at this path.
    pub fn initialize(&mut self, root: &str) -> Vec<u8> {
        self.next_id += 1;
        let uri = quoted(&format!("file://{root}"));
        frame(&format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"method\":\"initialize\",\"params\":{{\"processId\":null,\"rootUri\":{uri},\"capabilities\":{{\"general\":{{\"positionEncodings\":[\"utf-8\"]}},\"textDocument\":{{\"publishDiagnostics\":{{}}}}}}}}}}",
            self.next_id
        ))
    }

    /// Says a file is open, or that its text is now this. Held until the server is ready.
    pub fn document(&mut self, uri: &str, version: u64, text: &str, opening: bool) -> Vec<u8> {
        let uri = quoted(uri);
        let text = quoted(text);
        let body = if opening {
            format!("{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":{uri},\"languageId\":\"rust\",\"version\":{version},\"text\":{text}}}}}}}")
        } else {
            format!("{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didChange\",\"params\":{{\"textDocument\":{{\"uri\":{uri},\"version\":{version}}},\"contentChanges\":[{{\"text\":{text}}}]}}}}")
        };
        let framed = frame(&body);
        if self.ready {
            framed
        } else {
            self.held.push(framed);
            Vec::new()
        }
    }

    /// Says a file was saved, which is what sets rust-analyzer running `cargo check`. Held until the server is ready.
    pub fn saved(&mut self, uri: &str) -> Vec<u8> {
        let framed = frame(&format!("{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didSave\",\"params\":{{\"textDocument\":{{\"uri\":{}}}}}}}", quoted(uri)));
        if self.ready {
            framed
        } else {
            self.held.push(framed);
            Vec::new()
        }
    }

    /// Bytes from the server. Returns what they amount to, and what to send in reply.
    pub fn feed(&mut self, bytes: &[u8]) -> (Vec<Heard>, Vec<u8>) {
        self.incoming.extend_from_slice(bytes);
        let mut heard = Vec::new();
        let mut reply = Vec::new();
        while let Some(body) = self.next_message() {
            let Some(message) = parse(&body) else { continue };
            if message.get("id").is_some() && message.get("result").is_some() && !self.ready {
                self.ready = true;
                reply.extend_from_slice(&frame("{\"jsonrpc\":\"2.0\",\"method\":\"initialized\",\"params\":{}}"));
                for held in core::mem::take(&mut self.held) {
                    reply.extend_from_slice(&held);
                }
                heard.push(Heard::Ready);
                continue;
            }
            // A server asking for something it doesn't need an answer to go on: each gets one, of nothing.
            if message.get("method").is_some()
                && let Some(id) = message.get("id")
            {
                let id = match (id.number(), id.text()) {
                    (Some(number), _) => format!("{number}"),
                    (_, Some(text)) => quoted(text),
                    _ => String::from("null"),
                };
                reply.extend_from_slice(&frame(&format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":null}}")));
                continue;
            }
            if message.get("method").and_then(Json::text) == Some("textDocument/publishDiagnostics")
                && let Some(params) = message.get("params")
                && let Some(uri) = params.get("uri").and_then(Json::text)
            {
                let mut diagnostics = Vec::new();
                for item in params.get("diagnostics").map_or(&[][..], Json::list) {
                    let start = item.get("range").and_then(|range| range.get("start"));
                    let line = start.and_then(|start| start.get("line")).and_then(Json::number).unwrap_or(0);
                    let col = start.and_then(|start| start.get("character")).and_then(Json::number).unwrap_or(0);
                    let severity = item.get("severity").and_then(Json::number).unwrap_or(1);
                    let message = item.get("message").and_then(Json::text).unwrap_or("");
                    diagnostics.push(Diagnostic { line: line.max(0) as usize, col: col.max(0) as usize, severity: severity.clamp(1, 4) as u8, message: String::from(message) });
                }
                diagnostics.sort_by_key(|diagnostic| (diagnostic.line, diagnostic.col));
                heard.push(Heard::Diagnostics { uri: String::from(uri), diagnostics });
            }
        }
        (heard, reply)
    }

    /// Takes one framed message from what's come in. What isn't a frame is passed over, up to the next that is, and one too long to
    /// hold is let go as it arrives, so that what follows it is still read.
    fn next_message(&mut self) -> Option<Box<[u8]>> {
        if self.skipping > 0 {
            let gone = self.skipping.min(self.incoming.len() as u64) as usize;
            self.incoming.drain(..gone);
            self.skipping -= gone as u64;
        }
        loop {
            let end = memchr::memmem::find(&self.incoming, b"\r\n\r\n")?;
            let head = String::from_utf8_lossy(&self.incoming[..end]).to_ascii_lowercase();
            let length = head.rfind("content-length:").and_then(|at| head[at + 15..].split("\r\n").next()?.trim().parse::<u64>().ok());
            let start = end + 4;
            let Some(length) = length else {
                self.incoming.drain(..start);
                continue;
            };
            // A length counted in u64, so that one past what this machine's addresses reach is passed over too.
            let whole = (start as u64).saturating_add(length);
            if length > MOST_MESSAGE as u64 {
                let gone = whole.min(self.incoming.len() as u64) as usize;
                self.incoming.drain(..gone);
                self.skipping = whole - gone as u64;
                continue;
            }
            let whole = whole as usize;
            if self.incoming.len() < whole {
                return None;
            }
            let body: Box<[u8]> = self.incoming[start..whole].into();
            self.incoming.drain(..whole);
            return Some(body);
        }
    }
}
