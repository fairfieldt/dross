//! Acquire only the distinct fixed cold-probe authority. No MMIO/I2C operands.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
fn main(handle:Handle)->i32 {
    let boot=Bootstrap::read(handle).expect("Touch cold bootstrap");
    let Some(authority)=boot.handle("resource/qcom-touch-cold-power") else {
        println!("qcom-touch-cold-check: no admitted cold authority");return 1;
    };
    let lease=match sys::platform_power_acquire(authority){Ok(v)=>v,Err(e)=>{println!("qcom-touch-cold-check: cold probe refused {e:?}");return 1;}};
    println!("qcom-touch-cold-check: fixed kernel PDT/F01 probe held; no user I2C/MMIO authority");
    let _=sys::close(lease);
    // Actual source/rail/reset/IRQ owner remains retained in the kernel until reset.
    0
}
