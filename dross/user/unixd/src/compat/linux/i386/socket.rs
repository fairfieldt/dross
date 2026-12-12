//! Sockets: `socketcall`, which carries the arguments of every socket call in memory and is what musl uses on i386,
//! and the calls whose messages hold pointers and control messages, or whose options hold times.
use super::layout::{GUEST_CMSG, IOVEC, MSGHDR, OLD_TIME, SHARED_CMSG, TIME64, narrow_control, widen_control};
use super::{Conversion, shadow, words};
use super::super::{EINVAL, ENOSYS, Errno, R, read_u32, read_user, shared, write_u32, write_user};
use crate::interrupts::Frame;
use crate::process::Process;
use alloc::{sync::Arc, vec::Vec};

pub const SOCKETCALL: u64 = 102;
const ENOBUFS: Errno = 105;
const MSG_CTRUNC: u32 = 8;
/// The most control message bytes a call takes, as Linux's default `optmem_max`.
const CONTROL_MOST: u64 = 20480;
/// An `mmsghdr` in each form: the header, then the length sent or received (and in the shared form, padding).
const GUEST_MMSG: u64 = MSGHDR.guest as u64 + 4;
const SHARED_MMSG: u64 = MSGHDR.shared as u64 + 8;

/// The calls `socketcall` makes, by its first argument less one: each one's own number, and how many words of the
/// second argument it takes. ACCEPT is accept4 without flags, and SEND and RECV are sendto and recvfrom without an
/// address.
const CALLS: [(u64, usize); 20] = [
    (359, 3), // SOCKET
    (361, 3), // BIND
    (362, 3), // CONNECT
    (363, 2), // LISTEN
    (364, 3), // ACCEPT
    (367, 3), // GETSOCKNAME
    (368, 3), // GETPEERNAME
    (360, 4), // SOCKETPAIR
    (369, 4), // SEND
    (371, 4), // RECV
    (369, 6), // SENDTO
    (371, 6), // RECVFROM
    (373, 2), // SHUTDOWN
    (366, 5), // SETSOCKOPT
    (365, 5), // GETSOCKOPT
    (370, 3), // SENDMSG
    (372, 3), // RECVMSG
    (364, 4), // ACCEPT4
    (337, 5), // RECVMMSG
    (345, 4), // SENDMMSG
];

/// The call `socketcall`'s first argument names, and how many words it takes.
pub fn call(name: u64) -> Option<(u64, usize)> {
    CALLS.get(usize::try_from(name).ok()?.checked_sub(1)?).copied()
}

/// Serves call `number` by the shared call `operation`.
pub fn serve(p: &Arc<Process>, f: &mut Frame, number: u64, operation: u64, r: [u64; 6]) -> R {
    match number {
        SOCKETCALL => {
            let (number, count) = call(r[0]).ok_or(EINVAL)?;
            let mut registers = [0; 6];
            registers[..count].copy_from_slice(&words(p, r[1], count)?);
            super::syscall(p, f, number, registers)
        }
        // sendmsg(fd, message, flags).
        370 => {
            let (header, _) = header(p, r[1], false)?;
            shared(p, f, operation, [r[0], shadow::put(&header), r[2], 0, 0, 0])
        }
        // recvmsg(fd, message, flags).
        372 => {
            let (header, control) = header(p, r[1], true)?;
            let at = shadow::put(&header);
            let length = shared(p, f, operation, [r[0], at, r[2], 0, 0, 0])?;
            received(p, r[1], at, control)?;
            Ok(length)
        }
        // sendmmsg(fd, messages, count, flags) and recvmmsg(fd, messages, count, flags, timeout).
        345 | 337 | 417 => {
            let receive = number != 345;
            let count = r[2].min(1024);
            let mut headers = Vec::new();
            let mut controls = Vec::new();
            for index in 0..count {
                let (header, control) = header(p, r[1] + index * GUEST_MMSG, receive)?;
                headers.extend_from_slice(&header);
                headers.extend_from_slice(&[0; 8]);
                controls.push(control);
            }
            let at = shadow::put(&headers);
            let mut conversion = Conversion::default();
            let time = if number == 417 { &TIME64 } else { &OLD_TIME };
            let timeout = if receive { conversion.input(p, r[4], time)? } else { 0 };
            let done = conversion.finish(p, shared(p, f, operation, [r[0], at, count, r[3], timeout, 0]))?;
            for (index, control) in controls.into_iter().enumerate().take(done as usize) {
                let (guest, shared) = (r[1] + index as u64 * GUEST_MMSG, at + index as u64 * SHARED_MMSG);
                if receive {
                    received(p, guest, shared, control)?;
                }
                write_u32(p, guest + MSGHDR.guest as u64, read_u32(p, shared + MSGHDR.shared as u64)?)?;
            }
            Ok(done)
        }
        // getsockopt(fd, level, name, value, length).
        365 if old_time(r[1], r[2]) => {
            if (read_u32(p, r[4])? as i32) < OLD_TIME.guest as i32 {
                return Err(EINVAL);
            }
            let value = shadow::put(&[0; OLD_TIME.shared]);
            let length = shadow::put(&(OLD_TIME.shared as u32).to_le_bytes());
            shared(p, f, operation, [r[0], r[1], r[2], value, length, 0])?;
            write_user(p, r[3], &OLD_TIME.narrow(&shadow::get(value, OLD_TIME.shared)?)?)?;
            write_u32(p, r[4], OLD_TIME.guest as u32).map(|()| 0)
        }
        // setsockopt(fd, level, name, value, length).
        366 if old_time(r[1], r[2]) => {
            if r[4] < OLD_TIME.guest as u64 {
                return Err(EINVAL);
            }
            let value = Conversion::default().input(p, r[3], &OLD_TIME)?;
            shared(p, f, operation, [r[0], r[1], r[2], value, OLD_TIME.shared as u64, 0])
        }
        365 | 366 => shared(p, f, operation, r),
        _ => Err(ENOSYS),
    }
}

