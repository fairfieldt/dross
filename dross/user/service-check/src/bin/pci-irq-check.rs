//! Ordinary e1000e link-status interrupts through pcid in the x86 KVM fixture.
#![no_std]
#![no_main]

extern crate alloc;

use dross_rt::bootstrap::Bootstrap;
use dross_rt::pci::{Device, Pci};
use dross_rt::{Error, Handle, println, sys};

dross_rt::main!(main);

// e1000e Interrupt Cause Read/Set and Interrupt Mask Set/Clear, in BAR 0.
const ICR: usize = 0xc0;
const ICS: usize = 0xc8;
const IMS: usize = 0xd0;
const IMC: usize = 0xd8;
const LSC: u32 = 1 << 2;

fn capability(dev: &Device, id: u32) -> Result<u16, Error> {
    let mut next = dev.config_read(0x34, 1)? as u16;
    for _ in 0..48 {
        let cap = next & !3;
        if cap < 0x40 {
            break;
        }
        if dev.config_read(cap, 1)? == id {
            return Ok(cap);
        }
        next = dev.config_read(cap + 1, 1)? as u16;
    }
    Err(Error::NotFound)
}

fn indexed_routes(dev: &Device, msi: u16, first: Handle, second: Handle) -> Result<(), Error> {
    let cap = capability(dev, 0x11)?;
    let at = dev.config_read(cap + 4, 4)?;
    let table = dev.map_bar((at & 7) as usize)?;
    let masked = |index: usize| table.read32((at & !7) as usize + index * 16 + 12) & 1;
    let last = dev.config_read(cap + 2, 2)? & 0x7ff;
    assert!(last >= 2);
    assert_eq!(
        dev.enable_vector(first, 1, last + 1).err(),
        Some(Error::OutOfRange)
    );

    let irq = dev.enable_vector(first, 1, 0)?;
    sys::close(irq.irq)?;
    assert_eq!(dev.config_read(msi + 2, 2)? & 1, 0);
    assert_eq!(dev.config_read(cap + 2, 2)? >> 14, 2);
    assert_eq!([masked(0), masked(1), masked(2)], [0, 1, 1]);
    let irq = dev.enable_vector(second, 2, 1)?;
    sys::close(irq.irq)?;
    assert_eq!([masked(0), masked(1), masked(2)], [0, 0, 1]);

    dev.disable_irqs()?;
    let irq = dev.enable_vector(second, 2, 1)?;
    sys::close(irq.irq)?;
    assert_eq!([masked(0), masked(1), masked(2)], [1, 0, 1]);
    println!(
        "pci-irq-check: indexed MSI-X preserved live siblings and kept previous lease entries masked"
    );
    dev.disable_irqs()
}

fn drain(wake: Handle) -> Result<(), Error> {
    let deadline = sys::after_ms(100);
    loop {
        match sys::notify_wait(wake, deadline) {
            Err(Error::TimedOut) => return Ok(()),
            Err(error) => return Err(error),
            Ok(_) if sys::clock() >= deadline => return Err(Error::Busy),
            Ok(_) => {}
        }
    }
}

fn run(boot: Handle) -> Result<(), Error> {
    let b = Bootstrap::read(boot)?;
    let pci = Pci::with_timeout(b.handle("pci").ok_or(Error::BadHandle)?, 2000);
    let dev = pci.open(pci.find(0x8086, 0x10d3, 0)?)?;
    let msi = capability(&dev, 0x05)?;
    dev.config_write(4, 2, dev.config_read(4, 2)? | 2)?;
    let bar = dev.map_bar(0)?;
    bar.write32(IMC, u32::MAX);
    bar.read32(ICR);
    bar.write32(IMS, LSC);

    let first = sys::notify_create()?;
    let first_irq = dev.enable_msi(first, 1)?;
    // pcid's route must survive closure of the client's copy.
    sys::close(first_irq.irq)?;
    bar.write32(ICS, LSC);
    assert_eq!(sys::notify_wait(first, sys::after_ms(500))?, 1);
    bar.write32(IMC, LSC);
    bar.read32(ICR);
    drain(first)?;

    let second = sys::notify_create()?;
    let second_irq = dev.enable_msi(second, 2)?;
    sys::close(second_irq.irq)?;
    bar.write32(IMS, LSC);
    bar.write32(ICS, LSC);
    assert_eq!(sys::notify_wait(second, sys::after_ms(500))?, 2);
    assert_eq!(sys::notify_wait(first, sys::clock()), Err(Error::TimedOut));
    println!("pci-irq-check: replaced enabled MSI; next link event reached the new route");

    // Drain the previous stimulus before sending a fresh event with MSI off.
    bar.write32(IMC, LSC);
    bar.read32(ICR);
    dev.disable_irqs()?;
    assert_eq!(dev.config_read(msi + 2, 2)? & 1, 0);
    drain(second)?;
    bar.write32(IMS, LSC);
    bar.write32(ICS, LSC);
    assert_eq!(
        sys::notify_wait(second, sys::after_ms(500)),
        Err(Error::TimedOut)
    );
    assert_eq!(sys::notify_wait(first, sys::clock()), Err(Error::TimedOut));
    bar.write32(IMC, u32::MAX);
    bar.read32(ICR);
    println!("pci-irq-check: direct disable read back off; both notifications quiet");
    indexed_routes(&dev, msi, first, second)
}

fn main(boot: Handle) -> i32 {
    match run(boot) {
        Ok(()) => 0,
        Err(error) => {
            println!("pci-irq-check: FAILED: {error:?}");
            1
        }
    }
}
