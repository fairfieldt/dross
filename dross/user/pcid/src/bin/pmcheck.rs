//! Private QEMU fixture: retained EDU DMA buffers and MSI through PCI freeze,
//! restore-with-BME-off, and explicit thaw. This does not enter platform S3.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::Error;
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    pci::{Device, DmaBuffer, IrqEvent, Mmio, Pci},
    println, sys,
};
dross_rt::main!(main);
fn power(channel: Handle, opcode: u8, expected: u8) -> Result<(), Error> {
    let mut request = [0; 16];
    request[..4].copy_from_slice(b"PPM1");
    request[4] = opcode;
    request[5] = u8::from(opcode == 2);
    request[8..].copy_from_slice(&1u64.to_le_bytes());
    sys::channel_write(channel, &request, &[])?;
    let mut response = [0; 32];
    let (n, nh) = sys::channel_read(channel, &mut response, &mut [], sys::after_ms(2000))?;
    if n != 32
        || nh != 0
        || &response[..4] != b"PPM1"
        || response[4] != expected
        || i64::from_le_bytes(response[8..16].try_into().unwrap()) != 0
    {
        println!("pcid-pmcheck: opcode {opcode} response {:02x?}", response);
        return Err(Error::Busy);
    }
    Ok(())
}
fn dma(m: &Mmio, irq: &IrqEvent, source: u64, destination: u64, to_ram: bool) -> Result<(), Error> {
    m.write64(0x80, source);
    m.write64(0x88, destination);
    m.write64(0x90, 4096);
    m.write32(0x98, 1 | (u32::from(to_ram) << 1) | 4);
    irq.wait(sys::after_ms(500))?;
    if m.read32(0x24) & 0x100 == 0 || m.read32(0x98) & 1 != 0 {
        return Err(Error::Busy);
    }
    m.write32(0x64, 0x100);
    Ok(())
}
fn roundtrip(
    m: &Mmio,
    irq: &IrqEvent,
    a: &DmaBuffer,
    z: &DmaBuffer,
    pattern: u8,
) -> Result<(), Error> {
    for (i, byte) in a.slice().iter_mut().enumerate() {
        *byte = (i as u8).wrapping_mul(7).wrapping_add(pattern);
    }
    z.slice().fill(0);
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    dma(m, irq, a.iova, 0x40000, false)?;
    dma(m, irq, 0x40000, z.iova, true)?;
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    if a.slice() != z.slice() {
        return Err(Error::Busy);
    }
    Ok(())
}
fn qemu_boot_owners(pci: &Pci) -> Result<(), Error> {
    // These exact QEMU models contain no PCI DMA engine. Taking ownership
    // is explicit fixture setup, never an exception in pcid's production gate.
    for (vendor, device, class) in [
        (0x8086, 0x29c0, 0x060000),
        (0x1234, 0x1111, 0x030000),
        (0x8086, 0x2930, 0x0c0500),
    ] {
        let f = pci.open(pci.find(vendor, device, 0)?)?;
        if f.info.class != class {
            return Err(Error::InvalidArgs);
        }
        f.config_write(4, 2, f.config_read(4, 2)? & !4)?;
        if f.config_read(4, 2)? & 4 != 0 {
            return Err(Error::Busy);
        }
    }
    // This fixture has no ISA DMA consumer (no floppy, audio or ISA device).
    // Retain the exact ICH9 LPC function as an explicit platform owner too.
    let lpc = pci.open(pci.find(0x8086, 0x2918, 0)?)?;
    if lpc.info.class != 0x060100 {
        return Err(Error::InvalidArgs);
    }
    lpc.config_write(4, 2, lpc.config_read(4, 2)? & !4)?;
    if lpc.config_read(4, 2)? & 4 != 0 {
        return Err(Error::Busy);
    }
    // OVMF loaded this fixture through ICH9 AHCI. Nothing will use its boot
    // disk again. Follow libahci.c stop-engine/stop-FIS ordering on every
    // implemented port and prove CR/FR clear before relinquishing bus master.
    let f = pci.open(pci.find(0x8086, 0x2922, 0)?)?;
    if f.info.class != 0x010601 {
        return Err(Error::InvalidArgs);
    }
    let m = f.map_bar(5)?;
    let implemented = m.read32(0x0c);
    let deadline = sys::after_ms(1000);
    m.write32(4, m.read32(4) & !2); // Global interrupt enable off; no W1C status.
    for port in 0..32 {
        if implemented & (1 << port) == 0 {
            continue;
        }
        let at = 0x100 + port * 0x80;
        m.write32(at + 0x14, 0); // Port interrupt enable.
        m.write32(at + 0x18, m.read32(at + 0x18) & !1);
        while m.read32(at + 0x18) & (1 << 15) != 0 {
            if sys::clock() >= deadline {
                return Err(Error::TimedOut);
            }
            sys::yield_now();
        }
        m.write32(at + 0x18, m.read32(at + 0x18) & !(1 << 4));
        while m.read32(at + 0x18) & (1 << 14) != 0 {
            if sys::clock() >= deadline {
                return Err(Error::TimedOut);
            }
            sys::yield_now();
        }
    }
    f.config_write(4, 2, f.config_read(4, 2)? & !4)?;
    if f.config_read(4, 2)? & 4 != 0 {
        return Err(Error::Busy);
    }
    Ok(())
}
fn run(b: &Bootstrap) -> Result<(), Error> {
    let channel = b.handle("power").ok_or(Error::BadHandle)?;
    let pci = Pci::with_timeout(b.handle("pci").ok_or(Error::BadHandle)?, 1000);
    qemu_boot_owners(&pci)?;
    let bdf = pci.find(0x1234, 0x11e8, 0)?;
    let dev: Device = pci.open(bdf)?;
    let m = dev.map_bar(0)?;
    let mut space = dev.dma_space()?;
    let n = sys::notify_create()?;
    let irq = dev.enable_msi(n, 1)?;
    let a = space.alloc(4096)?;
    let z = space.alloc(4096)?;
    let retained = (space.domain(), irq.irq, a.iova, z.iova);
    dev.enable()?;
    roundtrip(&m, &irq, &a, &z, 3)?;
    // Every prior DMA has completed and its interrupt was acknowledged.
    power(channel, 1, 1)?;
    if dev.config_read(4, 2)? & 4 != 0 {
        return Err(Error::Busy);
    }
    if dev.config_write(4, 2, 6) != Err(Error::Busy) {
        return Err(Error::AccessDenied);
    }
    power(channel, 2, 2)?;
    if dev.config_read(4, 2)? & 4 != 0 {
        return Err(Error::Busy);
    }
    if (space.domain(), irq.irq, a.iova, z.iova) != retained {
        return Err(Error::Busy);
    }
    power(channel, 3, 0)?;
    roundtrip(&m, &irq, &a, &z, 91)?;
    println!("pcid-pmcheck: retained domain/IRQ/IOVAs; exact 4096-byte DMA before and after thaw");
    dev.config_write(4, 2, dev.config_read(4, 2)? & !4)?;
    dev.disable_irqs()?;
    Ok(())
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("bootstrap");
    match run(&b) {
        Ok(()) => 0,
        Err(error) => {
            println!("pcid-pmcheck: {error:?}");
            1
        }
    }
}
