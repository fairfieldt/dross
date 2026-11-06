//! ufsd: serves one partition of a UFS logical unit as a block device. See README.md.
//!
//! ```text
//! channel disk
//! native ufsd @disk=block %lun=0 %partition=userdata %writable=1
//! native fsd @disk=block @root=service %writable=1
//! ```
//!
//! This binary drives a controller on PCI, which today means QEMU's `-device ufs`. Nothing here has run on a phone.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::bootstrap::Bootstrap;
use dross_rt::pci::Pci;
use dross_rt::{Handle, println};
use ufsd::block::Server;
use ufsd::hci::Hci;
use ufsd::native::{BlockChannel, Buffer, PCI_CLASS, Registers};
use ufsd::safety::{Disk, Selection};
use ufsd::ufs::{CONTROL_BYTES, NoPlatform, Ufs, WINDOW_BYTES};
dross_rt::main!(main);

const PCI_MS: u64 = 10_000;

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("ufsd bootstrap");
    let selection = match Selection::from_values(
        b.value("lun"),
        b.value("partition"),
        b.value("block-start"),
        b.value("block-count"),
        b.value("writable"),
    ) {
        Ok(selection) => selection,
        Err(error) => {
            println!("ufsd: refused: {error:?}");
            return 1;
        }
    };
    let (Some(channel), Some(pci)) = (b.handle("block"), b.handle("pci")) else {
        println!("ufsd: needs block and pci handles");
        return 1;
    };
    let pci = Pci::with_timeout(pci, PCI_MS);
    let device = match pci.find_class(PCI_CLASS).and_then(|bdf| pci.open(bdf)) {
        Ok(device) => device,
        Err(error) => {
            println!("ufsd: no controller: {error:?}");
            return 1;
        }
    };
    device.enable().expect("enable controller");
    let registers = device.map_bar(0).expect("map controller registers");
    let mut space = device.dma_space().expect("DMA domain");
    let control = Buffer::new(&mut space, CONTROL_BYTES).expect("control memory");
    let window = Buffer::new(&mut space, WINDOW_BYTES).expect("window memory");
    let window_handle = window.handle();

    let ufs = match Ufs::bring_up(Hci::new(Registers(registers)), control, window, &mut NoPlatform) {
        Ok(ufs) => ufs,
        Err(error) => {
            println!("ufsd: bring-up failed: {error:?}");
            return 1;
        }
    };
    let mut disk = match Disk::open(ufs, &selection) {
        Ok(disk) => disk,
        Err((mut ufs, error)) => {
            println!("ufsd: refused: {error:?}");
            let _ = ufs.stop();
            return 1;
        }
    };
    let view = *disk.view();
    for partition in &disk.partitions {
        println!("ufsd: LUN {} partition {}: blocks {}..={}", view.lun, partition.name, partition.first, partition.last);
    }
    println!(
        "ufsd: serving LUN {} blocks {} count {} of {} bytes, {}",
        view.lun,
        view.first,
        view.blocks,
        view.block_size,
        if view.writable { "writable" } else { "read-only" }
    );
    let mut channel = BlockChannel::new(channel, window_handle);
    Server::new().run(&mut disk, &mut channel);
    // The client has gone, after flushing what it cares about. A controller that won't stop keeps its memory.
    if let Err(error) = disk.stop() {
        println!("ufsd: controller did not stop: {error:?}");
        return 1;
    }
    println!("ufsd: stopped");
    0
}
