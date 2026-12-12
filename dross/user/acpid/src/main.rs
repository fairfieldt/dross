//! Firmware AML service. The first native stage loads the namespace and reads
//! sleep packages; _INI, EC ownership transfer and sleep entry remain separate
//! bring-up milestones so every firmware access can be checked on the device.
#![no_std]
#![no_main]
extern crate alloc;

mod control;
mod pc;
mod platform;
use acpi_runtime::Runtime;
use alloc::boxed::Box;
use dross_rt::{Handle, bootstrap::Bootstrap, pci::Pci, println, sys};
// Its main thread reached at most 8 KiB of stack on vaio-vm: 128 KiB on 32-bit, where the 1 MiB every
// process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 128 << 10);

pub(crate) fn ready(b: &Bootstrap, status: i32, loaded: bool, initialized: bool) {
    if let Some(channel) = b.handle("ready") {
        let mut packet = [0u8; 16];
        packet[..4].copy_from_slice(b"ACP1");
        packet[4..8].copy_from_slice(&status.to_le_bytes());
        packet[8..12].copy_from_slice(&u32::from(loaded).to_le_bytes());
        packet[12..16].copy_from_slice(&u32::from(initialized).to_le_bytes());
        if let Err(error) = sys::channel_write(channel, &packet, &[]) {
            println!("acpid: ready delivery failed {error:?}");
        }
        let _ = sys::close(channel);
    }
}

fn main(handle: Handle) -> i32 {
    let b = Bootstrap::read(handle).expect("ACPI bootstrap");
    let _ = sys::close(handle);
    // The machine whose firmware the line's grants describe (`%machine`): its identity checked over PCI first, and
    // its embedded controller's namespace path and GPE.
    let pci = Pci::new(b.handle("pci").expect("ACPI platform identity"));
    let machine = b.value("machine").unwrap_or("deck");
    // A PC with wired lines and its configuration ports pcid's: QEMU's `pc` and the Sony VAIO PCG-C1MSX (pc.rs).
    if matches!(machine, "pc" | "sony-c1msx") {
        return pc::run(&b, &pci, machine);
    }
    let ec: Option<(&core::ffi::CStr, u16)> = match machine {
        "deck" => {
            assert_eq!(pci.find(0x1002, 0x163f, 0), Ok(0x0400), "not the LCD Deck GPU");
            assert_eq!(pci.find(0x1022, 0x790b, 0), Ok(0x00a0), "not the EFCH SMBus");
            Some((c"\\_SB.PCI0.LPC0.EC0", 0x0a))
        }
        "mac-pro-6-1" => {
            // Its first FirePro D700, at 02:00.0.
            assert_eq!(pci.find(0x1002, 0x6798, 0), Ok(0x0200), "not the Mac Pro 6,1's first D700");
            Some((c"\\_SB.PCI0.LPCB.EC__", 0x17))
        }
        // QEMU's q35 (the x86 VM, user/service-check/test-x86-vm.py): its host bridge; no embedded controller.
        "q35" => {
            assert_eq!(pci.find(0x8086, 0x29c0, 0), Ok(0x0000), "not QEMU's q35");
            None
        }
        _ => {
            ready(&b, acpi_runtime::INVALID_ARGUMENT, false, false);
            return 1;
        }
    };
    let initialize = match b.value("stage").unwrap_or("load") {
        "load" => false,
        "initialize" => true,
        _ => {
            ready(&b, acpi_runtime::INVALID_ARGUMENT, false, false);
            return 1;
        }
    };
    let host = Box::leak(Box::new(platform::Platform::from_bootstrap(&b)));
    let mut runtime = match Runtime::new(host, initialize) {
        Ok(runtime) => runtime,
        Err(status) => {
            println!("acpid: interpreter initialization failed {status}");
            ready(&b, status, false, false);
            return 1;
        }
    };
    let mut loaded = false;
    let result = (|| -> acpi_runtime::Result<()> {
        runtime.load_namespace()?;
        loaded = true;
        host.startup_budget()?;
        println!(
            "acpid: firmware deep sleep enabled {:?}",
            runtime.integer(c"\\DAS3")
        );
        for state in [3, 4, 5] {
            let types = runtime.sleep_types(state)?;
            println!("acpid: S{state} sleep types {types:?}");
        }
        if initialize {
            if let Some((path, gpe)) = ec {
                runtime.install_ec(path, gpe)?;
                println!("acpid: EC owner registered");
            }
            runtime.set_ioapic_interrupt_model()?;
            println!("acpid: IOAPIC firmware model selected");
            host.enable_polling();
            runtime.initialize_namespace()?;
            println!("acpid: device namespace initialized");
            runtime.install_power_button()?;
        }
        host.startup_budget()?;
        Ok(())
    })();
    if let Err(status) = result {
        println!("acpid: firmware initialization failed {status}");
        ready(&b, status, loaded, runtime.namespace_initialized());
        return 1;
    }
    host.startup_complete();
    let mut control = match control::Control::new(&b, host, &runtime) {
        Ok(control) => control,
        Err(status) => {
            println!("acpid: private preparation configuration failed {status}");
            ready(&b, status, loaded, runtime.namespace_initialized());
            return 1;
        }
    };
    ready(&b, 0, loaded, runtime.namespace_initialized());
    println!(
        "acpid: firmware ready, initialized={}",
        runtime.namespace_initialized()
    );
    let wake = sys::notify_create().expect("ACPI idle timer");
    // Under an init `service` line, init's stop wakes the loop. With the namespace only loaded there is nothing to hand
    // over: the next run loads it again. A run that initialized the namespace keeps running: its firmware state
    // (_INI, the EC's ownership) is the boot's, and a next run can't take it over yet.
    let run = dross_rt::service::Service::from(&b);
    if let Some(stop) = run.stop_channel() {
        let _ = sys::channel_bind(stop, wake, 1);
    }
    loop {
        if !initialize && run.stop_requested() {
            println!("acpid: stopping for init (run {}); nothing to hand over", run.start());
            return 0;
        }
        if let Some(control) = &mut control {
            control.step(&mut runtime);
        }
        if initialize && control.as_ref().is_none_or(|c| c.running()) {
            host.poll_irqs();
            runtime.drain_work();
        }
        let _ = sys::notify_wait(wake, sys::after_ms(if initialize { 10 } else { 30_000 }));
    }
}
