//! How clients reach gpud. On dross each client has a native channel of its own, from the `client` handles in the
//! bootstrap message or from a client's CONNECT, and a buffer crosses as its Memory handle. On Linux (VFIO, the
//! development harness) each client connects to a SOCK_SEQPACKET Unix socket, and a buffer crosses as a file
//! descriptor. Either way a message is one request or one reply (driver/shim/include/gpud_proto.h).
//!
//! Under an init `service` line clients come through a factory instead (`factory` handles, as apple-agxd's): a channel
//! that init keeps open across gpud's runs and that answers only CONNECT, with a connection of the client's own. That
//! connection ends with the run; the client then asks the factory again, and the next run answers (DRIVER-RESTART.md).

use crate::proto::{self, Rep, Req, CONNECT, MAX_MSG};
use anyhow::{Result, anyhow, bail};
use dross_rt::{Handle, sys};
use std::ffi::CString;
#[cfg(target_os="linux")]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;

/// A native handle this process holds; closed when dropped.
pub struct Native(Handle);

impl Native {
    /// Takes over a handle this process holds.
    pub fn new(handle: Handle) -> Native {
        Native(handle)
    }
    pub fn handle(&self) -> Handle {
        self.0
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        let _ = sys::close(self.0);
    }
}

/// What a message carries besides its bytes: a buffer's memory, or a new connection.
pub enum Attachment {
    #[cfg(target_os="linux")]
    Fd(OwnedFd),
    Native(Native),
}

/// One client's connection.
pub enum Connection {
    #[cfg(target_os="linux")]
    Socket(OwnedFd),
    Channel(Native),
}

/// Starts serving a new connection, given itself for the connections that one asks for.
#[derive(Clone)]
pub struct Spawn(Arc<dyn Fn(Connection, Spawn) + Send + Sync>);

impl Spawn {
    pub fn new(start: impl Fn(Connection, Spawn) + Send + Sync + 'static) -> Spawn {
        Spawn(Arc::new(start))
    }
    fn start(&self, conn: Connection) {
        (self.0)(conn, self.clone())
    }
}

/// What a request handler returns: the reply's payload and attachment, or an errno.
pub type Reply = std::result::Result<(Vec<u8>, Option<Attachment>), i32>;

impl Connection {
    /// Whether buffers on this connection are native Memory handles.
    pub fn native(&self) -> bool {
        matches!(self, Connection::Channel(_))
    }

    /// The next request, or None once the client has gone.
    fn recv(&self, buf: &mut [u8]) -> Result<Option<(usize, Option<Attachment>)>> {
        match self {
            #[cfg(target_os="linux")]
            Connection::Socket(fd) => match recv_socket(fd.as_raw_fd(), buf)? {
                (0, _) => Ok(None),
                (n, fd) => Ok(Some((n, fd.map(Attachment::Fd)))),
            },
            Connection::Channel(channel) => {
                let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
                match sys::channel_read(channel.handle(), buf, &mut handles, dross_abi::FOREVER) {
                    Ok((n, nh)) => {
                        let mut received: Vec<Native> = handles[..nh].iter().map(|&h| Native(h)).collect();
                        if received.len() > 1 {
                            bail!("more than one handle in a GPU request");
                        }
                        Ok(Some((n, received.pop().map(Attachment::Native))))
                    }
                    Err(dross_rt::Error::PeerClosed) => Ok(None),
                    Err(e) => bail!("channel read: {e:?}"),
                }
            }
        }
    }

    fn send(&self, status: i32, payload: &[u8], attachment: Option<Attachment>) -> Result<()> {
        let mut msg = Vec::with_capacity(8 + payload.len());
        msg.extend_from_slice(proto::bytes(&Rep { status, len: payload.len() as u32 }));
        msg.extend_from_slice(payload);
        match (self, attachment) {
            #[cfg(target_os="linux")]
            (Connection::Socket(fd), Some(Attachment::Fd(pass))) => send_socket(fd.as_raw_fd(), &msg, Some(pass.as_raw_fd())),
            #[cfg(target_os="linux")]
            (Connection::Socket(fd), None) => send_socket(fd.as_raw_fd(), &msg, None),
            (Connection::Channel(channel), Some(Attachment::Native(pass))) => {
                sys::channel_write(channel.handle(), &msg, &[pass.handle()]).map_err(|e| anyhow!("channel write: {e:?}"))?;
                // The handle moved to the client.
                std::mem::forget(pass);
                Ok(())
            }
            (Connection::Channel(channel), None) => {
                sys::channel_write(channel.handle(), &msg, &[]).map_err(|e| anyhow!("channel write: {e:?}"))
            }
            _ => bail!("attachment of the wrong kind for this connection"),
        }
    }
}

