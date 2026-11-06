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

struct Pipe {
    key: (u64, u64),
    read: Arc<Endpoint>,
    write: Arc<Endpoint>,
    /// How many have each side open.
    open: WaitCell<[u32; 2]>,
}

impl Pipe {
    /// A reader sees the end, and a writer EPIPE, while the other side has no one. That lasts only until someone opens it.
    fn changed(&self, open: [u32; 2]) {
        self.read.set_closed(open[READ] == 0 || open[WRITE] == 0);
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
}

impl Drop for Hold {
    fn drop(&mut self) {
        let open = self.pipe.open.update(|open| {
            open[self.side] -= 1;
            *open
        });
        self.pipe.changed(open);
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
                let pipe = Arc::new(Pipe { key, read, write, open: WaitCell::new([0; 2]) });
                pipes.insert(key, Arc::downgrade(&pipe));
                pipe
            }
        }
    };
    let nonblocking = flags & O_NONBLOCK != 0;
    if nonblocking && side == WRITE && pipe.open.with(|open| open[READ]) == 0 {
        return Err(ENXIO);
    }
    let open = pipe.open.update(|open| {
        open[side] += 1;
        *open
    });
    pipe.changed(open);
    let hold = Hold { node: node.clone(), pipe: pipe.clone(), side };
    let end = if side == READ { pipe.read.clone() } else { pipe.write.clone() };
    let file = File::new(Kind::Stream(end), flags & !O_CLOEXEC);
    *file.fifo.lock() = Some(hold);
    Ok(file)
}

/// A blocking open of a FIFO goes on until the other side is there. The namespace mustn't be held for this: what's awaited is
/// another open.
pub fn open_wait(p: &Process, fd: u64) -> R {
    const O_NONBLOCK: u32 = 0x800;
    let files = &linux(p).files;
    let file = files.get(fd as i32)?;
    let Kind::Stream(_) = file.kind else {
        return Ok(fd);
    };
    let Some((pipe, other)) = file.fifo.lock().as_ref().map(|hold| (hold.pipe.clone(), 1 - hold.side)) else {
        return Ok(fd);
    };
    if file.flags.load(Ordering::Relaxed) & O_NONBLOCK != 0 {
        return Ok(fd);
    }
    match pipe.open.wait(u64::MAX, |open| (open[other] > 0).then_some(())) {
        Ok(()) => Ok(fd),
        Err(error) => {
            let _ = files.close(fd as i32);
            Err(super::super::wait_errno(error))
        }
    }
}
