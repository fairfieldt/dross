//! virtiod: drives QEMU virt's virtio-mmio devices, as usbd drives a USB controller's: a block device for fsd, Ethernet
//! for netd, the display and the seat. QEMU's transports share 4 KiB pages, so they can't be delegated to separate
//! programs anyway. Each device class has a thread. Devices are coherent; DMA is the explicit physical-DMA grant.
#![no_std]
#![no_main]
extern crate alloc;
mod block;
mod device;
mod gpu;
mod input;
mod net;
use alloc::vec::Vec;
use device::Device;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys, thread};
dross_rt::main!(main);

const TRANSPORT_BYTES: u64 = 0x200;
const NET: u32 = 1;
const BLOCK: u32 = 2;
const GPU: u32 = 16;
const INPUT: u32 = 18;

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("virtiod bootstrap");
    let base = b.value_u64("base").expect("transport base");
    let count = b.value_u64("count").expect("transport count");
    let first_irq = b.value_u64("irq").expect("first interrupt") as u32;
    let page = base & !4095;
    let bytes = (base + count * TRANSPORT_BYTES).next_multiple_of(4096) - page;
    let registers = sys::mem_physical(b.handle("resource/virtio").expect("transports"), page, bytes).expect("map transports");
    let mapped = sys::vm_map(registers, 0, bytes, 0, dross_abi::vm::READ | dross_abi::vm::WRITE).expect("map transports") + (base - page);
    let dma = b.handle("resource/dma").expect("DMA grant");
    let irq = b.handle("resource/virtio-irq").expect("interrupts");
    let mut inputs = Vec::new();
    let mut threads = Vec::new();
    let mut spawn = |name: &str, run: alloc::boxed::Box<dyn FnOnce() + Send>| match thread::spawn(u64::MAX, run) {
        Ok(handle) => threads.push(handle),
        Err(error) => println!("virtiod: {name} thread: {error:?}"),
    };
    let (mut disk, mut ethernet, mut display) = (b.handle("disk"), b.handle("ethernet"), b.handle("display"));
    // A second network device, if there is one, as a second link; a second block device as a second disk.
    let mut ethernet2 = b.handle("ethernet2");
    let mut disk2 = b.handle("disk2");
    for index in 0..count {
        let device = Device::new(mapped + index * TRANSPORT_BYTES, irq, first_irq + index as u32, dma);
        match device.id() {
            BLOCK => {
                if let Some(channel) = disk.take().or_else(|| disk2.take()) {
                    spawn("block", alloc::boxed::Box::new(move || block::run(device, channel)));
                }
            }
            NET => {
                if let Some(channel) = ethernet.take().or_else(|| ethernet2.take()) {
                    spawn("net", alloc::boxed::Box::new(move || net::run(device, channel)));
                }
            }
            GPU => {
                if display.take().is_some() {
                    let geometry = gpu::Geometry {
                        physical: b.value_u64("display-phys").expect("display address"),
                        width: b.value_u64("width").expect("display width") as u32,
                        height: b.value_u64("height").expect("display height") as u32,
                        stride: b.value_u64("stride").expect("display stride") as u32,
                    };
                    spawn("display", alloc::boxed::Box::new(move || gpu::run(device, geometry)));
                }
            }
            INPUT => inputs.push(device),
            _ => {}
        }
    }
    // A network channel with no device to serve closes, as usbd's does, so netd goes on without that link at once.
    for channel in [ethernet, ethernet2].into_iter().flatten() {
        let _ = sys::close(channel);
    }
    if let Some(seat) = b.handle("seat").filter(|_| !inputs.is_empty()) {
        let (width, height) = (b.value_u64("width").unwrap_or(1024) as u32, b.value_u64("height").unwrap_or(768) as u32);
        let run = b.value_u64("service-start").unwrap_or(1);
        spawn("input", alloc::boxed::Box::new(move || input::run(inputs, seat, run, width, height)));
    }
    println!("virtiod: {} devices started", threads.len());
    for thread in threads {
        let _ = sys::thread_wait(thread, u64::MAX);
    }
    0
}
