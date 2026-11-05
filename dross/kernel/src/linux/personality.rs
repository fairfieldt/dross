//! Syscall transport. Unix policy belongs to the server; native calls bypass it.
pub use super::exec::spawn_served as spawn;
use crate::{
    interrupts::Frame,
    ipc::{ChannelEnd, Message},
    object::{Entry, Object},
    sched,
};
use alloc::{sync::Arc, vec::Vec};
use dross_abi::personality as wire;

pub fn syscall(frame: &mut Frame) -> u64 {
    #[cfg(feature = "unix")]
    {
        frame.error = frame.rax;
    }
    // Termination must remain possible after the personality server dies.
    if matches!(frame.rax, 60 | 231) {
        return super::syscall(frame);
    }
    let p = sched::current_process();
    let endpoint = p.linux.as_ref().unwrap().personality.lock().clone();
    let Some(endpoint) = endpoint else {
        return super::syscall(frame);
    };
    match forward(&p, &endpoint, frame) {
        Ok(Some(result)) => result,
        Ok(None) => super::syscall(frame),
        // Never execute the syscall a second time after a transport failure.
        Err(()) => (-5i64) as u64,
    }
}
fn forward(
    p: &Arc<crate::process::Process>,
    endpoint: &ChannelEnd,
    frame: &Frame,
) -> Result<Option<u64>, ()> {
    let (mine, theirs) = ChannelEnd::try_pair().map_err(|_| ())?;
    let req = wire::Request {
        number: frame.rax,
        pid: p.pid() as u64,
        tid: sched::current().tid as u64,
        args: [
            frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
        ],
    };
    endpoint
        .write(Message::new(
            req.encode().to_vec(),
            alloc::vec![Entry::new(Object::Channel(theirs))],
        ))
        .map_err(|_| ())?;
    // Bounded even when a live server stops answering. A private reply channel
    // prevents late replies from being mistaken for a subsequent syscall.
    let deadline_ns = crate::time::now_ns().saturating_add(5_000_000_000);
    let deadline = crate::time::tsc_at_ns(deadline_ns);
    let mut copied = false;
    loop {
        let reply = mine
            .read(wire::HEADER_BYTES + wire::MAX_COPY, 0, deadline)
            .map_err(|_| ())?;
        if crate::time::now_ns() >= deadline_ns {
            return Err(());
        }
        let [op, value, address, length] = wire::decode_header(&reply.bytes).ok_or(())?;
        if !reply.handles.is_empty() {
            return Err(());
        }
        match op {
            wire::COMPLETE | wire::LEGACY => {
                if reply.bytes.len() != wire::HEADER_BYTES || address != 0 || length != 0 {
                    return Err(());
                }
                return if op == wire::COMPLETE {
                    Ok(Some(value))
                } else if value == 0 && !copied {
                    Ok(None)
                } else {
                    Err(())
                };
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
                copied = true;
                mine.write(Message::new(bytes, Vec::new()))
                    .map_err(|_| ())?;
            }
            _ => return Err(()),
        }
    }
}
