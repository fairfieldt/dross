//! Fixed trusted source attestation and opaque private copy, never media writes.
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
    if boot.value_u64("qcom-rmtfs-publisher-schema") != Some(1)
        || boot.value_u64("qcom-rmtfs-snapshot-bytes") != Some(6422528)
    {
        return 1;
    }
    let (Some(grant), Some(power)) = (
        boot.handle("resource/qcom-rmtfs-publisher"),
        boot.handle("resource/qcom-ufs-power"),
    ) else {
        return 1;
    };
    let staging = match NvStaging::allocate_native() {
        Ok(v) => v,
        Err(_) => return 1,
    };
    let lease = match sys::platform_power_acquire(power) {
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
    let issuer = match sys::rmtfs_publisher_bind(grant, lease, space.domain()) {
        Ok(v) => v,
        Err(e) => {
            println!("RMTFS bind refused {e:?}");
            retain_until_reset()
        }
    };
    let inventory = match NvInventory::attach(Hci::new(registers), control) {
        Ok(v) => v,
        Err(_) => retain_until_reset(),
    };
    let mut snapshot = NvSnapshot::new(inventory, staging);
    if snapshot.capture().is_err() {
        let stop = snapshot.stop_and_zero();
        println!("RMTFS source blocks={} stop={stop:?}", snapshot.blocks());
        retain_until_reset()
    }
    let blocks = snapshot.blocks();
    let backing = match snapshot.seal_backing(issuer) {
        Ok(v) => v,
        Err(e) => {
            println!("RMTFS seal refused {e:?}; blocks={blocks}");
            retain_until_reset()
        }
    };
    // This candidate never uses the backing for MSS/services. Close scrubs its
    // private kernel copies; source mappings are scrubbed and released as well.
    let closed = sys::close(backing);
    drop(snapshot);
    let elapsed = sys::clock().saturating_sub(start);
    println!("RMTFS opaque backing blocks={blocks} elapsed_ns={elapsed} cleanup={closed:?}");
    if blocks == PAYLOAD_BLOCKS && closed.is_ok() && elapsed <= 4_000_000_000 {
        0
    } else {
        1
    }
}
#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    1
}
