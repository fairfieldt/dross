//! A virtio GPU as a scanout of the kernel's framebuffer, which programs write as they would a firmware one. The device
//! keeps its own copy of the pixels, so they are copied over at a steady rate.
use crate::device::{COMMAND_MS, Device, Dma};
use dross_rt::{Handle, deadline::{Deadline, Duration}, println, sys, thread};
use virtiod::queue::{Queue, Segment};

const CONTROL: u32 = 0;
const RESOURCE_CREATE_2D: u32 = 0x101;
const RESOURCE_FLUSH: u32 = 0x104;
const SET_SCANOUT: u32 = 0x103;
const TRANSFER_TO_HOST_2D: u32 = 0x105;
const ATTACH_BACKING: u32 = 0x106;
const OK_NO_DATA: u32 = 0x1100;
const FORMAT_B8G8R8X8: u32 = 2;
const RESOURCE: u32 = 1;
const FRAME_MS: u64 = 33;
const IRQ_BIT: u64 = 1;
const REPLY: u64 = 2048;

pub struct Geometry {
    pub physical: u64,
    pub width: u32,
    pub height: u32,
    /// In pixels of four bytes.
    pub stride: u32,
}

struct Gpu {
    device: Device,
    queue: Queue,
    buffer: Dma,
    notification: Handle,
    irq: Handle,
}
impl Gpu {
    fn acknowledge(&self) {
        self.device.interrupted();
        let _ = sys::irq_ack(self.irq);
    }
    /// Nothing can reach the buffers once the device is reset.
    fn stop(self, ring: Dma) {
        self.device.reset();
        let _ = sys::close(self.irq);
        self.buffer.reclaim();
        ring.reclaim();
    }
    /// Sends a command: a type, the rest of a zeroed header, then these words. True if the device reports success.
    fn command(&mut self, kind: u32, words: &[u32]) -> bool {
        const HEADER_WORDS: usize = 6;
        let at = self.buffer.address as *mut u32;
        // SAFETY: the buffer is a page this driver owns, and the device has no command to read here until it's published.
        unsafe {
            at.write_volatile(kind.to_le());
            for index in 1..HEADER_WORDS {
                at.add(index).write_volatile(0);
            }
            for (index, word) in words.iter().enumerate() {
                at.add(HEADER_WORDS + index).write_volatile(word.to_le());
            }
            ((self.buffer.address + REPLY) as *mut u32).write_volatile(0);
        }
        let length = ((HEADER_WORDS + words.len()) * 4) as u32;
        let chain = [
            Segment { address: self.buffer.physical, length, writable: false },
            Segment { address: self.buffer.physical + REPLY, length: REPLY as u32, writable: true },
        ];
        self.queue.push(&chain).expect("one virtio GPU command at a time");
        self.device.notify(CONTROL);
        let deadline = sys::after_ms(COMMAND_MS);
        while self.queue.pop().is_none() {
            if sys::notify_wait(self.notification, deadline).is_err() {
                println!("virtiod: GPU command {kind:#x} timed out");
                return false;
            }
            self.acknowledge();
        }
        // A command can finish before anything waits for it. Its interrupt mustn't stay masked and its line high,
        // or the next command's completion raises no interrupt at all.
        self.acknowledge();
        dross_abi::io::dma_acquire();
        // SAFETY: as above, and the device has given the chain back.
        u32::from_le(unsafe { ((self.buffer.address + REPLY) as *const u32).read_volatile() }) == OK_NO_DATA
    }
}

pub fn run(device: Device, display: Geometry) {
    device.negotiate(0);
    // `ring` stays mapped for as long as this thread runs.
    let (queue, ring) = device.queue(CONTROL, 8);
    let notification = sys::notify_create().expect("GPU notification");
    let irq = device.bind(notification, IRQ_BIT);
    device.start();
    let buffer = Dma::new(device.dma, 4096);
    let mut gpu = Gpu { device, queue, buffer, notification, irq };
    let Geometry { physical, width, height, stride } = display;
    let bytes = stride * height * 4;
    let ready = gpu.command(RESOURCE_CREATE_2D, &[RESOURCE, FORMAT_B8G8R8X8, width, height])
        && gpu.command(ATTACH_BACKING, &[RESOURCE, 1, physical as u32, (physical >> 32) as u32, bytes, 0])
        && gpu.command(SET_SCANOUT, &[0, 0, width, height, 0, RESOURCE]);
    if !ready {
        println!("virtiod: the GPU refused the framebuffer");
        gpu.stop(ring);
        return;
    }
    println!("virtiod: display {width}x{height}");
    loop {
        // A rectangle, the offset of its pixels as 64 bits, then the resource and padding.
        let copied = gpu.command(TRANSFER_TO_HOST_2D, &[0, 0, width, height, 0, 0, RESOURCE, 0]);
        let shown = gpu.command(RESOURCE_FLUSH, &[0, 0, width, height, RESOURCE, 0]);
        if !copied || !shown {
            println!("virtiod: the GPU refused a frame");
            gpu.stop(ring);
            return;
        }
        thread::sleep_until(Deadline::from_now(Duration::from_millis(FRAME_MS)));
    }
}
