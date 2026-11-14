//! Fresh memory must reach a process zeroed, whoever held its frames before (#2019: a leak of another process's
//! memory would be a security bug). `%mode=fill` allocates `%mib` MiB `%rounds` times, plain and contiguous (the
//! kind DMA windows use), fills every byte with a pattern and frees it by exiting. `%mode=check`, started after
//! it, allocates the same and fails if any byte is not zero. The second process gets the frames the first freed,
//! as the frame allocator hands back what was freed.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::vm;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);

const PATTERN: u8 = 0xa5;

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("zero-check bootstrap");
    let fill = b.value("mode") == Some("fill");
    let bytes = b.value_u64("mib").unwrap_or(64) << 20;
    let rounds = b.value_u64("rounds").unwrap_or(4);
    let (mut checked, mut nonzero) = (0u64, 0u64);
    for round in 0..rounds {
        for flags in [0, vm::CONTIGUOUS] {
            let Ok(memory) = sys::mem_create(bytes, flags) else {
                println!("zero-check: round {round}: no {} MiB (flags {flags:#x})", bytes >> 20);
                return 2;
            };
            let at = sys::vm_map(memory, 0, bytes, 0, vm::READ | vm::WRITE).expect("zero-check mapping");
            // SAFETY: mapped just now, writable, `bytes` long.
            let all = unsafe { core::slice::from_raw_parts_mut(at as *mut u8, bytes as usize) };
            if fill {
                all.fill(PATTERN);
            } else {
                nonzero += all.iter().filter(|&&byte| byte != 0).count() as u64;
                checked += bytes;
            }
            let _ = sys::vm_unmap(at, bytes);
            let _ = sys::close(memory);
        }
    }
    if fill {
        println!("zero-check: filled {} MiB, plain and contiguous, {rounds} rounds", bytes >> 20);
        return 0;
    }
    println!("zero-check: {} MiB checked, {nonzero} bytes not zero", checked >> 20);
    if nonzero == 0 { 0 } else { 1 }
}
