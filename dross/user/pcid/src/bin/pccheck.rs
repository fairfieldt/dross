//! QEMU fixture for pcid on a PC with no APIC and no IOMMU (pc.rs): the `edu` test device through the configuration
//! ports, a wired interrupt line and physical DMA; the line shared with a second `edu`; an I/O BAR beside a memory BAR on
//! an RTL8139; an IDE controller whose interrupts aren't its pin's; and, in a second run (`%run=second`), what pcid left
//! of the functions the first run owned. `%storm=1` also leaves a device asking with nothing quieting it, which the
//! kernel must hold to a slow rate.
#![no_std]
#![no_main]
extern crate alloc;
dross_rt::main!(main);

#[cfg(not(target_arch = "x86"))]
fn main(_: dross_rt::Handle) -> i32 {
    dross_rt::println!("pccheck: for the 32-bit PC only");
    1
}

#[cfg(target_arch = "x86")]
use pc::main;
#[cfg(target_arch = "x86")]
mod pc {
use dross_abi::Error;
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    pci::{Bar, DmaSpace, IrqEvent, Mmio, Pci},
    println, sys,
};

const EDU: (u16, u16) = (0x1234, 0x11e8);
const IDENT: usize = 0x00;
const LIVENESS: usize = 0x04;
const FACTORIAL: usize = 0x08;
const STATUS: usize = 0x20;
const IRQ_STATUS: usize = 0x24;
const IRQ_RAISE: usize = 0x60;
const IRQ_ACK: usize = 0x64;
const DMA_SOURCE: usize = 0x80;
const DMA_DESTINATION: usize = 0x88;
const DMA_COUNT: usize = 0x90;
const DMA_COMMAND: usize = 0x98;
/// The device's own 4 KiB buffer, at this address on its side of DMA.
const EDU_BUFFER: u64 = 0x40000;
const DMA_DONE: u32 = 0x100;
const COMMAND_MASTER: u32 = 1 << 2;
const COMMAND_INTX_OFF: u32 = 1 << 10;

/// One 4 KiB transfer, which the device ends with an interrupt.
fn dma(m: &Mmio, irq: &IrqEvent, source: u64, destination: u64, to_ram: bool) -> bool {
    m.write32(DMA_SOURCE, source as u32);
    m.write32(DMA_DESTINATION, destination as u32);
    m.write32(DMA_COUNT, 4096);
    m.write32(DMA_COMMAND, 1 | u32::from(to_ram) << 1 | 4);
    let done = irq.wait(sys::after_ms(2000)).is_ok() && m.read32(IRQ_STATUS) & DMA_DONE != 0;
    m.write32(IRQ_ACK, DMA_DONE);
    done
}

