//! The block channel (user/fsd/README.md, "Block channel") over the disk at one position of a channel: the `Device` the
//! shared block server (dross_rt::protocol::block::Server) answers a client with. The server checks every request
//! against the geometry and the client's window; this moves the sectors. Answers are errnos, as the protocol has them.
use crate::channel::{Channel, Error, Hw, NAMES, Position};
use crate::identify::SECTOR;
use core::fmt;
use dross_rt::protocol::block::{Device, Geometry};

pub const EIO: i64 = -5;
pub const ENODEV: i64 = -19;
pub const EROFS: i64 = -30;
/// A request that keeps its client, and every program using the disk, waiting this long says so in the log.
const SLOW_NS: u64 = 1_000_000_000;

/// What one client may do, and with which of the channel's two positions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub device: usize,
    pub writable: bool,
}

impl View {
    /// The client's disk on `channel`, for one request.
    pub fn on<'a, H: Hw>(&'a self, channel: &'a mut Channel<H>) -> Disk<'a, H> {
        Disk { channel, view: self }
    }
}

pub struct Disk<'a, H: Hw> {
    channel: &'a mut Channel<H>,
    view: &'a View,
}

impl<H: Hw> Disk<'_, H> {
    /// The channel logs why a command failed; the client is told only that its request did.
    fn timed(&mut self, what: fmt::Arguments<'_>, run: impl FnOnce(&mut Channel<H>) -> Result<(), Error>) -> i64 {
        let started = self.channel.hw.now_ns();
        let result = run(self.channel);
        let took = self.channel.hw.now_ns().saturating_sub(started);
        if took >= SLOW_NS {
            self.channel.hw.log(format_args!("{}: {what} took {} ms", NAMES[self.view.device], took / 1_000_000));
        }
        if result.is_ok() { 0 } else { EIO }
    }
}

impl<H: Hw> Device for Disk<'_, H> {
    /// A position without a disk answers as a disk that isn't there. One given up during this run keeps its size, and
    /// fails what is asked of it.
    fn geometry(&mut self) -> Result<Geometry, i64> {
        match self.channel.position(self.view.device) {
            Position::Disk(_) if !self.channel.qualified(self.view.device) => Err(EIO),
            Position::Disk(drive) => Ok(Geometry { block_size: SECTOR as u32, blocks: drive.identity.sectors }),
            _ => Err(ENODEV),
        }
    }
    fn read(&mut self, lba: u64, window: &mut [u8]) -> i64 {
        let device = self.view.device;
        self.timed(format_args!("a read of {} sectors at {lba}", window.len() / SECTOR), |channel| channel.read(device, lba, window))
    }
    fn write(&mut self, lba: u64, window: &[u8]) -> i64 {
        if !self.view.writable {
            return EROFS;
        }
        let device = self.view.device;
        self.timed(format_args!("a write of {} sectors at {lba}", window.len() / SECTOR), |channel| channel.write(device, lba, window))
    }
    fn flush(&mut self) -> i64 {
        // Nothing a read-only client did is left to write out.
        if !self.view.writable {
            return 0;
        }
        let device = self.view.device;
        self.timed(format_args!("a flush"), |channel| channel.flush(device))
    }
}
