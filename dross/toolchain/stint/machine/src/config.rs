//! Private machine configuration and explicitly narrowed per-task service grants.
use dross_rt::{
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    protocol::{
        directory::{Client, ENDPOINT_RIGHTS, Rule},
        filesystem::{Directory, FileError, open_flags},
        schema::{PROTOCOL_FILES, PROTOCOL_NETWORK, PROTOCOL_RESOLVER},
    },
};
use std::os::dross::process::CommandExt;
use std::{
    cell::RefCell,
    io::{self, BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Child, Command},
};

fn other(e: impl std::fmt::Debug) -> io::Error {
    io::Error::other(format!("{e:?}"))
}
fn file_error(e: FileError) -> io::Error {
    if matches!(e, FileError::NotFound) {
        io::ErrorKind::NotFound.into()
    } else {
        other(e)
    }
}
// Only the machine event loop consumes this RPC connection. Child I/O threads never receive it.
thread_local! {
    static PROVIDER_KEY: RefCell<Option<String>> = const { RefCell::new(None) };
    static SERVICES: RefCell<Option<Client>> = {
        let raw = dross_host::take_bootstrap().and_then(|b| {
            PROVIDER_KEY.with_borrow_mut(|key| *key = b.value("provider-key").map(str::to_owned));
            b.handle("services")
        });
        RefCell::new(raw.map(|h| Client::new(unsafe { OwnedHandle::from_raw(h) })))
    };
}
fn services<T>(f: impl FnOnce(&mut Client) -> io::Result<T>) -> io::Result<T> {
    SERVICES.with_borrow_mut(|client| f(client.as_mut().ok_or(io::ErrorKind::PermissionDenied)?))
}
fn deadline() -> Deadline {
    Deadline::from_now(Duration::from_secs(30))
}
fn root() -> io::Result<Directory> {
    let endpoint = services(|c| {
        c.connect("files", PROTOCOL_FILES, ENDPOINT_RIGHTS, deadline())
            .map(|conn| conn.endpoint)
            .map_err(other)
    })?;
    Directory::new(endpoint).map_err(file_error)
}
pub fn read(name: &str) -> io::Result<Vec<u8>> {
    root()?
        .open(name, open_flags::READ, deadline())
        .map_err(file_error)?
        .read_to_end(1024 * 1024, deadline())
        .map_err(file_error)
}
pub fn write_secret(name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut directory = root()?;
    let temp = format!("{name}.tmp");
    let mut file = directory
        .open(
            &temp,
            open_flags::CREATE | open_flags::WRITE | open_flags::TRUNCATE,
            deadline(),
        )
        .map_err(file_error)?;
    file.set_permissions(0o600, deadline())
        .map_err(file_error)?;
    file.write_all(0, bytes, deadline()).map_err(file_error)?;
    file.sync(deadline()).map_err(file_error)?;
    drop(file);
    directory
        .rename(&temp, name, deadline())
        .map_err(file_error)?;
    directory.sync(deadline()).map_err(file_error)
}
pub fn spawn_stint(cmd: &mut Command) -> io::Result<Child> {
    let (tcp, dns, view) = services(|c| {
        let rules = [
            ("net/connect", PROTOCOL_NETWORK),
            ("net/resolve", PROTOCOL_RESOLVER),
        ]
        .map(|(name, protocol)| Rule {
            name: name.into(),
            protocol,
            rights: ENDPOINT_RIGHTS,
        });
        let view = c.delegate(&rules, deadline()).map_err(other)?;
        let tcp = c
            .connect("net/connect", PROTOCOL_NETWORK, ENDPOINT_RIGHTS, deadline())
            .map_err(other)?
            .endpoint;
        let dns = c
            .connect(
                "net/resolve",
                PROTOCOL_RESOLVER,
                ENDPOINT_RIGHTS,
                deadline(),
            )
            .map_err(other)?
            .endpoint;
        Ok((
            tcp,
            dns,
            view.into_endpoint().ok_or(io::ErrorKind::BrokenPipe)?,
        ))
    })?;
    // Fresh single-client RPC endpoints. The view has no access to machine credentials.
    unsafe {
        cmd.spawn_with_network(
            Some(tcp.into_raw().0),
            Some(dns.into_raw().0),
            Some(view.into_raw().0),
        )
    }
}

/// Request a fresh grant using the worker's private bootstrap authority.
pub fn provider_request(mut request: serde_json::Value) -> io::Result<Option<serde_json::Value>> {
    SERVICES.with(|_| {});
    let Some(key) = PROVIDER_KEY.with_borrow(Clone::clone) else {
        return Ok(None);
    };
    request["key"] = key.into();
    let timeout = std::time::Duration::from_secs(8);
    let mut socket = TcpStream::connect_timeout(&"10.0.2.253:8042".parse().unwrap(), timeout)?;
    socket.set_read_timeout(Some(timeout))?;
    socket.set_write_timeout(Some(timeout))?;
    let mut bytes = serde_json::to_vec(&request)?;
    bytes.push(b'\n');
    socket.write_all(&bytes)?;
    let mut line = Vec::new();
    BufReader::new(socket)
        .take(1024 * 1024)
        .read_until(b'\n', &mut line)?;
    let mut reply: serde_json::Value = serde_json::from_slice(&line)?;
    if reply["ok"].is_null() {
        return Err(io::Error::other(
            "Host provider could not supply this model or its credentials",
        ));
    }
    Ok(Some(reply["ok"].take()))
}
