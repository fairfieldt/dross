//! The block protocol of user/fsd/README.md, over `Disk`: one client, one shared window, requests served in order.
//! INFO=0, READ=1, WRITE=2, FLUSH=3, GENERATION=4, RESET=5. Replies start with a negative errno or zero.
//!
//! The rules are the shared handshake's (dross_rt::protocol::block::Handshake), as every block provider's: GENERATION is
//! the run's (Service::generation), RESET is answered after everything before it and makes the next INFO carry the
//! window again, and a run's window is new memory, so READ, WRITE, FLUSH and GENERATION answer ESTALE until the client
//! asks INFO. This moves the blocks, through the device's own window.
use crate::Error;
use crate::hci::Hardware;
use crate::safety::{Disk, View};
use dma_memory::DmaMemory;
use dross_rt::protocol::block::{DmaDevice, Geometry, Handshake};

const EIO: i64 = -5;
const EINVAL: i64 = -22;
const EROFS: i64 = -30;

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

/// A `BlockDevice` as the handshake's device.
struct Blocks<'a, D>(&'a mut D);

impl<D: BlockDevice> DmaDevice for Blocks<'_, D> {
    fn geometry(&mut self) -> Result<Geometry, i64> {
        let view = self.0.view();
        Ok(Geometry { block_size: view.block_size, blocks: view.blocks })
    }
    fn read(&mut self, lba: u64, count: u32) -> i64 {
        errno(self.0.read(lba, count))
    }
    fn write(&mut self, lba: u64, count: u32) -> i64 {
        errno(self.0.write(lba, count))
    }
    fn flush(&mut self) -> i64 {
        errno(self.0.flush())
    }
}

pub struct Server {
    handshake: Handshake,
}

impl Server {
    /// For the program's first run.
    pub fn new() -> Server {
        Server::of_run(1)
    }

    /// For run `run` of the program (`Service::start`, from 1).
    pub fn of_run(run: u64) -> Server {
        Server { handshake: Handshake::of_run(run) }
    }

    /// GENERATION's number from now on, for a server whose run's number comes from its owner (service::Owner).
    pub fn set_generation(&mut self, generation: u64) {
        self.handshake.set_generation(generation);
    }
    /// Whether the client holds this run's window (it has asked INFO since the run began or since its RESET).
    pub fn holds_window(&self) -> bool {
        self.handshake.holds_window()
    }
    /// What GENERATION answers.
    pub fn generation(&self) -> u64 {
        self.handshake.generation()
    }

    /// Serves one request of the given length, which may be longer than the array holds. Nothing in a request reaches
    /// the disk until it is exactly the right shape.
    pub fn serve<D: BlockDevice>(
        &mut self,
        disk: &mut D,
        request: &[u8; REQUEST_BYTES],
        length: usize,
    ) -> Reply {
        if length > REQUEST_BYTES {
            return Reply::status(EINVAL);
        }
        let answer = self.handshake.answer_dma(&mut Blocks(disk), &request[..length], crate::ufs::WINDOW_BYTES);
        let mut reply = Reply::status(0);
        reply.length = answer.bytes().len();
        reply.bytes[..reply.length].copy_from_slice(answer.bytes());
        reply.window = answer.window();
        reply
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
