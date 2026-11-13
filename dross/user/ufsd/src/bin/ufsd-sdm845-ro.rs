//! Finite inherited native read-only OS-filesystem block service. The whole-boot
//! watchdog remains the independent recovery bound; no writes or journal replay.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println, sys};
dross_rt::main!(main);
fn retain() -> ! {
    println!("ufsd-ro: retaining DMA until finite boot reset");
    loop {
        sys::yield_now()
    }
}
#[cfg(target_arch = "aarch64")]
fn main(handle: Handle) -> i32 {
    use dross_rt::bootstrap::Bootstrap;
    use ufsd::{
        block::Server,
        hci::Hci,
        native::{BlockChannel, Buffer, CpuWindow, Registers, sdm845_dma},
        phone_block::{OsPartition, PhoneDisk},
        probe::{CONTROL_BYTES, Probe},
    };
    let boot = Bootstrap::read(handle).expect("UFS readonly bootstrap");
    let name = match boot.value("partition").and_then(|v| OsPartition::parse(v).ok()) {
        Some(v) => v,
        None => {
            println!("ufsd-ro: requires explicit OS partition");
            return 1;
        }
    };
    if boot.value("lun") != Some("0") || !matches!(boot.value("writable"), None | Some("0")) {
        println!("ufsd-ro: requires LUN0 read-only");
        return 1;
    }
    let channel = match boot.handle("block") {
        Some(v) => v,
        None => return 1,
    };
    let registers = match Registers::sdm845(&boot) {
        Ok(v) => v,
        Err(e) => {
            println!("ufsd-ro: power/MMIO {e:?}");
            return 1;
        }
    };
    let mut space = match sdm845_dma(&boot) {
        Ok(v) => v,
        Err(e) => {
            println!("ufsd-ro: SMMU {e:?}");
            return 1;
        }
    };
    let control = match Buffer::new(&mut space, CONTROL_BYTES) {
        Ok(v) => v,
        Err(e) => {
            println!("ufsd-ro: DMA {e:?}");
            return 1;
        }
    };
    let mut probe = match Probe::attach(Hci::new(registers), control) {
        Ok(v) => v,
        Err(e) => {
            println!("ufsd-ro: lists {e:?}");
            retain()
        }
    };
    if let Err(e) = probe.identify_lun0() {
        println!("ufsd-ro: identity {e:?}");
        if probe.finish().is_err() {
            retain()
        }
        return 1;
    }
    let window = match CpuWindow::new() {
        Ok(v) => v,
        Err(e) => {
            println!("ufsd-ro: CPU window {e:?}");
            if probe.finish().is_err() {
                retain()
            }
            return 1;
        }
    };
    let window_handle = window.handle();
    let mut disk = match PhoneDisk::open(probe, window, name) {
        Ok(v) => v,
        Err((mut p, e)) => {
            println!("ufsd-ro: partition {e:?}");
            if p.finish().is_err() {
                retain()
            }
            return 1;
        }
    };
    println!("ufsd-ro: serving {} read-only", name.name());
    Server::new().run(&mut disk, &mut BlockChannel::new(channel, window_handle));
    if let Err(e) = disk.stop() {
        println!("ufsd-ro: stop {e:?}");
        retain()
    }
    0
}
#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    println!("ufsd-ro: requires SDM845");
    1
}
