//! q800-scsi: the QEMU Quadra 800's ESP SCSI disk, served on the shared block channel to fsd.
//!
//! Bootstrap: `esp` is the kernel's 4 KiB device page 0x50010000, `disk` is the block channel init
//! wires to fsd, and `service/stop` comes from init's `service` supervision. The kernel does not
//! route ESP's interrupt; this driver polls the controller and never bus-masters (pseudo-DMA is CPU
//! MOVEs to the PDMA port), so stopping it only needs the controller reset to disconnected mode.
#![no_std]
#![no_main]
extern crate alloc;

use dross_abi::vm;
use dross_rt::protocol::block::{self, Geometry, Server, Window};
use dross_rt::{Handle, bootstrap::Bootstrap, println, service::Service, sys, Error};
use q800_scsi::{Esp, PAGE_BYTES, ScsiDisk, WINDOW};

dross_rt::main!(main, stack = 32 * 1024);

struct BlockDisk(ScsiDisk);

impl block::Device for BlockDisk {
    fn geometry(&mut self) -> Result<Geometry, i64> {
        Ok(Geometry { block_size: self.0.block_size(), blocks: self.0.blocks() })
    }
    fn read(&mut self, lba: u64, window: &mut [u8]) -> i64 {
        match self.0.read(lba, window) {
            Ok(()) => 0,
            Err(e) => e.errno(),
        }
    }
    fn write(&mut self, lba: u64, window: &[u8]) -> i64 {
        match self.0.write(lba, window) {
            Ok(()) => 0,
            Err(e) => e.errno(),
        }
    }
    fn flush(&mut self) -> i64 {
        match self.0.flush() {
            Ok(()) => 0,
            Err(e) => e.errno(),
        }
    }
}

fn main(boot: Handle) -> i32 {
    let b = match Bootstrap::read(boot) {
        Ok(b) => b,
        Err(e) => {
            println!("q800-scsi: bootstrap {e:?}");
            return 1;
        }
    };
    let service = Service::from(&b);
    let run = service.start();
    let (Some(esp_handle), Some(channel)) = (b.handle("esp"), b.handle("block")) else {
        println!("q800-scsi: needs @esp=esp and @disk=block");
        return 1;
    };
    let page = match sys::vm_map(esp_handle, 0, PAGE_BYTES as u64, 0, vm::READ | vm::WRITE) {
        Ok(page) => page,
        Err(e) => {
            println!("q800-scsi: map ESP: {e:?}");
            let _ = sys::close(esp_handle);
            return 1;
        }
    };
    // SAFETY: the kernel grant is the ESP's 4 KiB device page, mapped read-write for this process.
    let esp = unsafe { Esp::new(page as *mut u8, sys::clock) };
    let disk = match ScsiDisk::open(esp) {
        Ok(disk) => disk,
        Err(e) => {
            println!("q800-scsi: ESP open failed: {e:?}");
            let _ = sys::vm_unmap(page, PAGE_BYTES as u64);
            let _ = sys::close(esp_handle);
            let _ = sys::close(channel);
            return 1;
        }
    };
    let (block_size, blocks) = (disk.block_size(), disk.blocks());
    let mut service_disk = BlockDisk(disk);
    let window = match Window::new(WINDOW) {
        Ok(window) => window,
        Err(e) => {
            println!("q800-scsi: window: {e:?}");
            if let Err(error) = service_disk.0.quiesce() {
                println!("q800-scsi: flush failed during setup: {error:?}; ESP reset");
            }
            let _ = sys::vm_unmap(page, PAGE_BYTES as u64);
            let _ = sys::close(esp_handle);
            let _ = sys::close(channel);
            return 1;
        }
    };
    let (window_memory, window_at, window_len) = (window.memory, window.bytes.as_ptr() as u64, window.bytes.len() as u64);
    let mut server = Server::of_run(window, run);
    println!("q800-scsi: {blocks} blocks of {block_size} bytes, run {run}, generation {:#x}", server.generation());
    let _ = server.announce(channel);
    let result = server.serve(&mut service_disk, channel, &service);
    drop(server);
    let _ = sys::vm_unmap(window_at, window_len);
    let _ = sys::close(window_memory);
    let quiesced = service_disk.0.quiesce();
    let _ = sys::vm_unmap(page, PAGE_BYTES as u64);
    let _ = sys::close(esp_handle);
    if let Err(error) = quiesced {
        println!("q800-scsi: flush failed, run {run}: {error:?}; ESP reset");
        return 1;
    }
    match result {
        Ok(()) => {
            println!("q800-scsi: stopped, run {run}: ESP reset");
            0
        }
        Err(Error::PeerClosed) => {
            println!("q800-scsi: block channel closed, run {run}; ESP reset");
            0
        }
        Err(e) => {
            println!("q800-scsi: block channel {e:?}, run {run}; ESP reset");
            1
        }
    }
}
