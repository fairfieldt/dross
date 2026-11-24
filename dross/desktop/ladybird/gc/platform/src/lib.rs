//! Native capability adapters behind Ladybird's Core APIs. No Linux descriptors.
mod files;
mod memory;
mod network;
mod trust;
pub use trust::install_ca_roots;
pub use network::{SocketHandle, adopt_tcp_stream};
use core::slice;
use dross_rt::{Error, Handle, sys};
fn errno(error: Error) -> i32 {
    match error {
        Error::BadHandle => 9,
        Error::AccessDenied => 13,
        Error::NoMemory => 12,
        Error::OutOfRange | Error::BufferTooSmall => 75,
        Error::ShouldWait => 11,
        Error::TimedOut => 110,
        Error::PeerClosed => 32,
        Error::Busy => 16,
        Error::NotFound => 2,
        Error::NoResources => 24,
        Error::NotSupported => 95,
        Error::Io => 5,
        _ => 22,
    }
}
pub fn link() {}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_stream_read(
    handle: u32,
    output: *mut u8,
    length: usize,
) -> isize {
    if length == 0 {
        return 0;
    }
    if output.is_null() {
        return -22;
    }
    let bytes = unsafe { slice::from_raw_parts_mut(output, length.min(dross_rt::abi::MSG_BYTES)) };
    // Empty messages carry no data and are not EOF. Bound work if a peer sends
    // empty frames continuously; readiness remains asserted for the next pump.
    for _ in 0..64 {
        match sys::channel_read_bytes(Handle(handle), bytes, sys::clock()) {
            Ok(0) => continue,
            Ok(n) => return n as isize,
            Err(Error::TimedOut | Error::ShouldWait) => return -11,
            Err(error) => return -(errno(error) as isize),
        }
    }
    -11
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_stream_write(
    handle: u32,
    input: *const u8,
    length: usize,
) -> isize {
    if length == 0 {
        return 0;
    }
    if input.is_null() {
        return -22;
    }
    let bytes = unsafe { slice::from_raw_parts(input, length.min(dross_rt::abi::MSG_BYTES)) };
    match sys::channel_write(Handle(handle), bytes, &[]) {
        Ok(()) => bytes.len() as isize,
        Err(error) => -(errno(error) as isize),
    }
}
static STARTUP_TRANSPORT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Install the explicitly granted startup IPC endpoint before entering C++.
/// A failed installation returns ownership unchanged to the caller.
pub fn install_startup_transport(
    handle: dross_rt::owned::OwnedHandle,
) -> Result<(), dross_rt::owned::OwnedHandle> {
    use std::sync::atomic::Ordering;
    match STARTUP_TRANSPORT.compare_exchange(
        0,
        handle.as_handle().as_raw().0,
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        Ok(_) => {
            let _ = handle.into_raw();
            Ok(())
        }
        Err(_) => Err(handle),
    }
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_take_startup_transport() -> i64 {
    let raw = STARTUP_TRANSPORT.swap(0, std::sync::atomic::Ordering::AcqRel);
    if raw == 0 { -2 } else { i64::from(raw) }
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_queue_create() -> i64 {
    sys::event_queue_create(256)
        .map(|h| i64::from(h.0))
        .unwrap_or_else(|e| -i64::from(errno(e)))
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_handle_close(handle: u32) -> i32 {
    sys::close(Handle(handle))
        .map(|_| 0)
        .unwrap_or_else(|e| -errno(e))
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_handle_duplicate(handle: u32) -> i64 {
    sys::dup(Handle(handle), dross_rt::abi::rights::ALL)
        .map(|h| i64::from(h.0))
        .unwrap_or_else(|e| -i64::from(errno(e)))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_channel_pair(a: *mut u32, b: *mut u32) -> i32 {
    if a.is_null() || b.is_null() {
        return -22;
    }
    match sys::channel_create() {
        Ok((left, right)) => {
            unsafe {
                a.write(left.0);
                b.write(right.0);
            }
            0
        }
        Err(error) => -errno(error),
    }
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_subscribe(queue: u32, handle: u32, signals: u64, key: u64) -> i64 {
    sys::object_subscribe(Handle(queue), Handle(handle), signals, key)
        .map(|s| s as i64)
        .unwrap_or_else(|e| -i64::from(errno(e)))
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_cancel(queue: u32, subscription: u64) -> i32 {
    sys::subscription_cancel(Handle(queue), subscription)
        .map(|_| 0)
        .unwrap_or_else(|e| -errno(e))
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_post(queue: u32) -> i32 {
    sys::event_post(Handle(queue), 0, 0)
        .map(|_| 0)
        .unwrap_or_else(|e| -errno(e))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_dross_event_wait(
    queue: u32,
    rearm: *const u64,
    n: usize,
    output: *mut dross_rt::abi::event::Event,
    capacity: usize,
    deadline: u64,
) -> i32 {
    if capacity == 0
        || capacity > 64
        || n > capacity
        || output.is_null()
        || (n != 0 && rearm.is_null())
    {
        return -22;
    }
    let rearm = if n == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(rearm, n) }
    };
    match sys::event_wait(
        Handle(queue),
        rearm,
        unsafe { slice::from_raw_parts_mut(output, capacity) },
        deadline,
    ) {
        Ok(count) => count as i32,
        Err(Error::TimedOut) => 0,
        Err(error) => -errno(error),
    }
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_clock() -> u64 {
    sys::clock()
}
