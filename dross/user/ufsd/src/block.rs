//! The block protocol of user/fsd/README.md, over `Disk`: one client, one shared window, requests served in order.
//! INFO=0, READ=1, WRITE=2, FLUSH=3, GENERATION=4, RESET=5. Replies start with a negative errno or zero.
//!
//! As the shared block server (dross_rt::protocol::block::Server) answers them, though this library is built and tested
//! without dross-rt and its devices move blocks through windows of their own: GENERATION is the run's
//! (Service::generation), RESET is answered after everything before it and makes the next INFO carry the window again,
//! and a run's window is new memory, so READ, WRITE, FLUSH and GENERATION answer ESTALE until the client asks INFO.
use crate::Error;
use crate::hci::Hardware;
use crate::safety::{Disk, View};
use dma_memory::DmaMemory;

const EIO: i64 = -5;
const EINVAL: i64 = -22;
const EROFS: i64 = -30;
const INFO: u8 = 0;
const READ: u8 = 1;
const WRITE: u8 = 2;
const FLUSH: u8 = 3;
const GENERATION: u8 = 4;
const RESET: u8 = 5;
const ESTALE: i64 = -116;
/// The first word of RESET's reply (dross_rt::protocol::block::RESET_REPLY), then the nonce.
const RESET_REPLY: i64 = i64::from_le_bytes(*b"blkreset");

pub const REQUEST_BYTES: usize = 16;

/// The existing wire protocol needs only a bounded partition view. Implementors
/// retain their own command gate; this trait grants no raw CDB or DMA access.
pub trait BlockDevice {
    fn view(&self) -> &View;
    fn read(&mut self, lba: u64, count: u32) -> crate::Result<()>;
    fn write(&mut self, lba: u64, count: u32) -> crate::Result<()>;
    fn flush(&mut self) -> crate::Result<()>;
}
impl<H: Hardware, C: DmaMemory, W: DmaMemory> BlockDevice for Disk<H, C, W> {
    fn view(&self) -> &View { Disk::view(self) }
    fn read(&mut self, lba: u64, count: u32) -> crate::Result<()> { Disk::read(self,lba,count) }
    fn write(&mut self, lba: u64, count: u32) -> crate::Result<()> { Disk::write(self,lba,count) }
    fn flush(&mut self) -> crate::Result<()> { Disk::flush(self) }
}

/// The channel to the client.
pub trait Channel {
    /// Waits for a request. Its full length comes back even if it was longer than `request`; None if the client has gone.
    fn receive(&mut self, request: &mut [u8; REQUEST_BYTES]) -> Option<usize>;
    /// `window` attaches the shared window. False if the client is gone.
    fn send(&mut self, reply: &[u8], window: bool) -> bool;
}

/// One reply: an errno or status, INFO's fields if there are any, and whether the window goes with it.
pub struct Reply {
    bytes: [u8; 20],
    length: usize,
    window: bool,
}

impl Reply {
    fn status(status: i64) -> Reply {
        let mut bytes = [0; 20];
        bytes[..8].copy_from_slice(&status.to_le_bytes());
        Reply { bytes, length: 8, window: false }
    }
    fn words(status: i64, value: u64) -> Reply {
        let mut reply = Reply::status(status);
        reply.bytes[8..16].copy_from_slice(&value.to_le_bytes());
        reply.length = 16;
        reply
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
    pub fn window(&self) -> bool {
        self.window
    }
}

fn errno(result: crate::Result<()>) -> i64 {
    match result {
        Ok(()) => 0,
        Err(Error::OutOfRange) => EINVAL,
        Err(Error::ReadOnly) => EROFS,
        Err(_) => EIO,
    }
}

pub struct Server {
    /// The client has the window: it goes out once, and again after RESET.
    shared: bool,
    generation: u64,
}

impl Server {
    /// For the program's first run.
    pub fn new() -> Server {
        Server::of_run(1)
    }

    /// For run `run` of the program (`Service::start`, from 1).
    pub fn of_run(run: u64) -> Server {
        // Service::generation(1): the run above, this run's one disk below.
        Server { shared: false, generation: run << 32 | 1 }
    }

    /// Whether the client holds this run's window (it has asked INFO since the run began or since its RESET).
    pub fn holds_window(&self) -> bool {
        self.shared
    }
    /// What GENERATION answers.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Serves one request of the given length, which may be longer than the array holds. Nothing in a request reaches
    /// the disk until it is exactly the right shape.
    pub fn serve<D: BlockDevice>(
        &mut self,
        disk: &mut D,
        request: &[u8; REQUEST_BYTES],
        length: usize,
    ) -> Reply {
        match (length, request[0]) {
            (1, INFO) => {
                let view = disk.view();
                let mut reply = Reply::status(0);
                reply.bytes[8..12].copy_from_slice(&view.block_size.to_le_bytes());
                reply.bytes[12..20].copy_from_slice(&view.blocks.to_le_bytes());
                reply.length = 20;
                reply.window = !self.shared;
                self.shared = true;
                reply
            }
            // GENERATION's number means the window the client holds: none before its INFO.
            (1, GENERATION) if self.shared => Reply::words(0, self.generation),
            (9, RESET) => {
                // Everything sent before this has been answered: the client starts again, and its INFO gets the window.
                self.shared = false;
                Reply::words(RESET_REPLY, u64::from_le_bytes(request[1..9].try_into().unwrap()))
            }
            _ if !self.shared => Reply::status(ESTALE),
            (13, operation @ (READ | WRITE)) => {
                let lba = u64::from_le_bytes(request[1..9].try_into().unwrap());
                let count = u32::from_le_bytes(request[9..13].try_into().unwrap());
                let result = if operation == READ { disk.read(lba, count) } else { disk.write(lba, count) };
                Reply::status(errno(result))
            }
            (1, FLUSH) => Reply::status(errno(disk.flush())),
            _ => Reply::status(EINVAL),
        }
    }

    /// Serves until the client goes away.
    pub fn run<D: BlockDevice, Ch: Channel>(&mut self, disk: &mut D, channel: &mut Ch) {
        let mut request = [0; REQUEST_BYTES];
        while let Some(length) = channel.receive(&mut request) {
            let reply = self.serve(disk, &request, length);
            if !channel.send(reply.as_bytes(), reply.window()) {
                return;
            }
        }
    }
}

impl Default for Server {
    fn default() -> Self {
        Self::new()
    }
}
