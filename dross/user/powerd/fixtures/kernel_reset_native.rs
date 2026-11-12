// SPDX-License-Identifier: GPL-2.0-or-later
//! QEMU-only caller of actual System.exit/System.reset. No Apple MMIO/model.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    let system = b.handle("resource/system").unwrap();
    let case = b.handle("module/case").unwrap();
    let at = sys::vm_map(case, 0, sys::mem_size(case).unwrap(), 0, dross_rt::abi::vm::READ).unwrap();
    let which = unsafe { *(at as *const u8) };
    sys::log("kernel reset CPU fixture: caller ready");
    sys::log_written();
    match which {
        b'R' => { let _ = sys::raw(dross_rt::abi::sys::SYSTEM_RESET, [system.0 as u64,0,0,0,0,0]); }
        b'0' => sys::system_exit(system, 0),
        b'1' => sys::system_exit(system, 1),
        _ => panic!("unknown CPU reset fixture"),
    }
    panic!("System.reset returned")
}
