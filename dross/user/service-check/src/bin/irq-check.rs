//! Wired interrupts through the I/O APIC on x86 QEMU (user/service-check/test-x86-vm.py `irq`).
//!
//! - The i8042 keyboard, GSI 1 (ISA, edge, as the firmware says): the harness types; every key interrupts.
//! - The ACPI SCI, GSI 9 (level), raised by QEMU's power button (`system_powerdown`): with the status bit left set,
//!   an IRQ_ACK must bring the interrupt again at once (the line is still asserted); once the status is cleared, an
//!   IRQ_ACK must bring nothing. That is the mask-until-ack contract for a level-triggered line.
//! - A second binding of a bound line is refused (Busy).
//! - With the SCI source asserted and the old notification pending, close its CPU 0 binding and bind CPU 1.
//!
//! Bootstrap: `kbd` and `sci` (gsi resources), `i8042` (ioport 0x60, 5) and `pm` (ioport of PM1a, 4: `%pm1a`).
#![no_std]
#![no_main]
extern crate alloc;
dross_rt::main!(main);

#[cfg(not(target_arch = "x86_64"))]
fn main(_: dross_rt::Handle) -> i32 {
    dross_rt::println!("irq-check: x86 only");
    1
}

#[cfg(target_arch = "x86_64")]
use x86::main;
#[cfg(target_arch = "x86_64")]
mod x86 {
use dross_abi::event;
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, sys};


unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: the caller has the port (IOPORT_ENABLE).
    unsafe { core::arch::asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags)) };
    value
}
unsafe fn outb(port: u16, value: u8) {
    // SAFETY: as in `inb`.
    unsafe { core::arch::asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags)) };
}
unsafe fn inw(port: u16) -> u16 {
    let value: u16;
    // SAFETY: as in `inb`.
    unsafe { core::arch::asm!("in ax, dx", in("dx") port, out("ax") value, options(nomem, nostack, preserves_flags)) };
    value
}
unsafe fn outw(port: u16, value: u16) {
    // SAFETY: as in `inb`.
    unsafe { core::arch::asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack, preserves_flags)) };
}

fn i8042_command(command: u8) {
    // SAFETY: the i8042's ports, enabled in main.
    unsafe {
        for _ in 0..100_000 { if inb(0x64) & 2 == 0 { break; } }
        outb(0x64, command);
    }
}

fn sci_turnover(resource: Handle, old_irq: Handle, old_wake: Handle, pm1a: u16) -> Result<(), &'static str> {
    let queue = sys::event_queue_create(1).map_err(|_| "event queue")?;
    sys::object_subscribe(queue, old_wake, event::PENDING, 1).map_err(|_| "watch old SCI notification")?;
    println!("irq-check: SCI turnover armed");
    let pending = sys::event_queue_wait(queue, sys::after_ms(30_000)).map_err(|_| "no pending SCI for turnover")?;
    if pending.observed & event::PENDING == 0 || unsafe { inw(pm1a) } & 1 << 8 == 0 {
        return Err("SCI turnover requires an unread notification and asserted source");
    }
    sys::close(old_irq).map_err(|_| "close CPU 0 SCI")?;

    let new_wake = sys::notify_create().map_err(|_| "successor notification")?;
    let deadline = sys::after_ms(1000);
    let new_irq = loop {
        match sys::irq_bind_flags(resource, 9, new_wake, 4, 1, 0) {
            Ok(irq) => break irq,
            Err(Error::Busy) if sys::clock() < deadline => sys::yield_now(),
            _ => return Err("rebind SCI on CPU 1"),
        }
    };
    if sys::notify_wait(new_wake, sys::after_ms(500)) != Ok(4) || unsafe { inw(pm1a) } & 1 << 8 == 0 {
        return Err("the still-asserted SCI did not reach the CPU 1 binding");
    }
    if sys::notify_wait(old_wake, sys::clock()) != Ok(2) {
        return Err("the CPU 0 notification lost its pending bit");
    }
    sys::irq_ack(new_irq).map_err(|_| "ack successor SCI")?;
    if sys::notify_wait(new_wake, sys::after_ms(500)) != Ok(4) {
        return Err("the successor SCI failed to reassert after ACK");
    }
    // SAFETY: the PM1a status register was granted to the fixture; write 1 to clear.
    unsafe { outw(pm1a, 1 << 8) };
    sys::irq_ack(new_irq).map_err(|_| "ack cleared successor SCI")?;
    if sys::notify_wait(new_wake, sys::after_ms(500)) != Err(Error::TimedOut)
        || sys::notify_wait(old_wake, sys::clock()) != Err(Error::TimedOut)
    {
        return Err("SCI delivered after clear or to the old binding after turnover");
    }
    sys::close(new_irq).map_err(|_| "close CPU 1 SCI")?;
    println!("irq-check: asserted SCI transferred from CPU 0 to CPU 1; old pending bit drained once");
    Ok(())
}

