// SPDX-License-Identifier: GPL-2.0-or-later
//! Apple DWC3 platform glue, hosting the existing xHCI/USB/Ethernet engine.
// Reset sequence: U-Boot drivers/usb/host/xhci-dwc3.c (Mark Kettenis and U-Boot contributors),
// with firmware-initialized Apple USB2 PHY and a kernel-owned translated DART stream group.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::{io, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, pci::{DmaSpace, IrqEvent, Mmio}, println, sys};
dross_rt::main!(main);

fn sleep(ms: u64) { dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(ms)); }

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("Apple USB bootstrap");
    let base = b.value_u64("base").expect("USB registers");
    let resource = b.handle("resource/mmio").expect("USB MMIO authority");
    let memory = sys::mem_physical(resource, base, 0x10000).expect("USB register memory");
    let mapping = sys::vm_map(memory, 0, 0x10000, 0, vm::READ | vm::WRITE).expect("USB register mapping");
    let read = |offset| io::read32(mapping + offset);
    let write = |offset, value| { io::write32(mapping + offset, value); io::device_fence(); };
    let revision = read(0xc120);
    assert!(matches!(revision & 0xffff0000, 0x55330000 | 0x33310000), "DWC3 revision {revision:#x}");
    println!("apple-usbd: DWC3 {revision:#x} at {base:#x}, inherited USB2 PHY");

    // Stop the inherited gadget event path before changing controller role.
    write(0xc704, read(0xc704) & !(1 << 31));
    write(0xc408, 1 << 31); // gadget event buffer masked, size zero
    write(0xc110, read(0xc110) | (1 << 11));
    write(0xc2c0, read(0xc2c0) | (1 << 31));
    write(0xc200, read(0xc200) | (1 << 31));
    sleep(100);
    write(0xc2c0, read(0xc2c0) & !(1 << 31));
    write(0xc200, read(0xc200) & !(1 << 31));
    sleep(100);
    write(0xc110, (read(0xc110) & !((1 << 11) | (3 << 12) | (3 << 4) | (1 << 3))) | (1 << 12) | 1);
    // Leave USB2 running; USB3/alternate-mode PHY takeover is a separate path.
    write(0xc200, read(0xc200) & !(1 << 6));
    let op = (read(0) & 0xff) as u64;
    assert!((0x20..=0x100).contains(&op), "xHCI capability length");
    write(op, read(op) & !1);
    let until = sys::after_ms(1000);
    while read(op + 4) & 1 == 0 {
        assert!(sys::clock() < until, "xHCI did not halt");
        sleep(1);
    }
    let space = DmaSpace::platform(b.handle("resource/dma").expect("USB stream-group authority"),
        b.value_u64("device").expect("USB stream group"), b.value_u64("granule").expect("USB DMA granule"))
        .expect("isolated USB DMA domain");
    let notification = sys::notify_create().expect("USB notification");
    let irq = IrqEvent::wired(b.handle("resource/irq").expect("USB IRQ authority"),
        b.value_u64("irq").expect("USB interrupt") as u32, notification, 1, 0).expect("USB IRQ binding");
    // SAFETY: the controller is halted; the only delegated streams and interrupt belong to this service.
    let mmio = unsafe { Mmio::from_mapping(memory, mapping, 0x10000) };
    unsafe { usbd::driver::run_mmio(b, mmio, space, irq) }
}
