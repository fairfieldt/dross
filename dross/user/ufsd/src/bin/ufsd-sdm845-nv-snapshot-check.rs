//! Fixed handset-only NV read timing feasibility. No payload or digest output.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println, sys};
dross_rt::main!(main);
fn retain_until_reset() -> ! {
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
        probe::{CONTROL_BYTES, NvInventory, NvSnapshot, NvStaging, PAYLOAD_BLOCKS},
    };
    let boot = match Bootstrap::read(handle) {
        Ok(v) => v,
        Err(_) => return 1,
    };
    // No unit selector or general data-read service is published.
    let staging = match NvStaging::allocate() {
        Ok(v) => v,
        Err(_) => return 1,
    };
    let registers = match Registers::sdm845(&boot) {
        Ok(v) => v,
        Err(_) => return 1,
    };
    let mut space = match sdm845_dma(&boot) {
        Ok(v) => v,
        Err(_) => return 1,
    };
    let control = match Buffer::new(&mut space, CONTROL_BYTES) {
        Ok(v) => v,
        Err(_) => return 1,
    };
    let start = sys::clock();
    let inventory = match NvInventory::attach(Hci::new(registers), control) {
        Ok(v) => v,
        Err(_) => {
            println!("NV snapshot blocks=0 stop=refused");
            retain_until_reset()
        }
    };
    let mut snapshot = NvSnapshot::new(inventory, staging);
    let captured = snapshot.capture();
    let count = snapshot.blocks();
    let read_elapsed = sys::clock().saturating_sub(start);
    let stopped = snapshot.stop_and_zero();
    let total_elapsed = sys::clock().saturating_sub(start);
    println!(
        "NV snapshot blocks={count} read_ns={read_elapsed} total_ns={total_elapsed} stop={stopped:?}"
    );
    if stopped.is_err() {
        retain_until_reset()
    }
    if captured.is_ok() && count == PAYLOAD_BLOCKS && total_elapsed <= 4_000_000_000 {
        0
    } else {
        1
    }
}
#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    1
}
