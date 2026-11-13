// SPDX-License-Identifier: GPL-2.0-only
//! Finite real A630 GMU firmware/HFI boot. Never claims accelerated rendering.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "native_gmu.rs"]
mod native;
use adreno630::{firmware, gmu, power};
use dross_abi::vm;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use qcom_platform::{cmd_db::Database, native::CommandDbMapping};
dross_rt::main!(main);
fn park_uncertain() -> ! {
    println!("adreno630: uncertain live GMU; process and DMA context held until finite recovery");
    loop {
        sys::yield_now();
    }
}
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("A630 GMU bootstrap");
    let module = boot.handle("gmu").expect("verified A630 firmware module");
    let bytes = boot.value_u64("gmu-bytes").expect("exact firmware byte length");
    let mapped = sys::mem_size(module).expect("firmware memory extent");
    assert!(bytes == 32768 && mapped == bytes, "A630 legacy GMU extent");
    let address = sys::vm_map(module, 0, mapped, 0, vm::READ).expect("read-only GMU firmware");
    let image = unsafe { core::slice::from_raw_parts(address as *const u8, bytes as usize) };
    firmware::gmu(image).expect("legacy GMU firmware input");
    let snapshot = CommandDbMapping::map(&boot).expect("bounded firmware cmd-db snapshot");
    let db = Database::parse(snapshot.bytes()).expect("firmware command DB");
    let plan = power::Plan::prepare(&db).expect("source-qualified GPU power dependencies");
    let settings = plan.settings();
    let chip_id = u32::try_from(boot.value_u64("qcom-adreno-chip-id").expect("kernel-validated GPU chip-id"))
        .expect("GPU chip-id width");
    let config = power::config(&settings, chip_id).expect("source-qualified A630 chip revision");
    let adapter = native::Native::map(&boot).expect("scoped GMU/GPUCC/RSC grants");
    let mut owner = gmu::Owner::new(adapter);
    if let Err(e) = owner.start(image, &config) {
        println!("adreno630: GMU boot failed {e:?}");
        if matches!(e, gmu::Error::Hfi(_) | gmu::Error::Timeout(..) | gmu::Error::Dcvs(_)) {
            park_uncertain();
        }
        return 1;
    }
    println!("adreno630: real GMU firmware and HFI boot succeeded; no GPU command submitted");
    if let Err(e) = owner.stop() {
        println!("adreno630: GMU stop uncertain {e:?}");
        park_uncertain();
    }
    println!("adreno630: GMU slumber/reset proven; shared power votes retained until system reset");
    0
}
