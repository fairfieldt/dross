//! Fixed kernel power/safe-stop qualification. No DMA domain, descriptor or storage I/O is issued.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use qcom_platform::native::{NativeRegisters, inherited_ufs_snapshot};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("UFS lease check bootstrap");
    let Some(authority) = boot.handle("resource/qcom-ufs-power") else {
        println!("qcom-ufs-lease-check: missing fixed power authority");
        return 1;
    };
    if boot.handle("resource/qcom-ufs-regs").is_none() {
        println!("qcom-ufs-lease-check: missing controller snapshot authority");
        return 1;
    }
    let io = match NativeRegisters::map_read_only(&boot) {
        Ok(io) => io,
        Err(e) => {
            println!("qcom-ufs-lease-check: inventory mappings unavailable {e:?}");
            return 1;
        }
    };
    println!("qcom-ufs-lease-check: requesting guarded kernel power and list-stop lease");
    let lease = match sys::platform_power_acquire(authority) {
        Ok(lease) => lease,
        Err(e) => {
            println!("qcom-ufs-lease-check: lease refused {e:?}; no DMA attempted");
            return 1;
        }
    };
    let result = (|| {
        let Some(v) = inherited_ufs_snapshot(&boot, &io)? else {
            return Err(qcom_platform::Error::Busy);
        };
        println!(
            "qcom-ufs-lease-check: CAP={:08x} VER={:08x} HCE={:08x} HCS={:08x}",
            v[0], v[1], v[2], v[3]
        );
        println!(
            "qcom-ufs-lease-check: TR run={:08x} doorbell={:08x}; TM run={:08x} doorbell={:08x}",
            v[4], v[5], v[6], v[7]
        );
        println!("qcom-ufs-lease-check: IS={:08x}; no acknowledgements", v[8]);
        qcom_platform::ufs_handoff::validate_stopped_snapshot(v)
    })();
    // Kernel ACK owner remains retained until reset; closing this opaque handle never sends off-votes.
    let _ = sys::close(lease);
    println!("qcom-ufs-lease-check: result={result:?}; no DMA, descriptor or storage I/O");
    if result.is_ok() { 0 } else { 1 }
}
