//! A virtio block device on the block protocol usbd serves: INFO=0, READ=1, WRITE=2, FLUSH=3, through one shared DMA
//! window of 1 MiB. See user/usbd/src/storage.rs and user/fsd/README.md for the contract.
use crate::device::{COMMAND_MS, Device, Dma};
use dross_abi::{io::dma_acquire, rights};
use dross_rt::{Error, Handle, println, sys};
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
const EINVAL: i64 = -22;
const EROFS: i64 = -30;
const QUEUE: u32 = 0;
const CHANNEL_BIT: u64 = 1;
const IRQ_BIT: u64 = 2;

struct Disk {
    device: Device,
    queue: Queue,
    /// Request header, then status.
    small: Dma,
    window: Dma,
    notification: Handle,
    irq: Handle,
    block_size: u32,
    blocks: u64,
    read_only: bool,
    flushes: bool,
    /// A request timed out, so the device may still own the window.
    poisoned: bool,
}

pub fn run(device: Device, channel: Handle) {
    let features = device.negotiate(READ_ONLY | BLOCK_SIZE | FLUSH);
    let (queue, ring) = device.queue(QUEUE, 16);
    let block_size = if features & BLOCK_SIZE != 0 { device.config32(20) } else { SECTOR as u32 };
    let capacity = device.config32(0) as u64 | (device.config32(4) as u64) << 32;
    let notification = sys::notify_create().expect("block notification");
    let irq = device.bind(notification, IRQ_BIT);
    sys::channel_bind(channel, notification, CHANNEL_BIT).expect("block channel");
    device.start();
    let (small, window) = (Dma::new(device.dma, 4096), Dma::new(device.dma, WINDOW));
    let blocks = capacity * SECTOR / block_size as u64;
    println!("virtiod: disk {} blocks of {block_size} bytes", blocks);
    let mut disk = Disk {
        device,
        queue,
        small,
        window,
        notification,
        irq,
        block_size,
        blocks,
        read_only: features & READ_ONLY != 0,
        flushes: features & FLUSH != 0,
        poisoned: false,
    };
    let mut shared = false;
    let mut request = [0u8; 16];
    loop {
        let length = match sys::channel_read(channel, &mut request, &mut [], 0) {
            Ok((length, _)) => length,
            Err(Error::TimedOut | Error::ShouldWait) => {
                let _ = sys::notify_wait(disk.notification, u64::MAX);
                let _ = disk.device.interrupted();
                let _ = sys::irq_ack(disk.irq);
                continue;
            }
            Err(_) => break,
        };
        if disk.serve(channel, &request[..length], &mut shared).is_err() {
            break;
        }
    }
    // Nothing can reach the buffers once the device is reset, even after a request that timed out.
    disk.device.reset();
    let _ = sys::close(disk.irq);
    disk.small.reclaim();
    disk.window.reclaim();
    ring.reclaim();
}

impl Disk {
    fn serve(&mut self, channel: Handle, request: &[u8], shared: &mut bool) -> Result<(), Error> {
        // A new run of the client (fsd after a crash): what came before this is answered, so answer RESET and send
        // the window again with the next INFO.
        if let Some(nonce) = dross_rt::protocol::block::reset_nonce(request) {
            *shared = false;
            println!("virtio-blk: the client started again (RESET); its next INFO gets the window");
            return sys::channel_write(channel, &dross_rt::protocol::block::reset_reply(nonce), &[]);
        }
        match (request.len(), request.first()) {
            (1, Some(0)) => {
                let mut reply = alloc::vec::Vec::from(0i64.to_le_bytes());
                reply.extend_from_slice(&self.block_size.to_le_bytes());
                reply.extend_from_slice(&self.blocks.to_le_bytes());
                if *shared {
                    return sys::channel_write(channel, &reply, &[]);
                }
                let window = sys::dup(self.window.handle, rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER)?;
                let result = sys::channel_write(channel, &reply, &[window]);
                if result.is_ok() {
                    *shared = true;
                } else {
                    let _ = sys::close(window);
                }
                result
            }
            (13, Some(&operation @ (1 | 2))) => {
                let lba = u64::from_le_bytes(request[1..9].try_into().unwrap());
                let count = u32::from_le_bytes(request[9..13].try_into().unwrap());
                let bytes = count as u64 * self.block_size as u64;
                let status = if count == 0 || bytes > WINDOW || lba.checked_add(count as u64).is_none_or(|end| end > self.blocks) {
                    EINVAL
                } else if operation == 2 && self.read_only {
                    EROFS
                } else {
                    let sector = lba * self.block_size as u64 / SECTOR;
                    self.transfer(if operation == 1 { IN } else { OUT }, sector, bytes as u32)
                };
                sys::channel_write(channel, &status.to_le_bytes(), &[])
            }
            (1, Some(3)) => {
                // Without the flush feature the device writes through, so nothing is left to flush.
                let status = if self.flushes { self.transfer(SYNC, 0, 0) } else { 0 };
                sys::channel_write(channel, &status.to_le_bytes(), &[])
            }
            _ => sys::channel_write(channel, &EINVAL.to_le_bytes(), &[]),
        }
    }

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
        let data = Segment { address: self.window.physical, length: bytes, writable: kind == IN };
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