fn run(b: &Bootstrap) -> Result<(), &'static str> {
    let wake = sys::notify_create().map_err(|_| "notification")?;
    let port = |name: &str, base: u16, count: u32| {
        b.handle(name).ok_or("missing port resource").and_then(|h| sys::ioport_enable(h, base, count).map_err(|_| "ioport"))
    };
    port("i8042", 0x60, 5)?;
    let pm1a = b.value_u64("pm1a").ok_or("no %pm1a")? as u16;
    port("pm", pm1a, 4)?;

    // The keyboard: its interrupt on in the controller's configuration byte, its port's clock on.
    // SAFETY: the i8042's ports.
    unsafe {
        while inb(0x64) & 1 != 0 { inb(0x60); }
        i8042_command(0x20);
        for _ in 0..100_000 { if inb(0x64) & 1 != 0 { break; } }
        let config = (inb(0x60) | 1) & !(1 << 4);
        i8042_command(0x60);
        for _ in 0..100_000 { if inb(0x64) & 2 == 0 { break; } }
        outb(0x60, config);
    }
    let kbd = sys::irq_bind_flags(b.handle("kbd").ok_or("no kbd")?, 1, wake, 1, 0, 0).map_err(|_| "binding GSI 1")?;
    if sys::irq_bind_flags(b.handle("kbd2").ok_or("no kbd2")?, 1, wake, 4, 0, 0) != Err(Error::Busy) {
        return Err("a second binding of GSI 1 was not refused");
    }
    println!("irq-check: keyboard bound; type");
    let mut codes = 0;
    let end = sys::after_ms(30_000);
    while codes < 8 {
        let bits = sys::notify_wait(wake, end).map_err(|_| "no keyboard interrupt in 30 s")?;
        if bits & 1 == 0 { continue; }
        // SAFETY: the i8042's ports.
        unsafe { while inb(0x64) & 1 != 0 { inb(0x60); codes += 1; } }
        sys::irq_ack(kbd).map_err(|_| "ack")?;
    }
    println!("irq-check: {codes} scan codes by interrupt");

    // The power button: PWRBTN_EN in PM1a_EN; the status bit stays set until written back.
    // SAFETY: PM1a's status and enable registers.
    unsafe {
        outw(pm1a, 1 << 8);
        outw(pm1a + 2, inw(pm1a + 2) | 1 << 8);
    }
    let sci_resource = b.handle("sci").ok_or("no sci")?;
    let sci = sys::irq_bind_flags(sci_resource, 9, wake, 2, 0, 0).map_err(|_| "binding the SCI")?;
    println!("irq-check: SCI bound; press the power button");
    loop {
        let bits = sys::notify_wait(wake, sys::after_ms(30_000)).map_err(|_| "no SCI in 30 s")?;
        if bits & 2 != 0 { break; }
    }
    // SAFETY: PM1a status.
    if unsafe { inw(pm1a) } & 1 << 8 == 0 {
        return Err("SCI without the power button's status");
    }
    // Still asserted: the ack must bring it straight back.
    sys::irq_ack(sci).map_err(|_| "ack")?;
    match sys::notify_wait(wake, sys::after_ms(500)) {
        Ok(bits) if bits & 2 != 0 => {}
        _ => return Err("a level line still asserted did not fire again after IRQ_ACK"),
    }
    // Served: cleared, then acked; nothing more.
    // SAFETY: PM1a status: write 1 to clear.
    unsafe { outw(pm1a, 1 << 8) };
    sys::irq_ack(sci).map_err(|_| "ack")?;
    match sys::notify_wait(wake, sys::after_ms(500)) {
        Err(Error::TimedOut) => {}
        _ => return Err("the SCI fired again after its status was cleared"),
    }
    println!("irq-check: SCI is level: masked until acked, again while asserted, quiet once served");
    sys::close(kbd).map_err(|_| "close keyboard IRQ")?;
    sci_turnover(sci_resource, sci, wake, pm1a)
}

pub fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("irq-check bootstrap");
    match run(&b) {
        Ok(()) => { println!("irq-check: ok"); 0 }
        Err(e) => { println!("irq-check: FAILED: {e}"); 1 }
    }
}
}
