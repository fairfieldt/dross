//! A virtio network device on an OETH channel (unix/ethernet/PROTOCOL.md).
use crate::device::{Device, Dma};
use alloc::{collections::VecDeque, vec::Vec};
use dross_rt::{Error, Handle, println, sys};
use oscar_ethernet::{Info, Link, MAX_PACKET, Packet, decode, encode};
use virtiod::queue::{Queue, Segment};

const MAC: u64 = 1 << 5;
const STATUS: u64 = 1 << 16;
/// The modern header, with no offloads to describe.
const HEADER: usize = 12;
const BUFFER: usize = 2048;
const BUFFERS: u16 = 64;
const RX: u32 = 0;
const TX: u32 = 1;
const CHANNEL_BIT: u64 = 1;
const IRQ_BIT: u64 = 2;
/// The bounded queues the protocol asks for.
const QUEUE_LIMIT: usize = 32;
const RETRY_MS: u64 = 1;

struct Buffers {
    memory: Dma,
    ring: Dma,
    queue: Queue,
    /// The buffer behind each descriptor head.
    of_head: Vec<u16>,
}
impl Buffers {
    fn new(device: &Device, index: u32) -> Buffers {
        let (queue, ring) = device.queue(index, BUFFERS);
        Buffers { memory: Dma::new(device.dma, BUFFERS as u64 * BUFFER as u64), ring, queue, of_head: alloc::vec![0; BUFFERS as usize] }
    }
    fn physical(&self, buffer: u16) -> u64 {
        self.memory.physical + buffer as u64 * BUFFER as u64
    }
    fn bytes(&self, buffer: u16, length: usize) -> &mut [u8] {
        // SAFETY: inside this driver's mapping; the caller holds the buffer, not the device.
        unsafe { core::slice::from_raw_parts_mut((self.memory.address + buffer as u64 * BUFFER as u64) as *mut u8, length) }
    }
    fn reclaim(self) {
        self.memory.reclaim();
        self.ring.reclaim();
    }
    fn offer(&mut self, buffer: u16, length: u32, writable: bool) {
        let segment = Segment { address: self.physical(buffer), length, writable };
        let head = self.queue.push(&[segment]).expect("a virtio net buffer per descriptor");
        self.of_head[head as usize] = buffer;
    }
}

pub fn run(device: Device, channel: Handle) {
    let features = device.negotiate(MAC | STATUS);
    let mut rx = Buffers::new(&device, RX);
    let mut tx = Buffers::new(&device, TX);
    let notification = sys::notify_create().expect("net notification");
    let irq = device.bind(notification, IRQ_BIT);
    sys::channel_bind(channel, notification, CHANNEL_BIT).expect("net channel");
    let mut mac = [0; 6];
    if features & MAC != 0 {
        for (index, byte) in mac.iter_mut().enumerate() {
            *byte = device.config8(index as u64);
        }
    } else {
        // Locally administered, from the kernel's entropy.
        sys::random(&mut mac).expect("MAC address");
        mac[0] = mac[0] & 0xfe | 2;
    }
    let link = |device: &Device| Link { up: features & STATUS == 0 || device.config8(6) & 1 != 0, mbps: 0 };
    device.start();
    let mut up = link(&device);
    println!("virtiod: net {:02x?}, link {}", mac, up.up);
    sys::channel_write(channel, &encode(Packet::Info(Info { mac, mtu: 1500, link: up })).unwrap(), &[]).expect("net channel");
    for buffer in 0..BUFFERS {
        rx.offer(buffer, BUFFER as u32, true);
    }
    device.notify(RX);
    let mut free: Vec<u16> = (0..BUFFERS).collect();
    let mut received = VecDeque::<Vec<u8>>::new();
    let mut bytes = alloc::vec![0; MAX_PACKET];
    'serve: loop {
        if device.interrupted() & 2 != 0 {
            let now = link(&device);
            if now != up {
                up = now;
                let _ = sys::channel_write(channel, &encode(Packet::Link(up)).unwrap(), &[]);
            }
        }
        let _ = sys::irq_ack(irq);
        // Finished transmits free their buffers.
        while let Some((head, _)) = tx.queue.pop() {
            free.push(tx.of_head[head as usize]);
        }
        // Received frames go out on the channel, as far as it takes them.
        let mut posted = false;
        while received.len() < QUEUE_LIMIT {
            let Some((head, length)) = rx.queue.pop() else { break };
            let buffer = rx.of_head[head as usize];
            let length = length as usize;
            if (HEADER + 14..=HEADER + 1514).contains(&length) {
                if let Ok(packet) = encode(Packet::Frame(&rx.bytes(buffer, length)[HEADER..])) {
                    received.push_back(packet);
                }
            }
            rx.offer(buffer, BUFFER as u32, true);
            posted = true;
        }
        if posted {
            device.notify(RX);
        }
        while let Some(packet) = received.front() {
            match sys::channel_write(channel, packet, &[]) {
                Ok(()) => {
                    received.pop_front();
                }
                Err(Error::ShouldWait) => break,
                Err(_) => break 'serve,
            }
        }
        // Frames from the channel go to the device, while it has room.
        let mut sent = false;
        while !free.is_empty() {
            let length = match sys::channel_read(channel, &mut bytes, &mut [], 0) {
                Ok((length, _)) => length,
                Err(Error::TimedOut | Error::ShouldWait) => break,
                Err(_) => break 'serve,
            };
            let Ok(Packet::Frame(frame)) = decode(&bytes[..length]) else {
                println!("virtiod: bad packet from the network service");
                break 'serve;
            };
            let buffer = free.pop().unwrap();
            let out = tx.bytes(buffer, HEADER + frame.len());
            out[..HEADER].fill(0);
            out[HEADER..].copy_from_slice(frame);
            tx.offer(buffer, (HEADER + frame.len()) as u32, false);
            sent = true;
        }
        if sent {
            device.notify(TX);
        }
        // With frames held back, nothing will signal that the channel has room again.
        let deadline = if received.is_empty() && !free.is_empty() { u64::MAX } else { sys::after_ms(RETRY_MS) };
        let _ = sys::notify_wait(notification, deadline);
    }
    device.reset();
    let _ = sys::close(irq);
    tx.reclaim();
    rx.reclaim();
}