/// Whether a socket option is SO_RCVTIMEO or SO_SNDTIMEO of the old form, a `timeval` of two `long`s. Their 64-bit
/// forms (SO_RCVTIMEO_NEW and SO_SNDTIMEO_NEW) are the same in both.
fn old_time(level: u64, name: u64) -> bool {
    level == 1 && matches!(name, 20 | 21)
}

/// Where a receive's control messages go back to: the program's buffer and its size, and the shared one and its.
struct Control {
    guest: u64,
    room: usize,
    shared: u64,
    capacity: usize,
}

fn word(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}
fn set_word(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

/// The shared form of the message header at `at`, with its vector converted, and its control messages converted to
/// send or room made for those received. The shared form of a control message is 4 bytes longer, so that room holds
/// as many as the program's buffer does.
fn header(p: &Process, at: u64, receive: bool) -> Result<(Vec<u8>, Option<Control>), Errno> {
    let mut header = MSGHDR.widen(&read_user(p, at, MSGHDR.guest as u64)?);
    let (vector, count) = (word(&header, 16), word(&header, 24));
    if count > 1024 {
        return Err(EINVAL);
    }
    if vector != 0 && count != 0 {
        let guest = read_user(p, vector, count * IOVEC.guest as u64)?;
        let shared: Vec<u8> = guest.chunks_exact(IOVEC.guest).flat_map(|one| IOVEC.widen(one)).collect();
        set_word(&mut header, 16, shadow::put(&shared));
    }
    let (control, length) = (word(&header, 32), word(&header, 40));
    if control == 0 || length == 0 {
        return Ok((header, None));
    }
    let given = if receive {
        let room = length.min(CONTROL_MOST) as usize;
        let capacity = if room >= GUEST_CMSG { room + SHARED_CMSG - GUEST_CMSG } else { room };
        let shared = shadow::put(&alloc::vec![0; capacity]);
        set_word(&mut header, 32, shared);
        set_word(&mut header, 40, capacity as u64);
        Some(Control { guest: control, room, shared, capacity })
    } else {
        if length > CONTROL_MOST {
            return Err(ENOBUFS);
        }
        let shared = widen_control(&read_user(p, control, length)?)?;
        set_word(&mut header, 32, shadow::put(&shared));
        set_word(&mut header, 40, shared.len() as u64);
        None
    };
    Ok((header, given))
}

/// Gives the program what a receive wrote to the shared header at `shared`: the address's length, the control
/// messages that fit its buffer and their length, and the flags, with MSG_CTRUNC if some didn't fit.
fn received(p: &Process, at: u64, shared: u64, control: Option<Control>) -> Result<(), Errno> {
    let header = shadow::get(shared, MSGHDR.shared)?;
    let mut flags = u32::from_le_bytes(header[48..52].try_into().unwrap());
    let mut length = 0;
    if let Some(control) = control {
        let used = (word(&header, 40) as usize).min(control.capacity);
        let (narrowed, all) = narrow_control(&shadow::get(control.shared, used)?, control.room);
        if !all {
            flags |= MSG_CTRUNC;
        }
        write_user(p, control.guest, &narrowed)?;
        length = narrowed.len() as u32;
    }
    write_user(p, at + 4, &header[8..12])?;
    write_u32(p, at + 20, length)?;
    write_u32(p, at + 24, flags)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn socketcall_names_calls_that_are_served() {
        for name in 1..=20 {
            let (number, count) = call(name).unwrap();
            assert!(super::super::table::route(number).is_some() && count <= 6, "{name}");
        }
        assert_eq!(call(5), Some((364, 3)));
        assert!(call(0).is_none() && call(21).is_none() && call(u64::MAX).is_none());
        // ACCEPT and ACCEPT4 start again after a handler with SA_RESTART; RECVFROM doesn't, as the shared call doesn't.
        assert!(super::super::restarts(SOCKETCALL, [5, 0, 0, 0, 0, 0]));
        assert!(super::super::restarts(SOCKETCALL, [18, 0, 0, 0, 0, 0]));
        assert!(!super::super::restarts(SOCKETCALL, [12, 0, 0, 0, 0, 0]));
        assert!(super::super::restarts(3, [0; 6]) && super::super::restarts(114, [0; 6]));
    }
}
