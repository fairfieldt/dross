// SPDX-License-Identifier: GPL-2.0-only
//! Native input validation only. Never maps GPU registers or submits commands.
#![no_std]
#![no_main]
extern crate alloc;
use adreno630::firmware;
use dross_abi::vm;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);

struct Image {
    at: u64,
    mapped: u64,
    bytes: usize,
}
impl Image {
    fn read(b: &Bootstrap, name: &str) -> Self {
        let h = b.handle(name).expect("firmware memory handle");
        let bytes = b.value_u64(&alloc::format!("{name}-bytes")).expect("exact firmware byte length");
        let mapped = sys::mem_size(h).expect("firmware memory size");
        assert!(bytes > 0 && bytes <= mapped && mapped <= 1 << 20, "firmware extent");
        let at = sys::vm_map(h, 0, mapped, 0, vm::READ).expect("read-only firmware mapping");
        Self { at, mapped, bytes: bytes as usize }
    }
    fn bytes(&self) -> &[u8] {
        // Read-only RAM module, checked against its memory extent above.
        unsafe { core::slice::from_raw_parts(self.at as *const u8, self.bytes) }
    }
}
impl Drop for Image {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.at, self.mapped);
    }
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("Adreno firmware check bootstrap");
    let gmu = Image::read(&b, "gmu");
    let sqe = Image::read(&b, "sqe");
    let g = firmware::gmu(gmu.bytes()).expect("A630 legacy GMU image");
    let s = firmware::sqe(sqe.bytes()).expect("A630 SQE security version");
    println!(
        "adreno630: firmware inputs valid: GMU {} bytes, SQE {} bytes, version {:#x}, patch {:#x}",
        g.len(),
        s.code.len(),
        s.version,
        s.patch
    );
    println!("adreno630: firmware validation only; GPU execution untested");
    0
}
