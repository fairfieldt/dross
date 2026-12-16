//! Kernel support for the Unix personality ABI. Explicit launch uses its caller's
//! endpoint. Only compatibility registration supplies a machine-wide route.

use super::{reply_status, request_reply};
use crate::interrupts::Frame;
use crate::ipc::{ChannelEnd, Message, MessageOrigin};
use crate::object::{Entry, Object};
use crate::process::Process;
use crate::{sched, trap::UserFrame};
use alloc::{sync::Arc, vec::Vec};
use dross_abi::{personality as wire, rights};

/// Linux's clock_gettime of the clocks that are only the time (REALTIME, MONOTONIC and their RAW, COARSE and BOOTTIME
/// forms), answered here as the server would: the kernel's clock, and for REALTIME the boot epoch it gave the server
/// (`boot-epoch`). A Go program without a vDSO asks for the time on every scheduling decision and packet: 530k calls
/// in 5 s of a tailnet receive, each a trip to unixd and back. None sends the call on, as do the CPU-time clocks.
pub(super) fn clock(p: &Process, frame: &Frame, number: u64) -> Option<u64> {
    #[cfg(target_arch = "x86_64")]
    const CLOCK_GETTIME: u64 = 228;
    #[cfg(not(any(target_arch = "x86_64", target_arch = "x86", target_arch = "riscv32")))]
    const CLOCK_GETTIME: u64 = 113;
    // 32-bit Linux targets use clock_gettime64 (403); 32-bit x86 also has the legacy 32-bit-seconds call (265).
    #[cfg(any(target_arch = "x86", target_arch = "riscv32"))]
    const CLOCK_GETTIME: u64 = 403;
    #[cfg(target_arch = "x86")]
    const CLOCK_GETTIME_OLD: u64 = 265;
    #[cfg(target_arch = "x86")]
    let old = number == CLOCK_GETTIME_OLD;
    #[cfg(not(target_arch = "x86"))]
    let old = false;
    if number != CLOCK_GETTIME && !old {
        return None;
    }
    let [clock, at, ..] = frame.syscall_args();
    let ns = match clock {
        1 | 4 | 6 | 7 => crate::time::now_ns(),
        0 | 5 => crate::time::now_ns().saturating_add(crate::time::boot_epoch().saturating_mul(1_000_000_000)),
        _ => return None,
    };
    let mut timespec = [0u8; 16];
    let size = if old {
        timespec[..4].copy_from_slice(&((ns / 1_000_000_000) as u32).to_le_bytes());
        timespec[4..8].copy_from_slice(&((ns % 1_000_000_000) as u32).to_le_bytes());
        8
    } else {
        timespec[..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
        timespec[8..].copy_from_slice(&(ns % 1_000_000_000).to_le_bytes());
        16
    };
    // SAFETY: with_user checked the range is mapped writable while the lock is held. A page the server must bring in
    // first goes to it.
    p.aspace
        .with_user(at, size as u64, true, |dst| unsafe { core::ptr::copy_nonoverlapping(timespec.as_ptr(), dst, size) })
        .ok()
        .map(|()| 0)
}

/// Move executable interpretation to the native personality. Root resources and
/// ambient kernel pointers never enter this request. The supervisor gets the image
/// to read and map, and to map executable (`execute`) only if the caller's handle
/// allowed that: it then maps an immutable image's read-only segments rather than
/// copying them (unixd's exec.rs).
pub fn spawn_remote(
    image: Arc<crate::memory::Memory>,
    execute: bool,
    argv: &[u8],
    envp: &[u8],
    boot: Option<Entry>,
    account: Option<Arc<crate::account::Account>>,
    endpoint: Arc<ChannelEnd>,
) -> Result<Entry, dross_abi::Error> {
    use dross_abi::Error;
    let account = match account {
        Some(account) => account,
        None => crate::account::Account::inherited()?,
    };
    let (mine, theirs) = ChannelEnd::try_pair()?;
    let packed = argv
        .len()
        .checked_add(envp.len())
        .ok_or(Error::InvalidArgs)?;
    let large = packed + wire::REQUEST_BYTES > dross_abi::MSG_BYTES;
    let request = wire::Request {
        number: wire::SPAWN,
        pid: 0,
        tid: 0,
        args: [argv.len() as u64, envp.len() as u64, large as u64, 0, 0, 0],
    };
    let mut bytes = request.encode().to_vec();
    let mut handles = alloc::vec![
        Entry::new(Object::Channel(theirs)),
        Entry::with_rights(
            Object::Memory(image),
            rights::READ | rights::MAP | rights::TRANSFER | if execute { rights::EXECUTE } else { 0 }
        ),
        Entry::with_rights(
            Object::Account(account.clone()),
            rights::WRITE | rights::TRANSFER
        ),
        Entry::with_rights(
            Object::Channel(endpoint.clone()),
            rights::READ | rights::WRITE | rights::TRANSFER
        )
    ];
    if large {
        let arguments = crate::memory::Memory::anonymous_in(
            (packed as u64).next_multiple_of(4096),
            false,
            false,
            account,
        )?;
        arguments.write(0, argv)?;
        arguments.write(argv.len() as u64, envp)?;
        handles.push(Entry::with_rights(
            Object::Memory(Arc::new(arguments)),
            rights::READ | rights::MAP | rights::TRANSFER,
        ));
    } else {
        bytes.extend_from_slice(argv);
        bytes.extend_from_slice(envp);
    }
    if let Some(boot) = boot {
        handles.push(boot);
    }
    endpoint
        .write(Message::new(bytes, handles))
        .map_err(|(e, _)| e)?;
    let deadline = crate::time::ticks_at_ns(crate::time::now_ns().saturating_add(30_000_000_000));
    let mut reply = mine.read(8, 1, deadline).map_err(|_| Error::PeerClosed)?;
    let status = i64::from_le_bytes(
        reply
            .bytes
            .as_slice()
            .try_into()
            .map_err(|_| Error::InvalidArgs)?,
    );
    if status != 0 {
        return Err(Error::from_status(status).unwrap_or(Error::InvalidArgs));
    }
    match reply.handles.pop() {
        Some(entry)
            if matches!(entry.object, Object::Process(_)) && entry.rights & rights::WAIT != 0 =>
        {
            Ok(entry)
        }
        _ => Err(Error::WrongType),
    }
}

/// Default route for old Linux launches and the still-live machine adapters.
struct Registration {
    launch: Arc<ChannelEnd>,
    control: Control,
    ready: bool,
}
#[derive(Clone)]
pub struct Control {
    endpoint: Arc<ChannelEnd>,
    /// Only bootstrap ABI v0 used a writable machine proof on the launch channel.
    legacy_system: Option<Arc<crate::resource::Resource>>,
}
static SERVICE: spin::Mutex<Option<Registration>> = spin::Mutex::new(None);
type LegacyTable = ([u8; 4], &'static [u8]);
static LEGACY_TABLES: spin::Mutex<Vec<LegacyTable>> = spin::Mutex::new(Vec::new());

#[cfg(target_arch = "x86_64")]
pub fn remember_legacy_table(signature: [u8; 4], bytes: &'static [u8]) {
    LEGACY_TABLES.lock().push((signature, bytes));
}
pub fn service() -> Option<Arc<ChannelEnd>> {
    SERVICE.lock().as_ref().filter(|s| s.ready).map(|s| s.launch.clone())
}
pub fn control() -> Option<Control> {
    SERVICE.lock().as_ref().filter(|s| s.ready).map(|s| s.control.clone())
}
impl Control {
    pub fn call(
        &self,
        number: u64,
        args: [u64; 6],
        body: &[u8],
        mut handles: Vec<Entry>,
    ) -> Result<Message, dross_abi::Error> {
        if let Some(system) = &self.legacy_system {
            handles.push(Entry::with_rights(
                Object::Resource(system.clone()),
                rights::WRITE | rights::TRANSFER,
            ));
        }
        adapter(&self.endpoint, number, args, body, handles)
    }
}
pub fn adapter(
    endpoint: &ChannelEnd,
    number: u64,
    args: [u64; 6],
    body: &[u8],
    handles: Vec<Entry>,
) -> Result<Message, dross_abi::Error> {
    let (pid, tid) = if number == wire::HANDLE_FD {
        (sched::current_process().pid() as u64, sched::current().tid as u64)
    } else {
        (0, 0)
    };
    let request = wire::Request { number, pid, tid, args };
    let deadline = (number == wire::UNMOUNT)
        .then(|| args[1].saturating_add(wire::UNMOUNT_REPLY_GRACE_NS));
    request_reply(endpoint, request, body, handles, MessageOrigin::Ordinary, deadline)
}

/// The old registration has no userspace admin endpoint. Bound instances are
/// drained by their admin owner in userspace.
pub fn unmount(required: bool, deadline: u64) -> Result<(), wire::UnmountError> {
    use dross_abi::Error;
    use wire::UnmountError::Transport;
    let Some(control) = control() else {
        return if required { Err(Transport(Error::NotFound)) } else { Ok(()) };
    };
    if control.legacy_system.is_none() {
        return Err(Transport(Error::NotSupported));
    }
    let now = crate::time::now_ns();
    let deadline = if deadline == 0 {
        now.saturating_add(wire::UNMOUNT_NS)
    } else {
        deadline.min(now.saturating_add(wire::UNMOUNT_NS))
    };
    if deadline <= now {
        return Err(Transport(Error::TimedOut));
    }
    let reply = control.call(wire::UNMOUNT, [0, deadline, 0, 0, 0, 0], &[], Vec::new())
        .map_err(Transport)?;
    wire::decode_unmount_reply(&reply.bytes, reply.handles.len())
}
pub fn register(
    launch: Arc<ChannelEnd>,
    admin: Option<Arc<ChannelEnd>>,
    system: Arc<crate::resource::Resource>,
) -> Result<(), dross_abi::Error> {
    use dross_abi::Error;
    let control = match admin {
        Some(endpoint) if Arc::ptr_eq(&launch, &endpoint) => return Err(Error::InvalidArgs),
        Some(endpoint) => Control { endpoint, legacy_system: None },
        None => Control { endpoint: launch.clone(), legacy_system: Some(system) },
    };
    {
        let mut service = SERVICE.lock();
        if service.as_ref().is_some_and(|s| !s.ready || !s.launch.peer_closed()) {
            return Err(Error::Busy);
        }
        // Reserve the route while table publication runs, without publishing a
        // usable default or holding a lock over IPC.
        *service = Some(Registration { launch, control: control.clone(), ready: false });
    }
    let result = if control.legacy_system.is_some() { publish_legacy_tables(&control) } else { Ok(()) };
    let mut service = SERVICE.lock();
    let registered = service.as_mut().unwrap();
    let result = result.and_then(|()| {
        if registered.launch.peer_closed() || control.endpoint.peer_closed() {
            Err(Error::PeerClosed)
        } else {
            Ok(())
        }
    });
    if result.is_ok() {
        registered.ready = true;
    } else {
        *service = None;
    }
    result
}

fn publish_legacy_tables(control: &Control) -> Result<(), dross_abi::Error> {
    let tables = LEGACY_TABLES.lock().clone();
    for (signature, bytes) in tables {
        let signature = core::str::from_utf8(&signature).unwrap_or("?");
        let path = alloc::format!("/sys/firmware/acpi/tables/{signature}");
        let length = bytes.len() as u64;
        let memory = crate::memory::Memory::anonymous(length.next_multiple_of(4096).max(4096), false, false)?;
        memory.write(0, bytes)?;
        let reply = control.call(
            wire::PUBLISH,
            [path.len() as u64, length, 0, 0, 0, 0],
            path.as_bytes(),
            alloc::vec![Entry::with_rights(
                Object::Memory(Arc::new(memory)),
                rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE,
            )],
        )?;
        let status = reply_status(&reply)?;
        if status != 0 {
            return Err(dross_abi::Error::from_status(status).unwrap_or(dross_abi::Error::InvalidArgs));
        }
    }
    Ok(())
}
