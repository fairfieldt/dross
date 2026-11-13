//! Same-process Cold5 followed only by fixed read-only F12 descriptor discovery.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::{touch, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("Touch discovery bootstrap");
    let Some(authority) = boot.handle("resource/qcom-touch-cold-power") else {
        return 1;
    };
    let output = sys::mem_create(touch::SNAPSHOT_BYTES, 0).expect("Touch output");
    let lease = match sys::platform_power_acquire(authority) {
        Ok(h) => h,
        Err(e) => {
            println!("touch-discovery: cold refused {e:?}");
            return 1;
        }
    };
    if let Err(e) = sys::touch_discover(lease, output) {
        println!("touch-discovery: read-only discovery refused {e:?}");
        return 1;
    }
    let at = sys::vm_map(output, 0, touch::SNAPSHOT_BYTES, 0, vm::READ).expect("Touch record");
    // SAFETY: exact owned4096B record mapped READ for this process.
    let bytes =
        unsafe { core::slice::from_raw_parts(at as *const u8, touch::SNAPSHOT_BYTES as usize) };
    let word = |n| u16::from_le_bytes([bytes[n], bytes[n + 1]]);
    if &bytes[..4] != touch::MAGIC
        || u32::from_le_bytes(bytes[4..8].try_into().unwrap()) != touch::VERSION
        || bytes[20] == 0
        || bytes[20] > 10
    {
        return 1;
    }
    println!(
        "touch-discovery: {}x{} objects{} status{:02x} query{:02x}",
        word(16),
        word(18),
        bytes[20],
        bytes[21],
        bytes[22]
    );
    println!(
        "touch-discovery: C8 {}/{} C20 {}/{} D1 {}/{} D15 {}/{}",
        word(44),
        word(46),
        word(52),
        word(54),
        word(48),
        word(50),
        word(56),
        word(58)
    );
    println!(
        "touch-discovery: Ctrl8 {:02x?} Ctrl20 {:02x?}",
        &bytes[60..75],
        &bytes[75..78]
    );
    for i in 0..3 {
        let n = touch::DESCRIPTORS + i * touch::DESCRIPTOR_BYTES;
        let p = bytes[n] as usize;
        let s = word(n + 2) as usize;
        if p > 35 || s > 512 {
            return 1;
        }
        println!(
            "touch-discovery: descriptor{i} presence{:02x?}",
            &bytes[n + 4..n + 4 + p]
        );
        for chunk in bytes[n + 40..n + 40 + s].chunks(16) {
            println!("touch-discovery: structure{i} {:02x?}", chunk);
        }
    }
    println!("touch-discovery: read-only layout complete; no configuration or contact polling");
    let _ = sys::vm_unmap(at, touch::SNAPSHOT_BYTES);
    let _ = sys::close(output);
    let _ = sys::close(lease);
    0
}
