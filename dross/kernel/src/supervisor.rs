//! Syscall transport. Unix policy belongs to the server; native calls bypass it.
use crate::{
    interrupts::Frame,
    ipc::{ChannelEnd, Message, MessageOrigin, ReadError},
    object::{Entry, Object},
    process::{Process, SupervisorKind},
    sched::{self, WaitError},
    trap::UserFrame,
};
use alloc::{sync::Arc, vec::Vec};
use dross_abi::{personality as wire, rights};

/// Dispatch an untagged call if the process is enrolled.
pub fn syscall(frame: &mut Frame) -> Option<u64> {
    let p = sched::current_process();
    let supervisor = p.supervisor.lock().clone()?;
    frame.save_original_syscall();
    let number = frame.original_syscall_number();
    if matches!(supervisor.kind, SupervisorKind::Linux) {
        if let Some(result) = linux_clock(&p, frame, number) {
            return Some(result);
        }
    }
    Some(match forward(&p, &supervisor.endpoint, frame, number, None) {
        Ok(result) => result,
        // Never execute the syscall a second time after a transport failure.
        Err(()) => (-5i64) as u64,
    })
}
/// Linux's clock_gettime of the clocks that are only the time (REALTIME, MONOTONIC and their RAW, COARSE and BOOTTIME
/// forms), answered here as the server would: the kernel's clock, and for REALTIME the boot epoch it gave the server
/// (`boot-epoch`). A Go program without a vDSO asks for the time on every scheduling decision and packet: 530k calls
/// in 5 s of a tailnet receive, each a trip to unixd and back. None sends the call on, as do the CPU-time clocks.
fn linux_clock(p: &Process, frame: &Frame, number: u64) -> Option<u64> {
    #[cfg(target_arch = "x86_64")]
    const CLOCK_GETTIME: u64 = 228;
    #[cfg(not(target_arch = "x86_64"))]
    const CLOCK_GETTIME: u64 = 113;
    if number != CLOCK_GETTIME {
        return None;
    }
    let [clock, at, ..] = frame.syscall_args();
    let ns = match clock {
        1 | 4 | 6 | 7 => crate::time::now_ns(),
        0 | 5 => crate::time::now_ns().saturating_add(crate::time::boot_epoch().saturating_mul(1_000_000_000)),
        _ => return None,
    };
    let mut timespec = [0u8; 16];
    timespec[..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
    timespec[8..].copy_from_slice(&(ns % 1_000_000_000).to_le_bytes());
    // SAFETY: with_user checked the range is mapped writable while the lock is held. A page the server must bring in
    // first goes to it.
    p.aspace
        .with_user(at, 16, true, |dst| unsafe { core::ptr::copy_nonoverlapping(timespec.as_ptr(), dst, 16) })
        .ok()
        .map(|()| 0)
}
fn forward(
    p: &Arc<crate::process::Process>,
    endpoint: &ChannelEnd,
    frame: &mut Frame,
    number: u64,
    arguments: Option<[u64; 6]>,
) -> Result<u64, ()> {
    let budget = p
        .service_budget
        .lock()
        .clone()
        .unwrap_or_else(crate::account::current);
    let me = sched::current();
    let (mine, theirs) = ChannelEnd::try_call_pair(budget.clone(), p.clone()).map_err(|_| ())?;
    let req = wire::Request {
        number,
        pid: p.pid() as u64,
        tid: me.tid as u64,
        args: arguments.unwrap_or_else(|| frame.syscall_args()),
    };
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(wire::CALL_BYTES).map_err(|_| ())?;
    bytes.extend_from_slice(&req.encode());
    crate::control::encode(frame, &mut bytes);
    endpoint
        .write(Message::forwarded(bytes, theirs, budget.clone()).map_err(|_| ())?)
        .map_err(|_| ())?;
    // Bounded even when a live server stops answering. A private reply channel
    // prevents late replies from being mistaken for a subsequent syscall.
    let deadline_ns = crate::time::now_ns().saturating_add(5_000_000_000);
    let deadline = crate::time::ticks_at_ns(deadline_ns);
    let mut accepted = false;
    loop {
        accepted = accepted || mine.accepted();
        let reply = match mine.read(
            wire::HEADER_BYTES + wire::MAX_COPY,
            2,
            if accepted { u64::MAX } else { deadline },
        ) {
            Ok(reply) => reply,
            // PERSONALITY_NEXT took the request, without a message that would wake this thread.
            Err(ReadError::Wait(WaitError::TimedOut)) if mine.accepted() => continue,
            Err(_) => return Err(()),
        };
        if !accepted && !mine.accepted() && crate::time::now_ns() >= deadline_ns {
            return Err(());
        }
        let [op, value, address, length] = wire::decode_header(&reply.bytes).ok_or(())?;
        if !reply.handles.is_empty() && !matches!(op, wire::RESUME | wire::REPLACE) {
            return Err(());
        }
        match op {
            wire::ACCEPT => {
                if value != 0
                    || address != 0
                    || length != 0
                    || reply.bytes.len() != wire::HEADER_BYTES
                {
                    return Err(());
                }
                accepted = true;
            }
            wire::EXIT => {
                if address > 1 || length != 0 || reply.bytes.len() != wire::HEADER_BYTES {
                    return Err(());
                }
                if address == 0 && p.live_threads() > 1 {
                    me.kill();
                } else {
                    p.kill(value as i64);
                }
                return Ok(0);
            }
            wire::CAPTURE => {
                if value != 0
                    || address != 0
                    || length != 0
                    || reply.bytes.len() != wire::HEADER_BYTES
                {
                    return Err(());
                }
                let snapshot = crate::control::Execution::capture_frame_in(budget.clone(), frame)
                    .map_err(|_| ())?;
                let mut bytes = Vec::new();
                bytes.try_reserve_exact(8 + wire::CONTEXT_BYTES).map_err(|_| ())?;
                bytes.extend_from_slice(&0u64.to_le_bytes());
                crate::control::encode(frame, &mut bytes);
                mine.write(
                    Message::funded(
                        bytes,
                        alloc::vec![
                            Entry::with_rights(
                                Object::Execution(Arc::new(snapshot)),
                                dross_abi::rights::READ
                                    | dross_abi::rights::EXECUTE
                                    | dross_abi::rights::DUPLICATE
                                    | dross_abi::rights::TRANSFER
                            ),
                            Entry::new(Object::Process(p.clone())),
                            Entry::new(Object::Thread(me.clone())),
                            Entry::with_rights(Object::Account(p.account.clone()), dross_abi::rights::READ | dross_abi::rights::WRITE | dross_abi::rights::TRANSFER | dross_abi::rights::DUPLICATE)
                        ],
                        budget.clone(),
                    )
                    .map_err(|_| ())?,
                )
                .map_err(|_| ())?;
            }
            wire::RESUME | wire::REPLACE => {
                if (value != 0 && !(op == wire::REPLACE && value == 1))
                    || address != 0
                    || length != dross_abi::task::CONTEXT_BYTES as u64
                {
                    return Err(());
                }
                let context =
                    crate::control::decode(&reply.bytes[wire::HEADER_BYTES..]).map_err(|_| ())?;
                let mut handles = reply.handles.into_iter();
                let image = if op == wire::REPLACE {
                    let image = handles.next().ok_or(())?;
                    let Object::Process(image_process) = image.object else {
                        return Err(());
                    };
                    if image.rights & (dross_abi::rights::MAP | dross_abi::rights::WRITE)
                        != (dross_abi::rights::MAP | dross_abi::rights::WRITE)
                        || Arc::ptr_eq(p, &image_process)
                    {
                        return Err(());
                    }
                    Some(image_process)
                } else {
                    None
                };
                let snapshot = if let Some(snapshot) = handles.next() {
                    let Object::Execution(snapshot_image) = snapshot.object else {
                        return Err(());
                    };
                    if snapshot.rights & dross_abi::rights::EXECUTE == 0 {
                        return Err(());
                    }
                    Some(snapshot_image)
                } else {
                    None
                };
                if handles.next().is_some() {
                    return Err(());
                }
                // Validate every operand before the atomic execution replacement.
                if let Some(image) = image {
                    let (first, second) =
                        if (Arc::as_ptr(p) as usize) < Arc::as_ptr(&image) as usize {
                            (p, &image)
                        } else {
                            (&image, p)
                        };
                    let _first = first.construction().map_err(|_| ())?;
                    let _second = second.construction().map_err(|_| ())?;
                    if p.live_threads() != 1 || image.live_threads() != 0 {
                        return Err(());
                    }
                    p.aspace.replace_from(&image.aspace);
                    me.clear_tid
                        .store(0, core::sync::atomic::Ordering::Relaxed);
                }
                if let Some(snapshot) = snapshot {
                    snapshot.restore_frame(frame);
                }
                crate::control::apply(frame, &context);
                if op == wire::REPLACE && value == 1 {
                    let answer =
                        Message::funded(0u64.to_le_bytes().to_vec(), Vec::new(), budget.clone())
                            .map_err(|_| ());
                    if answer
                        .and_then(|answer| mine.write(answer).map_err(|_| ()))
                        .is_err()
                    {
                        p.kill(-1);
                    }
                }
                return Ok(frame.return_value());
            }
            wire::COMPLETE => {
                if reply.bytes.len() != wire::HEADER_BYTES || address != 0 || length != 0 {
                    return Err(());
                }
                return Ok(value);
            }
            wire::READ | wire::WRITE => {
                if value != 0
                    || length > wire::MAX_COPY as u64
                    || reply.bytes.len()
                        != wire::HEADER_BYTES
                            + if op == wire::WRITE {
                                length as usize
                            } else {
                                0
                            }
                {
                    return Err(());
                }
                let mut bytes = Vec::new();
                bytes
                    .try_reserve_exact(8 + length as usize)
                    .map_err(|_| ())?;
                bytes.resize(8 + if op == wire::READ { length as usize } else { 0 }, 0);
                let result = p
                    .aspace
                    .with_user(address, length, op == wire::WRITE, |ptr| {
                        // SAFETY: with_user holds the mapping lock and validates this exact range.
                        unsafe {
                            if length == 0 {
                                return;
                            }
                            if op == wire::WRITE {
                                core::ptr::copy_nonoverlapping(
                                    reply.bytes[wire::HEADER_BYTES..].as_ptr(),
                                    ptr,
                                    length as usize,
                                );
                            } else {
                                core::ptr::copy_nonoverlapping(
                                    ptr,
                                    bytes[8..].as_mut_ptr(),
                                    length as usize,
                                );
                            }
                        }
                    });
                if result.is_err() {
                    bytes.truncate(8);
                    bytes[..8].copy_from_slice(&(-14i64).to_le_bytes());
                }
                mine.write(Message::funded(bytes, Vec::new(), budget.clone()).map_err(|_| ())?)
                    .map_err(|_| ())?;
            }
            _ => return Err(()),
        }
    }
}

/// Move executable interpretation to the native personality. Root resources and
/// ambient kernel pointers never enter this request.
pub fn spawn_remote(
    image: Arc<crate::memory::Memory>,
    argv: &[u8],
    envp: &[u8],
    boot: Option<Entry>,
    account: Option<Arc<crate::account::Account>>,
    endpoint: Arc<ChannelEnd>,
) -> Result<Entry, dross_abi::Error> {
    use dross_abi::{Error, rights};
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
            rights::READ | rights::MAP | rights::TRANSFER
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

/// Generic supervisor upcall; Unix signal selection and frame construction are
/// performed by the server using the same stopped-context transport.
pub fn user_return(frame: &mut Frame) {
    if !sched::current()
        .upcall
        .swap(false, core::sync::atomic::Ordering::AcqRel)
    {
        return;
    }
    let p = sched::current_process();
    let endpoint = p.supervisor_endpoint();
    let Some(endpoint) = endpoint else {
        return;
    };
    match forward(&p, &endpoint, frame, wire::UPCALL, None) {
        Ok(_) => {}
        // An exiting thread can't wait for its upcall, and has nothing left to deliver it to. Its process goes on.
        Err(()) if sched::current().killed() => {}
        Err(()) => p.kill(-1),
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
    adapter_request(endpoint, request, body, handles, MessageOrigin::Ordinary)
}

pub fn borrow(
    caller: &Arc<Process>,
    operation: u64,
    entry: Entry,
) -> Result<u64, dross_abi::Error> {
    use dross_abi::Error;
    let endpoint = caller.supervisor_endpoint().ok_or(Error::WrongType)?;
    // These objects can be lent to the enrolled supervisor even when the
    // caller's handle lacks TRANSFER. The source slot and its rights stay intact.
    if !matches!(entry.object, Object::Memory(_) | Object::Notification(_) | Object::Channel(_)) {
        return Err(Error::WrongType);
    }
    let thread = sched::current();
    let request = wire::Request {
        number: wire::BORROW,
        pid: caller.pid() as u64,
        tid: thread.tid as u64,
        args: [operation, 0, 0, 0, 0, 0],
    };
    let handles = alloc::vec![
        entry,
        Entry::new(Object::Process(caller.clone())),
        Entry::new(Object::Thread(thread)),
        Entry::with_rights(Object::Account(caller.account.clone()), rights::READ | rights::WRITE | rights::TRANSFER | rights::DUPLICATE),
    ];
    let reply = adapter_request(&endpoint, request, &[], handles, MessageOrigin::Borrowed)?;
    if reply.bytes.len() != 8 || !reply.handles.is_empty() {
        return Err(Error::InvalidArgs);
    }
    let status = adapter_status(&reply)?;
    u64::try_from(status).map_err(|_| Error::from_status(status).unwrap_or(Error::InvalidArgs))
}

fn adapter_request(
    endpoint: &ChannelEnd,
    request: wire::Request,
    body: &[u8],
    mut handles: Vec<Entry>,
    origin: MessageOrigin,
) -> Result<Message, dross_abi::Error> {
    use dross_abi::Error;
    let (mine, theirs) = ChannelEnd::try_pair()?;
    let mut bytes = request.encode().to_vec();
    bytes.extend_from_slice(body);
    if bytes.len() > dross_abi::MSG_BYTES {
        return Err(Error::InvalidArgs);
    }
    handles.insert(0, Entry::new(Object::Channel(theirs)));
    let mut message = Message::new(bytes, handles);
    message.origin = origin;
    endpoint.write(message).map_err(|(e, _)| e)?;
    let deadline = crate::time::ticks_at_ns(crate::time::now_ns().saturating_add(30_000_000_000));
    // The status, and for IMAGE the file's length after it.
    let deadline = if request.number == wire::UNMOUNT {
        crate::time::ticks_at_ns(request.args[1].saturating_add(wire::UNMOUNT_REPLY_GRACE_NS))
    } else {
        deadline
    };
    mine.read(16, 1, deadline).map_err(|error| match error {
        ReadError::Wait(WaitError::TimedOut) => Error::TimedOut,
        ReadError::TooSmall(..) => Error::BufferTooSmall,
        _ => Error::PeerClosed,
    })
}
/// The status that starts every reply; some replies carry more after it (UNIX_IMAGE: the file's length).
pub fn adapter_status(reply: &Message) -> Result<i64, dross_abi::Error> {
    Ok(i64::from_le_bytes(
        reply
            .bytes
            .get(..8)
            .and_then(|status| status.try_into().ok())
            .ok_or(dross_abi::Error::InvalidArgs)?,
    ))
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
        let status = adapter_status(&reply)?;
        if status != 0 {
            return Err(dross_abi::Error::from_status(status).unwrap_or(dross_abi::Error::InvalidArgs));
        }
    }
    Ok(())
}
/// Architectural exceptions are reported as generic stopped-context events.
pub fn fault(frame: &mut Frame, address: u64) -> bool {
    let p = sched::current_process();
    let endpoint = p.supervisor_endpoint();
    let Some(endpoint) = endpoint else {
        return false;
    };
    match forward(
        &p,
        &endpoint,
        frame,
        wire::FAULT,
        Some([frame.fault_number(), frame.fault_error(), address, 0, 0, 0]),
    ) {
        Ok(_) => {}
        _ => p.kill(-1000 - frame.fault_number() as i64),
    }
    true
}
