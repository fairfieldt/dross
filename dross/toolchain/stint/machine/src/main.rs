//! Authenticated Oscar machine transport for the Webb3 daemon wire protocol.
extern crate dross_c_runtime;
extern crate dross_host;

mod config;
mod tasks;
mod transport;

use rustls::{
    ClientConfig, ClientConnection, RootCertStore, StreamOwned,
    pki_types::{CertificateDer, ServerName, pem::PemObject},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    cell::Cell,
    fmt,
    io::{self, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    process::Command,
    rc::Rc,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use tungstenite::{
    Error as WsError, Message, WebSocket,
    client::{IntoClientRequest, client_with_config},
    http::{HeaderName, HeaderValue, Uri},
    protocol::WebSocketConfig,
};

pub enum Frame {
    Text(Value),
    Binary(Vec<u8>),
}

#[derive(Deserialize)]
struct Settings {
    server: String,
    name: String,
    token: Option<String>,
    ca_file: Option<String>,
}

fn other(e: impl fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

impl Settings {
    fn load() -> io::Result<Self> {
        let settings: Self = serde_json::from_slice(&config::read("machine.json")?)?;
        if settings.name.is_empty()
            || settings.name.len() > 63
            || !settings
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            return Err(other(
                "machine name must contain 1–63 ASCII letters, digits, dots, underscores or hyphens",
            ));
        }
        if let Some(file) = &settings.ca_file {
            if file.is_empty() || file == "." || file == ".." || file.contains(['/', '\0']) {
                return Err(other(
                    "ca_file must name one file in the machine configuration directory",
                ));
            }
        }
        Ok(settings)
    }

    fn endpoint(&self) -> io::Result<Uri> {
        let server = self.server.trim_end_matches('/');
        let websocket = if let Some(host) = server.strip_prefix("https://") {
            format!("wss://{host}")
        } else if let Some(host) = server.strip_prefix("http://") {
            format!("ws://{host}")
        } else {
            server.to_owned()
        };
        let uri: Uri = websocket.parse().map_err(|_| other("invalid server URL"))?;
        if !matches!(uri.scheme_str(), Some("ws" | "wss"))
            || uri.authority().is_none_or(|a| a.as_str().contains('@'))
            || !matches!(uri.path(), "" | "/")
            || uri.query().is_some()
        {
            return Err(other("server must be a WebSocket or HTTP origin"));
        }
        format!("{websocket}/v1/daemon").parse().map_err(other)
    }
}

trait Duplex: Read + Write {}
impl<T: Read + Write> Duplex for T {}
type Socket = WebSocket<Box<dyn Duplex>>;

fn tls(settings: &Settings) -> io::Result<Arc<ClientConfig>> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(name) = &settings.ca_file {
        let bytes = config::read(name)?;
        let mut count = 0;
        for certificate in CertificateDer::pem_slice_iter(&bytes) {
            roots.add(certificate.map_err(other)?).map_err(other)?;
            count += 1;
        }
        if count == 0 {
            return Err(other("no certificate in ca_file"));
        }
    }
    Ok(Arc::new(
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(other)?
            .with_root_certificates(roots)
            .with_no_client_auth(),
    ))
}

fn open(settings: &Settings, token: Option<&str>) -> io::Result<(Socket, Rc<Cell<u64>>)> {
    let endpoint = settings.endpoint()?;
    let encrypted = endpoint.scheme_str() == Some("wss");
    let host = endpoint.host().unwrap().trim_matches(['[', ']']);
    let port = endpoint
        .port_u16()
        .unwrap_or(if encrypted { 443 } else { 80 });
    let mut failure = other("no server address resolved");
    let mut connected = None;
    for address in (host, port).to_socket_addrs()? {
        match TcpStream::connect_timeout(&address, Duration::from_secs(10)) {
            Ok(stream) => {
                connected = Some(stream);
                break;
            }
            Err(e) => failure = e,
        }
    }
    let tcp = connected.ok_or(failure)?;
    tcp.set_nodelay(true)?;
    tcp.set_read_timeout(Some(Duration::from_secs(10)))?;
    tcp.set_write_timeout(Some(Duration::from_secs(15)))?;
    let (tcp, timer) = transport::Transport::new(tcp)?;
    let stream: Box<dyn Duplex> = if encrypted {
        let name = ServerName::try_from(host.to_owned()).map_err(other)?;
        Box::new(StreamOwned::new(
            ClientConnection::new(tls(settings)?, name).map_err(other)?,
            tcp,
        ))
    } else {
        Box::new(tcp)
    };
    let mut request = endpoint.to_string().into_client_request().map_err(other)?;
    if let Some(token) = token {
        let mut value = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| other("invalid machine token"))?;
        value.set_sensitive(true);
        request
            .headers_mut()
            .insert(HeaderName::from_static("authorization"), value);
    } else {
        request
            .headers_mut()
            .insert("x-webb3-enroll", HeaderValue::from_static("1"));
    }
    let limits = WebSocketConfig::default()
        .max_message_size(Some(512 << 20))
        .max_frame_size(Some(512 << 20));
    let (socket, _) = client_with_config(request, stream, Some(limits)).map_err(|e| match e {
        tungstenite::HandshakeError::Failure(WsError::Http(response)) => {
            let state = response
                .headers()
                .get("x-webb3-machine")
                .and_then(|v| v.to_str().ok());
            match state {
                Some("denied") => io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "machine enrollment was denied",
                ),
                Some("pending") => other("machine enrollment is awaiting approval"),
                _ => other(format!(
                    "Webb3 handshake returned HTTP {}",
                    response.status()
                )),
            }
        }
        e => other(e),
    })?;
    Ok((socket, timer))
}

