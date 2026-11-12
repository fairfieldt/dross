//! CPU-only child of the real production init; verifies the actual packed module grants.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use sha2::{Digest, Sha256};
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    sys::close(boot).unwrap();
    assert_eq!(b.value("fixture"), Some("graphics-module-cpu"));
    let expected = b.value_u64("count").unwrap() as usize;
    assert_eq!(b.handles.len(), expected);
    for (name, handle) in &b.handles {
        assert!(name.starts_with("module/"));
        let length = b.value_u64(&alloc::format!("bytes/{name}")).unwrap();
        let size = sys::mem_size(*handle).unwrap();
        assert!(length != 0 && length <= size);
        let at = sys::vm_map(*handle, 0, size, 0, dross_abi::vm::READ).unwrap();
        let bytes = unsafe {core::slice::from_raw_parts(at as *const u8, length as usize)};
        let hash = Sha256::digest(bytes);
        let wanted = b.value(&alloc::format!("sha/{name}")).unwrap().as_bytes();
        assert_eq!(wanted.len(), 64);
        for (index, value) in hash.iter().enumerate() {
            let hex = b"0123456789abcdef";
            assert_eq!(wanted[index * 2], hex[(value >> 4) as usize]);
            assert_eq!(wanted[index * 2 + 1], hex[(value & 15) as usize]);
        }
        sys::vm_unmap(at, size).unwrap();
    }
    println!("graphics CPU entry: exact production init delegated {} packed modules with exact SHA256; no hardware grants PASS", expected);
    0
}
