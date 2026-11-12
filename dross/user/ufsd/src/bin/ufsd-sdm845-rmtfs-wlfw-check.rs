//! Fixed source attestation, private backing, authenticated MSS, real files/WLFW and WLFW start-up.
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
    let (Some(mss_power), Some(start_mss), Some(discover), Some(mba), Some(bundle), Some(wlan), Some(board)) = (
        boot.handle("resource/qcom-mss-power"),
        boot.handle("resource/qcom-mss-start"),
        boot.handle("resource/qcom-wlfw-discovery"),
        boot.handle("firmware/mba"),
        boot.handle("firmware/modem-bundle"),
        boot.handle("firmware/wlanmdsp"),
        boot.handle("firmware/bdwlan"),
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
    drop(snapshot);
    let sealed_ns = sys::clock().saturating_sub(start);
    println!("RMTFS sealed blocks={blocks} elapsed_ns={sealed_ns}");
    if blocks != PAYLOAD_BLOCKS || sealed_ns > 4_000_000_000 {
        retain_until_reset()
    }
    let _mss_lease = match sys::platform_power_acquire(mss_power) {
        Ok(h) => h,
        Err(e) => {
            println!("RMTFS MSS power {e:?}");
            retain_until_reset()
        }
    };
    if let Err(e) = sys::mss_start(start_mss, mba, bundle) {
        println!("RMTFS MSS startup {e:?}");
        retain_until_reset()
    }
    // Discovery, then WLFW start-up to FW_READY, inside the same finite window.
    let result = sys::wlfw_discover(discover, wlan, backing, board);
    println!(
        "RMTFS genuine files/WLFW {result:?} elapsed_ns={}",
        sys::clock().saturating_sub(start)
    );
    let Ok(session) = result else { retain_until_reset() };
    // Copy engines, HTC and WMI in their own watchdog window after mission mode.
    // An image made by tools/wifi-key-image.py carries the network key module.
    let started = match boot.handle("firmware/wifikey") {
        Some(key) => sys::wlan_start_with_key(session, key),
        None => sys::wlan_start(session),
    };
    println!("RMTFS WLAN start {started:?} elapsed_ns={}", sys::clock().saturating_sub(start));
    match started {
        Ok(_) => {
            let _ = sys::close(session);
            0
        }
        // The copy engines may own retained buffers: keep everything until reset.
        Err(_) => retain_until_reset(),
    }
}
#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    1
}
