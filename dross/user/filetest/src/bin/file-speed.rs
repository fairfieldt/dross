//! file-speed: one new file written through fsd and read back, each way timed: what a disk's driver gives a program
//! that saves and opens files. vaio/ide-dma-3.conf runs it on the VAIO's data disk with atad writing by DMA.
//!
//! Bootstrap:
//!   `files`            a directory on a writable mount (fsd's `@NAME=files`)
//!   `%name=PATH`       the file, below `files`: `file-speed.bin` by default. It must not be there; it is removed at
//!                      the end, whatever happened, and the file system synced.
//!   `%mib=N`           its size in MiB, 64 by default; the file system must have twice that free
//!   `@boot-log=system` adds how busy the processors were (the kernel's `SYSTEM_CPU_TIME`)
//!
//! Its lines carry no name of their own: the kernel's log puts `file-speed: ` before each.
//!
//! The file is written a MiB at a time from its start, every 512 bytes of it stamped with its offset and this run's
//! clock, so that bytes read from the wrong place or left from an earlier run don't pass, then synced: the write's
//! time ends when everything is on the disk. Then it is read back a MiB at a time and compared. fsd's cache (4 MiB
//! on 32-bit) holds at most the last few MiB written, so most of the read comes from the disk. Exits 0 only if
//! everything was written, read back the same and removed.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    println,
    protocol::filesystem::{Directory, File, open_flags::{CREATE, EXCLUSIVE, READ, WRITE}},
    sys,
};
dross_rt::main!(main);

const PIECE: usize = 1 << 20;
const STAMP: usize = 512;

fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(120))
}

/// The bytes at `offset` of the file this run writes: every 512 begin with their offset and the run's `tag`.
fn fill(piece: &mut [u8], offset: u64, tag: u64) {
    for (at, block) in piece.chunks_mut(STAMP).enumerate() {
        let here = offset + (at * STAMP) as u64;
        block[..8].copy_from_slice(&here.to_le_bytes());
        block[8..16].copy_from_slice(&tag.to_le_bytes());
        for (i, byte) in block[16..].iter_mut().enumerate() {
            let p = here + 16 + i as u64;
            *byte = (p ^ p >> 9 ^ p >> 17 ^ tag) as u8;
        }
    }
}

/// The time every processor has spent running something other than its idle loop, in ns; None without `system`.
fn cpu_busy(system: Option<Handle>) -> Option<u64> {
    let system = system?;
    let mut total = 0;
    for cpu in 0..64 {
        match sys::raw(dross_rt::abi::sys::SYSTEM_CPU_TIME, [system.0 as u64, cpu, 0, 0, 0, 0]) {
            Ok(value) => total += value,
            Err(dross_rt::Error::OutOfRange) => return Some(total),
            Err(_) => return None,
        }
    }
    None
}

/// A timed step: how long it took since `start`, the rate for `bytes`, and how busy the processors were.
fn timed(bytes: u64, start: u64, busy: Option<u64>, system: Option<Handle>) -> String {
    let took = sys::clock().saturating_sub(start).max(1);
    let busy = match (busy, cpu_busy(system)) {
        (Some(before), Some(after)) => format!(", processors {}% busy", (after - before) * 100 / took),
        _ => String::new(),
    };
    let micros = (took / 1000).max(1);
    format!("in {} ms: {} kB/s{busy}", micros / 1000, bytes * 1_000_000 / micros / 1000)
}

fn run(files: &mut Directory, mut file: File, name: &str, mib: u64, system: Option<Handle>) -> Result<(), String> {
    let bytes = mib << 20;
    let tag = sys::clock();
    let mut piece = vec![0u8; PIECE];
    let busy = cpu_busy(system);
    let start = sys::clock();
    for offset in (0..bytes).step_by(PIECE) {
        fill(&mut piece, offset, tag);
        file.write_all(offset, &piece, soon()).map_err(|error| format!("writing at {offset}: {error:?}"))?;
    }
    file.sync(soon()).map_err(|error| format!("syncing: {error:?}"))?;
    drop(file);
    println!("ok: {mib} MiB written and synced {}", timed(bytes, start, busy, system));
    let mut wanted = vec![0u8; PIECE];
    let busy = cpu_busy(system);
    let start = sys::clock();
    let mut file = files.open(name, READ, soon()).map_err(|error| format!("opening {name} to read: {error:?}"))?;
    for offset in (0..bytes).step_by(PIECE) {
        file.read_exact_at(offset, &mut piece, soon()).map_err(|error| format!("reading at {offset}: {error:?}"))?;
        fill(&mut wanted, offset, tag);
        if let Some(at) = piece.iter().zip(&wanted).position(|(read, wanted)| read != wanted) {
            let differ = piece.iter().zip(&wanted).filter(|(read, wanted)| read != wanted).count();
            let at = offset + at as u64;
            return Err(format!("byte {at} read back {:#04x}, written {:#04x}; {differ} of the MiB's bytes differ", piece[(at - offset) as usize], wanted[(at - offset) as usize]));
        }
    }
    println!("ok: {mib} MiB read back the same {}", timed(bytes, start, busy, system));
    Ok(())
}

fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let Some(mut files) = Directory::from_bootstrap(&b, "files") else {
        println!("failed: no `files` directory");
        return 1;
    };
    let name = b.value("name").unwrap_or("file-speed.bin");
    let mib = b.value_u64("mib").unwrap_or(64).max(1);
    let system = b.handle("system");
    match files.space("", soon()) {
        Ok(space) if space.free_bytes >= 2 * (mib << 20) => println!(
            "{name}, {mib} MiB, on a file system with {} MiB free of {}",
            space.free_bytes >> 20,
            space.total_bytes >> 20
        ),
        Ok(space) => {
            println!("failed: {} MiB free, less than twice the file's {mib} MiB: nothing written", space.free_bytes >> 20);
            return 1;
        }
        Err(error) => {
            println!("failed: the file system's space: {error:?}; nothing written");
            return 1;
        }
    }
    // Only the creator may remove the file, including on failure. A separate existence check could race
    // another create: never unlink a name after an exclusive open that failed.
    let file = match files.open(name, WRITE | CREATE | EXCLUSIVE, soon()) {
        Ok(file) => file,
        Err(error) => {
            println!("failed: creating {name}: {error:?}; nothing written or removed");
            return 1;
        }
    };
    let result = run(&mut files, file, name, mib, system);
    let removed = files.remove(name, soon()).and_then(|()| files.sync(soon()));
    let mut failed = false;
    if let Err(why) = result {
        println!("failed: {why}");
        failed = true;
    }
    match removed {
        Ok(()) => println!("{name} removed and the file system synced"),
        Err(error) => {
            println!("failed: removing {name} and syncing: {error:?}");
            failed = true;
        }
    }
    println!("{}", if failed { "failed" } else { "passed" });
    i32::from(failed)
}
