//! Controller handoff inventory, then bounded read-only userdata qualification
//! only when a scoped SMMU DMA grant is also present. Never resets host or PHY.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println};
dross_rt::main!(main);

#[cfg(target_arch = "aarch64")]
fn main(handle: Handle) -> i32 {
    use dross_rt::bootstrap::Bootstrap;
    use ufsd::{hci::{Hci, reg}, native::{Registers, Buffer, sdm845_dma}, qcom::Handoff,
               safety::{Disk, Selection}, ufs::{Ufs, CONTROL_BYTES, WINDOW_BYTES}};
    use dma_memory::DmaMemory;
    let boot = Bootstrap::read(handle).expect("UFS inventory bootstrap");
    let registers = match Registers::sdm845(&boot) {
        Ok(registers) => registers,
        Err(error) => {
            println!("ufsd-sdm845-check: no powered controller grant: {error:?}");
            return 1;
        }
    };
    let hci = Hci::new(registers);
    let handoff = Handoff::read(&hci);
    println!("ufsd-sdm845-check: cap={:08x} version={:08x} qcom={:08x} cfg={:08x}",
             hci.read(reg::CAP), hci.read(reg::VERSION), handoff.hardware_version, handoff.config);
    println!("ufsd-sdm845-check: enabled={} status={:08x} transfer={:08x} task={:08x} inheritable={}",
             handoff.state.enabled, handoff.state.status, handoff.state.transfer_doorbell,
             handoff.state.task_doorbell, handoff.inheritable());
    if boot.handle("resource/ufs-dma").or_else(||boot.handle("resource/qcom-ufs-dma")).is_none() {
        println!("ufsd-sdm845-check: controller inventory complete; no DMA grant, no disk I/O");
        return 0;
    }
    if !handoff.inheritable() {
        println!("ufsd-sdm845-check: refused takeover; inherited link is not idle and ready");
        return 1;
    }
    let mut space = sdm845_dma(&boot).expect("UFS isolated DMA domain");
    let control = Buffer::new(&mut space, CONTROL_BYTES).expect("UFS control allocation");
    let window = Buffer::new(&mut space, WINDOW_BYTES).expect("UFS transfer allocation");
    let mut ufs = match Ufs::inherit(hci, control, window) {
        Ok(ufs) => ufs,
        Err(error) => { println!("ufsd-sdm845-check: inherited takeover failed: {error:?}"); return 1; }
    };
    let device = match ufs.device_info() {
        Ok(device) => device,
        Err(error) => { println!("ufsd-sdm845-check: device descriptor failed: {error:?}"); let _ = ufs.stop(); return 1; }
    };
    println!("ufsd-sdm845-check: UFS {:04x} ordinary LUNs={}", device.specification, device.logical_units);
    // Android inventory identifies userdata as sda17 on this handset's LUN0.
    // Disk independently validates unit flags, capacity, both GPTs and fences.
    let selection = Selection { lun: 0, partition: "userdata".into(), range: None, writable: false };
    let mut disk = match Disk::open(ufs, &selection) {
        Ok(disk) => disk,
        Err((mut ufs, error)) => { println!("ufsd-sdm845-check: userdata refused: {error:?}"); let _ = ufs.stop(); return 1; }
    };
    let view = *disk.view();
    println!("ufsd-sdm845-check: readonly LUN0 userdata first={} blocks={} block-bytes={}",
             view.first, view.blocks, view.block_size);
    if let Err(error) = disk.read(0, 1) {
        println!("ufsd-sdm845-check: userdata read failed: {error:?}"); let _ = disk.stop(); return 1;
    }
    let mut first = [0u8; 4096];
    let length = view.block_size as usize;
    if length > first.len() { let _ = disk.stop(); return 1; }
    disk.window().read(0, &mut first[..length]);
    if let Err(error) = disk.read(0, 1) {
        println!("ufsd-sdm845-check: repeated read failed: {error:?}"); let _ = disk.stop(); return 1;
    }
    let mut again = [0u8; 4096];
    disk.window().read(0, &mut again[..length]);
    let stable = first[..length] == again[..length];
    let stopped = disk.stop();
    println!("ufsd-sdm845-check: repeated-read-stable={stable} stop={stopped:?}; no storage writes issued");
    if stable && stopped.is_ok() { 0 } else { 1 }
}

#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    println!("ufsd-sdm845-check: requires AArch64 SDM845");
    1
}
