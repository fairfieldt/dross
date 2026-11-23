//! Minimal finite USB diagnostic: hold the Apps/UFS SMMU domain so dwc3d can
//! acquire its separate USB bank. No UFS HCI/partition, buffer or I/O operation.
#![no_std]
#![no_main]
use dross_rt::{Handle, bootstrap::Bootstrap, pci::DmaSpace, sys};
dross_rt::main!(run);
fn run(h: Handle) -> i32 {
    let Ok(b) = Bootstrap::read(h) else { return 1 };
    let (Some(p), Some(d), Some(g)) = (b.handle("resource/qcom-ufs-power"), b.handle("resource/qcom-ufs-dma"), b.value_u64("qcom-ufs-dma-group")) else {return 1};
    let Ok(_power) = sys::platform_power_acquire(p) else {return 2};
    let Ok(_space) = DmaSpace::platform(d, g, 4096) else {return 3};
    sys::log("phone-console-domain: ready; no storage I/O");
    // Keep the owners as long as the console could DMA. init reboots after the
    // console stops; the independently armed finite watchdog bounds a stuck init.
    loop {dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1000));}
}
