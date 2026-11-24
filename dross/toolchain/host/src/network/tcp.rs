//! Native TCP open descriptions. No integer here is a Unix file descriptor.
use alloc::boxed::Box;
use core::{ptr, slice};
use dross_rt::abi as dross_abi;
use dross_rt::{
    Error, Handle,
    deadline::{Deadline, Duration},
    events::Events,
    owned::OwnedHandle,
    protocol::network::{self, Network, ReadResult, TcpListener, TcpStream},
    sync::{Mutex, MutexGuard},
    sys,
};

static ROOT: Mutex<Option<Network>> = Mutex::new(None);
static PENDING: dross_rt::Lock<Option<Handle>> = dross_rt::Lock::new(None);
static AVAILABLE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub(crate) fn initialize(handle: Handle) {
    PENDING.with(|slot| *slot = Some(handle));
    AVAILABLE.store(true, core::sync::atomic::Ordering::Release);
}
pub(crate) fn available() -> bool {
    AVAILABLE.load(core::sync::atomic::Ordering::Acquire)
}
fn factory() -> Result<MutexGuard<'static, Option<Network>>, i32> {
    let mut root = ROOT.lock();
    if root.is_none() {
        let handle = PENDING.with(Option::take).ok_or(3)?;
        *root = Some(Network::new(unsafe { OwnedHandle::from_raw(handle) }).map_err(super::error)?);
    }
    Ok(root)
}
fn rpc_deadline(end: Deadline) -> Deadline {
    Deadline::at_monotonic_ns(
        end.as_monotonic_ns()
            .min(super::deadline().as_monotonic_ns()),
    )
}
fn lock<T>(mutex: &Mutex<T>, nonblocking: bool, end: Deadline) -> Result<MutexGuard<'_, T>, i32> {
    loop {
        if let Some(value) = mutex.try_lock() {
            return Ok(value);
        }
        if nonblocking {
            return Err(1);
        }
        if end.has_elapsed() {
            return Err(2);
        }
        dross_rt::thread::sleep(Duration::from_millis(1));
    }
}
struct Stream {
    rpc: Mutex<TcpStream>,
    receive: Mutex<()>,
}
impl Stream {
    fn new(rpc: TcpStream) -> Self {
        Self {
            rpc: Mutex::new(rpc),
            receive: Mutex::new(()),
        }
    }
    fn wait(&self, watch: &mut Option<Events>, mask: u64, end: Deadline) -> Result<(), i32> {
        if end.has_elapsed() {
            return Err(2);
        }
        if watch.is_none() {
            let mut events = Events::new(1).map_err(kernel_error)?;
            let rpc = self.rpc.lock();
            let source = rpc.as_handle().ok_or(12)?;
            events
                .watch(
                    source,
                    mask | dross_abi::event::SOCKET_ERROR
                        | dross_abi::event::SOCKET_HANGUP
                        | dross_abi::event::PEER_CLOSED,
                    0,
                )
                .map_err(kernel_error)?;
            *watch = Some(events);
            // Retry after binding the source, before waiting.
            return Ok(());
        }
        wait_events(watch.as_mut().unwrap(), end)
    }
}
fn kernel_error(error: Error) -> i32 {
    match error {
        Error::AccessDenied => 3,
        Error::NotSupported => 4,
        Error::NoMemory | Error::NoResources => 11,
        Error::TimedOut => 2,
        Error::ShouldWait => 1,
        Error::PeerClosed => 12,
        Error::InvalidArgs => 14,
        _ => 13,
    }
}
fn wait_events(events: &mut Events, end: Deadline) -> Result<(), i32> {
    match events.wait(rpc_deadline(end)) {
        Ok(_) => Ok(()),
        // A different thread can retire the shared RPC source. Events drops
        // its cancelled registration, so revalidate the RPC at bounded times
        // even for a read without an application timeout.
        Err(Error::TimedOut) if !end.has_elapsed() => Ok(()),
        Err(error) => Err(kernel_error(error)),
    }
}
unsafe fn stream<'a>(id: usize) -> &'a Stream {
    unsafe { &*(id as *const Stream) }
}
unsafe fn listener<'a>(id: usize) -> &'a Mutex<TcpListener> {
    unsafe { &*(id as *const Mutex<TcpListener>) }
}
fn code(result: Result<(), i32>) -> i32 {
    result.err().unwrap_or(0)
}
fn count(result: Result<usize, i32>) -> isize {
    result.map_or_else(|error| -(error as isize), |count| count as isize)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_tcp_connect(
    address: *const u8,
    nonblocking: bool,
    end: u64,
    out: *mut usize,
) -> i32 {
    code((|| {
        let address = unsafe { super::endpoint(address) }?;
        if address.port == 0 {
            return Err(14);
        }
        let end = Deadline::at_monotonic_ns(end);
        if end.has_elapsed() {
            return Err(2);
        }
        let mut rpc = factory()?
            .as_mut()
            .unwrap()
            .begin_connect(address, network::stream_rights::ALL, rpc_deadline(end))
            .map_err(super::error)?;
        if !nonblocking {
            rpc.wait_connected(end).map_err(super::error)?;
        }
        unsafe {
            *out = Box::into_raw(Box::new(Stream::new(rpc))) as usize;
        }
        Ok(())
    })())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_tcp_listen(address: *const u8, out: *mut usize) -> i32 {
    unsafe { dross_host_tcp_listen_reuse(address, false, out) }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_tcp_listen_reuse(
    address: *const u8,
    reuse: bool,
    out: *mut usize,
) -> i32 {
    code((|| {
        let address = unsafe { super::endpoint(address) }?;
        let rpc = factory()?
            .as_mut()
            .unwrap()
            .listen_tcp_with_reuse(
                address,
                network::listener_rights::ALL,
                network::stream_rights::ALL,
                network::MAX_BACKLOG,
                reuse,
                super::deadline(),
            )
            .map_err(super::error)?;
        unsafe {
            *out = Box::into_raw(Box::new(Mutex::new(rpc))) as usize;
        }
        Ok(())
    })())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_tcp_close(id: usize) {
    drop(unsafe { Box::from_raw(id as *mut Stream) });
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_tcp_listener_close(id: usize) {
    let listener = unsafe { Box::from_raw(id as *mut Mutex<TcpListener>) };
    // Port ownership is released by the service before Drop returns. Merely
    // closing the capability races a subsequent bind on a different channel.
    let _ = listener.lock().close(super::deadline());
    drop(listener);
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_tcp_accept(
    id: usize,
    nonblocking: bool,
    end: u64,
    out: *mut usize,
    address: *mut u8,
) -> i32 {
    code((|| {
        let listener = unsafe { listener(id) };
        let end = Deadline::at_monotonic_ns(end);
        let mut watch: Option<Events> = None;
        loop {
            match listener
                .lock()
                .accept(network::stream_rights::ALL, rpc_deadline(end))
            {
                Ok(mut rpc) => {
                    let info = rpc.info(rpc_deadline(end)).map_err(super::error)?;
                    let peer = info.peer.ok_or(13)?;
                    unsafe {
                        ptr::copy_nonoverlapping(peer.encode().as_ptr(), address, 24);
                        *out = Box::into_raw(Box::new(Stream::new(rpc))) as usize;
                    }
                    break Ok(());
                }
                Err(network::NetworkError::WouldBlock) if !nonblocking => {}
                Err(error) => break Err(super::error(error)),
            }
            if end.has_elapsed() {
                break Err(2);
            }
            if watch.is_none() {
                let mut events = Events::new(1).map_err(kernel_error)?;
                let rpc = listener.lock();
                events
                    .watch(
                        rpc.as_handle().ok_or(12)?,
                        dross_abi::event::SOCKET_READABLE
                            | dross_abi::event::SOCKET_ERROR
                            | dross_abi::event::SOCKET_HANGUP
                            | dross_abi::event::PEER_CLOSED,
                        0,
                    )
                    .map_err(kernel_error)?;
                watch = Some(events);
                continue;
            }
            wait_events(watch.as_mut().unwrap(), end)?;
        }
    })())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_tcp_receive(
    id: usize,
    bytes: *mut u8,
    len: usize,
    peek: bool,
    nonblocking: bool,
    end: u64,
) -> isize {
    count((|| {
        if len == 0 {
            return Ok(0);
        }
        let stream = unsafe { stream(id) };
        let end = Deadline::at_monotonic_ns(end);
        let _receive = lock(&stream.receive, nonblocking, end)?;
        let mut watch = None;
        loop {
            let read = {
                let mut rpc = stream.rpc.lock();
                if peek {
                    rpc.peek(len.min(network::MAX_INLINE), rpc_deadline(end))
                } else {
                    rpc.read(len.min(network::MAX_INLINE), rpc_deadline(end))
                }
            };
            match read {
                Ok(ReadResult::Data(data)) => {
                    unsafe {
                        ptr::copy_nonoverlapping(data.bytes().as_ptr(), bytes, data.len());
                    }
                    break Ok(data.len());
                }
                Ok(ReadResult::Eof) => break Ok(0),
                Err(network::NetworkError::WouldBlock) if !nonblocking => {
                    stream.wait(&mut watch, dross_abi::event::SOCKET_READABLE, end)?;
                }
                Err(error) => break Err(super::error(error)),
            }
        }
    })())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_tcp_send(
    id: usize,
    bytes: *const u8,
    len: usize,
    nonblocking: bool,
    end: u64,
) -> isize {
    count((|| {
        if len == 0 {
            return Ok(0);
        }
        let bytes = unsafe { slice::from_raw_parts(bytes, len.min(network::MAX_INLINE)) };
        let stream = unsafe { stream(id) };
        let end = Deadline::at_monotonic_ns(end);
        let mut watch = None;
        loop {
            // Only a definite WouldBlock is retried. Transport loss can hide
            // accepted bytes and must reach the caller without another send.
            match stream.rpc.lock().write(bytes, rpc_deadline(end)) {
                Ok(n) => break Ok(n),
                Err(network::NetworkError::WouldBlock) if !nonblocking => {}
                Err(error) => break Err(super::error(error)),
            }
            if let Err(error) = stream.wait(&mut watch, dross_abi::event::SOCKET_WRITABLE, end) {
                break Err(error);
            }
        }
    })())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_tcp_addr(
    id: usize,
    listening: bool,
    peer: bool,
    out: *mut u8,
) -> i32 {
    code((|| {
        let info = if listening {
            unsafe { listener(id) }.lock().info(super::deadline())
        } else {
            unsafe { stream(id) }.rpc.lock().info(super::deadline())
        }
        .map_err(super::error)?;
        if peer && info.signals & network::signals::CONNECTED == 0 {
            return Err(5);
        }
        let address = (if peer { info.peer } else { info.local }).ok_or(5)?;
        unsafe {
            ptr::copy_nonoverlapping(address.encode().as_ptr(), out, 24);
        }
        Ok(())
    })())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_tcp_error(id: usize, listening: bool, out: *mut i32) -> i32 {
    let info = if listening {
        unsafe { listener(id) }.lock().info(super::deadline())
    } else {
        unsafe { stream(id) }.rpc.lock().info(super::deadline())
    };
    match info {
        Ok(info) => {
            unsafe {
                *out = if info.error == 0 {
                    0
                } else {
                    super::error(network::status_error(info.error))
                };
            }
            0
        }
        Err(error) => super::error(error),
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_tcp_shutdown(id: usize, mode: u32) -> i32 {
    code((|| {
        let stream = unsafe { stream(id) };
        if mode & !3 != 0 || mode == 0 {
            return Err(14);
        }
        if mode & 1 != 0 {
            stream
                .rpc
                .lock()
                .shutdown_receive(super::deadline())
                .map_err(super::error)?;
        }
        if mode & 2 != 0 {
            stream
                .rpc
                .lock()
                .shutdown_send(super::deadline())
                .map_err(super::error)?;
        }
        Ok(())
    })())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_tcp_listener_take_error(id: usize, out: *mut i32) -> i32 {
    match unsafe { listener(id) }.lock().take_error(super::deadline()) {
        Ok(pending) => {
            unsafe { *out = pending.map(super::error).unwrap_or(0) };
            0
        }
        Err(failure) => super::error(failure),
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_tcp_take_error(id: usize, out: *mut i32) -> i32 {
    match unsafe { stream(id) }
        .rpc
        .lock()
        .take_error(super::deadline())
    {
        Ok(error) => {
            unsafe {
                *out = error.map(super::error).unwrap_or(0);
            }
            0
        }
        Err(error) => super::error(error),
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_tcp_option(
    id: usize,
    option: u32,
    set: bool,
    value: *mut u32,
) -> i32 {
    code((|| {
        let mut rpc = unsafe { stream(id) }.rpc.lock();
        if set {
            rpc.set_tcp_option(option, unsafe { *value }, super::deadline())
                .map_err(super::error)?;
        } else {
            unsafe {
                *value = rpc
                    .tcp_option(option, super::deadline())
                    .map_err(super::error)?;
            }
        }
        Ok(())
    })())
}

/// Register while holding the RPC lock: retirement cannot close/reuse the
/// source slot between finding it and the kernel binding the registration.
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_tcp_subscribe(
    id: usize,
    listening: bool,
    queue: u32,
    signals: u64,
    key: u64,
    out: *mut u64,
) -> i32 {
    code((|| {
        let allowed = dross_abi::event::SOCKET_READABLE
            | dross_abi::event::SOCKET_WRITABLE
            | dross_abi::event::SOCKET_ERROR
            | dross_abi::event::SOCKET_HANGUP
            | dross_abi::event::PEER_CLOSED;
        if signals == 0 || signals & !allowed != 0 {
            return Err(14);
        }
        let subscribe =
            |handle: Option<dross_rt::owned::BorrowedHandle<'_, dross_rt::owned::Untyped>>| {
                let handle = handle.ok_or(12)?;
                sys::object_subscribe(Handle(queue), handle.as_raw(), signals, key).map_err(
                    |error| match error {
                        Error::AccessDenied => 3,
                        Error::NotSupported => 4,
                        Error::NoMemory => 11,
                        Error::InvalidArgs => 14,
                        _ => 13,
                    },
                )
            };
        let registration = if listening {
            subscribe(unsafe { listener(id) }.lock().as_handle())
        } else {
            subscribe(unsafe { stream(id) }.rpc.lock().as_handle())
        }?;
        unsafe {
            *out = registration;
        }
        Ok(())
    })())
}
