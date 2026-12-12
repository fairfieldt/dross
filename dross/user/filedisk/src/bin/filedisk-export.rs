//! filedisk-export: for filedisk's QEMU test only (test-qemu.py). A block server in front of the whole disk's
//! (ramdiskd's) that passes every request through unchanged, and that, on any message on `export`, writes the disk out
//! of one I/O port, QEMU's isa-debugcon, which puts it in a file on the host. It answers `done` on `exported` when the
//! last byte is out. So the host gets the disk as the guest left it, and checks byte by byte that only the file's
//! clusters changed: ramdiskd's disk is memory the host can't otherwise see.
//!
//! Every byte costs QEMU an exit (about 9 us under KVM), so only the sectors that differ from `original` (the image
//! ramdiskd started from, granted here too) go out; the host has that image. Every byte is hashed, so the host can tell
//! that what it puts together is the guest's disk: a sector this missed would change the hash.
//!
//! Bootstrap: `block` (the disk below), `disk` (served, to filedisk), `export`, `exported`, `port` (init's `ioport`
//! grant of the one port), `original`. The dump is `FILEDISK-DUMP SECTORS changed\n`; for each run of changed sectors
//! `@LBA COUNT\n` and their bytes; then `\nFILEDISK-END HASH\n`, HASH being FNV-1a (64-bit, hex) of all the disk's
//! bytes, which the log has too.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::abi::vm;
use dross_rt::port::Ports;
use dross_rt::protocol::block::{Device, Geometry, Server, WINDOW, Window};
use dross_rt::service::{Service, stop_message};
use dross_rt::{Error, FOREVER, Handle, bootstrap::Bootstrap, println, sys};
use filedisk::io::Lower as _;
use filedisk::lower::Lower;
use filedisk::{Refused, SECTOR};
dross_rt::main!(main);

struct Through(Lower);

impl Device for Through {
    fn geometry(&mut self) -> Result<Geometry, i64> {
        Ok(Geometry { block_size: SECTOR as u32, blocks: self.0.blocks() })
    }
    fn read(&mut self, lba: u64, window: &mut [u8]) -> i64 {
        self.0.read(lba, window).err().unwrap_or(0)
    }
    fn write(&mut self, lba: u64, window: &[u8]) -> i64 {
        self.0.write(lba, window).err().unwrap_or(0)
    }
    fn flush(&mut self) -> i64 {
        self.0.flush().err().unwrap_or(0)
    }
}

/// `bytes` out of the port, a page's worth per exit to QEMU under KVM.
fn out(port: &Ports, bytes: &[u8]) {
    // SAFETY: the port was granted and claimed; rep outsb reads `bytes` and nothing else. ESI can't be named as an
    // operand on 32-bit x86 (LLVM may keep its base pointer there), so the address goes in through another register.
    unsafe {
        core::arch::asm!("xchg esi, {at}", "rep outsb", "xchg esi, {at}", at = inout(reg) bytes.as_ptr() => _,
            inout("ecx") bytes.len() => _, in("dx") port.base(), options(nostack, preserves_flags, readonly));
    }
}

/// The disk's changed sectors out of the port; the hash of all of it and how many sectors changed.
fn dump(lower: &mut Lower, original: &[u8], port: &Ports) -> Result<(u64, u64), i64> {
    let sectors = lower.blocks();
    out(port, alloc::format!("FILEDISK-DUMP {sectors} changed\n").as_bytes());
    let mut buf = alloc::vec![0u8; 256 << 10];
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut changed = 0;
    let mut at = 0;
    while at < sectors {
        let count = (sectors - at).min((buf.len() / SECTOR) as u64) as usize;
        let chunk = &mut buf[..count * SECTOR];
        lower.read(at, chunk)?;
        for &byte in chunk.iter() {
            hash = (hash ^ byte as u64).wrapping_mul(0x0100_0000_01b3);
        }
        let base = at as usize * SECTOR;
        let differs = |i: usize| {
            let now = &chunk[i * SECTOR..(i + 1) * SECTOR];
            match original.get(base + i * SECTOR..base + (i + 1) * SECTOR) {
                Some(then) => now != then,
                None => now.iter().any(|&b| b != 0),
            }
        };
        let mut i = 0;
        while i < count {
            if !differs(i) {
                i += 1;
                continue;
            }
            let first = i;
            while i < count && differs(i) {
                i += 1;
            }
            out(port, alloc::format!("@{} {}\n", at + first as u64, i - first).as_bytes());
            out(port, &chunk[first * SECTOR..i * SECTOR]);
            changed += (i - first) as u64;
        }
        at += count as u64;
    }
    out(port, alloc::format!("\nFILEDISK-END {hash:016x}\n").as_bytes());
    Ok((hash, changed))
}

/// The image the disk started from, mapped to read.
fn mapped(memory: Handle) -> Result<&'static [u8], Error> {
    let size = sys::mem_size(memory)?;
    let at = sys::vm_map(memory, 0, size, 0, vm::READ)?;
    // SAFETY: a read-only mapping of this program's own, kept for its life; nothing writes the module.
    Ok(unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) })
}

fn run(boot: &Bootstrap, service: &Service) -> Result<(), Error> {
    let below = boot.handle("block").ok_or(Error::BadHandle)?;
    let channel = boot.handle("disk").ok_or(Error::BadHandle)?;
    let export = boot.handle("export").ok_or(Error::BadHandle)?;
    let exported = boot.handle("exported").ok_or(Error::BadHandle)?;
    let port = Ports::claim(boot.handle("port").ok_or(Error::BadHandle)?, 0xe9, 1)?;
    let original = mapped(boot.handle("original").ok_or(Error::BadHandle)?)?;
    let lower = match Lower::open(below) {
        Ok(lower) => lower,
        Err(refusal) => {
            println!("filedisk-export: no disk: {}", Refused::disk(refusal));
            return Err(Error::NotFound);
        }
    };
    println!("filedisk-export: run {}: passing {} sectors through; the disk goes out of port {:#x} when asked",
        service.start(), lower.blocks(), port.base());
    let mut through = Through(lower);
    let mut server = Server::new(Window::new(WINDOW)?, service);
    server.announce(channel)?;
    let stop = service.stop_channel();
    let wake = sys::notify_create()?;
    sys::channel_bind(channel, wake, 1)?;
    sys::channel_bind(export, wake, 3)?;
    if let Some(stop) = stop {
        sys::channel_bind(stop, wake, 2)?;
    }
    loop {
        if stop.is_some_and(stop_message) {
            return Ok(());
        }
        let mut order = [0u8; 16];
        if sys::channel_read(export, &mut order, &mut [], 0).is_ok() {
            let started = sys::clock();
            match dump(&mut through.0, original, &port) {
                Ok((hash, changed)) => {
                    println!("filedisk-export: dumped {} sectors ({changed} changed) in {} ms, fnv1a64 {hash:016x}",
                        through.0.blocks(), (sys::clock() - started) / 1_000_000);
                    sys::channel_write(exported, b"done", &[])?;
                }
                Err(status) => {
                    println!("filedisk-export: the dump FAILED: read error {status}");
                    sys::channel_write(exported, b"failed", &[])?;
                }
            }
            continue;
        }
        if !server.answer_next(&mut through, channel)? {
            sys::notify_wait(wake, FOREVER)?;
        }
    }
}

fn main(bootstrap: Handle) -> i32 {
    let boot = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let service = Service::from(&boot);
    match run(&boot, &service) {
        Ok(()) => 0,
        Err(error) => {
            println!("filedisk-export: ended {error:?}");
            1
        }
    }
}
