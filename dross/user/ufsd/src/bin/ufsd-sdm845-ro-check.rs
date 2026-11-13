//! Finite read-only OS-partition block protocol and ext4-superblock inventory.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println, sys};
dross_rt::main!(main);
fn retain_until_reset() -> ! {
    println!("ufs-ro-check: retaining DMA ownership until finite boot reset");
    loop {
        sys::yield_now()
    }
}
#[cfg(target_arch = "aarch64")]
fn main(handle: Handle) -> i32 {
    use dross_rt::bootstrap::Bootstrap;
    use ufsd::{
        hci::Hci,
        native::{Buffer, Registers, sdm845_dma},
        probe::{CONTROL_BYTES, Probe},
    };
    let boot = Bootstrap::read(handle).expect("UFS SCSI bootstrap");
    if boot.handle("resource/qcom-ufs-power").is_none()
        || boot.handle("resource/qcom-ufs-regs").is_none()
        || boot.handle("resource/qcom-ufs-dma").is_none()
        || boot.value_u64("qcom-ufs-dma-group").is_none()
        || boot.value_u64("qcom-ufs-dma-granule") != Some(4096)
    {
        println!("ufs-ro-check: missing exact power/MMIO/SMMU bootstrap; no takeover");
        return 1;
    }
    let registers = match Registers::sdm845(&boot) {
        Ok(v) => v,
        Err(e) => {
            println!("ufs-ro-check: power/MMIO refused {e:?}");
            return 1;
        }
    };
    println!("ufs-ro-check: power/stop lease held; requesting scoped SMMU");
    let mut space = match sdm845_dma(&boot) {
        Ok(v) => v,
        Err(e) => {
            println!("ufs-ro-check: SMMU refused {e:?}; no DMA requests");
            return 1;
        }
    };
    println!("ufs-ro-check: SMMU admitted; allocating8KiB control");
    let control = match Buffer::new(&mut space, CONTROL_BYTES) {
        Ok(v) => v,
        Err(e) => {
            println!("ufs-ro-check: control allocation refused {e:?}; no DMA requests");
            return 1;
        }
    };
    let mut probe = match Probe::attach(Hci::new(registers), control) {
        Ok(v) => v,
        Err(e) => {
            println!("ufs-ro-check: list admission failed {e:?}");
            retain_until_reset()
        }
    };
    println!("ufs-ro-check: fixed LUN0 INQUIRY and READ CAPACITY");
    let identification = probe.identify_lun0();
    if let Ok(v) = &identification {
        let vendor = core::str::from_utf8(&v.inquiry[8..16]).unwrap_or("?").trim();
        let product = core::str::from_utf8(&v.inquiry[16..32]).unwrap_or("?").trim();
        println!(
            "ufs-ro-check: INQUIRY type={} vendor={vendor} product={product}",
            v.inquiry[0]
        );
        println!("ufs-ro-check: LUN0 blocks={} block-bytes={}", v.blocks, v.block_bytes);
    }
    use ufsd::{
        block::{BlockDevice, Server},
        native::CpuWindow,
        phone_block::{OsPartition, PhoneDisk, ext4_metadata},
    };
    if identification.is_err() {
        if probe.finish().is_err() {
            retain_until_reset()
        }
        return 1;
    }
    let name = match boot.value("partition").and_then(|s| OsPartition::parse(s).ok()) {
        Some(v) => v,
        None => {
            if probe.finish().is_err() {
                retain_until_reset()
            }
            return 1;
        }
    };
    let window = match CpuWindow::new() {
        Ok(v) => v,
        Err(e) => {
            println!("ufs-ro-check: CPU window {e:?}");
            if probe.finish().is_err() {
                retain_until_reset()
            }
            return 1;
        }
    };
    let mut disk = match PhoneDisk::open(probe, window, name) {
        Ok(v) => v,
        Err((mut p, e)) => {
            println!("ufs-ro-check: view {e:?}");
            if p.finish().is_err() {
                retain_until_reset()
            }
            return 1;
        }
    };
    let view = *disk.view();
    println!(
        "ufs-ro-check: {} first={} blocks={} bytes={} read-only",
        name.name(),
        view.first,
        view.blocks,
        view.block_size
    );
    let mut server = Server::new();
    let mut request = [0; 16];
    let info = server.serve(&mut disk, &request, 1);
    if !info.window() || info.as_bytes()[..8] != 0i64.to_le_bytes() {
        retain_until_reset()
    }
    request[0] = 1;
    request[9..13].copy_from_slice(&1u32.to_le_bytes());
    let read = server.serve(&mut disk, &request, 13);
    if read.as_bytes() != 0i64.to_le_bytes() {
        println!("ufs-ro-check: first read failed");
        if disk.stop().is_err() {
            retain_until_reset()
        }
        return 1;
    }
    let mut first = [0; 4096];
    disk.window().read(0, &mut first);
    let metadata = ext4_metadata(&first);
    println!(
        "ufs-ro-check: block0 CRC={:08x} ext4={metadata:?}",
        ufsd::gpt::crc32(&first)
    );
    request[0] = 2;
    let readonly = server.serve(&mut disk, &request, 13).as_bytes() == (-30i64).to_le_bytes();
    request[0] = 3;
    let flush = server.serve(&mut disk, &request, 1).as_bytes() == 0i64.to_le_bytes();
    println!("ufs-ro-check: WRITE refused={readonly} FLUSH no-op={flush}");
    let stopped = disk.stop();
    println!("ufs-ro-check: lists={stopped:?}; no write or filesystem replay");

    if stopped.is_err() {
        retain_until_reset()
    }
    if metadata.is_ok() && readonly && flush { 0 } else { 1 }
}
#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    println!("ufs-ro-check: requires AArch64 SDM845");
    1
}
