//! The servers this client has a key for, besides the one it was started with: PARITY.md section 4.1. There's no browser
//! here to sign in with, so a key is pasted (L1), and kept as the boot key is, in a file only this program's grant reaches
//! (L2). Nothing here uses the UI.
use alloc::{boxed::Box, string::{String, ToString}, vec::Vec};
use crate::store::Disk;
use serde_json::{Value, json};

const FILE: &str = "servers.json";
const MAX_FILE: usize = 64 << 10;

/// A server's address as the user knows it, and as the network thread needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    /// `https://HOST`, with `:PORT` if it isn't the usual one.
    pub origin: String,
    /// `HOST:PORT`.
    pub host_port: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddressError {
    NotHttps,
    /// There's more than the address: this is the address.
    OnlyAddress(String),
}

/// What's typed as a server. A key is only ever sent over HTTPS, to the origin itself.
pub fn parse_address(text: &str) -> Result<Address, AddressError> {
    let text = text.trim();
    let rest = match text.get(..8) {
        Some(scheme) if scheme.eq_ignore_ascii_case("https://") => &text[8..],
        _ => return Err(AddressError::NotHttps),
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, extra) = rest.split_at(end);
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().ok().filter(|port| *port != 0).ok_or(AddressError::NotHttps)?),
        None => (authority, 443),
    };
    if host.is_empty() || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.') {
        return Err(AddressError::NotHttps);
    }
    let host = host.to_ascii_lowercase();
    let origin = if port == 443 { format!("https://{host}") } else { format!("https://{host}:{port}") };
    if !extra.is_empty() && extra != "/" {
        return Err(AddressError::OnlyAddress(origin));
    }
    Ok(Address { origin, host_port: format!("{host}:{port}") })
}

/// Whether what's pasted could be a key. It goes into a request's header as it is.
pub fn key_is_whole(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b';' | b',' | b'"' | b'\\'))
}

/// The origin of a server the program was started with, from `HOST:PORT` and whether it uses TLS.
pub fn boot_origin(host_port: &str, tls: bool) -> String {
    let (scheme, usual) = if tls { ("https", ":443") } else { ("http", ":80") };
    format!("{scheme}://{}", host_port.strip_suffix(usual).unwrap_or(host_port))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    pub origin: String,
    pub host_port: String,
    pub key: String,
}

pub struct ServerList {
    disk: Option<Box<dyn Disk>>,
    saved: Vec<Server>,
    /// The saved server in use, by its origin. `None` is the one the program was started with.
    current: Option<String>,
}

impl ServerList {
    pub fn in_memory() -> Self {
        Self { disk: None, saved: Vec::new(), current: None }
    }

    /// Reads what's on the disk. A file that's missing or corrupt counts as empty.
    pub fn open(mut disk: Box<dyn Disk>) -> Self {
        let value: Value = disk.read(FILE, MAX_FILE).and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or(Value::Null);
        let saved: Vec<Server> = value
            .get("servers")
            .and_then(Value::as_array)
            .map_or(Vec::new(), |servers| servers.iter().filter_map(Self::read_server).collect());
        let current = value.get("current").and_then(Value::as_str).filter(|origin| saved.iter().any(|server| server.origin == *origin)).map(str::to_string);
        Self { disk: Some(disk), saved, current }
    }

    /// One of the file's rows, if it still makes sense.
    fn read_server(value: &Value) -> Option<Server> {
        let address = parse_address(value.get("origin")?.as_str()?).ok()?;
        let key = value.get("key")?.as_str()?;
        key_is_whole(key).then(|| Server { origin: address.origin, host_port: address.host_port, key: key.to_string() })
    }

    fn save(&mut self) {
        let servers: Vec<Value> = self.saved.iter().map(|server| json!({"origin": server.origin, "key": server.key})).collect();
        let bytes = json!({"current": self.current, "servers": servers}).to_string().into_bytes();
        if let Some(disk) = &mut self.disk
            && bytes.len() <= MAX_FILE
        {
            disk.write(FILE, bytes);
        }
    }

    pub fn saved(&self) -> &[Server] {
        &self.saved
    }

    /// The server to use, if it isn't the one the program was started with.
    pub fn current(&self) -> Option<&Server> {
        let origin = self.current.as_ref()?;
        self.saved.iter().find(|server| server.origin == *origin)
    }

    /// Keeps a key, the only one for its server, and makes that the server in use.
    pub fn add(&mut self, server: Server) {
        self.current = Some(server.origin.clone());
        self.saved.retain(|other| other.origin != server.origin);
        self.saved.push(server);
        self.save();
    }

    /// Makes this the server in use: a saved one, or with `None` the one the program was started with.
    pub fn select(&mut self, origin: Option<&str>) {
        self.current = origin.map(str::to_string);
        self.save();
    }

    /// Forgets a server and its key. If it was in use, the one the program was started with is next.
    pub fn remove(&mut self, origin: &str) {
        self.saved.retain(|server| server.origin != origin);
        if self.current.as_deref() == Some(origin) {
            self.current = None;
        }
        self.save();
    }

    /// Returns once what was written has reached the disk, as far as it's going to.
    pub fn finish(&mut self) {
        if let Some(disk) = &mut self.disk {
            disk.finish();
        }
    }
}
