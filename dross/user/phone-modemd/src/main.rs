//! phone-modemd: the phone's UFS owner. It serves Dross's own disk, LUN 0's `userdata` partition (src/storage.rs),
//! marks the bootloader's slot successful once the boot is good, and reads the modem's files for modemd
//! (src/files.rs), which boots and serves the modem and runs `location/control`.
//!
//! Bootstrap: the UFS power, registers and DMA grants and values; `disk-services` (the broker, block/userdata) or
//! `disk` (a fixed channel); `bootgood` and `%boot-slot`; `modem-files`, modemd's channel, with
//! `resource/qcom-mss-start` (the kernel's seal of the modem's firmware takes it).
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println};
dross_rt::main!(main);

#[cfg(target_arch = "aarch64")]
fn main(handle: Handle) -> i32 {
    use dross_rt::{bootstrap::Bootstrap, deadline::Duration, owned::OwnedHandle, thread};
    use phone_modemd::{files, storage};
    let Ok(boot) = Bootstrap::read(handle) else { return 1 };
    // The UFS lease and Apps/UFS domain before anything that can wait or fail: the USB console's bank goes beside
    // that domain, and dwc3d waits for it only a few seconds. Should the disk not come up, the process stays, and
    // the domain with it.
    let Some((_, owner)) = storage::take(&boot) else {
        println!("phone-modemd: no UFS; the process stays for the USB console's sake");
        loop {
            thread::sleep(Duration::from_secs(60));
        }
    };
    // The disk: through the broker as block/userdata (`disk-services`, an admin connection), so a restarted fsd
    // connects again; or on a fixed init channel (`disk`), which serves only the first fsd.
    if let Some(admin) = boot.handle("disk-services") {
        // SAFETY: the bootstrap handed this process the handle; nothing else owns it.
        storage::provide(owner.clone(), unsafe { OwnedHandle::from_raw(admin) });
    } else if let Some(disk) = boot.handle("disk") {
        storage::serve(owner.clone(), disk);
    }
    // The boot slot marked successful once init says the boot is good (`@bootgood`, and the bootloader's slot as
    // `%boot-slot`), as Android's boot control HAL does: the bootloader stops counting the slot's retries down.
    match (boot.handle("bootgood"), boot.value("boot-slot")) {
        (Some(channel), Some("a")) => {
            let _ = storage::mark_when_good(owner.clone(), channel, 'a');
        }
        (Some(channel), Some("b")) => {
            let _ = storage::mark_when_good(owner.clone(), channel, 'b');
        }
        (Some(_), slot) => println!("phone-modemd: boot slot {slot:?} unknown; it won't be marked successful"),
        (None, _) => {}
    }
    if let Some(channel) = boot.handle("modem-files") {
        files::serve(owner, channel, files::Grants::from(&boot));
    }
    loop {
        thread::sleep(Duration::from_secs(60));
    }
}

#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    println!("phone-modemd: SDM845 only");
    1
}
