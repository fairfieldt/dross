//! Read-only inspection through a directory capability; no block or device authority.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::{Deadline, Duration}, owned::OwnedHandle,
    protocol::filesystem::{Directory, open_flags}, println};
dross_rt::main!(main);

fn soon() -> Deadline { Deadline::from_now(Duration::from_secs(30)) }
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("filesystem inspection bootstrap");
    let handle = b.handle("files").expect("directory capability");
    let mut files = Directory::new(unsafe { OwnedHandle::from_raw(handle) }).expect("directory protocol");
    let mut cursor = 0;
    let mut count = 0;
    loop {
        let (entries, next) = files.list(cursor, soon()).expect("read-only directory listing");
        for entry in entries {
            println!("file-inspect: {:o} {} {}", entry.mode, entry.size, entry.name);
            count += 1;
        }
        if next == 0 { break; }
        cursor = next;
        assert!(count <= 4096, "inspection directory limit");
    }
    if let Some(path) = b.value("read") {
        let mut file = files.open(path, open_flags::READ, soon()).expect("read-only file");
        let bytes = file.read_to_end(1 << 20, soon()).expect("bounded file read");
        let checksum = bytes.iter().fold(0u64, |hash, byte| hash.wrapping_mul(16777619) ^ *byte as u64);
        println!("file-inspect: {path}, {} bytes, checksum {checksum:016x}", bytes.len());
    }
    println!("file-inspect: read-only capability inspection PASS, {count} entries");
    0
}
