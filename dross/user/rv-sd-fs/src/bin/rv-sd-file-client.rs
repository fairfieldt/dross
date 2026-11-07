//! Reads and writes files through fsd's native protocol: checks the marker, reads
//! the count the last boot left in `boots.txt` and stores the next, then times a
//! large file's write, sync and read. `expected-boots` says what it must find.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, vec};
use dross_rt::{bootstrap::Bootstrap, deadline::{Deadline, Duration}, owned::OwnedHandle, println, protocol::filesystem::{Directory, FileError, MAX_TRANSFER, open_flags}, sys, Handle};
use rv_storage::probe::{MARKER_CONTENT, MARKER_PATH};
dross_rt::main!(main);
const BOOTS: &str = "boots.txt";
const LARGE: &str = "large.bin";
const CHUNK: usize = MAX_TRANSFER;
fn fill(chunk: &mut [u8], offset: u64, seed: u64) {
    let mut x = offset ^ seed ^ 0x9e37_79b9_7f4a_7c15;
    for word in chunk.chunks_exact_mut(8) { x ^= x << 13; x ^= x >> 7; x ^= x << 17; word.copy_from_slice(&x.to_le_bytes()); }
}
fn kib_s(bytes: u64, started: u64) -> u64 { bytes * 1_000_000_000 / 1024 / (sys::clock() - started).max(1) }
fn run(boot: &Bootstrap) -> Result<(), FileError> {
    let files = boot.handle("files").expect("file capability");
    let large_bytes = boot.value_u64("large-bytes").unwrap_or(0);
    let expected = boot.value_u64("expected-boots").ok_or(FileError::Failed)?;
    let end = Deadline::from_now(Duration::from_secs(600));
    let mut directory = Directory::new(unsafe { OwnedHandle::from_raw(files) })?;
    let mut file = directory.open(MARKER_PATH, open_flags::READ, end)?;
    if file.read_to_end(4096, end)? != MARKER_CONTENT { return Err(FileError::Failed); }
    println!("rv-sd-fs: fsd read /{MARKER_PATH} PASS");
    let boots = match directory.open(BOOTS, open_flags::READ, end) {
        Ok(mut file) => {
            let bytes = file.read_to_end(64, end)?;
            let info = file.info(end)?;
            println!("rv-sd-fs: found {BOOTS} {:?}, modified {}", core::str::from_utf8(&bytes), info.modified);
            core::str::from_utf8(&bytes).ok().and_then(|t| t.trim().parse().ok()).ok_or(FileError::Failed)?
        }
        Err(e) if expected == 0 => { println!("rv-sd-fs: no {BOOTS} yet: {e:?}"); 0 }
        Err(e) => return Err(e),
    };
    if boots != expected { println!("rv-sd-fs: expected {expected} boots, found {boots}"); return Err(FileError::Failed); }
    let next = format!("{}\n", boots + 1);
    let mut file = directory.open(BOOTS, open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE, end)?;
    file.write_all(0, next.as_bytes(), end)?;
    file.sync(end)?;
    println!("rv-sd-fs: stored boot count {} and synced PASS", boots + 1);
    if large_bytes != 0 {
        let mut chunk = vec![0; CHUNK];
        let started = sys::clock();
        let mut large = directory.open(LARGE, open_flags::READ | open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE, end)?;
        for offset in (0..large_bytes).step_by(CHUNK) {
            fill(&mut chunk, offset, boots);
            large.write_all(offset, &chunk, end)?;
        }
        println!("rv-sd-fs: wrote {large_bytes} bytes at {} KiB/s before sync", kib_s(large_bytes, started));
        large.sync(end)?;
        println!("rv-sd-fs: fsd write and sync {large_bytes} bytes: {} KiB/s", kib_s(large_bytes, started));
        // Mostly fsd's cache, unless the file outgrows it; `rv-sd-fs` reports the device's rate on a later boot.
        let started = sys::clock();
        let mut want = vec![0; CHUNK];
        for offset in (0..large_bytes).step_by(CHUNK) {
            let bytes = large.read(offset, CHUNK, end)?;
            fill(&mut want, offset, boots);
            if bytes != want { println!("rv-sd-fs: {LARGE} differs at {offset}"); return Err(FileError::Failed); }
        }
        println!("rv-sd-fs: fsd read and verified {large_bytes} bytes: {} KiB/s", kib_s(large_bytes, started));
    } else if let Ok(mut large) = directory.open(LARGE, open_flags::READ, end) {
        // A fresh mount: nothing cached, so these reads reach the card.
        let size = large.info(end)?.size;
        let seed = boots - 1;
        let started = sys::clock();
        let mut want = vec![0; CHUNK];
        for offset in (0..size).step_by(CHUNK) {
            let bytes = large.read(offset, CHUNK, end)?;
            fill(&mut want, offset, seed);
            if bytes != want { println!("rv-sd-fs: {LARGE} differs at {offset}"); return Err(FileError::Failed); }
        }
        println!("rv-sd-fs: {LARGE} from the last boot verified, {size} bytes: {} KiB/s PASS", kib_s(size, started));
    }
    directory.sync(end)?;
    Ok(())
}
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("client bootstrap");
    let report = boot.handle("report").expect("client report");
    let status = match run(&boot) {
        Ok(()) => { println!("rv-sd-fs: client PASS"); 0 }
        Err(e) => { println!("rv-sd-fs: client {e:?}"); 1 }
    };
    let _ = sys::channel_write(report, if status == 0 { b"PASS" } else { b"FAIL" }, &[]);
    let _ = sys::close(report);
    status
}