fn read_json(socket: &mut Socket) -> io::Result<Value> {
    loop {
        match socket.read().map_err(other)? {
            Message::Text(text) => return serde_json::from_str(&text).map_err(other),
            Message::Ping(_) => socket.flush().map_err(other)?,
            Message::Pong(_) => {}
            _ => return Err(other("expected a Webb3 JSON frame")),
        }
    }
}

fn machine_token(settings: &Settings) -> io::Result<String> {
    if let Some(token) = &settings.token {
        return Ok(token.clone());
    }
    match config::read("machine-token") {
        Ok(bytes) => {
            return String::from_utf8(bytes).map_err(|_| other("invalid saved machine token"));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut random = [0u8; 32];
    dross_rt::sys::random(&mut random).map_err(|_| other("kernel random source unavailable"))?;
    let token: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let (mut socket, _) = open(settings, None)?;
    let hash = format!("{:x}", Sha256::digest(token.as_bytes()));
    socket.send(Message::Text(json!({"name": settings.name, "os": "dross", "arch": std::env::consts::ARCH, "tokenHash": hash}).to_string().into())).map_err(other)?;
    let answer = read_json(&mut socket)?;
    let url = answer
        .get("url")
        .and_then(Value::as_str)
        .filter(|_| answer["t"] == "code")
        .ok_or_else(|| other("Webb3 refused enrollment"))?;
    config::write_secret("machine-token", token.as_bytes())?;
    println!("Approve the Oscar machine in Webb3: {url}");
    Ok(token)
}

fn connected(
    settings: &Settings,
    token: &str,
    version: &str,
    tasks: &mut tasks::Tasks,
) -> io::Result<()> {
    let (mut socket, timer) = open(settings, Some(token))?;
    let hello = json!({"t":"hello", "v":1, "name":settings.name, "os":"dross",
        "daemonVersion":env!("CARGO_PKG_VERSION"), "harnesses":{"stint":version}});
    socket
        .send(Message::Text(hello.to_string().into()))
        .map_err(other)?;
    let welcome = read_json(&mut socket)?;
    if welcome["t"] != "welcome" || welcome["v"] != 1 {
        return Err(other("unexpected Webb3 welcome"));
    }
    tasks.incoming(&welcome)?;
    println!("Connected Oscar to Webb3 as {}", settings.name);
    timer.set(100);
    let mut last_frame = Instant::now();
    loop {
        for frame in tasks.outgoing()? {
            let message = match frame {
                Frame::Text(value) => Message::Text(value.to_string().into()),
                Frame::Binary(bytes) => Message::Binary(bytes.into()),
            };
            socket.send(message).map_err(other)?;
        }
        match socket.read() {
            Ok(message) => {
                last_frame = Instant::now();
                match message {
                    Message::Text(text) => tasks.incoming(&serde_json::from_str(&text)?)?,
                    Message::Ping(_) => socket.flush().map_err(other)?,
                    Message::Pong(_) => {}
                    Message::Close(_) => return Err(other("Webb3 closed the connection")),
                    _ => return Err(other("unexpected binary server frame")),
                }
            }
            Err(WsError::Io(e))
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                if last_frame.elapsed() > Duration::from_secs(70) {
                    return Err(other("Webb3 heartbeat timed out"));
                }
            }
            Err(e) => return Err(other(e)),
        }
    }
}

fn main() -> io::Result<()> {
    let settings = Settings::load()?;
    let output = Command::new("/bin/stint").arg("--version").output()?;
    if !output.status.success() {
        return Err(other("could not query /bin/stint --version"));
    }
    let version = String::from_utf8(output.stdout).map_err(other)?;
    let mut tasks = tasks::new()?;
    let mut backoff = Duration::from_secs(1);
    loop {
        let start = Instant::now();
        let result = machine_token(&settings)
            .and_then(|token| connected(&settings, &token, version.trim(), &mut tasks));
        tasks.disconnected();
        if let Err(error) = result {
            if error.kind() == io::ErrorKind::PermissionDenied {
                return Err(error);
            }
            eprintln!("Oscar machine connection: {error}");
        }
        if start.elapsed() >= Duration::from_secs(30) {
            backoff = Duration::from_secs(1);
        }
        thread::sleep(backoff);
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
}
