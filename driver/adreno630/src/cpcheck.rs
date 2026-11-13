// SPDX-License-Identifier: GPL-2.0-only
//! Finite real A630 GMU/SQE/CP owned memory-write proof. No shader claim.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "native_gmu.rs"]
mod native;
use adreno630::{core as gpu_core, firmware, gmu, power};
use dross_abi::vm;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use qcom_platform::{cmd_db::Database, native::CommandDbMapping};
dross_rt::main!(main);
fn park_uncertain() -> ! {
    // Keep the process, domain objects and current translations alive. Exiting
    // would close the domains before the independently armed finite reset.
    println!("adreno630: uncertain live GPU; process and DMA contexts held until finite recovery");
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
    let sqe_module = boot.handle("sqe").expect("verified A630 SQE firmware module");
    let sqe_bytes = boot.value_u64("sqe-bytes").expect("exact SQE byte length");
    let sqe_size = sys::mem_size(sqe_module).expect("SQE memory extent");
    assert!(sqe_bytes <= sqe_size && sqe_bytes > 0, "SQE extent");
    let sqe_at = sys::vm_map(sqe_module, 0, sqe_size, 0, vm::READ).expect("read-only SQE firmware");
    let sqe = firmware::sqe(unsafe { core::slice::from_raw_parts(sqe_at as *const u8, sqe_bytes as usize) })
        .expect("security-qualified SQE firmware");
    let mut adapter = native::Native::map(&boot).expect("scoped GMU/GPUCC/RSC grants");
    adapter.enable_cp(&boot).expect("separate GPU DMA and fixed signed-ZAP authority");
    let mut owner = gmu::Owner::new(adapter);
    if let Err(e) = owner.start(image, &config) {
        println!("adreno630: GMU boot failed {e:?}");
        if matches!(e, gmu::Error::Hfi(_) | gmu::Error::Timeout(..) | gmu::Error::Dcvs(_)) {
            park_uncertain();
        }
        return 1;
    }
    println!("adreno630: real GMU firmware and HFI boot succeeded; beginning CP bootstrap");
    let mut ready = match gpu_core::bootstrap(&mut owner, &sqe) {
        Ok(ready) => ready,
        Err(e) => {
            println!("adreno630: GPU CP bootstrap failed {e:?}; custody retained until reset");
            park_uncertain();
        }
    };
    let destination = match owner.with_gpu_hold(|io| io.cp_destination()) {
        Ok(destination) => destination,
        Err(e) => {
            println!("adreno630: owned CP destination missing {e:?}");
            park_uncertain();
        }
    };
    if let Err(e) =
        gpu_core::memory_write(&mut owner, &mut ready, destination, &[0xa630cafe, 0x12345678, 0xfacebeef, 0x06030001])
    {
        println!("adreno630: CP memory/fence proof failed {e:?}; custody retained until reset");
        park_uncertain();
    }
    println!("adreno630: GPU CP wrote4 owned words; fresh cache-flush fence and NC CPU readback match");
    println!("adreno630: CP proof passed; shader and raster acceleration remain untested");
    if let Err(e) = gpu_core::halt(&mut owner, &mut ready) {
        println!("adreno630: CP halt uncertain {e:?}; custody retained until reset");
        park_uncertain();
    }
    if let Err(e) = owner.stop() {
        println!("adreno630: GMU stop uncertain {e:?}; ownership retained until reset");
        park_uncertain();
    }
    println!("adreno630: GMU slumber/reset proven; shared power votes retained until system reset");
    0
}
