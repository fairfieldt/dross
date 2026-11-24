//! fsd as an init `service` (DRIVER-RESTART.md): what a stop hands to the next run, and what a run tells the Unix
//! server when the run before it ended without one.
//!
//! A stop finishes what was read, writes back mapped files, unmounts the disk clean and hands the next run the open
//! files and mapped memory of Unix programs (README.md, "Restarting"). The next run mounts again and takes them over
//! by inode number, so a stop costs a program nothing but a pause. A run that starts without a handoff (the run
//! before crashed, or was ended) writes RESET first on the mount channel: a request the dead run had read is lost, and
//! the Unix server finds out which with BARRIER (unix/mount.rs).
use alloc::vec::Vec;
use dross_abi::vm;
use dross_rt::service::{Handoff, Reader, Service, Writer};
use dross_rt::{Handle, println, sys};

/// What a run writes first on the mount channel when the run before it left no handoff: `i64` this marker (a reply's
/// status is never positive), then `u64` the run's generation (`Service::generation`).
pub const RESET: i64 = i64::from_le_bytes(*b"fsdreset");
/// The mount channel's op 22: `u64 nonce`. Answered, after every reply owed for requests read before it, with `i64`
/// this marker and the nonce.
pub const BARRIER_OP: u32 = 22;
pub const BARRIER: i64 = i64::from_le_bytes(*b"barrier!");
/// Starts the handoff's bytes and its state blob.
const VERSION: u64 = u64::from_le_bytes(*b"fsdstop1");

pub fn reset(service: Handle, run: &Service) {
    let mut message = RESET.to_le_bytes().to_vec();
    message.extend_from_slice(&run.generation(0).to_le_bytes());
    match sys::channel_write(service, &message, &[]) {
        Ok(()) => println!("fsd: run {} started without a handoff: the Unix server is told to settle what it asked", run.start()),
        Err(e) => println!("fsd: can't tell the Unix server of this run: {e:?}"),
    }
}

/// BARRIER's answer.
pub fn barrier(request: &[u8]) -> Vec<u8> {
    let mut out = BARRIER.to_le_bytes().to_vec();
    out.extend_from_slice(request.get(4..12).unwrap_or(&[0; 8]));
    out
}

/// A run that can't serve the disk: every request on the mount channel gets EIO until init stops or restarts it, so a
/// program touching the disk gets an error rather than waiting for good, as it would have if fsd had exited (init
/// keeps the channel open). UNMOUNT is answered and ends the run, as at the machine's end.
pub fn serve_failed(service: Handle, run: &Service, tell: bool) -> i32 {
    if tell {
        reset(service, run);
    }
    println!("fsd: this run serves no disk; requests get EIO until it is restarted");
    let mut request = alloc::vec![0u8; dross_abi::MSG_BYTES];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    loop {
        if run.stop_requested() {
            return 0;
        }
        match sys::channel_read(service, &mut request, &mut handles, sys::after_ms(200)) {
            Ok((n, nh)) => {
                for &h in &handles[..nh] {
                    let _ = sys::close(h);
                }
                let op = request.get(..4).filter(|_| n >= 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
                let answer = match op {
                    Some(BARRIER_OP) => barrier(&request[..n]),
                    Some(19) => {
                        let _ = sys::channel_write(service, &(-5i64).to_le_bytes(), &[]);
                        return 1;
                    }
                    _ => (-5i64).to_le_bytes().to_vec(),
                };
                if sys::channel_write(service, &answer, &[]).is_err() {
                    return 1;
                }
            }
            Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => {}
            Err(_) => return 1,
        }
    }
}

/// An open file a stopping run hands on: its channel, inode, open flags (0 read, 1 write, 2 both) and, for a file's
/// memory channel, the inode whose memory it holds.
pub struct KeptClient {
    pub ch: Handle,
    pub inode: u64,
    pub flags: u32,
    pub mapped: Option<u64>,
}
pub struct KeptPart {
    pub memory: Handle,
    pub start: u64,
    pub bytes: u64,
    pub ready: Vec<u64>,
    pub hashes: Vec<u64>,
}
/// A file's memory: what was loaded, and the hashes of what was written back of it.
pub struct KeptMapped {
    pub inode: u64,
    pub uid: u64,
    pub size: u64,
    pub capacity: u64,
    pub writes: bool,
    pub parts: Vec<KeptPart>,
}
/// Everything a stop hands on. The window and the block channel are the disk's (the channel only when it came from
/// the broker: an init channel is given to every run); the pager channel's two ends go with the mapped files' memory,
/// which keeps asking on it.
#[derive(Default)]
pub struct Kept {
    pub window: Option<Handle>,
    pub block: Option<Handle>,
    pub page: Option<Handle>,
    pub pager: Option<(Handle, Handle)>,
    pub next_uid: u64,
    pub clients: Vec<KeptClient>,
    pub mapped: Vec<KeptMapped>,
}

impl Drop for Kept {
    /// What was neither taken over nor handed on is closed: a program holding the other end of a file's channel finds
    /// it gone.
    fn drop(&mut self) {
        let handles = [self.window.take(), self.block.take(), self.page.take()].into_iter().flatten()
            .chain(self.pager.take().into_iter().flat_map(|(a, b)| [a, b]))
            .chain(self.clients.drain(..).map(|c| c.ch))
            .chain(self.mapped.drain(..).flat_map(|m| m.parts.into_iter().map(|p| p.memory)));
        for h in handles {
            let _ = sys::close(h);
        }
    }
}

struct Blob(Vec<u8>);
impl Blob {
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn words(&mut self, v: &[u64]) {
        self.u64(v.len() as u64);
        for &w in v {
            self.u64(w);
        }
    }
}
struct Cursor<'a>(&'a [u8], usize);
impl Cursor<'_> {
    fn u64(&mut self) -> Option<u64> {
        let v = u64::from_le_bytes(self.0.get(self.1..self.1 + 8)?.try_into().ok()?);
        self.1 += 8;
        Some(v)
    }
    fn words(&mut self) -> Option<Vec<u64>> {
        let n = usize::try_from(self.u64()?).ok()?;
        if n > (self.0.len() - self.1) / 8 {
            return None;
        }
        (0..n).map(|_| self.u64()).collect()
    }
}

