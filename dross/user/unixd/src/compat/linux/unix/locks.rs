//! POSIX and open-file-description byte-range locks for this Unix environment.
//! Independent of `flock`, as on Linux.
use super::*;
use crate::linux::fs::{File, Kind};
use alloc::collections::BTreeMap;

const F_RDLCK: i16 = 0;
const F_WRLCK: i16 = 1;
const F_UNLCK: i16 = 2;
const EDEADLK: Errno = 35;
const ENOLCK: Errno = 37;
const MAX_RANGES: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Owner {
    /// A process's, gone when it closes any descriptor of the file, and not inherited.
    Process(u32),
    /// An open file description's, shared with its dups and across fork, gone with its last close.
    File(usize),
}
#[derive(Clone, Copy)]
struct Range {
    start: u64,
    /// Inclusive.
    end: u64,
    write: bool,
    owner: Owner,
}
#[derive(Default)]
struct Table {
    files: BTreeMap<(usize, u64), Vec<Range>>,
    ranges: usize,
    /// Who each blocked process waits for, to refuse a wait that could never end.
    waiting: BTreeMap<u32, u32>,
}
static LOCKS: Mutex<Option<Table>> = Mutex::new(None);
/// Most programs never lock: closing a file needn't take the table's lock then.
static IN_USE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn conflict(ranges: &[Range], start: u64, end: u64, write: bool, owner: Owner) -> Option<Range> {
    ranges
        .iter()
        .find(|r| r.owner != owner && r.start <= end && start <= r.end && (write || r.write))
        .copied()
}
/// Replaces what `owner` holds in [start, end] with `kind`, joining neighbours of the same kind.
fn apply(
    table: &mut Table,
    key: (usize, u64),
    start: u64,
    end: u64,
    kind: i16,
    owner: Owner,
) -> Result<(), Errno> {
    let ranges = table.files.entry(key).or_default();
    let mut next = Vec::new();
    next.try_reserve(ranges.len() + 2).map_err(|_| ENOMEM)?;
    let (mut start_new, mut end_new) = (start, end);
    let write = kind == F_WRLCK;
    for r in ranges.iter() {
        let touches = r.start <= end.saturating_add(1) && start.saturating_sub(1) <= r.end;
        if r.owner != owner || !touches {
            next.push(*r);
        } else if kind != F_UNLCK && r.write == write {
            start_new = start_new.min(r.start);
            end_new = end_new.max(r.end);
        } else {
            // Adjacent with another kind stays; overlapped parts go; what sticks out on either side remains.
            if r.start < start {
                next.push(Range {
                    end: start - 1,
                    ..*r
                });
            }
            if r.end > end {
                next.push(Range {
                    start: end + 1,
                    ..*r
                });
            }
        }
    }
    if kind != F_UNLCK {
        next.push(Range {
            start: start_new,
            end: end_new,
            write,
            owner,
        });
    }
    let change = next.len() as isize - ranges.len() as isize;
    if change > 0 && table.ranges + change as usize > MAX_RANGES {
        return Err(ENOLCK);
    }
    table.ranges = (table.ranges as isize + change) as usize;
    if next.is_empty() {
        table.files.remove(&key);
    } else {
        *ranges = next;
    }
    Ok(())
}
fn release(mut keep: impl FnMut(&(usize, u64), &Range) -> bool) {
    let mut guard = LOCKS.lock();
    let Some(table) = guard.as_mut() else { return };
    let mut gone = 0;
    table.files.retain(|key, ranges| {
        let before = ranges.len();
        ranges.retain(|r| keep(key, r));
        gone += before - ranges.len();
        !ranges.is_empty()
    });
    table.ranges -= gone;
}
/// A process closed a descriptor of the file: all its locks on that file go, whichever descriptor took them.
pub fn closed(pid: u32, file: &File) {
    if !IN_USE.load(Ordering::Relaxed) {
        return;
    }
    let Kind::Node(node) = &file.kind else { return };
    let key = node.lock_key();
    release(|k, r| !(*k == key && r.owner == Owner::Process(pid)));
}
/// The last reference to an open file description went.
pub fn description_gone(file: usize) {
    if IN_USE.load(Ordering::Relaxed) {
        release(|_, r| r.owner != Owner::File(file));
    }
}
/// A process ended.
pub fn process_gone(pid: u32) {
    if !IN_USE.load(Ordering::Relaxed) {
        return;
    }
    release(|_, r| r.owner != Owner::Process(pid));
    if let Some(table) = LOCKS.lock().as_mut() {
        table.waiting.remove(&pid);
    }
}
/// Would `pid` waiting for `holder` close a cycle?
fn cycle(table: &Table, pid: u32, holder: u32) -> bool {
    let mut at = holder;
    for _ in 0..256 {
        if at == pid {
            return true;
        }
        match table.waiting.get(&at) {
            Some(&next) => at = next,
            None => return false,
        }
    }
    false
}
/// `fcntl(2)`: F_GETLK, F_SETLK, F_SETLKW, and their F_OFD_ forms.
pub fn fcntl(p: &Arc<Process>, file: &Arc<File>, command: u64, arg: u64) -> R {
    let ofd = command >= 36;
    let get = matches!(command, 5 | 36);
    let wait = matches!(command, 7 | 38);
    let raw = read_user(p, arg, super::super::abi::FLOCK_BYTES as u64)?;
    let kind = i16::from_le_bytes(raw[0..2].try_into().unwrap());
    let whence = i16::from_le_bytes(raw[2..4].try_into().unwrap());
    let offset = i64::from_le_bytes(raw[8..16].try_into().unwrap());
    let length = i64::from_le_bytes(raw[16..24].try_into().unwrap());
    let pid_field = i32::from_le_bytes(raw[24..28].try_into().unwrap());
    if ofd && pid_field != 0 {
        return Err(EINVAL);
    }
    if !matches!(kind, F_RDLCK | F_WRLCK | F_UNLCK) || (get && kind == F_UNLCK) {
        return Err(EINVAL);
    }
    let Kind::Node(node) = &file.kind else {
        return Err(EINVAL);
    };
    let access = file.flags.load(Ordering::Relaxed) & 3;
    if !get && ((kind == F_RDLCK && access == 1) || (kind == F_WRLCK && access == 0)) {
        return Err(EBADF);
    }
    let base: i64 = match whence {
        0 => 0,
        1 => *file.pos.lock() as i64,
        2 => {
            file.refresh()?;
            node.len() as i64
        }
        _ => return Err(EINVAL),
    };
    let from = base.checked_add(offset).ok_or(75i64)?;
    // A negative length covers what comes before; zero, everything after.
    let (start, end) = match length {
        0 => (from, i64::MAX),
        l if l > 0 => (from, from.checked_add(l - 1).ok_or(75i64)?),
        l => (from.checked_add(l).ok_or(75i64)?, from - 1),
    };
    if start < 0 {
        return Err(EINVAL);
    }
    let (start, end) = (start as u64, end as u64);
    let owner = if ofd {
        Owner::File(Arc::as_ptr(file) as usize)
    } else {
        Owner::Process(p.pid())
    };
    let key = node.lock_key();
    IN_USE.store(true, Ordering::Relaxed);
    loop {
        {
            let mut guard = LOCKS.lock();
            let table = guard.get_or_insert_with(Table::default);
            let found = table
                .files
                .get(&key)
                .and_then(|ranges| conflict(ranges, start, end, kind == F_WRLCK, owner));
            if get {
                let mut out = raw.clone();
                match found {
                    Some(r) => {
                        out[0..2].copy_from_slice(
                            &(if r.write { F_WRLCK } else { F_RDLCK }).to_le_bytes(),
                        );
                        out[2..4].copy_from_slice(&0i16.to_le_bytes());
                        out[8..16].copy_from_slice(&(r.start as i64).to_le_bytes());
                        let len = if r.end >= i64::MAX as u64 {
                            0
                        } else {
                            (r.end - r.start + 1) as i64
                        };
                        out[16..24].copy_from_slice(&len.to_le_bytes());
                        let holder = if let Owner::Process(pid) = r.owner {
                            pid as i32
                        } else {
                            -1
                        };
                        out[24..28].copy_from_slice(&holder.to_le_bytes());
                    }
                    None => out[0..2].copy_from_slice(&F_UNLCK.to_le_bytes()),
                }
                drop(guard);
                return write_user(p, arg, &out).map(|_| 0);
            }
            match found.filter(|_| kind != F_UNLCK) {
                None => {
                    if !ofd {
                        table.waiting.remove(&p.pid());
                    }
                    apply(table, key, start, end, kind, owner)?;
                    if ofd {
                        *file.ofd_locked.lock() = true;
                    }
                    return Ok(0);
                }
                Some(_) if !wait => return Err(EAGAIN),
                Some(r) => {
                    if let (false, Owner::Process(holder)) = (ofd, r.owner) {
                        if cycle(table, p.pid(), holder) {
                            table.waiting.remove(&p.pid());
                            return Err(EDEADLK);
                        }
                        table.waiting.insert(p.pid(), holder);
                    }
                }
            }
        }
        let forget = || {
            if let Some(table) = LOCKS.lock().as_mut() {
                table.waiting.remove(&p.pid());
            }
        };
        if interrupted(p) {
            forget();
            return Err(EINTR);
        }
        if sched::sleep_ns(1_000_000).is_err() {
            forget();
            return Err(EINTR);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_range_unlock_preserves_both_sides() {
        let key = (1, 7);
        let mut table = Table::default();
        let owner = Owner::Process(11);
        apply(&mut table, key, 10, 29, F_WRLCK, owner).unwrap();
        assert!(conflict(&table.files[&key], 15, 19, false, Owner::Process(12)).is_some());
        apply(&mut table, key, 15, 19, F_UNLCK, owner).unwrap();
        assert!(conflict(&table.files[&key], 15, 19, true, Owner::Process(12)).is_none());
        assert!(conflict(&table.files[&key], 10, 14, false, Owner::Process(12)).is_some());
        assert!(conflict(&table.files[&key], 20, 29, false, Owner::Process(12)).is_some());
        assert_eq!(table.ranges, 2);
        apply(&mut table, key, 0, u64::MAX, F_UNLCK, owner).unwrap();
        assert!(table.files.is_empty());
        assert_eq!(table.ranges, 0);
    }

    #[test]
    fn adjacent_shared_locks_merge_without_conflicting_with_readers() {
        let key = (1, 9);
        let mut table = Table::default();
        apply(&mut table, key, 0, 9, F_RDLCK, Owner::File(1)).unwrap();
        apply(&mut table, key, 10, 19, F_RDLCK, Owner::File(1)).unwrap();
        assert_eq!(table.ranges, 1);
        assert!(conflict(&table.files[&key], 0, 19, false, Owner::File(2)).is_none());
        assert!(conflict(&table.files[&key], 0, 19, true, Owner::File(2)).is_some());
        assert!(conflict(&table.files[&key], 0, 19, true, Owner::File(1)).is_none());
    }

    #[test]
    fn blocking_locks_reject_wait_cycles() {
        let mut table = Table::default();
        table.waiting.insert(1, 2);
        table.waiting.insert(3, 1);
        assert!(cycle(&table, 2, 3));
        assert!(!cycle(&table, 9, 3));
    }
}
