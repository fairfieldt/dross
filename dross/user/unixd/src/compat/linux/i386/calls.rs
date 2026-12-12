//! The calls whose conversion is more than the table's: their arguments are packed differently, what they take
//! depends on another argument, or what they give back is cut down to an older form.
use super::layout::{EOVERFLOW, FLOCK, FLOCK64, IFREQ, OLD_TIME, SIGMASK, STATFS64, TIME64};
use super::table::{Arg, args};
use super::{Conversion, Narrow, convert, id16, low_id, shadow, signed, socket, words};
use super::super::{EINVAL, Errno, R, read_u32, read_u64, read_user, shared, write_u32, write_user};
use crate::interrupts::Frame;
use crate::process::Process;
use alloc::{sync::Arc, vec::Vec};

const E2BIG: Errno = 7;

/// Serves call `number` by the shared call `operation`.
pub fn serve(p: &Arc<Process>, f: &mut Frame, number: u64, operation: u64, r: [u64; 6]) -> R {
    use Arg::*;
    match number {
        // execve: the argument and environment vectors are arrays of 32-bit pointers.
        11 => {
            let (argv, envp) = (pointers(p, r[1])?, pointers(p, r[2])?);
            shared(p, f, operation, [r[0], argv, envp, 0, 0, 0])
        }
        // lseek: a position past 2 GiB doesn't fit what it returns, though the file is there now as on Linux.
        19 => {
            let position = shared(p, f, operation, [r[0], signed(r[1]), r[2], 0, 0, 0])?;
            if position > i32::MAX as u64 { Err(EOVERFLOW) } else { Ok(position) }
        }
        // _llseek(fd, offset high, offset low, result, whence).
        140 => {
            let position = shared(p, f, operation, [r[0], r[1] << 32 | r[2], r[4], 0, 0, 0])?;
            write_user(p, r[3], &position.to_le_bytes()).map(|()| 0)
        }
        // getuid, getgid, geteuid and getegid of 16-bit IDs.
        24 | 47 | 49 | 50 => shared(p, f, operation, r).map(|id| low_id(id).into()),
        // getresuid and getresgid of 16-bit IDs.
        165 | 171 => {
            let ids = shadow::put(&[0; 12]);
            shared(p, f, operation, [ids, ids + 4, ids + 8, 0, 0, 0])?;
            for (index, &at) in r[..3].iter().enumerate() {
                let id = read_u32(p, ids + index as u64 * 4)?;
                write_user(p, at, &low_id(id.into()).to_le_bytes())?;
            }
            Ok(0)
        }
        // getgroups(size, list) of 16-bit IDs. Linux keeps at most 65536 groups.
        80 => {
            if r[0] > i32::MAX as u64 {
                return Err(EINVAL);
            }
            let size = r[0].min(65536);
            let list = if size == 0 { 0 } else { shadow::put(&alloc::vec![0; size as usize * 4]) };
            let count = shared(p, f, operation, [size, list, 0, 0, 0, 0])?;
            if size != 0 {
                let ids = read_user(p, list, count * 4)?;
                let ids = ids.as_chunks::<4>().0.iter().map(|&id| low_id(u32::from_le_bytes(id).into()));
                write_user(p, r[1], &ids.flat_map(u16::to_le_bytes).collect::<Vec<u8>>())?;
            }
            Ok(count)
        }
        // setgroups(count, list) of 16-bit IDs.
        81 => {
            if r[0] > 65536 {
                return Err(EINVAL);
            }
            let ids = read_user(p, r[1], r[0] * 2)?;
            let ids = ids.as_chunks::<2>().0.iter().map(|&id| id16(u16::from_le_bytes(id).into()) as u32);
            let list = shadow::put(&ids.flat_map(u32::to_le_bytes).collect::<Vec<u8>>());
            shared(p, f, operation, [r[0], list, 0, 0, 0, 0])
        }
        54 => ioctl(p, f, operation, r),
        55 | 221 => fcntl(p, f, number, operation, r),
        // sigsuspend(unused, unused, mask): the mask is the first 32 signals, the others unblocked.
        72 => shared(p, f, operation, [shadow::put(&(r[2] & 0xffff_ffff).to_le_bytes()), 8, 0, 0, 0, 0]),
        126 => sigprocmask(p, f, operation, r),
        // getrlimit of the old form: an unsigned long that is at most 0x7fffffff, as Linux has always given it.
        76 => {
            let limits = shadow::put(&[0; 16]);
            shared(p, f, operation, [r[0], limits, 0, 0, 0, 0])?;
            let mut old = [0; 8];
            for (index, half) in old.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *half = (read_u64(p, limits + index as u64 * 8)?.min(0x7fff_ffff) as u32).to_le_bytes();
            }
            write_user(p, r[1], &old).map(|()| 0)
        }
        // mmap of the old form: its six arguments are in memory, the offset in bytes.
        90 => {
            let a = words(p, r[0], 6)?;
            if a[5] % 4096 != 0 {
                return Err(EINVAL);
            }
            shared(p, f, operation, a.try_into().map_err(|_| EINVAL)?)
        }
        // select of the old form: its five arguments are in memory.
        82 => {
            let a = words(p, r[0], 5)?;
            select(p, f, operation, [a[0], a[1], a[2], a[3], a[4], 0], &OLD_TIME)
        }
        142 => select(p, f, operation, r, &OLD_TIME),
        308 => select(p, f, operation, r, &OLD_TIME),
        413 => select(p, f, operation, r, &TIME64),
        // clone(flags, stack, parent TID, TLS descriptor, child TID).
        120 => {
            const CLONE_SETTLS: u64 = 0x80000;
            let tls = if r[0] & CLONE_SETTLS != 0 { tls_base(p, r[3], false)? } else { 0 };
            shared(p, f, operation, [r[0], r[1], r[2], r[4], tls, 0])
        }
        // set_thread_area: a program asking for any entry (all ones) is given the one there is.
        243 => {
            let base = tls_base(p, r[0], true)?;
            shared(p, f, operation, [ARCH_SET_FS, base, 0, 0, 0, 0])
        }
        244 => {
            if read_u32(p, r[0])? != TLS_ENTRY {
                return Err(EINVAL);
            }
            let base = shadow::put(&[0; 8]);
            shared(p, f, operation, [ARCH_GET_FS, base, 0, 0, 0, 0])?;
            let words = [TLS_ENTRY, read_u64(p, base)? as u32, 0xfffff, TLS_FLAGS];
            write_user(p, r[0], &words.map(u32::to_le_bytes).concat()).map(|()| 0)
        }
        // futex and futex_time64: the fourth argument is a time only to the operations that wait.
        240 | 422 => {
            let time = if number == 240 { &OLD_TIME } else { &TIME64 };
            if matches!(r[1] & 0x7f, 0 | 6 | 9 | 11 | 13) {
                convert(p, f, operation, &args([Word(0), Word(1), Word(2), In(3, time), Word(4), Word(5)]), r)
            } else {
                shared(p, f, operation, r)
            }
        }
        // statfs64 and fstatfs64 take the size of what they fill in.
        268 | 269 => {
            if r[1] != STATFS64.guest as u64 {
                return Err(EINVAL);
            }
            convert(p, f, operation, &args([Word(0), Out(2, &STATFS64)]), r)
        }
        _ => socket::serve(p, f, number, operation, r),
    }
}

