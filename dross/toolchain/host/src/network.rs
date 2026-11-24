//! Socket descriptions backed by explicitly delegated native network services.
pub(crate) mod resolver;
pub(crate) mod tcp;
use alloc::boxed::Box;
use core::slice;
use dross_rt::{
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    protocol::{
        datagram::{self, DatagramSocket},
        network::{self, Endpoint, Network, NetworkError, Observation},
    },
    sync::Mutex,
};
static ROOT: Mutex<Option<Network>> = Mutex::new(None);
static PENDING: dross_rt::Lock<Option<dross_rt::Handle>> = dross_rt::Lock::new(None);
static AVAILABLE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
pub fn initialize(handle: dross_rt::Handle) {
    PENDING.with(|slot| *slot = Some(handle));
    AVAILABLE.store(true, core::sync::atomic::Ordering::Release);
}
pub fn available() -> bool {
    AVAILABLE.load(core::sync::atomic::Ordering::Acquire)
}
/// Read the current links through this process's delegated datagram factory.
pub(crate) fn links(deadline: Deadline) -> Result<network::Links, NetworkError> {
    let mut root = ROOT.lock();
    if root.is_none() {
        let handle = PENDING.with(Option::take).ok_or(NetworkError::Denied)?;
        *root = Some(Network::new(unsafe { OwnedHandle::from_raw(handle) })?);
    }
    root.as_mut().unwrap().links(deadline)
}
fn deadline() -> Deadline {
    Deadline::from_now(Duration::from_secs(5))
}
fn error(e: NetworkError) -> i32 {
    match e {
        NetworkError::WouldBlock => 1,
        NetworkError::TimedOut | NetworkError::NotSent(dross_rt::Error::TimedOut) => 2,
        NetworkError::NotSent(dross_rt::Error::ShouldWait) => 1,
        NetworkError::Denied | NetworkError::NotSent(dross_rt::Error::AccessDenied) => 3,
        NetworkError::Unsupported
        | NetworkError::NotSent(dross_rt::Error::NotSupported)
        | NetworkError::Protocol(dross_rt::protocol::ProtocolError::Unsupported) => 4,
        NetworkError::NotConnected => 5,
        NetworkError::AddressInUse => 6,
        NetworkError::Refused => 7,
        NetworkError::Reset => 8,
        NetworkError::MessageTooLarge => 9,
        NetworkError::Unreachable => 10,
        NetworkError::NoResources
        | NetworkError::NotSent(dross_rt::Error::NoMemory | dross_rt::Error::NoResources)
        | NetworkError::Protocol(dross_rt::protocol::ProtocolError::Allocation) => 11,
        NetworkError::Closed
        | NetworkError::Retired
        | NetworkError::NotSent(dross_rt::Error::PeerClosed) => 12,
        NetworkError::Protocol(
            dross_rt::protocol::ProtocolError::Malformed | dross_rt::protocol::ProtocolError::Limit,
        )
        | NetworkError::NotSent(dross_rt::Error::InvalidArgs) => 14,
        _ => 13,
    }
}
fn factory() -> Result<dross_rt::sync::MutexGuard<'static, Option<Network>>, i32> {
    let mut root = ROOT.lock();
    if root.is_none() {
        let handle = PENDING.with(Option::take).ok_or(3)?;
        *root = Some(Network::new(unsafe { OwnedHandle::from_raw(handle) }).map_err(error)?);
    }
    Ok(root)
}
struct Socket {
    rpc: Mutex<DatagramSocket>,
    // Serialize receivers while leaving the RPC available to senders.
    receive: Mutex<()>,
}
unsafe fn socket<'a>(id: usize) -> &'a Socket {
    unsafe { &*(id as *const Socket) }
}
unsafe fn endpoint(ptr: *const u8) -> Result<Endpoint, i32> {
    Endpoint::decode(unsafe { slice::from_raw_parts(ptr, 24) }).map_err(|_| 14)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_udp_open(address: *const u8, out: *mut usize) -> i32 {
    unsafe { dross_host_udp_open_reuse(address, false, out) }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_udp_open_reuse(address: *const u8, reuse: bool, out: *mut usize) -> i32 {
    let result = (|| {
        let local = unsafe { endpoint(address) }?;
        let mut root = factory()?;
        let rpc = root
            .as_mut()
            .unwrap()
            .open_datagram_with_reuse(local, datagram::rights::ALL, reuse, deadline())
            .map_err(error)?;
        unsafe {
            *out = Box::into_raw(Box::new(Socket {
                rpc: Mutex::new(rpc),
                receive: Mutex::new(()),
            })) as usize;
        }
        Ok(())
    })();
    result.err().unwrap_or(0)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_udp_close(id: usize) {
    drop(unsafe { Box::from_raw(id as *mut Socket) });
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_udp_addr(id: usize, out: *mut u8) -> i32 {
    let result = unsafe { socket(id) }.rpc.lock().info(deadline());
    match result {
        Ok(info) => match info.local {
            Some(address) => {
                unsafe { core::ptr::copy_nonoverlapping(address.encode().as_ptr(), out, 24) };
                0
            }
            None => 13,
        },
        Err(e) => error(e),
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_udp_subscribe(
    id: usize,
    queue: u32,
    signals: u64,
    key: u64,
    out: *mut u64,
) -> i32 {
    let allowed = dross_rt::abi::event::SOCKET_READABLE
        | dross_rt::abi::event::SOCKET_WRITABLE
        | dross_rt::abi::event::SOCKET_ERROR
        | dross_rt::abi::event::SOCKET_HANGUP
        | dross_rt::abi::event::PEER_CLOSED;
    if signals == 0 || signals & !allowed != 0 {
        return 14;
    }
    let rpc = unsafe { socket(id) }.rpc.lock();
    let Some(source) = rpc.as_handle() else {
        return 12;
    };
    match dross_rt::sys::object_subscribe(dross_rt::Handle(queue), source.as_raw(), signals, key) {
        Ok(subscription) => {
            unsafe {
                *out = subscription;
            }
            0
        }
        Err(failure) => error(NetworkError::NotSent(failure)),
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_udp_membership_v4(id: usize, group: *const u8, interface: *const u8, join: bool) -> i32 {
    let group = unsafe { core::ptr::read_unaligned(group.cast::<[u8; 4]>()) };
    let interface = unsafe { core::ptr::read_unaligned(interface.cast::<[u8; 4]>()) };
    match unsafe { socket(id) }.rpc.lock().multicast_membership_v4(group, interface, join, deadline()) {
        Ok(()) => 0, Err(failure) => error(failure),
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_udp_option(
    id: usize,
    option: u32,
    set: bool,
    value: *mut u32,
) -> i32 {
    let Ok(option) = datagram::Ipv4Option::from_wire(option) else {
        return 4;
    };
    let requested = set.then(|| unsafe { *value });
    if requested.is_some_and(|v| !option.accepts(v)) {
        return 14;
    }
    match unsafe { socket(id) }
        .rpc
        .lock()
        .ipv4_option(option, requested, deadline())
    {
        Ok(actual) => {
            unsafe { *value = actual };
            0
        }
        Err(failure) => error(failure),
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_udp_ttl(id: usize, set: bool, value: *mut u32) -> i32 {
    let requested = if set {
        let Some(limit) = u8::try_from(unsafe { *value })
            .ok()
            .and_then(core::num::NonZeroU8::new)
        else {
            return 14;
        };
        Some(limit)
    } else {
        None
    };
    match unsafe { socket(id) }
        .rpc
        .lock()
        .hop_limit(requested, deadline())
    {
        Ok(limit) => {
            unsafe { *value = u32::from(limit.get()) };
            0
        }
        Err(failure) => error(failure),
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_udp_take_error(id: usize, out: *mut i32) -> i32 {
    match unsafe { socket(id) }.rpc.lock().take_error(deadline()) {
        Ok(pending) => {
            unsafe { *out = pending.map(error).unwrap_or(0) };
            0
        }
        Err(failure) => error(failure),
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_udp_error(id: usize, out: *mut i32) -> i32 {
    match unsafe { socket(id) }.rpc.lock().info(deadline()) {
        Ok(info) => {
            unsafe {
                *out = if info.error == 0 {
                    0
                } else {
                    error(network::status_error(info.error))
                };
            }
            0
        }
        Err(failure) => error(failure),
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_udp_send(
    id: usize,
    bytes: *const u8,
    len: usize,
    address: *const u8,
    nonblocking: bool,
    end: u64,
) -> isize {
    let result = (|| {
        let address = unsafe { endpoint(address) }?;
        if address.port == 0 {
            return Err(14);
        }
        let bytes = unsafe { slice::from_raw_parts(bytes, len) };
        let socket = unsafe { socket(id) };
        let end = Deadline::at_monotonic_ns(end);
        loop {
            match socket.rpc.lock().send_to(address, bytes, deadline()) {
                Ok(count) => return Ok(count),
                Err(NetworkError::WouldBlock) if !nonblocking => {}
                // Never replay a send whose outcome is unknown.
                Err(e) => return Err(error(e)),
            }
            if end.has_elapsed() {
                return Err(2);
            }
            dross_rt::thread::sleep(Duration::from_millis(1));
        }
    })();
    result.map_or_else(|e| -(e as isize), |n| n as isize)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_udp_receive(
    id: usize,
    bytes: *mut u8,
    len: usize,
    address: *mut u8,
    peer: *const u8,
    peek: bool,
    nonblocking: bool,
    end: u64,
) -> isize {
    let result = (|| {
        let peer = if peer.is_null() {
            None
        } else {
            Some(unsafe { endpoint(peer) }?)
        };
        let socket = unsafe { socket(id) };
        let end = Deadline::at_monotonic_ns(end);
        let _receive = loop {
            if let Some(guard) = socket.receive.try_lock() {
                break guard;
            }
            if nonblocking {
                return Err(1);
            }
            if end.has_elapsed() {
                return Err(2);
            }
            dross_rt::thread::sleep(Duration::from_millis(1));
        };
        let mut watch: Option<Observation> = None;
        let mut dequeued = false;
        let result = loop {
            // The control RPC lock is never held across the readiness wait: a
            // second thread can send on this socket while this thread receives.
            let received = {
                let mut rpc = socket.rpc.lock();
                if peek || peer.is_some() {
                    rpc.peek(datagram::MAX_INLINE, deadline())
                } else {
                    rpc.receive(datagram::MAX_INLINE, deadline())
                }
            };
            match received {
                Ok(packet) => {
                    if peer.is_some_and(|peer| peer != packet.metadata().sender) {
                        // Connected UDP filters the actual service queue. The
                        // receive lock excludes a competing reader between the
                        // peek and discard of this wrong-peer packet.
                        socket
                            .rpc
                            .lock()
                            .receive(datagram::MAX_INLINE, deadline())
                            .map_err(error)?;
                        if end.has_elapsed() {
                            break Err(if nonblocking { 1 } else { 2 });
                        }
                        continue;
                    }
                    if !peek && peer.is_some() {
                        // Consume the same head after checking its sender.
                        let consumed = socket
                            .rpc
                            .lock()
                            .receive(datagram::MAX_INLINE, deadline())
                            .map_err(error)?;
                        if consumed.metadata().sender != packet.metadata().sender
                            || consumed.bytes() != packet.bytes()
                        {
                            break Err(16);
                        }
                    }
                    if packet.metadata().truncated && len > packet.len() {
                        break Err(9);
                    }
                    let n = len.min(packet.len());
                    unsafe {
                        core::ptr::copy_nonoverlapping(packet.bytes().as_ptr(), bytes, n);
                        core::ptr::copy_nonoverlapping(
                            packet.metadata().sender.encode().as_ptr(),
                            address,
                            24,
                        );
                    }
                    break Ok(n);
                }
                Err(NetworkError::WouldBlock) if !nonblocking => {}
                Err(e) => break Err(error(e)),
            }
            if end.has_elapsed() {
                break Err(2);
            }
            if watch.is_none() {
                match socket.rpc.lock().observe(
                    network::signals::READABLE
                        | network::signals::ERROR
                        | network::signals::PEER_CLOSED,
                    0,
                    deadline(),
                ) {
                    Ok(observer) => watch = Some(observer),
                    Err(e) => break Err(error(e)),
                }
                // Check again after registration to close the readiness race.
                continue;
            }
            let observer = watch.as_mut().unwrap();
            if dequeued {
                if let Err(e) = socket.rpc.lock().rearm(observer, deadline()) {
                    break Err(error(e));
                }
            }
            match observer.receive(end) {
                Ok(event) => {
                    dequeued = true;
                    if event.signals & network::signals::READABLE == 0 {
                        if event.error != 0 {
                            break Err(error(network::status_error(event.error)));
                        }
                        if event.signals & network::signals::PEER_CLOSED != 0 {
                            break Err(12);
                        }
                    }
                }
                Err(e) => break Err(error(e)),
            }
        };
        if let Some(mut observer) = watch {
            // Cancel explicitly; do not depend on service-side peer cleanup
            // before a subsequent read registers its own observation.
            let _ = socket
                .rpc
                .lock()
                .cancel_observation(&mut observer, deadline());
        }
        result
    })();
    result.map_or_else(|e| -(e as isize), |n| n as isize)
}