impl Kept {
    /// Gives this to init for the next run. Err: nothing was sent; the caller still owns every handle.
    pub fn hand_over(&self, run: &Service) -> Result<(), dross_abi::Error> {
        let mut blob = Blob(Vec::new());
        blob.u64(VERSION);
        blob.u64(self.next_uid);
        blob.u64(self.clients.len() as u64);
        for c in &self.clients {
            blob.u64(c.inode);
            blob.u64(c.flags as u64);
            blob.u64(c.mapped.unwrap_or(0));
        }
        blob.u64(self.mapped.len() as u64);
        for m in &self.mapped {
            for v in [m.inode, m.uid, m.size, m.capacity, m.writes as u64, m.parts.len() as u64] {
                blob.u64(v);
            }
            for p in &m.parts {
                blob.u64(p.start);
                blob.u64(p.bytes);
                blob.words(&p.ready);
                blob.words(&p.hashes);
            }
        }
        let size = (blob.0.len() as u64).next_multiple_of(4096);
        let memory = sys::mem_create(size, 0)?;
        let written = sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE).map(|at| {
            // SAFETY: a new mapping of `size` bytes, unmapped below.
            unsafe { core::ptr::copy_nonoverlapping(blob.0.as_ptr(), at as *mut u8, blob.0.len()) };
            let _ = sys::vm_unmap(at, size);
        });
        if let Err(e) = written {
            let _ = sys::close(memory);
            return Err(e);
        }
        let mut w = Writer::default();
        w.u64(VERSION).u64(blob.0.len() as u64).handle(memory);
        for (present, handle) in [(self.window.is_some(), self.window), (self.block.is_some(), self.block), (self.page.is_some(), self.page)] {
            w.u64(present as u64);
            if let Some(h) = handle {
                w.handle(h);
            }
        }
        w.u64(self.pager.is_some() as u64);
        if let Some((kernel, requests)) = self.pager {
            w.handle(kernel).handle(requests);
        }
        for c in &self.clients {
            w.handle(c.ch);
        }
        for m in &self.mapped {
            for p in &m.parts {
                w.handle(p.memory);
            }
        }
        let result = run.stopped(&w.bytes, &w.handles);
        if result.is_err() {
            let _ = sys::close(memory);
        }
        result
    }

    /// What the run before handed on. None, with every handle closed, if any of it doesn't read back.
    pub fn take(handoff: Handoff) -> Option<Kept> {
        let kept = Self::read(&handoff);
        // The blob, read.
        if let (Some(_), Some(&blob)) = (&kept, handoff.handles.first()) {
            let _ = sys::close(blob);
        }
        if kept.is_none() {
            println!("fsd: the handoff doesn't read back; starting cold");
            for &h in &handoff.handles {
                let _ = sys::close(h);
            }
        }
        kept
    }

    fn read(handoff: &Handoff) -> Option<Kept> {
        let mut r = Reader::new(handoff);
        if r.u64()? != VERSION {
            return None;
        }
        let length = usize::try_from(r.u64()?).ok()?;
        let memory = r.handle()?;
        let size = sys::mem_size(memory).ok()?;
        if length as u64 > size {
            return None;
        }
        let at = sys::vm_map(memory, 0, size, 0, vm::READ).ok()?;
        // SAFETY: a mapping of `size` bytes, unmapped once read.
        let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, length) }.to_vec();
        let _ = sys::vm_unmap(at, size);
        let mut kept = Kept::default();
        let optional = |r: &mut Reader| -> Option<Option<Handle>> { if r.u64()? != 0 { Some(Some(r.handle()?)) } else { Some(None) } };
        kept.window = optional(&mut r)?;
        kept.block = optional(&mut r)?;
        kept.page = optional(&mut r)?;
        if r.u64()? != 0 {
            kept.pager = Some((r.handle()?, r.handle()?));
        }
        let mut c = Cursor(&bytes, 0);
        if c.u64()? != VERSION {
            return None;
        }
        kept.next_uid = c.u64()?;
        let clients = c.u64()?;
        for _ in 0..clients {
            let (inode, flags, mapped) = (c.u64()?, c.u64()?, c.u64()?);
            kept.clients.push(KeptClient { ch: r.handle()?, inode, flags: (flags & 3) as u32, mapped: (mapped != 0).then_some(mapped) });
        }
        let mapped = c.u64()?;
        for _ in 0..mapped {
            let (inode, uid, size, capacity, writes, parts) = (c.u64()?, c.u64()?, c.u64()?, c.u64()?, c.u64()? != 0, c.u64()?);
            let mut m = KeptMapped { inode, uid, size, capacity, writes, parts: Vec::new() };
            for _ in 0..parts {
                let (start, bytes) = (c.u64()?, c.u64()?);
                let (ready, hashes) = (c.words()?, c.words()?);
                m.parts.push(KeptPart { memory: Handle(0), start, bytes, ready, hashes });
            }
            kept.mapped.push(m);
        }
        for m in &mut kept.mapped {
            for p in &mut m.parts {
                p.memory = r.handle()?;
            }
        }
        r.done().then_some(kept)
    }
}
