//! The block channel (user/fsd/README.md, "Block channel") over an NVMe namespace, or one partition of it: the `Device`
//! the shared block server (dross_rt::protocol::block::Server) answers a client with. The server checks every request
//! against the geometry and the client's window; this moves the blocks. Answers are errnos, as the protocol has them.
use crate::controller::{Controller, Error, Hw};
use crate::partition::Range;
use dross_rt::protocol::block::{Device, Geometry};

pub const EIO: i64 = -5;
pub const EINVAL: i64 = -22;
pub const EROFS: i64 = -30;

/// Whether a provider's first client may use the controller's own window. Only when it is the sole client: the
/// controller's window is also the staging for every other client's copy, and a client may read and write its window
/// whenever it has nothing outstanding, so a shared one can be overwritten under it by another client's transfer
/// (hallow, 2026-11-15: boot-update read /system's bytes as DROSSBOOT's, and fsd could write DROSSBOOT's to /system).
pub fn shares_controller_window(clients: usize) -> bool {
    clients == 1
}

/// What one client may reach.
pub struct View {
    pub writable: bool,
    /// The partition the client sees as the whole device; none for the whole namespace.
    pub range: Option<Range>,
    /// The last failure, for the log.
    pub last_error: Option<Error>,
    /// The last command that took a second or more, for the log: what it was, its blocks, its milliseconds. Every
    /// program using the disk waited on it (fsd waits on one request at a time).
    pub slow: Option<(&'static str, u32, u64)>,
}

impl View {
    /// The client's disk on `controller`, for one request.
    pub fn on<'a, H: Hw>(&'a mut self, controller: &'a mut Controller<H>) -> Disk<'a, H> {
        Disk { controller, view: self }
    }
}

pub struct Disk<'a, H: Hw> {
    pub controller: &'a mut Controller<H>,
    pub view: &'a mut View,
}

impl<H: Hw> Disk<'_, H> {
    /// The first block of the client's device on the namespace; None for a partition that doesn't fit it.
    fn first(&self) -> Option<u64> {
        let blocks = self.controller.identity.blocks;
        match self.view.range {
            None => Some(0),
            Some(range) => range.first.checked_add(range.blocks).is_some_and(|end| end <= blocks).then_some(range.first),
        }
    }
    fn blocks(&self, window: usize) -> Option<u32> {
        (window as u64 <= self.controller.window_bytes()).then(|| (window / self.controller.identity.block_bytes as usize) as u32)
    }
    /// The controller moves blocks through its own window; a client with a window of its own has them copied.
    fn own(&self, window: &[u8]) -> bool {
        window.as_ptr() != self.controller.window().cpu as *const u8
    }
    fn status(&mut self, result: Result<(), Error>) -> i64 {
        match result {
            Ok(()) => 0,
            Err(error) => {
                self.view.last_error = Some(error);
                EIO
            }
        }
    }
}

impl<H: Hw> Disk<'_, H> {
    /// A command that keeps fsd, and every program using the disk, waiting a second or more says so.
    fn slow(&mut self, what: &'static str, blocks: u32, started: u64) {
        let took = dross_rt::sys::clock().saturating_sub(started) / 1_000_000;
        if took >= 1000 {
            self.view.slow = Some((what, blocks, took));
        }
    }
}

impl<H: Hw> Device for Disk<'_, H> {
    fn geometry(&mut self) -> Result<Geometry, i64> {
        let blocks = self.view.range.map_or(self.controller.identity.blocks, |range| range.blocks);
        Ok(Geometry { block_size: self.controller.identity.block_bytes, blocks })
    }
    fn read(&mut self, lba: u64, window: &mut [u8]) -> i64 {
        let (Some(first), Some(count)) = (self.first(), self.blocks(window.len())) else { return EINVAL };
        let started = dross_rt::sys::clock();
        let result = self.controller.read(first + lba, count);
        self.slow("read", count, started);
        if result.is_ok() && self.own(window) {
            // SAFETY: the controller's window is at least this long (`blocks`), and it has finished writing it.
            let data = unsafe { core::slice::from_raw_parts(self.controller.window().cpu, window.len()) };
            window.copy_from_slice(data);
        }
        self.status(result)
    }
    fn write(&mut self, lba: u64, window: &[u8]) -> i64 {
        let (Some(first), Some(count)) = (self.first(), self.blocks(window.len())) else { return EINVAL };
        if !self.view.writable || !self.controller.can_write() {
            return EROFS;
        }
        if self.own(window) {
            // SAFETY: as in `read`; no command is using the controller's window between requests.
            unsafe { core::ptr::copy_nonoverlapping(window.as_ptr(), self.controller.window().cpu, window.len()) };
        }
        let started = dross_rt::sys::clock();
        let result = self.controller.write(first + lba, count);
        self.slow("write", count, started);
        self.status(result)
    }
    fn flush(&mut self) -> i64 {
        // Nothing a read-only client did is left to commit.
        if !self.view.writable {
            return 0;
        }
        let started = dross_rt::sys::clock();
        let result = self.controller.flush();
        self.slow("flush", 0, started);
        self.status(result)
    }
}
