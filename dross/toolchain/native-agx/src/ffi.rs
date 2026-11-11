use crate::{
    Error, Result,
    client::Connection,
    descriptors::Descriptors,
    native::{NativeMemory, NativeTransport, channel_from_raw, copy_user},
};
use apple_agx_service::wire::{self, Op};
use dross_abi::vm;
use std::{
    collections::BTreeMap,
    ffi::c_void,
    sync::{
        Arc, LazyLock, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

type Client = Connection<NativeTransport>;
static FILES: LazyLock<Mutex<Descriptors<Client>>> =
    LazyLock::new(|| Mutex::new(Descriptors::default()));
static DEFAULT: OnceLock<i32> = OnceLock::new();
static INITIALIZING: AtomicBool = AtomicBool::new(false);

struct Mapping {
    bytes: u64,
    _memory: Arc<NativeMemory>,
}
static MAPPINGS: LazyLock<Mutex<BTreeMap<u64, Mapping>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

fn client(fd: i32) -> Result<Arc<Client>> {
    FILES.lock().unwrap().get(fd)
}
fn status(result: Result<()>) -> i32 {
    result.map_or_else(|e| -e.0, |_| 0)
}

/// Transfers exactly one renderer's delegated channel to the adapter.
///
/// # Safety
/// `channel` must name a uniquely owned handle. It must not be reused or closed
/// by the caller after this call, including on failure.
pub unsafe fn initialize_channel(channel: u32) -> Result<()> {
    dross_c_runtime::link();
    let channel = unsafe { channel_from_raw(channel)? };
    if DEFAULT.get().is_some()
        || INITIALIZING
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
    {
        return Err(Error::BUSY);
    }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            INITIALIZING.store(false, Ordering::Release);
        }
    }
    let _guard = Guard;
    let connection = Arc::new(Connection::admit(NativeTransport::new(channel))?);
    let fd = FILES.lock().unwrap().insert(connection, 0)?;
    DEFAULT.set(fd).map_err(|_| Error::PROTOCOL)?;
    Ok(())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_agx_initialize(channel: u32) -> i32 {
    status(unsafe { initialize_channel(channel) })
}

#[unsafe(no_mangle)]
pub extern "C" fn dross_agx_default_fd() -> i32 {
    DEFAULT.get().copied().unwrap_or(-Error::NO_DEVICE.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn dross_agx_fd_duplicate(fd: i32, minimum: i32) -> i32 {
    FILES
        .lock()
        .unwrap()
        .duplicate(fd, minimum)
        .unwrap_or_else(|e| -e.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn dross_agx_fd_close(fd: i32) -> i32 {
    // The initial private token anchors this renderer's connection for process
    // lifetime, as the existing native GPU initialization contract does.
    if DEFAULT.get().is_some_and(|&root| root == fd) {
        return -Error::ACCESS.0;
    }
    status(FILES.lock().unwrap().close(fd))
}

#[unsafe(no_mangle)]
pub extern "C" fn dross_agx_fd_valid(fd: i32) -> i32 {
    status(client(fd).map(|_| ()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_agx_identity_word(fd: i32, field: u32, out: *mut u64) -> i32 {
    status((|| {
        if out.is_null() {
            return Err(Error::FAULT);
        }
        let c = client(fd)?;
        let value = match field {
            0 => c.identity.major as u64,
            1 => c.identity.minor as u64,
            2 => c.identity.patch as u64,
            // A private render-token identity, not physical GPU capability data.
            3 => *DEFAULT.get().ok_or(Error::NO_DEVICE)? as u64,
            _ => return Err(Error::INVALID),
        };
        unsafe {
            out.write(value);
        }
        Ok(())
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_agx_identity_text(
    fd: i32,
    field: u32,
    out: *mut u8,
    capacity: usize,
    length: *mut usize,
) -> i32 {
    status((|| {
        if length.is_null() || capacity > 256 || capacity > 0 && out.is_null() {
            return Err(Error::FAULT);
        }
        let c = client(fd)?;
        let text = match field {
            0 => &c.identity.name,
            1 => &c.identity.date,
            2 => &c.identity.description,
            3 => &c.identity.compatible,
            _ => return Err(Error::INVALID),
        };
        unsafe {
            length.write(text.len());
            if capacity > 0 {
                std::ptr::copy_nonoverlapping(text.as_ptr(), out, capacity.min(text.len()));
            }
        }
        Ok(())
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_agx_copy_user(
    address: u64,
    buffer: *mut u8,
    bytes: usize,
    write: i32,
) -> i32 {
    status((|| {
        if bytes > wire::MAX_BODY_BYTES || bytes > 0 && buffer.is_null() || !matches!(write, 0 | 1)
        {
            return Err(Error::INVALID);
        }
        if bytes == 0 {
            return Ok(());
        }
        let slice = unsafe { std::slice::from_raw_parts_mut(buffer, bytes) };
        copy_user(address, slice, write != 0)
    })())
}

fn operation(value: u16) -> Result<Op> {
    const OPS: [Op; 22] = [
        Op::Hello,
        Op::GetCap,
        Op::GetParams,
        Op::GetTime,
        Op::VmCreate,
        Op::VmDestroy,
        Op::VmBind,
        Op::BoCreate,
        Op::BoMap,
        Op::BoClose,
        Op::ObjectBind,
        Op::ObjectUnbind,
        Op::QueueCreate,
        Op::QueueDestroy,
        Op::Submit,
        Op::SyncCreate,
        Op::SyncDestroy,
        Op::SyncReset,
        Op::SyncSignal,
        Op::SyncTransfer,
        Op::SyncWait,
        Op::SyncQuery,
    ];
    OPS.into_iter()
        .find(|op| *op as u16 == value)
        .ok_or(Error::UNSUPPORTED)
}

/// C supplies a canonical pointer-free body. Decode it with the actual service
/// codec before sending; no C layout or caller pointer crosses the channel.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_agx_rpc_body(
    fd: i32,
    op: u16,
    body: *const u8,
    bytes: usize,
    output: *mut u8,
    capacity: usize,
    output_bytes: *mut usize,
) -> i32 {
    status((|| {
        if bytes > wire::MAX_BODY_BYTES
            || bytes > 0 && body.is_null()
            || capacity > wire::MAX_BODY_BYTES
            || capacity > 0 && output.is_null()
            || output_bytes.is_null()
        {
            return Err(Error::INVALID);
        }
        let op = operation(op)?;
        if matches!(op, Op::Hello | Op::BoMap) {
            return Err(Error::INVALID);
        }
        let body = if bytes == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(body, bytes) }
        };
        let memory = bytes + wire::HEADER_BYTES > wire::NATIVE_MESSAGE_BYTES;
        let header = wire::Header {
            op,
            request_id: 1,
            body_bytes: bytes as u32,
            status: 0,
            reply: false,
            body_memory: memory,
            bo_memory: false,
        };
        let mut channel = header.encode().map_err(|_| Error::INVALID)?.to_vec();
        if !memory {
            channel.extend_from_slice(body);
        }
        let request = wire::decode_request(&channel, memory.then_some(body))
            .map_err(crate::input_error)?
            .request;
        let reply = client(fd)?.request(request)?;
        let packet = wire::encode_reply(&wire::ReplyPacket {
            request_id: 1,
            op,
            result: Ok(reply),
        })
        .map_err(|_| Error::PROTOCOL)?;
        if packet.body.len() > capacity {
            return Err(Error::PROTOCOL);
        }
        unsafe {
            if !packet.body.is_empty() {
                std::ptr::copy_nonoverlapping(packet.body.as_ptr(), output, packet.body.len());
            }
            output_bytes.write(packet.body.len());
        }
        Ok(())
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_agx_map_cookie(fd: i32, bo: u32, out: *mut u64) -> i32 {
    status((|| {
        if out.is_null() {
            return Err(Error::FAULT);
        }
        let cookie = client(fd)?.map_cookie(bo)?;
        unsafe {
            out.write(cookie);
        }
        Ok(())
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_agx_map(
    fd: i32,
    offset: i64,
    length: usize,
    prot: i32,
    flags: i32,
    output: *mut *mut c_void,
) -> i32 {
    status((|| {
        if output.is_null()
            || length == 0
            || offset < 0
            || offset % 4096 != 0
            || prot & !3 != 0
            || flags & !(1 | 2 | 0x20) != 0
        {
            return Err(Error::INVALID);
        }
        let bytes = (length as u64)
            .checked_add(4095)
            .map(|n| n & !4095)
            .ok_or(Error::OVERFLOW)?;
        let (memory, at) = if fd == -1 && flags == (2 | 0x20) && offset == 0 {
            (Arc::new(NativeMemory::anonymous(bytes)?), 0)
        } else {
            if flags != 1 {
                return Err(Error::UNSUPPORTED);
            }
            let c = client(fd)?;
            let found = c.buffers.lock().unwrap().lookup(offset as u64, bytes)?;
            found
        };
        let permissions =
            if prot & 1 != 0 { vm::READ } else { 0 } | if prot & 2 != 0 { vm::WRITE } else { 0 };
        let address = memory.map(at, bytes, permissions)?;
        let mut mappings = MAPPINGS.lock().unwrap();
        if mappings.contains_key(&address) {
            // Do not unmap the older live lease if a kernel response collides.
            return Err(Error::PROTOCOL);
        }
        mappings.insert(
            address,
            Mapping {
                bytes,
                _memory: memory,
            },
        );
        unsafe {
            output.write(address as *mut c_void);
        }
        Ok(())
    })())
}

#[unsafe(no_mangle)]
pub extern "C" fn dross_agx_unmap(address: u64, length: usize) -> i32 {
    status((|| {
        let bytes = (length as u64)
            .checked_add(4095)
            .map(|n| n & !4095)
            .ok_or(Error::OVERFLOW)?;
        if bytes == 0 || !address.is_multiple_of(4096) {
            return Err(Error::INVALID);
        }
        let mut mappings = MAPPINGS.lock().unwrap();
        let mapping = mappings.get(&address).ok_or(Error::INVALID)?;
        if mapping.bytes != bytes {
            return Err(Error::UNSUPPORTED);
        }
        NativeMemory::unmap(address, bytes)?;
        mappings.remove(&address);
        Ok(())
    })())
}
