use crate::{
    Error, Result,
    client::Connection,
    files::{File, Files, Operation},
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

type ClientFile = File<NativeTransport>;
static FILES: LazyLock<Mutex<Files<NativeTransport>>> =
    LazyLock::new(|| Mutex::new(Files::default()));
static RETAINED_FILES: LazyLock<Mutex<Vec<Arc<ClientFile>>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));
static DEFAULT: OnceLock<i32> = OnceLock::new();
static INITIALIZING: AtomicBool = AtomicBool::new(false);

struct Mapping {
    bytes: u64,
    _memory: Arc<NativeMemory>,
}
static MAPPINGS: LazyLock<Mutex<BTreeMap<u64, Mapping>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

fn client(fd: i32) -> Result<Operation<NativeTransport>> {
    let mut files = FILES.lock().unwrap();
    // The driver's device enumeration asks about the anchor before it opens one (Files::revive).
    files.revive(fd)?;
    files.acquire(fd)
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
    let connection = Connection::admit(NativeTransport::new(channel))?;
    let fd = FILES.lock().unwrap().initialize(connection)?;
    DEFAULT.set(fd).map_err(|_| Error::PROTOCOL)?;
    Ok(())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_agx_initialize(channel: u32) -> i32 {
    status(unsafe { initialize_channel(channel) })
}

/// Gives the adapter the factory it reconnects through when the owner restarted (apple-agxd RESTART.md): after
/// that, opening a device on the lost anchor CONNECTs through `channel` for a fresh connection. Without it the
/// first connection is the program's only one. The adapter owns `channel` from the call on, keeps it for the
/// life of the process and only writes CONNECT requests on it.
pub fn hold_factory(channel: u32) -> Result<()> {
    let factory = dross_rt::sys::Handle(channel);
    FILES.lock().unwrap().set_reconnect(Box::new(move || {
        // Logged: the device then only looks absent (slot-20261114-1319: windowd's reconnect after an owner restart).
        let channel = dross_rt::protocol::gpu::connect(factory).map_err(|error| {
            dross_rt::sys::log(&format!("native-agx: reconnect through the GPU factory: {error:?}"));
            Error::NO_DEVICE
        })?;
        // SAFETY: CONNECT's reply moved this new channel to us alone.
        let channel = unsafe { channel_from_raw(channel.0)? };
        Connection::admit(NativeTransport::new(channel))
    }));
    Ok(())
}

#[unsafe(no_mangle)]
pub extern "C" fn dross_agx_default_fd() -> i32 {
    DEFAULT.get().copied().unwrap_or(-Error::NO_DEVICE.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn dross_agx_fd_open(fd: i32) -> i32 {
    FILES.lock().unwrap().open(fd).unwrap_or_else(|e| -e.0)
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
    let closed = match FILES.lock().unwrap().close(fd) {
        Ok(file) => file,
        Err(error) => return -error.0,
    };
    if let Some(file) = closed {
        if let Err(error) = file.finish_close() {
            if !owner_replaced(&file) {
                retain_file(file, error);
            }
            file.abandon();
            dross_rt::sys::log("native-agx: a lost file closed: its owner has gone and an owner answers again");
        }
    }
    0
}

/// How long a close on a lost file tries to reach an owner again before it parks (`retain_file`).
const REACH_OWNER_NS: u64 = 30_000_000_000;

/// Whether `file`'s close may end though its owner never answered it: its owner's end is closed, and an owner answers
/// through the factory again (`Files::reach_owner`), both within REACH_OWNER_NS. An app that destroys its device after
/// a GPU owner restart then goes on (#2056: vkQuake's main thread parked in VkDevice destruction,
/// results/apple-m2/m2-gpu/agxd-cpu/slot-7211-20261115-1418).
fn owner_replaced(file: &ClientFile) -> bool {
    let until = dross_rt::sys::clock().saturating_add(REACH_OWNER_NS);
    // The owner closes a lost realm's endpoint only once the realm has retired, which comes some time after the loss
    // the app saw (166 ms on hallow, results/apple-m2/m2-gpu/agxd-fence/slot-20261115-1528-resume): wait for it.
    while !file.owner_gone() {
        if dross_rt::sys::clock() >= until {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    loop {
        match FILES.lock().unwrap().reach_owner() {
            Ok(reached) => return reached,
            Err(_) if dross_rt::sys::clock() < until => std::thread::sleep(std::time::Duration::from_millis(200)),
            Err(_) => return false,
        }
    }
}

fn retain_file(file: Arc<ClientFile>, error: Error) -> ! {
    // A void Mesa destructor must not turn unknown retirement into an ordinary
    // close. Root even allocation-failure custody before parking this thread.
    let mut retained = RETAINED_FILES.lock().unwrap_or_else(|p| p.into_inner());
    if retained.try_reserve(1).is_ok() {
        retained.push(file);
    } else {
        std::mem::forget(file);
    }
    drop(retained);
    use std::io::Write;
    let _ = writeln!(
        std::io::stderr(),
        "native-agx: FILE_CUSTODY_RETAINED errno={}",
        error.0
    );
    loop {
        std::thread::park();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn dross_agx_fd_valid(fd: i32) -> i32 {
    status(client(fd).map(|_| ()))
}

fn with_client(fd: i32, body: impl FnOnce(&Operation<NativeTransport>) -> i32) -> i32 {
    match client(fd) {
        Ok(call) => body(&call),
        Err(error) => -error.0,
    }
}

// SAFETY: only synchronous C projection callbacks borrow this opaque pointer;
// the Rust ioctl wrapper owns its Operation until that entire call returns.
unsafe fn with_call(
    pointer: *const c_void,
    body: impl FnOnce(&Operation<NativeTransport>) -> i32,
) -> i32 {
    match unsafe { (pointer as *const Operation<NativeTransport>).as_ref() } {
        Some(call) => body(call),
        None => -Error::FAULT.0,
    }
}

unsafe extern "C" {
    fn dross_agx_uapi_project(call: *const c_void, request: u32, argument: *mut c_void) -> i32;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_agx_uapi_ioctl(fd: i32, request: u32, argument: *mut c_void) -> i32 {
    with_client(fd, |call| unsafe {
        dross_agx_uapi_project(
            call as *const Operation<NativeTransport> as *const c_void,
            request,
            argument,
        )
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_agx_identity_word(fd: i32, field: u32, out: *mut u64) -> i32 {
    with_client(fd, |call| unsafe { identity_word(call, field, out) })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_agx_call_identity_word(
    call: *const c_void,
    field: u32,
    out: *mut u64,
) -> i32 {
    unsafe { with_call(call, |call| identity_word(call, field, out)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_agx_identity_text(
    fd: i32,
    field: u32,
    out: *mut u8,
    capacity: usize,
    length: *mut usize,
) -> i32 {
    with_client(fd, |call| unsafe {
        identity_text(call, field, out, capacity, length)
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_agx_call_identity_text(
    call: *const c_void,
    field: u32,
    out: *mut u8,
    capacity: usize,
    length: *mut usize,
) -> i32 {
    unsafe {
        with_call(call, |call| {
            identity_text(call, field, out, capacity, length)
        })
    }
}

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
    with_client(fd, |call| unsafe {
        rpc_body(call, op, body, bytes, output, capacity, output_bytes)
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_agx_call_rpc_body(
    call: *const c_void,
    op: u16,
    body: *const u8,
    bytes: usize,
    output: *mut u8,
    capacity: usize,
    output_bytes: *mut usize,
) -> i32 {
    unsafe {
        with_call(call, |call| {
            rpc_body(call, op, body, bytes, output, capacity, output_bytes)
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_agx_map_cookie(fd: i32, bo: u32, out: *mut u64) -> i32 {
    with_client(fd, |call| unsafe { map_cookie(call, bo, out) })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_agx_call_map_cookie(
    call: *const c_void,
    bo: u32,
    out: *mut u64,
) -> i32 {
    unsafe { with_call(call, |call| map_cookie(call, bo, out)) }
}

unsafe fn identity_word(c: &Operation<NativeTransport>, field: u32, out: *mut u64) -> i32 {
    status((|| {
        if out.is_null() {
            return Err(Error::FAULT);
        }
        let value = match field {
            0 => c.identity().major as u64,
            1 => c.identity().minor as u64,
            2 => c.identity().patch as u64,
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

unsafe fn identity_text(
    c: &Operation<NativeTransport>,
    field: u32,
    out: *mut u8,
    capacity: usize,
    length: *mut usize,
) -> i32 {
    status((|| {
        if length.is_null() || capacity > 256 || capacity > 0 && out.is_null() {
            return Err(Error::FAULT);
        }
        let text = match field {
            0 => &c.identity().name,
            1 => &c.identity().date,
            2 => &c.identity().description,
            3 => &c.identity().compatible,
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
unsafe fn rpc_body(
    call: &Operation<NativeTransport>,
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
            // BoImport needs its Memory and has its own entry point; the header
            // check refuses it here.
            import_memory: false,
        };
        let mut channel = header.encode().map_err(|_| Error::INVALID)?.to_vec();
        if !memory {
            channel.extend_from_slice(body);
        }
        let request = wire::decode_request(&channel, memory.then_some(body))
            .map_err(crate::input_error)?
            .request;
        let started = dross_rt::sys::clock();
        let reply = call.request(request);
        crate::timing::record(
            op,
            dross_rt::sys::clock().saturating_sub(started),
            reply.is_ok(),
        );
        let reply = reply?;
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

/// Resolve the caller's own mapping to its Memory and import that range. The
/// address never crosses the channel; the owner receives a Memory handle.
unsafe fn import_host(
    call: &Operation<NativeTransport>,
    address: u64,
    size: u64,
    flags: u32,
    vm: u32,
    out: *mut u32,
) -> i32 {
    status((|| {
        if out.is_null() {
            return Err(Error::INVALID);
        }
        let (memory, offset, available) =
            dross_rt::sys::vm_memory(address).map_err(crate::native::error)?;
        let result = if available < size || offset % 16384 != 0 {
            Err(Error::INVALID)
        } else {
            call.import(memory.0, offset, size, flags, vm)
        };
        let _ = dross_rt::sys::close(memory);
        // SAFETY: checked non-null caller-owned output word.
        unsafe { *out = result? };
        Ok(())
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_agx_call_import_host(
    call: *const c_void,
    address: u64,
    size: u64,
    flags: u32,
    vm: u32,
    out: *mut u32,
) -> i32 {
    unsafe {
        with_call(call, |call| {
            import_host(call, address, size, flags, vm, out)
        })
    }
}

unsafe fn map_cookie(call: &Operation<NativeTransport>, bo: u32, out: *mut u64) -> i32 {
    status((|| {
        if out.is_null() {
            return Err(Error::FAULT);
        }
        let cookie = call.map_cookie(bo)?;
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
        let anonymous = fd == -1 && flags == (2 | 0x20) && offset == 0;
        let call = if anonymous { None } else { Some(client(fd)?) };
        let (memory, at) = if anonymous {
            (Arc::new(NativeMemory::anonymous(bytes)?), 0)
        } else {
            if flags != 1 {
                return Err(Error::UNSUPPORTED);
            }
            call.as_ref()
                .ok_or(Error::BAD_FD)?
                .memory(offset as u64, bytes)?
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