/// Serves one client until it goes: each request to `handle` (op, payload, attachment), each reply back. CONNECT,
/// on a native connection, gives the client a new connection of its own, served by `spawn`.
pub fn serve_client(conn: &Connection, spawn: &Spawn, mut handle: impl FnMut(u32, &[u8], Option<Attachment>) -> Reply) -> Result<()> {
    let mut buf = vec![0u8; MAX_MSG];
    loop {
        let Some((n, incoming)) = conn.recv(&mut buf)? else { return Ok(()) };
        let Some(req) = proto::read::<Req>(&buf[..n], 0) else { bail!("short request") };
        if n != 8 + req.len as usize {
            bail!("invalid GPU request length");
        }
        let payload = &buf[8..n];
        let reply = if req.op == CONNECT { connect(conn, spawn, payload, incoming) } else { handle(req.op, payload, incoming) };
        let (status, reply, attachment) = match reply {
            Ok((reply, attachment)) => (0, reply, attachment),
            Err(errno) => (-errno, Vec::new(), None),
        };
        conn.send(status, &reply, attachment)?;
    }
}

/// A factory: CONNECT only; anything else is refused (EINVAL), so a factory is never also a renderer.
pub fn serve_factory(conn: &Connection, spawn: &Spawn) -> Result<()> {
    let mut buf = vec![0u8; MAX_MSG];
    loop {
        let Some((n, incoming)) = conn.recv(&mut buf)? else { return Ok(()) };
        let reply = match proto::read::<Req>(&buf[..n], 0) {
            Some(req) if req.op == CONNECT && n == 8 + req.len as usize => connect(conn, spawn, &buf[8..n], incoming),
            _ => Err(libc::EINVAL),
        };
        let (status, reply, attachment) = match reply {
            Ok((reply, attachment)) => (0, reply, attachment),
            Err(errno) => (-errno, Vec::new(), None),
        };
        conn.send(status, &reply, attachment)?;
    }
}

fn connect(conn: &Connection, spawn: &Spawn, payload: &[u8], incoming: Option<Attachment>) -> Reply {
    if !conn.native() || !payload.is_empty() || incoming.is_some() {
        return Err(libc::EINVAL);
    }
    let (ours, theirs) = sys::channel_create().map_err(|_| libc::ENOMEM)?;
    spawn.start(Connection::Channel(Native(ours)));
    Ok((Vec::new(), Some(Attachment::Native(Native(theirs)))))
}

/// Where clients come from.
pub enum Clients<'a> {
    /// The channels the bootstrap message names `client` (dross), and what they CONNECT; then its `factory` channels,
    /// which only CONNECT.
    Channels(Vec<Handle>, Vec<Handle>),
    /// Connections to a Unix socket at this path (Linux).
    Socket(&'a str),
}

/// Serves every client, each on a thread of its own, and doesn't return.
pub fn run(clients: Clients, spawn: Spawn) -> Result<()> {
    match clients {
        Clients::Channels(clients, factories) => {
            eprintln!("[info] gpud serving {} clients and {} factories from its bootstrap", clients.len(), factories.len());
            for client in clients {spawn.start(Connection::Channel(Native(client)));}
            for factory in factories {
                let spawn = spawn.clone();
                std::thread::spawn(move || {
                    let conn = Connection::Channel(Native(factory));
                    if let Err(e) = serve_factory(&conn, &spawn) {
                        eprintln!("[warning] factory: {e:#}");
                    }
                });
            }
            loop {std::thread::park();}
        }
        #[cfg(target_os="linux")]
        Clients::Socket(socket) => run_socket(socket,spawn),
        #[cfg(not(target_os="linux"))]
        Clients::Socket(_) => bail!("this native driver accepts bootstrap channels"),
    }
}
#[cfg(target_os="linux")]
fn run_socket(socket:&str,spawn:Spawn)->Result<()> {
    let listener = listen(socket)?;
    eprintln!("[info] gpud serving on {socket} pid={}", std::process::id());
    loop {
        // SAFETY: accept on our listening socket.
        let fd = unsafe { libc::accept4(listener.as_raw_fd(), std::ptr::null_mut(), std::ptr::null_mut(), libc::SOCK_CLOEXEC) };
        if fd < 0 {
            eprintln!("[error] accept: {}", std::io::Error::last_os_error());
            continue;
        }
        // SAFETY: a fresh descriptor.
        spawn.start(Connection::Socket(unsafe { OwnedFd::from_raw_fd(fd) }));
    }
}

