//! Owned byte-stream endpoints over native data channels.
use alloc::boxed::Box;
use dross_rt::{
    Error, Handle,
    abi::{event, rights::*},
    deadline::Deadline,
    events::Events,
    owned::Channel,
    sys,
};
struct Pipe {
    endpoint: Channel,
    reading: bool,
}
impl Pipe {
    fn rights(&self) -> u32 {
        (if self.reading { READ } else { WRITE }) | TRANSFER | DUPLICATE | WAIT
    }
}
unsafe fn pipe<'a>(id: usize) -> &'a Pipe {
    unsafe { &*(id as *const Pipe) }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_pipe_handle(id: usize) -> u32 {
    unsafe { pipe(id) }.endpoint.as_handle().as_raw().0
}
pub(crate) fn adopt(endpoint: Channel, reading: bool) -> usize {
    Box::into_raw(Box::new(Pipe { endpoint, reading })) as usize
}
pub(crate) unsafe fn duplicate(id: usize, reading: bool) -> Result<Channel, Error> {
    let p = unsafe { pipe(id) };
    if p.reading != reading {
        return Err(Error::AccessDenied);
    }
    p.endpoint.try_duplicate(p.rights())
}
fn owned(handle: Handle) -> Channel {
    // The caller adopts only CHANNEL_CREATE results or duplicates of them.
    unsafe { Channel::from_raw(handle) }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_pipe_create(reader: *mut usize, writer: *mut usize) -> i32 {
    let result = (|| {
        let (a, b) = sys::channel_create()?;
        let (a, b) = (owned(a), owned(b));
        let read = owned(sys::dup(
            a.as_handle().as_raw(),
            READ | TRANSFER | DUPLICATE | WAIT,
        )?);
        let write = owned(sys::dup(
            b.as_handle().as_raw(),
            WRITE | TRANSFER | DUPLICATE | WAIT,
        )?);
        unsafe {
            *reader = Box::into_raw(Box::new(Pipe {
                endpoint: read,
                reading: true,
            })) as usize;
            *writer = Box::into_raw(Box::new(Pipe {
                endpoint: write,
                reading: false,
            })) as usize;
        }
        Ok::<(), Error>(())
    })();
    result.err().map_or(0, |e| e as i32)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_pipe_clone(id: usize, out: *mut usize) -> i32 {
    let p = unsafe { pipe(id) };
    match sys::dup(p.endpoint.as_handle().as_raw(), p.rights()) {
        Ok(h) => {
            unsafe {
                *out = Box::into_raw(Box::new(Pipe {
                    endpoint: owned(h),
                    reading: p.reading,
                })) as usize;
            }
            0
        }
        Err(e) => e as i32,
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_pipe_close(id: usize) {
    drop(unsafe { Box::from_raw(id as *mut Pipe) });
}
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn dross_host_pipe_read(
    id: usize,
    bytes: *mut u8,
    length: usize,
) -> isize {
    let p = unsafe { pipe(id) };
    if !p.reading {
        return Error::AccessDenied as isize;
    }
    if length == 0 {
        return 0;
    }
    let bytes = unsafe { core::slice::from_raw_parts_mut(bytes, length.min(64 << 10)) };
    loop {
        match sys::channel_read_bytes(p.endpoint.as_handle().as_raw(), bytes, dross_rt::FOREVER) {
            Ok(0) => {} // Empty channel messages are not byte-stream EOF.
            Ok(n) => return n as isize,
            Err(Error::PeerClosed) => return 0,
            Err(e) => return e as isize,
        }
    }
}
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn dross_host_pipe_write(
    id: usize,
    bytes: *const u8,
    length: usize,
) -> isize {
    let p = unsafe { pipe(id) };
    if p.reading {
        return Error::AccessDenied as isize;
    }
    if length == 0 {
        return 0;
    }
    // One write up to this size is atomic across duplicated writers. Larger
    // writes make progress in chunks, with native WRITABLE backpressure.
    let bytes = unsafe { core::slice::from_raw_parts(bytes, length.min(4096)) };
    let mut waiting = None;
    loop {
        match sys::channel_write(p.endpoint.as_handle().as_raw(), bytes, &[]) {
            Ok(()) => return bytes.len() as isize,
            Err(Error::ShouldWait) => {}
            Err(e) => return e as isize,
        }
        if waiting.is_none() {
            let mut events = match Events::new(1) {
                Ok(e) => e,
                Err(e) => return e as isize,
            };
            if let Err(e) = events.watch(
                p.endpoint.as_handle().as_untyped(),
                event::WRITABLE | event::PEER_CLOSED,
                1,
            ) {
                return e as isize;
            }
            waiting = Some(events);
            // Subscribe before retrying, so space freed during registration
            // cannot leave a writer asleep behind an already-writable pipe.
            continue;
        }
        if let Err(e) = waiting.as_mut().unwrap().wait(Deadline::FOREVER) {
            return e as isize;
        }
    }
}
