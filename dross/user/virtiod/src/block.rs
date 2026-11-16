//! A virtio block device for fsd on the shared block server (dross_rt::protocol::block, user/fsd/README.md "Block
//! channel"): INFO, READ, WRITE, FLUSH, GENERATION and RESET through one shared DMA window of 1 MiB.
//!
//! A run's window is new DMA memory, made after the device is reset: a restarted virtiod (an init `service` line) answers
//! ESTALE until its client asks INFO again, and GENERATION with the new run's number, so fsd maps the new window and
//! mounts again. At a stop the device is reset before its memory is reclaimed, so nothing reaches it afterwards.
use crate::device::{COMMAND_MS, Device, Dma};
use dross_abi::io::dma_acquire;
use dross_rt::protocol::block::{self, Geometry, Server, Window};
use dross_rt::{Handle, println, sys};
use virtiod::queue::{Queue, Segment};

const WINDOW: u64 = 1 << 20;
const SECTOR: u64 = 512;
const READ_ONLY: u64 = 1 << 5;
const BLOCK_SIZE: u64 = 1 << 6;
const FLUSH: u64 = 1 << 9;
const IN: u32 = 0;
const OUT: u32 = 1;
const SYNC: u32 = 4;
const EIO: i64 = -5;
const EROFS: i64 = -30;
const QUEUE: u32 = 0;
const IRQ_BIT: u64 = 1;

struct Disk {
    device: Device,
    queue: Queue,
    /// Request header, then status.
    small: Dma,
    /// Where the window is for the device; the server holds this program's mapping of it.
    window: u64,
    notification: Handle,
    irq: Handle,
    block_size: u32,
    blocks: u64,
    read_only: bool,
    flushes: bool,
    /// A request timed out, so the device may still own the window.
    poisoned: bool,
}

impl block::Device for Disk {
    fn geometry(&mut self) -> Result<Geometry, i64> {
        Ok(Geometry { block_size: self.block_size, blocks: self.blocks })
    }
    /// The device fills the window by DMA; the server has checked the request against it.
    fn read(&mut self, lba: u64, window: &mut [u8]) -> i64 {
        self.transfer(IN, lba * self.block_size as u64 / SECTOR, window.len() as u32)
    }
    fn write(&mut self, lba: u64, window: &[u8]) -> i64 {
        if self.read_only {
            return EROFS;
        }
        self.transfer(OUT, lba * self.block_size as u64 / SECTOR, window.len() as u32)
    }
    fn flush(&mut self) -> i64 {
        // Without the flush feature the device writes through, so nothing is left to flush.
        if self.flushes { self.transfer(SYNC, 0, 0) } else { 0 }
    }
}

/// Serves the disk on `channel` until the client goes or a message on `stop` (main.rs passes init's stop on).
/// `run` is this run's `Service::start`, which numbers GENERATION.
pub fn run(device: Device, channel: Handle, run: u64, stop: Option<Handle>) {
    let features = device.negotiate(READ_ONLY | BLOCK_SIZE | FLUSH);
    let (queue, ring) = device.queue(QUEUE, 16);
    let block_size = if features & BLOCK_SIZE != 0 { device.config32(20) } else { SECTOR as u32 };
    let capacity = device.config32(0) as u64 | (device.config32(4) as u64) << 32;
    let notification = sys::notify_create().expect("block notification");
    let irq = device.bind(notification, IRQ_BIT);
    device.start();
    let (small, window) = (Dma::new(device.dma, 4096), Dma::new(device.dma, WINDOW));
    let blocks = capacity * SECTOR / block_size as u64;
    let mut disk = Disk {
        device,
        queue,
        small,
        window: window.physical,
        notification,
        irq,
        block_size,
        blocks,
        read_only: features & READ_ONLY != 0,
        flushes: features & FLUSH != 0,
        poisoned: false,
    };
    // SAFETY: the window's mapping, kept until the server is dropped below, before the memory is reclaimed.
    let bytes = unsafe { core::slice::from_raw_parts_mut(window.address as *mut u8, WINDOW as usize) };
    let mut server = Server::of_run(Window { memory: window.handle, bytes }, run, false);
    // After a crash: ESTALE unasked, for a client waiting on an answer the dead run never sent.
    let _ = server.announce(channel);
    println!("virtiod: disk {blocks} blocks of {block_size} bytes, run {run}, generation {:#x}", server.generation());
    let result = server.serve_until(&mut disk, channel, stop);
    drop(server);
    // Nothing can reach the buffers once the device is reset, even after a request that timed out.
    disk.device.reset();
    let _ = sys::close(disk.irq);
    let _ = sys::close(disk.notification);
    disk.small.reclaim();
    window.reclaim();
    ring.reclaim();
    match result {
        Ok(()) => println!("virtiod: disk stopped, run {run}: device reset, memory reclaimed"),
        Err(error) => println!("virtiod: disk channel {error:?}; device reset"),
    }
}

impl Disk {
    fn transfer(&mut self, kind: u32, sector: u64, bytes: u32) -> i64 {
        if self.poisoned {
            return EIO;
        }
        let header = self.small.address as *mut u8;
        // SAFETY: the first bytes of a page this driver owns; the device isn't looking until the chain is published.
        unsafe {
            (header as *mut u32).write_volatile(kind.to_le());
            (header.add(4) as *mut u32).write_volatile(0);
            (header.add(8) as *mut u64).write_volatile(sector.to_le());
            header.add(16).write_volatile(0xff);
        }
        let start = Segment { address: self.small.physical, length: 16, writable: false };
        let data = Segment { address: self.window, length: bytes, writable: kind == IN };
        let end = Segment { address: self.small.physical + 16, length: 1, writable: true };
        let pushed = if bytes == 0 { self.queue.push(&[start, end]) } else { self.queue.push(&[start, data, end]) };
        let Some(head) = pushed else {
            return EIO;
        };
        self.device.notify(QUEUE);
        let deadline = sys::after_ms(COMMAND_MS);
        loop {
            if let Some((done, _)) = self.queue.pop() {
                debug_assert_eq!(done, head);
                dma_acquire();
                // SAFETY: as above, and the device has given the chain back.
                return if unsafe { header.add(16).read_volatile() } == 0 { 0 } else { EIO };
            }
            match sys::notify_wait(self.notification, deadline) {
                Ok(_) => {
                    self.device.interrupted();
                    let _ = sys::irq_ack(self.irq);
                }
                Err(_) => {
                    println!("virtiod: disk request timed out");
                    self.poisoned = true;
                    return EIO;
                }
            }
        }
    }
}
