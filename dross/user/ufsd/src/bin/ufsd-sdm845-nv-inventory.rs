//! Fixed finite LUN5 metadata/GPT qualification. No NV payload or media writes.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println, sys};
dross_rt::main!(main);
fn retain_until_reset() -> ! {
    println!("retaining DMA ownership until finite boot reset");
    loop {
        sys::yield_now()
    }
}
#[cfg(target_arch = "aarch64")]
fn main(handle: Handle) -> i32 {
    use dross_rt::bootstrap::Bootstrap;
    use ufsd::{inventory::{self, Outcome}, native::sdm845_dma};
    let boot = Bootstrap::read(handle).expect("UFS SCSI bootstrap");
    if boot.handle("resource/qcom-ufs-power").is_none()
        || boot.handle("resource/qcom-ufs-regs").is_none()
        || boot.handle("resource/qcom-ufs-dma").is_none()
        || boot.value_u64("qcom-ufs-dma-group").is_none()
        || boot.value_u64("qcom-ufs-dma-granule") != Some(4096)
    {
        println!("missing exact power/MMIO/SMMU bootstrap; no takeover");
        return 1;
    }
    let registers = match ufsd::native::Registers::sdm845(&boot) {
        Ok(v) => v,
        Err(e) => {
            println!("power/MMIO refused {e:?}");
            return 1;
        }
    };
    println!("power/stop lease held; requesting scoped SMMU");
    let mut space = match sdm845_dma(&boot) {
        Ok(v) => v,
        Err(e) => {
            println!("SMMU refused {e:?}; no DMA requests");
            return 1;
        }
    };
    println!("SMMU admitted");
    match inventory::lun5(registers, &mut space) {
        Outcome::Complete => 0,
        Outcome::Incomplete => 1,
        Outcome::Retain => retain_until_reset(),
    }
}
#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    println!("requires AArch64 SDM845");
    1
}
