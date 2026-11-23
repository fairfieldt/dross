//! Ordinary e1000e link-status interrupts through pcid in the x86 KVM fixture.
#![no_std]
#![no_main]

extern crate alloc;

use core::time::Duration;
use dross_rt::bootstrap::Bootstrap;
use dross_rt::pci::{Device, Mmio, Pci};
use dross_rt::{Error, Handle, println, sys};
use gpud_platform::PciDevice;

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

// This single-threaded fixture owns few handles. Snapshot its first 128 slots
// without allocating any, including the notification and IRQ returned per event.
fn local_handle_slots() -> Result<u128, Error> {
    let mut live = 0;
    let mut info = [0u64; 6];
    for slot in 1..128 {
        let args = [slot, info.as_mut_ptr() as u64, 0, 0, 0, 0];
        match sys::raw(dross_abi::sys::OBJECT_INFO, args) {
            Ok(_) => live |= 1u128 << slot,
            Err(Error::BadHandle) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(live)
}

fn adapter_routes(pci: &Pci, dev: &Device, bar: &Mmio, msi: u16) -> Result<(), Error> {
    let address = dross_rt::pci::bdf_string(dev.bdf()).parse().unwrap();
    let (adapter, _dma) = gpud_platform::dross::open(pci, address).expect("open through driver adapter");
    let msix = capability(dev, 0x11)?;
    let entries = (dev.config_read(msix + 2, 2)? & 0x7ff) + 1;
    assert!((2..=16).contains(&entries), "unexpected e1000e MSI-X table size");
    let baseline = local_handle_slots()?;

    let indexed = adapter.enable_msix(2).expect("two driver MSI-X events");
    assert_eq!(indexed.len(), 2);
    assert_eq!(dev.config_read(msi + 2, 2)? & 1, 0);
    assert_eq!(dev.config_read(msix + 2, 2)? >> 14, 2);
    assert_eq!((local_handle_slots()? & !baseline).count_ones(), 4);
    adapter.disable_irqs().unwrap();
    drop(indexed);
    assert_eq!(local_handle_slots()?, baseline);

    // The first unavailable index follows every real entry. A partial setup
    // must stop delivery and release its client handles before plain MSI retries.
    let refused = adapter.enable_msix(entries + 1);
    assert!(matches!(refused, Err(gpud_platform::Error::Os { errno, .. })
        if errno == Error::OutOfRange as i32));
    assert_eq!(dev.config_read(msi + 2, 2)? & 1, 0);
    assert_eq!(dev.config_read(msix + 2, 2)? & (1 << 15), 0);
    assert_eq!(local_handle_slots()?, baseline);

    let plain = adapter.enable_msi().expect("driver plain MSI after refused count");
    assert_eq!(dev.config_read(msi + 2, 2)? & 1, 1);
    assert_eq!(dev.config_read(msix + 2, 2)? & (1 << 15), 0);
    assert_eq!((local_handle_slots()? & !baseline).count_ones(), 2);
    bar.read32(ICR);
    bar.write32(IMS, LSC);
    bar.write32(ICS, LSC);
    assert_eq!(plain.wait(Some(Duration::from_millis(500))).unwrap(), 1);
    bar.write32(IMC, u32::MAX);
    bar.read32(ICR);
    adapter.disable_irqs().unwrap();
    drop(plain);
    assert_eq!(local_handle_slots()?, baseline);
    println!("pci-irq-check: driver adapter retired indexed events and recovered plain MSI after partial setup");
    Ok(())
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
    indexed_routes(&dev, msi, first, second)?;
    sys::close(first)?;
    sys::close(second)?;
    adapter_routes(&pci, &dev, &bar, msi)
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
