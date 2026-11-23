//! Native children receive only fresh filesystem RPC and explicit stdio channels.
use alloc::{format, vec::Vec};
use core::{
    slice,
    sync::atomic::{AtomicUsize, Ordering},
};
use dross_rt::{
    Error, Handle, Lock,
    abi::{rights, vm},
    bootstrap::Bootstrap,
    launch,
    owned::{Channel, Memory, Message, OwnedHandle},
    protocol::filesystem::{File, open_flags},
    sync::Mutex,
    sys,
};

// Versioned length-prefixed bytes, rather than newline-delimited bootstrap
// values: argv and environment may contain newlines and non-UTF-8 bytes.
const MAGIC: &[u8; 8] = b"DRSSTD01";
const LIMIT: usize = 1 << 20;
struct Startup {
    exe: Vec<u8>,
    cwd: Vec<u8>,
    args: Vec<Vec<u8>>,
    env: Vec<(Vec<u8>, Vec<u8>)>,
}
static STARTUP: Lock<Option<Startup>> = Lock::new(None);
// Pipe IDs are aligned heap pointers. These small values describe non-pipe modes.
const FILE_STREAM: usize = 2;
static FILES: [Mutex<Option<File>>; 3] = [const { Mutex::new(None) }; 3];
static STDIO: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];