#[cfg(target_os="linux")]
fn listen(path: &str) -> Result<OwnedFd> {
    if let Some(dir) = std::path::Path::new(path).parent() {
        std::fs::create_dir_all(dir)?;
    }
    let _ = std::fs::remove_file(path);
    // SAFETY: plain socket calls with checked results.
    unsafe {
        let fd = libc::socket(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0);
        if fd < 0 {
            bail!("socket: {}", std::io::Error::last_os_error());
        }
        let fd = OwnedFd::from_raw_fd(fd);
        let mut addr: libc::sockaddr_un = std::mem::zeroed();
        addr.sun_family = libc::AF_UNIX as _;
        for (i, b) in path.bytes().enumerate().take(addr.sun_path.len() - 1) {
            addr.sun_path[i] = b as _;
        }
        if libc::bind(fd.as_raw_fd(), (&addr as *const libc::sockaddr_un).cast(), size_of::<libc::sockaddr_un>() as _)
            < 0
        {
            bail!("bind {path}: {}", std::io::Error::last_os_error());
        }
        let c = CString::new(path)?;
        libc::chmod(c.as_ptr(), 0o666);
        if libc::listen(fd.as_raw_fd(), 16) < 0 {
            bail!("listen: {}", std::io::Error::last_os_error());
        }
        Ok(fd)
    }
}

#[cfg(target_os="linux")]
fn recv_socket(fd: RawFd, buf: &mut [u8]) -> Result<(usize, Option<OwnedFd>)> {
    let mut iov = libc::iovec { iov_base: buf.as_mut_ptr().cast(), iov_len: buf.len() };
    let mut control = [0usize; 16];
    unsafe {
        let mut hdr: libc::msghdr = std::mem::zeroed();
        hdr.msg_iov = &mut iov;
        hdr.msg_iovlen = 1;
        hdr.msg_control = control.as_mut_ptr().cast();
        hdr.msg_controllen = size_of_val(&control) as _;
        let n = libc::recvmsg(fd, &mut hdr, libc::MSG_CMSG_CLOEXEC);
        if n < 0 {
            bail!("recvmsg: {}", std::io::Error::last_os_error());
        }
        let mut fds = Vec::new();
        let mut c = libc::CMSG_FIRSTHDR(&hdr);
        while !c.is_null() {
            if (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_RIGHTS {
                let bytes = (*c).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                for i in 0..bytes / size_of::<RawFd>() {
                    fds.push(OwnedFd::from_raw_fd(std::ptr::read_unaligned(libc::CMSG_DATA(c).cast::<RawFd>().add(i))));
                }
            }
            c = libc::CMSG_NXTHDR(&hdr, c);
        }
        if hdr.msg_flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) != 0 || fds.len() > 1 {
            bail!("oversized GPU request/ancillary data");
        }
        Ok((n as usize, fds.pop()))
    }
}

#[cfg(target_os="linux")]
fn send_socket(fd: RawFd, msg: &[u8], pass_fd: Option<RawFd>) -> Result<()> {
    let mut iov = libc::iovec { iov_base: msg.as_ptr() as *mut _, iov_len: msg.len() };
    let mut cbuf = [0u8; 64];
    // SAFETY: a msghdr over our buffers; the control message carries one fd when asked.
    unsafe {
        let mut hdr: libc::msghdr = std::mem::zeroed();
        hdr.msg_iov = &mut iov;
        hdr.msg_iovlen = 1;
        if let Some(pfd) = pass_fd {
            hdr.msg_control = cbuf.as_mut_ptr().cast();
            hdr.msg_controllen = libc::CMSG_SPACE(size_of::<RawFd>() as u32) as _;
            let c = libc::CMSG_FIRSTHDR(&hdr);
            (*c).cmsg_level = libc::SOL_SOCKET;
            (*c).cmsg_type = libc::SCM_RIGHTS;
            (*c).cmsg_len = libc::CMSG_LEN(size_of::<RawFd>() as u32) as _;
            std::ptr::write_unaligned(libc::CMSG_DATA(c).cast::<RawFd>(), pfd);
        }
        if libc::sendmsg(fd, &hdr, libc::MSG_NOSIGNAL) < 0 {
            bail!("sendmsg: {}", std::io::Error::last_os_error());
        }
    }
    Ok(())
}