pub fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("bootstrap");
    let pci = Pci::new(b.handle("pci").expect("pcid connection"));
    let second = b.value("run") == Some("second");
    let mut failed = 0;
    let mut check = |name: &str, ok: bool| {
        println!("pccheck: {} {name}", if ok { "ok  " } else { "FAIL" });
        failed += i32::from(!ok);
    };

    let functions = pci.list().expect("list");
    for f in &functions {
        println!("pccheck: {} {:04x}:{:04x} class {:06x}", dross_rt::pci::bdf_string(f.bdf), f.vendor, f.device, f.class);
    }
    check("the host bridge is listed", functions.iter().any(|f| f.class >> 8 == 0x0600));

    let dev = pci.open(pci.find(EDU.0, EDU.1, 0).expect("an edu device")).expect("open edu");
    let command = dev.config_read(4, 2).expect("command");
    if second {
        check("a released function has bus mastering off", command & COMMAND_MASTER == 0);
        check("a released function's pin is held off its line", command & COMMAND_INTX_OFF != 0);
    }
    check("identity through the configuration ports", dev.config_read(0, 4) == Ok(0x11e8_1234));
    check("a write to a BAR is refused", dev.config_write(0x10, 4, 0) == Err(Error::AccessDenied));
    dev.enable().expect("enable");
    let m = dev.map_bar(0).expect("BAR 0");
    check("identification register", m.read32(IDENT) & 0xff == 0xed);
    m.write32(LIVENESS, 0x1234_5678);
    check("liveness register", m.read32(LIVENESS) == !0x1234_5678);
    m.write32(FACTORIAL, 10);
    while m.read32(STATUS) & 1 != 0 {}
    check("factorial", m.read32(FACTORIAL) == 3_628_800);

    let n = sys::notify_create().expect("notification");
    let irq = dev.enable_msi(n, 1).expect("the function's interrupt");
    check("the interrupt is a wired line", irq.is_wired());
    check("the pin is let onto its line", dev.config_read(4, 2).is_ok_and(|command| command & COMMAND_INTX_OFF == 0));
    check("a second binding is refused", dev.enable_msi(n, 2).is_err());
    m.write32(IRQ_RAISE, 0x5a);
    check("the line's interrupt arrives", irq.wait(sys::after_ms(2000)) == Ok(1) && m.read32(IRQ_STATUS) == 0x5a);
    m.write32(IRQ_ACK, 0x5a);
    check("the line is quiet once the device is", irq.wait(sys::after_ms(100)) == Err(Error::TimedOut));

    // Two devices four slots apart are on one line.
    if let Ok(bdf) = pci.find(EDU.0, EDU.1, 1) {
        let other = pci.open(bdf).expect("open second edu");
        other.enable().expect("enable second");
        let n2 = sys::notify_create().expect("notification");
        let irq2 = other.enable_msi(n2, 1).expect("second interrupt");
        check("both pins are on one line", dev.config_read(0x3c, 1) == other.config_read(0x3c, 1));
        irq.ack().expect("answer");
        m.write32(IRQ_RAISE, 1);
        let first = sys::notify_wait(n, sys::after_ms(2000));
        let told = sys::notify_wait(n2, sys::after_ms(2000));
        check("every owner of a shared line is told", first == Ok(1) && told == Ok(1));
        m.write32(IRQ_ACK, 1);
        irq.ack().expect("answer");
        m.write32(IRQ_RAISE, 2);
        check("the line stays shut until every owner has answered", sys::notify_wait(n, sys::after_ms(200)) == Err(Error::TimedOut));
        irq2.ack().expect("answer");
        check("the line opens when the last owner answers", sys::notify_wait(n, sys::after_ms(2000)) == Ok(1) && m.read32(IRQ_STATUS) == 2);
        m.write32(IRQ_ACK, 2);
        irq.ack().expect("answer");
        m.write32(IRQ_RAISE, 1);
        check("the line is shut again by the owner that hasn't answered", sys::notify_wait(n, sys::after_ms(200)) == Err(Error::TimedOut));
        // That owner goes without answering: its handle is the binding.
        other.disable_irqs().expect("second interrupt off");
        sys::close(irq2.irq).expect("close the binding");
        check("an owner that goes doesn't keep the line shut", sys::notify_wait(n, sys::after_ms(2000)) == Ok(1) && m.read32(IRQ_STATUS) == 1);
        m.write32(IRQ_ACK, 1);
    }

    let authority = b.handle("resource/dma-physical").expect("physical DMA grant");
    // SAFETY: only this program drives the edu device's bus mastering, and it turns that off below before it gives the
    // buffers back.
    let mut space = unsafe { DmaSpace::trusted_physical(authority) };
    let source = space.alloc(4096).expect("DMA buffer");
    let destination = space.alloc(4096).expect("DMA buffer");
    for (i, byte) in source.slice().iter_mut().enumerate() {
        *byte = (i * 7 + 3) as u8;
    }
    let out = dma(&m, &irq, source.iova, EDU_BUFFER, false);
    let back = dma(&m, &irq, EDU_BUFFER, destination.iova, true);
    check("physical DMA to the device and back", out && back && source.slice() == destination.slice());
    println!("pccheck: DMA buffers at {:#x} and {:#x}", source.iova, destination.iova);

    if b.value("storm") == Some("1") {
        // The device keeps asking and its driver answers without quieting it, until the kernel holds the line: its
        // interrupts are then most of a millisecond apart.
        m.write32(IRQ_RAISE, 4);
        let (start, mut count, mut last, mut slow) = (sys::clock(), 0u32, sys::clock(), 0u32);
        while slow < 100 && sys::clock() - start < 20_000_000_000 {
            irq.ack().expect("answer");
            if sys::notify_wait(n, sys::after_ms(100)).is_ok() {
                let now = sys::clock();
                slow = if now - last >= 800_000 { slow + 1 } else { 0 };
                last = now;
                count += 1;
            }
        }
        m.write32(IRQ_ACK, 4);
        println!("pccheck: {count} interrupts in {} ms from a device left asking; the last {slow} at least 0.8 ms apart", (sys::clock() - start) / 1_000_000);
        check("a line that won't go quiet is held to a slow rate", slow >= 100);
        check("the line is quiet again once the device is", irq.wait(sys::after_ms(100)) == Err(Error::TimedOut));
        m.write32(IRQ_RAISE, 8);
        check("and serves the next interrupt", irq.wait(sys::after_ms(2000)) == Ok(1) && m.read32(IRQ_STATUS) == 8);
        m.write32(IRQ_ACK, 8);
    }

    if let Ok(bdf) = pci.find(0x10ec, 0x8139, 0) {
        let nic = pci.open(bdf).expect("open RTL8139");
        let command = nic.config_read(4, 2).expect("command");
        nic.config_write(4, 2, command | 3).expect("decoding on");
        check("I/O decoding is the driver's to turn on", nic.config_read(4, 2).is_ok_and(|command| command & 3 == 3));
        check("BAR 0 is ports", nic.info.bars[0].flags & Bar::IO != 0 && nic.info.bars[0].size == 0x100);
        let (io, memory) = (nic.io_bar(0).expect("I/O BAR"), nic.map_bar(1).expect("memory BAR"));
        let (by_port, by_memory): ([u8; 6], [u8; 6]) = (core::array::from_fn(|i| io.read8(i as u16)), core::array::from_fn(|i| memory.read8(i)));
        println!("pccheck: RTL8139 address {by_port:02x?}");
        check("the I/O BAR and the memory BAR are one device", by_port == by_memory && by_port != [0; 6] && by_port != [0xff; 6]);
        check("a memory BAR isn't given as ports", nic.io_bar(1).is_err());
    }

    if let Ok(bdf) = pci.find_class(0x01_0180) {
        let ide = pci.open(bdf).expect("open IDE");
        if second {
            // Its interrupts are ISA lines that pcid never gives, so pcid must not take them either.
            check("a released IDE controller in compatibility mode keeps its interrupt bit", ide.config_read(4, 2).is_ok_and(|command| command & COMMAND_INTX_OFF == 0));
        }
        let n3 = sys::notify_create().expect("notification");
        check("an IDE controller in compatibility mode has no pin interrupt", ide.enable_msi(n3, 1).is_err());
    }

    // Quiet before the buffers go back: no bus mastering, no interrupt.
    dev.disable_irqs().expect("interrupt off");
    check("the pin is held off its line again", dev.config_read(4, 2).is_ok_and(|command| command & COMMAND_INTX_OFF != 0));
    let command = dev.config_read(4, 2).expect("command");
    dev.config_write(4, 2, command & !COMMAND_MASTER).expect("bus mastering off");
    // SAFETY: the device's bus mastering is off, and neither buffer is used again.
    check("DMA buffers go back", unsafe { space.reclaim_physical_quiescent() }.is_ok());
    if !second {
        // Left mastering the bus, for pcid to stop when this run's connection closes.
        dev.config_write(4, 2, command | COMMAND_MASTER).expect("bus mastering on");
    }
    println!("pccheck: {}", if failed == 0 { "passed" } else { "FAILED" });
    failed
}
}