fn field<'a>(bytes: &mut &'a [u8]) -> Result<&'a [u8], Error> {
    let n = u32::from_le_bytes(
        bytes
            .get(..4)
            .ok_or(Error::InvalidArgs)?
            .try_into()
            .unwrap(),
    ) as usize;
    let result = bytes.get(4..4 + n).ok_or(Error::InvalidArgs)?;
    *bytes = &bytes[4 + n..];
    if result.contains(&0) {
        return Err(Error::InvalidArgs);
    }
    Ok(result)
}
fn decode(bytes: &[u8]) -> Result<(Startup, [u8; 3]), Error> {
    if bytes.len() > LIMIT || bytes.get(..8) != Some(MAGIC) {
        return Err(Error::InvalidArgs);
    }
    let a = u32::from_le_bytes(
        bytes
            .get(8..12)
            .ok_or(Error::InvalidArgs)?
            .try_into()
            .unwrap(),
    ) as usize;
    let e = u32::from_le_bytes(
        bytes
            .get(12..16)
            .ok_or(Error::InvalidArgs)?
            .try_into()
            .unwrap(),
    ) as usize;
    let modes: [u8; 3] = bytes
        .get(16..19)
        .ok_or(Error::InvalidArgs)?
        .try_into()
        .unwrap();
    if a == 0 || a + e * 2 > 16384 || modes.iter().any(|&m| m > 3) || bytes.get(19) != Some(&0) {
        return Err(Error::InvalidArgs);
    }
    let mut tail = &bytes[20..];
    let exe = field(&mut tail)?.to_vec();
    let cwd = field(&mut tail)?.to_vec();
    let mut args = Vec::new();
    for _ in 0..a {
        args.push(field(&mut tail)?.to_vec());
    }
    let mut env = Vec::new();
    for _ in 0..e {
        let key = field(&mut tail)?;
        let value = field(&mut tail)?;
        if key.is_empty() || key.contains(&b'=') {
            return Err(Error::InvalidArgs);
        }
        env.push((key.to_vec(), value.to_vec()));
    }
    if !tail.is_empty() || exe.is_empty() || !cwd.starts_with(b"/") {
        return Err(Error::InvalidArgs);
    }
    Ok((
        Startup {
            exe,
            cwd,
            args,
            env,
        },
        modes,
    ))
}
fn take(boot: &mut Bootstrap, name: &str) -> Option<Handle> {
    boot.handles
        .iter()
        .position(|(n, _)| n == name)
        .map(|i| boot.handles.swap_remove(i).1)
}
pub(crate) fn initialize(boot: &mut Bootstrap) -> Result<bool, Error> {
    let Some(raw) = take(boot, "std-startup") else {
        return Ok(false);
    };
    let memory = unsafe { OwnedHandle::from_raw(raw) }
        .try_into_memory()
        .map_err(|e| e.error)?;
    let length = memory.size()?;
    if length == 0 || length > LIMIT as u64 {
        return Err(Error::InvalidArgs);
    }
    let mapped = memory.map(0, length, vm::READ)?;
    let bytes = unsafe { slice::from_raw_parts(mapped.as_ptr(), length as usize) };
    // A zero-filled page tail follows the encoded length.
    let n = u32::from_le_bytes(
        bytes
            .get(..4)
            .ok_or(Error::InvalidArgs)?
            .try_into()
            .unwrap(),
    ) as usize;
    let (mut startup, modes) = decode(bytes.get(4..4 + n).ok_or(Error::InvalidArgs)?)?;
    for (index, mode) in modes.into_iter().enumerate() {
        let value = match mode {
            0 => 0,
            1 => 1,
            2 => {
                let raw = take(boot, &format!("stdio/{index}")).ok_or(Error::InvalidArgs)?;
                let raw: OwnedHandle = unsafe { OwnedHandle::from_raw(raw) };
                if index == 0 {
                    sys::channel_read_bytes(raw.as_handle().as_raw(), &mut [], 0)?;
                } else {
                    sys::channel_progress(raw.as_handle().as_raw())?;
                }
                let raw = raw.into_raw();
                // The kernel verified this channel's type and operation rights.
                let channel = unsafe { Channel::from_raw(raw) };
                super::pipes::adopt(channel, index == 0)
            }
            3 => {
                let raw = take(boot, &format!("stdio/{index}")).ok_or(Error::InvalidArgs)?;
                let endpoint = unsafe { OwnedHandle::from_raw(raw) };
                *FILES[index].lock() =
                    Some(File::new(endpoint).map_err(super::files::service_error)?);
                FILE_STREAM
            }
            _ => return Err(Error::InvalidArgs),
        };
        STDIO[index].store(value, Ordering::Release);
    }
    super::ARGS.with(|args| *args = core::mem::take(&mut startup.args));
    STARTUP.with(|slot| *slot = Some(startup));
    Ok(true)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_startup(
    kind: u32,
    index: usize,
    out: *mut u8,
    capacity: usize,
) -> isize {
    STARTUP.with(|slot| {
        let bytes = match (slot.as_ref(), kind) {
            (Some(s), 0) => Some(s.exe.as_slice()),
            (Some(s), 1) => Some(s.cwd.as_slice()),
            (Some(s), 2) => s.env.get(index).map(|(k, _)| k.as_slice()),
            (Some(s), 3) => s.env.get(index).map(|(_, v)| v.as_slice()),
            (None, 1) => Some(b"/".as_slice()),
            _ => None,
        };
        let Some(bytes) = bytes else {
            return -1;
        };
        if capacity != 0 {
            if capacity < bytes.len() {
                return -1;
            }
            unsafe {
                core::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
            }
        }
        bytes.len() as isize
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_stdio(fd: usize, bytes: *mut u8, length: usize) -> isize {
    let Some(slot) = STDIO.get(fd) else {
        return Error::InvalidArgs as isize;
    };
    match slot.load(Ordering::Acquire) {
        0 if fd != 0 => match unsafe { super::dross_host_write(bytes, length) } {
            -2 => Error::ShouldWait as isize,
            -1 => Error::PeerClosed as isize,
            n => n,
        },
        0 => 0,
        1 => {
            if fd == 0 {
                0
            } else {
                length as isize
            }
        }
        FILE_STREAM => {
            let mut file = FILES[fd].lock();
            let file = file.as_mut().unwrap();
            let result = if fd == 0 {
                file.read_stream(length, super::files::deadline())
                    .map(|data| {
                        unsafe {
                            core::ptr::copy_nonoverlapping(data.as_ptr(), bytes, data.len());
                        }
                        data.len()
                    })
            } else {
                file.write_stream(
                    unsafe { slice::from_raw_parts(bytes, length) },
                    super::files::deadline(),
                )
            };
            // Keep filesystem statuses distinct from pipe/kernel errors on this ABI.
            result.map_or_else(|e| -256 - super::files::error(e) as isize, |n| n as isize)
        }
        id if fd == 0 => unsafe { super::pipes::dross_host_pipe_read(id, bytes, length) },
        id => unsafe { super::pipes::dross_host_pipe_write(id, bytes, length) },
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_spawn(
    bytes: *const u8,
    length: usize,
    io: *const usize,
    out: *mut u32,
    pid: *mut u32,
) -> i32 {
    unsafe { dross_host_spawn_network(0, 0, 0, bytes, length, io, out, pid) }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_spawn_network(
    connect: u32,
    resolver: u32,
    services: u32,
    bytes: *const u8,
    length: usize,
    io: *const usize,
    out: *mut u32,
    pid: *mut u32,
) -> i32 {
    // Take ownership before validating any other field so failure closes all grants.
    let grants = [
        ("network-tcp", connect),
        ("resolver", resolver),
        ("network-services", services),
    ]
    .map(|(name, handle)| {
        (
            name,
            (handle != 0).then(|| unsafe { OwnedHandle::from_raw(Handle(handle)) }),
        )
    });
    let result = (|| {
        if length > LIMIT - 4 {
            return Err(Error::InvalidArgs);
        }
        let bytes = unsafe { slice::from_raw_parts(bytes, length) };
        let (startup, _) = decode(bytes)?;
        let exe = core::str::from_utf8(&startup.exe).map_err(|_| Error::InvalidArgs)?;
        let image = super::files::executable(exe)?;
        // Verify cwd before launching, and delegate a NEW root connection.
        super::files::check_directory(
            core::str::from_utf8(&startup.cwd).map_err(|_| Error::InvalidArgs)?,
        )?;
        let root = super::files::delegate()?;
        let io = unsafe { slice::from_raw_parts(io, 6) };
        let mut encoded = bytes.to_vec();
        let mut message = Message::new();
        message.try_extend_bytes(b"@std-startup\n@files\n")?;
        let mut channels = Vec::new();
        let mut console = None;
        for index in 0..3 {
            let (kind, id) = (io[index * 2], io[index * 2 + 1]);
            let access = if index == 0 {
                open_flags::READ
            } else {
                open_flags::WRITE
            };
            let (mode, endpoint) = match kind {
                0 => (1, None), // null
                1 | 3 => {
                    // inherit this or another parent stream
                    let source = if kind == 3 { id } else { index };
                    if source >= 3 || (source == 0) != (index == 0) {
                        return Err(Error::InvalidArgs);
                    }
                    match STDIO[source].load(Ordering::Acquire) {
                        0 => {
                            let raw = super::CONSOLE.load(Ordering::Acquire);
                            if index != 0 && raw != 0 && console.is_none() {
                                let h = sys::dup(
                                    Handle(raw),
                                    rights::WRITE | rights::TRANSFER | rights::DUPLICATE,
                                )?;
                                console = Some(unsafe { OwnedHandle::from_raw(h) });
                            }
                            (0, None)
                        }
                        1 => (1, None),
                        FILE_STREAM => {
                            let endpoint = FILES[source]
                                .lock()
                                .as_mut()
                                .unwrap()
                                .clone_stream(access, super::files::deadline())
                                .map_err(super::files::service_error)?;
                            (3, Some(endpoint))
                        }
                        p => (
                            2,
                            Some(unsafe { super::pipes::duplicate(p, index == 0) }?.into_untyped()),
                        ),
                    }
                }
                2 => (
                    2,
                    Some(unsafe { super::pipes::duplicate(id, index == 0) }?.into_untyped()),
                ),
                4 => (
                    3,
                    Some(unsafe { super::files::delegate_stdio(id, access) }?),
                ),
                _ => return Err(Error::InvalidArgs),
            };
            encoded[16 + index] = mode;
            if let Some(endpoint) = endpoint {
                message.try_extend_bytes(format!("@stdio/{index}\n").as_bytes())?;
                channels.push(endpoint);
            }
        }
        let total = (encoded.len() + 4 + 4095) & !4095;
        let memory = Memory::create(total as u64, 0)?;
        let mapping = memory.map(0, total as u64, vm::READ | vm::WRITE)?;
        unsafe {
            let ptr = mapping.as_mut_ptr().unwrap();
            core::ptr::copy_nonoverlapping((encoded.len() as u32).to_le_bytes().as_ptr(), ptr, 4);
            core::ptr::copy_nonoverlapping(encoded.as_ptr(), ptr.add(4), encoded.len());
        }
        drop(mapping);
        let memory = memory.try_duplicate(rights::READ | rights::MAP | rights::TRANSFER)?;
        for h in [memory.into_untyped(), root].into_iter().chain(channels) {
            message.try_push_handle(h).map_err(|e| e.error)?;
        }
        if let Some(console) = console {
            message.try_extend_bytes(b"@console\n")?;
            message.try_push_handle(console).map_err(|e| e.error)?;
        }
        for (name, grant) in grants {
            if let Some(grant) = grant {
                message.try_extend_bytes(format!("@{name}\n").as_bytes())?;
                message.try_push_handle(grant).map_err(|e| e.error)?;
            }
        }
        // Wall-clock anchor uses the same boot epoch as the parent.
        let epoch = super::BOOT_EPOCH.load(Ordering::Acquire);
        message.try_extend_bytes(format!("boot-epoch {epoch}\n").as_bytes())?;
        let name = exe
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .ok_or(Error::InvalidArgs)?;
        let name = &name[..name.floor_char_boundary(64.min(name.len()))];
        let process = launch::spawn(image.as_handle(), name, message, Default::default())
            .map_err(|e| e.error)?;
        let info = match sys::process_info(process.as_handle().as_raw()) {
            Ok(info) => info,
            Err(error) => {
                let _ = sys::process_terminate(process.as_handle().as_raw(), -1);
                return Err(error);
            }
        };
        unsafe {
            *pid = info.pid as u32;
            *out = process.into_raw().0;
        }
        Ok(())
    })();
    result.err().map_or(0, |e| e as i32)
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_process_wait(process: u32, block: bool, code: *mut i64) -> i32 {
    match sys::process_wait(Handle(process), if block { dross_rt::FOREVER } else { 0 }) {
        Ok(status) => {
            unsafe {
                *code = status;
            }
            0
        }
        Err(error) => error as i32,
    }
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_process_kill(process: u32) -> i32 {
    sys::process_terminate(Handle(process), -1)
        .err()
        .map_or(0, |e| e as i32)
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_process_close(process: u32) {
    let _ = sys::close(Handle(process));
}
#[unsafe(no_mangle)]
extern "C" fn dross_host_process_id() -> u32 {
    sys::process_self_id()
}