/// `arch_prctl`'s settings of the TLS base, which the shared handler keeps.
const ARCH_SET_FS: u64 = 0x1002;
const ARCH_GET_FS: u64 = 0x1003;
/// The one TLS descriptor there is: GDT entry 6, which a program loads as selector 0x33. musl and glibc use only it.
const TLS_ENTRY: u32 = 6;
/// What a program sets the entry to: a 32-bit segment, its limit in pages, usable.
const TLS_FLAGS: u32 = 0x51;

/// The base a `user_desc` at `at` sets. With `any`, an entry number of all ones asks for whichever is free, and is
/// told which.
fn tls_base(p: &Process, at: u64, any: bool) -> Result<u64, Errno> {
    let descriptor = words(p, at, 2)?;
    match descriptor[0] as u32 {
        u32::MAX if any => write_u32(p, at, TLS_ENTRY)?,
        TLS_ENTRY => {}
        _ => return Err(EINVAL),
    }
    Ok(descriptor[1])
}

/// The vector of 32-bit pointers at `at`, ended by a null one, in the shared form. Linux takes no more than the shared
/// handler does: 4096.
fn pointers(p: &Process, at: u64) -> Result<u64, Errno> {
    if at == 0 {
        return Ok(0);
    }
    let mut wide = Vec::new();
    let mut next = at;
    loop {
        // To the end of the page: all of it is there if its first pointer is.
        let length = (4096 - next % 4096).next_multiple_of(4);
        for pointer in words(p, next, length as usize / 4)? {
            wide.extend_from_slice(&pointer.to_le_bytes());
            if pointer == 0 {
                return Ok(shadow::put(&wide));
            }
            if wide.len() > 4096 * 8 {
                return Err(E2BIG);
            }
        }
        next += length;
    }
}

