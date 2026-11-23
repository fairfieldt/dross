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

fn msi_control(dev: &Device) -> Result<u16, Error> {
    let mut next = dev.config_read(0x34, 1)? as u16;
    for _ in 0..48 {
        let cap = next & !3;
        if cap < 0x40 {
            break;
        }
        if dev.config_read(cap, 1)? == 0x05 {
            return Ok(cap + 2);
        }
        next = dev.config_read(cap + 1, 1)? as u16;
    }
    Err(Error::NotFound)
}

fn run(boot: Handle) -> Result<(), Error> {
    let b = Bootstrap::read(boot)?;
    let pci = Pci::with_timeout(b.handle("pci").ok_or(Error::BadHandle)?, 2000);
    let dev = pci.open(pci.find(0x8086, 0x10d3, 0)?)?;
    let control = msi_control(&dev)?;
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
    bar.read32(ICR);

    let second = sys::notify_create()?;
    let second_irq = dev.enable_msi(second, 2)?;
    sys::close(second_irq.irq)?;
    bar.write32(ICS, LSC);
    assert_eq!(sys::notify_wait(second, sys::after_ms(500))?, 2);
    bar.read32(ICR);
    assert_eq!(sys::notify_wait(first, sys::clock()), Err(Error::TimedOut));
    println!("pci-irq-check: replaced enabled MSI; next link event reached the new route");

    dev.disable_irqs()?;
    assert_eq!(dev.config_read(control, 2)? & 1, 0);
    bar.write32(ICS, LSC);
    assert_eq!(
        sys::notify_wait(second, sys::after_ms(500)),
        Err(Error::TimedOut)
    );
    assert_eq!(sys::notify_wait(first, sys::clock()), Err(Error::TimedOut));
    bar.write32(IMC, u32::MAX);
    bar.read32(ICR);
    println!("pci-irq-check: direct disable read back off; both notifications quiet");
    Ok(())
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
