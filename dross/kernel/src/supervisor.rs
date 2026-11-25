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
use dross_abi::personality as wire;

pub(crate) mod unix;

/// Dispatch an untagged call if the process is enrolled.
pub fn syscall(frame: &mut Frame) -> Option<u64> {
    let p = sched::current_process();
    let supervisor = p.supervisor.lock().clone()?;
    frame.save_original_syscall();
    let number = frame.original_syscall_number();
    if matches!(supervisor.kind, SupervisorKind::Linux) {
        if let Some(result) = unix::clock(&p, frame, number) {
            return Some(result);
        }
    }
    Some(match forward(&p, &supervisor.endpoint, frame, number, None) {
        Ok(result) => result,
        // Never execute the syscall a second time after a transport failure.
        Err(()) => (-5i64) as u64,
    })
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
                // A native supervisor ending a program for its fault: the registers are still the fault's. (A Unix
                // supervisor answers a fault with a signal, and reports a fatal one itself: unixd's crash.rs.)
                if number == wire::FAULT {
                    let address = arguments.map_or(0, |a| a[2]);
                    let what = crate::crash::fault_name(frame);
                    crate::crash::user_fault(frame, address, what, "ended by its supervisor");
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
    let reply = request_reply(&endpoint, request, &[], alloc::vec![entry], MessageOrigin::Borrowed, None)?;
    if reply.bytes.len() != 8 || !reply.handles.is_empty() {
        return Err(Error::InvalidArgs);
    }
    let status = reply_status(&reply)?;
    u64::try_from(status).map_err(|_| match Error::from_status(status) {
        // Only kernel dispatch can authorize a retry on an older API.
        Some(Error::BadSyscall) => Error::NotSupported,
        Some(error) => error,
        None => Error::InvalidArgs,
    })
}

fn request_reply(
    endpoint: &ChannelEnd,
    request: wire::Request,
    body: &[u8],
    mut handles: Vec<Entry>,
    origin: MessageOrigin,
    deadline_ns: Option<u64>,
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
    let deadline = crate::time::ticks_at_ns(
        deadline_ns.unwrap_or_else(|| crate::time::now_ns().saturating_add(30_000_000_000)),
    );
    mine.read(16, 1, deadline).map_err(|error| match error {
        ReadError::Wait(WaitError::TimedOut) => Error::TimedOut,
        ReadError::TooSmall(..) => Error::BufferTooSmall,
        _ => Error::PeerClosed,
    })
}
/// Read the status from the first eight bytes of a supervisor reply.
pub(crate) fn reply_status(reply: &Message) -> Result<i64, dross_abi::Error> {
    Ok(i64::from_le_bytes(
        reply
            .bytes
            .get(..8)
            .and_then(|status| status.try_into().ok())
            .ok_or(dross_abi::Error::InvalidArgs)?,
    ))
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
        _ => {
            // Unless the supervisor ended it meanwhile (unixd for a fatal signal, with its own report).
            if !p.is_dying() && !sched::current().killed() {
                crate::crash::user_fault(frame, address, crate::crash::fault_name(frame), "its supervisor did not answer; killed");
            }
            p.kill(-1000 - frame.fault_number() as i64)
        }
    }
    true
}