/// ioctl. The requests that take an `ifreq`, the interface requests (SIOC*IF*, except SIOCGIFCONF's `ifconf`) and
/// TUNSETIFF and TUNGETIFF, are converted; every other request served takes the same in both forms.
fn ioctl(p: &Arc<Process>, f: &mut Frame, operation: u64, r: [u64; 6]) -> R {
    const SIOCGIFCONF: u64 = 0x8912;
    const TUNSETIFF: u64 = 0x4004_54ca;
    const TUNGETIFF: u64 = 0x8004_54d2;
    match r[1] {
        SIOCGIFCONF => shared(p, f, operation, r),
        0x8910..=0x8937 | TUNSETIFF | TUNGETIFF => {
            convert(p, f, operation, &args([Arg::Word(0), Arg::Word(1), Arg::InOut(2, &IFREQ)]), r)
        }
        _ => shared(p, f, operation, r),
    }
}

/// fcntl and fcntl64. A lock is a `flock` with 32-bit offsets to F_GETLK, F_SETLK and F_SETLKW, and a `flock64` to
/// fcntl64's F_GETLK64, F_SETLK64 and F_SETLKW64 (12 to 14, the shared 5 to 7) and its open file description locks.
/// fcntl doesn't take those, as on a 64-bit Linux.
fn fcntl(p: &Arc<Process>, f: &mut Frame, number: u64, operation: u64, r: [u64; 6]) -> R {
    let (command, layout) = match (number, r[1]) {
        (_, 5..=7) => (r[1], &FLOCK),
        (221, 12..=14) => (r[1] - 7, &FLOCK64),
        (221, 36..=38) => (r[1], &FLOCK64),
        (_, 12..=14 | 36..=38) => return Err(EINVAL),
        _ => return shared(p, f, operation, r),
    };
    convert(p, f, operation, &args([Arg::Word(0), Arg::Value(command), Arg::InOut(2, layout)]), r)
}

/// sigprocmask of the first 32 signals. Setting the mask leaves the others as they are.
fn sigprocmask(p: &Arc<Process>, f: &mut Frame, operation: u64, r: [u64; 6]) -> R {
    const SIG_SETMASK: u64 = 2;
    let set = if r[1] == 0 { None } else { Some(u64::from(read_u32(p, r[1])?)) };
    let old = shadow::put(&[0; 8]);
    shared(p, f, operation, [0, 0, old, 8, 0, 0])?;
    let before = read_u64(p, old)?;
    if let Some(set) = set {
        let (how, set) = match r[0] {
            SIG_SETMASK => (SIG_SETMASK, before & !0xffff_ffff | set),
            how => (how, set),
        };
        shared(p, f, operation, [how, shadow::put(&set.to_le_bytes()), 0, 8, 0, 0])?;
    }
    if r[2] != 0 {
        write_u32(p, r[2], before as u32)?;
    }
    Ok(0)
}

/// select and pselect6. A set of descriptors is as many 32-bit words as it takes; the shared handler reads 64-bit
/// ones, which are the same bits in the same bytes, so a set only grows to a whole one.
fn select(p: &Arc<Process>, f: &mut Frame, operation: u64, r: [u64; 6], time: &'static super::layout::Layout) -> R {
    let count = r[0];
    if count > 1024 {
        return Err(EINVAL);
    }
    let (guest, wide) = (count.div_ceil(32) as usize * 4, count.div_ceil(64) as usize * 8);
    let mut conversion = Conversion::default();
    let mut values = [count, 0, 0, 0, 0, 0];
    for (value, &at) in values[1..4].iter_mut().zip(&r[1..4]) {
        if at != 0 && guest != 0 {
            let mut set = read_user(p, at, guest as u64)?;
            set.resize(wide, 0);
            *value = conversion.output(at, &set, Narrow::Prefix(guest));
        }
    }
    values[4] = conversion.input(p, r[4], time)?;
    if operation == 270 {
        values[5] = conversion.input(p, r[5], &SIGMASK)?;
    }
    let result = shared(p, f, operation, values);
    conversion.finish(p, result)
}
