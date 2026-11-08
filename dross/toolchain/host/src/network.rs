//! UDP descriptions backed by an explicitly delegated native Network factory.
use alloc::boxed::Box;
use core::slice;
use dross_rt::{
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    protocol::{
        datagram::{self, Datagram, DatagramSocket},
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
fn deadline() -> Deadline {
    Deadline::from_now(Duration::from_secs(5))
}
fn error(e: NetworkError) -> i32 {
    match e {
        NetworkError::WouldBlock => 1,
        NetworkError::TimedOut | NetworkError::NotSent(dross_rt::Error::TimedOut) => 2,
        NetworkError::NotSent(dross_rt::Error::ShouldWait) => 1,
        NetworkError::Denied => 3,
        NetworkError::Unsupported => 4,
        NetworkError::NotConnected => 5,
        NetworkError::AddressInUse => 6,
        NetworkError::Refused => 7,
        NetworkError::Reset => 8,
        NetworkError::MessageTooLarge => 9,
        NetworkError::Unreachable => 10,
        NetworkError::NoResources => 11,
        NetworkError::Closed => 12,
        _ => 13,
    }
}
struct Socket {
    rpc: Mutex<DatagramSocket>,
    // Serializes readers and preserves the entire head packet across peeks.
    receive: Mutex<Option<Datagram>>,
}
unsafe fn socket<'a>(id: usize) -> &'a Socket {
    unsafe { &*(id as *const Socket) }
}
unsafe fn endpoint(ptr: *const u8) -> Result<Endpoint, i32> {
    Endpoint::decode(unsafe { slice::from_raw_parts(ptr, 24) }).map_err(|_| 14)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_udp_open(address: *const u8, out: *mut usize) -> i32 {
    let result = (|| {
        let local = unsafe { endpoint(address) }?;
        let mut root = ROOT.lock();
        if root.is_none() {
            let handle = PENDING.with(Option::take).ok_or(3)?;
            *root = Some(Network::new(unsafe { OwnedHandle::from_raw(handle) }).map_err(error)?);
        }
        let rpc = root
            .as_mut()
            .unwrap()
            .open_datagram(local, datagram::rights::ALL, deadline())
            .map_err(error)?;
        unsafe {
            *out = Box::into_raw(Box::new(Socket {
                rpc: Mutex::new(rpc),
                receive: Mutex::new(None),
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
        let mut cached = loop {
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
            if let Some(packet) = cached.as_ref() {
                if peer.is_some_and(|p| p != packet.metadata().sender) {
                    *cached = None;
                    if end.has_elapsed() {
                        break Err(if nonblocking { 1 } else { 2 });
                    }
                    continue;
                }
                if packet.metadata().truncated && len > packet.len() {
                    *cached = None;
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
                if !peek {
                    *cached = None;
                }
                break Ok(n);
            }
            // The control RPC lock is never held across the readiness wait: a
            // second thread can send on this socket while this thread receives.
            let received = socket.rpc.lock().receive(datagram::MAX_INLINE, deadline());
            match received {
                Ok(packet) => {
                    *cached = Some(packet);
                    continue;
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
            let canceled = socket
                .rpc
                .lock()
                .cancel_observation(&mut observer, deadline());
            if result.is_ok() {
                canceled.map_err(error)?;
            }
        }
        result
    })();
    result.map_or_else(|e| -(e as isize), |n| n as isize)
}
