//! Named pipes. A FIFO is only a name on a filesystem; while anything has it open it has a pipe, and an open gets one end of it.
//! GNU make's jobserver is one, opened by every `make` a build runs.
use super::super::fs::{File, Kind};
use super::super::sock::Endpoint;
use super::*;
use alloc::collections::BTreeMap;
use alloc::sync::Weak;

const READ: usize = 0;
const WRITE: usize = 1;
const ENXIO: Errno = 6;

/// The pipes of the FIFOs now open, by device and inode.
static PIPES: Mutex<BTreeMap<(u64, u64), Weak<Pipe>>> = Mutex::new(BTreeMap::new());

/// How many have each side open now, and have ever opened it.
#[derive(Default)]
struct Ends {
    open: [u32; 2],
    opened: [u64; 2],
}

struct Pipe {
    key: (u64, u64),
    read: Arc<Endpoint>,
    write: Arc<Endpoint>,
    ends: WaitCell<Ends>,
}

impl Pipe {
    /// A reader sees the end, and a writer EPIPE, while the other side has no one. That lasts only until someone opens it.
    /// Changes in the count are ordered by its lock, so this is said under it: otherwise an open and a close at once could
    /// leave a pipe ended with a writer on it, or never ended.
    fn changed(&self, ends: &Ends) {
        self.read.set_closed(ends.open[READ] == 0 || ends.open[WRITE] == 0);
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        let mut pipes = PIPES.lock();
        if pipes.get(&self.key).is_some_and(|pipe| pipe.strong_count() == 0) {
            pipes.remove(&self.key);
        }
    }
}

/// One open of a FIFO, kept by its `File`.
pub struct Hold {
    pub node: Arc<vfs::Node>,
    pipe: Arc<Pipe>,
    side: usize,
    /// How many had opened the other side when this opened.
    seen: u64,
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.pipe.ends.update(|ends| {
            ends.open[self.side] -= 1;
            self.pipe.changed(ends);
        });
    }
}

/// One end of the FIFO at `node`, for reading or writing. It takes `open_wait` to finish a blocking open.
pub fn open(node: &Arc<vfs::Node>, flags: u32) -> Result<Arc<File>, Errno> {
    const O_NONBLOCK: u32 = 0x800;
    const O_CLOEXEC: u32 = 0x80000;
    let side = match flags & 3 {
        0 => READ,
        1 => WRITE,
        _ => return Err(ENXIO),
    };
    if node.inode() == 0 {
        let _ = node.refresh();
    }
    let key = (node.device(), node.inode());
    let pipe = {
        let mut pipes = PIPES.lock();
        match pipes.get(&key).and_then(Weak::upgrade) {
            Some(pipe) => pipe,
            None => {
                let (read, write) = Endpoint::pipe()?;
                let pipe = Arc::new(Pipe { key, read, write, ends: WaitCell::new(Ends::default()) });
                pipes.insert(key, Arc::downgrade(&pipe));
                pipe
            }
        }
    };
    let seen = pipe.ends.update(|ends| {
        if flags & O_NONBLOCK != 0 && side == WRITE && ends.open[READ] == 0 {
            return Err(ENXIO);
        }
        ends.open[side] += 1;
        ends.opened[side] += 1;
        pipe.changed(ends);
        Ok(ends.opened[1 - side])
    })?;
    let hold = Hold { node: node.clone(), pipe: pipe.clone(), side, seen };
    let end = if side == READ { pipe.read.clone() } else { pipe.write.clone() };
    let file = File::new(Kind::Stream(end), flags & !O_CLOEXEC);
    *file.fifo.lock() = Some(hold);
    Ok(file)
}

/// A blocking open of a FIFO goes on until the other side is there, or has been since it opened: one that has been and gone by
/// the time this looks still counts, as on Linux. The namespace mustn't be held for this: what's awaited is another open.
pub fn open_wait(p: &Process, fd: u64) -> R {
    const O_NONBLOCK: u32 = 0x800;
    let files = &linux(p).files;
    let file = files.get(fd as i32)?;
    let Kind::Stream(_) = file.kind else {
        return Ok(fd);
    };
    let Some((pipe, other, seen)) = file.fifo.lock().as_ref().map(|hold| (hold.pipe.clone(), 1 - hold.side, hold.seen)) else {
        return Ok(fd);
    };
    if file.flags.load(Ordering::Relaxed) & O_NONBLOCK != 0 {
        return Ok(fd);
    }
    match pipe.ends.wait(u64::MAX, |ends| (ends.open[other] > 0 || ends.opened[other] != seen).then_some(())) {
        Ok(()) => Ok(fd),
        Err(error) => {
            let _ = files.close(fd as i32);
            Err(super::super::wait_errno(error))
        }
    }
}
