//! ramdiskd: a block device in memory. Bootstrap: `disk`, the channel its client (fsd, as `@CHANNEL=block`) asks on;
//! `%megabytes`, its size (default 64, at most 1024). It starts as zeros, so fsd's `%format=1` makes a filesystem on
//! it at every boot, and what is stored goes when the machine restarts. With `image` (a boot module holding a disk
//! image, `@module/NAME=image`) it is the image's size and starts as a copy of it instead: a prepared filesystem,
//! the same at every boot. For tests of what sits on a block device, and for a machine whose own disk has no driver
//! that writes yet.
//!
//! As an init `service`, a stopping run hands its disk and its window to the next run (Service::stopped), which serves
//! the client at once under a new generation: what was stored outlasts a restart, though not a crash or a reboot. A run
//! that starts without a handoff has a new disk (empty, or the image again) and a new window, so its client gets ESTALE
//! until it asks INFO.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, service::{Handoff, Reader, Service, Writer}, sys};
use dross_rt::abi::vm;
use dross_rt::protocol::block::{Server, WINDOW, Window};
use ramdiskd::RamDisk;
dross_rt::main!(main);

fn mapped(memory: Handle) -> Result<&'static mut [u8], Error> {
    let size = sys::mem_size(memory)?;
    let at = sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE)?;
    // SAFETY: a mapping of this program's own, kept for its life.
    Ok(unsafe { core::slice::from_raw_parts_mut(at as *mut u8, size as usize) })
}

/// A new disk: a copy of the bootstrap's `image` at its size, or `%megabytes` of zeros.
fn new_disk(boot: &Bootstrap) -> Result<Handle, Error> {
    let Some(image) = boot.handle("image") else {
        return sys::mem_create(boot.value_u64("megabytes").unwrap_or(64).clamp(1, 1024) << 20, 0);
    };
    let size = sys::mem_size(image)?;
    let disk = sys::mem_create(size, 0)?;
    let from = sys::vm_map(image, 0, size, 0, vm::READ)?;
    let to = sys::vm_map(disk, 0, size, 0, vm::READ | vm::WRITE)?;
    // SAFETY: two mappings of `size` bytes made here, which nothing else knows of yet.
    unsafe { core::ptr::copy_nonoverlapping(from as *const u8, to as *mut u8, size as usize) };
    sys::vm_unmap(from, size)?;
    sys::vm_unmap(to, size)?;
    Ok(disk)
}

/// The disk and window the last run left: its size, both handles, then the block server's handoff state (whether the
/// client held that window: `Server::handoff_state`).
fn adopt(handoff: &Handoff) -> Option<(Handle, Window, [u8; 8])> {
    let mut reader = Reader::new(handoff);
    let size = reader.u64()?;
    let (disk, window) = (reader.handle()?, reader.handle()?);
    let state = reader.u64()?.to_le_bytes();
    if !reader.done() || sys::mem_size(disk).ok()? != size {
        return None;
    }
    Some((disk, Window::adopt(window).ok()?, state))
}

fn run(boot: &Bootstrap, service: &Service, left: Option<Handoff>) -> Result<(), Error> {
    let channel = boot.handle("disk").ok_or(Error::BadHandle)?;
    let adopted = left.as_ref().and_then(adopt);
    if let (Some(left), None) = (&left, &adopted) {
        println!("ramdiskd: the last run's handoff is unusable; starting with a new disk");
        left.handles.iter().for_each(|&h| { let _ = sys::close(h); });
    }
    let handed_over = adopted.is_some();
    let (disk_memory, mut server) = match adopted {
        Some((disk, window, state)) => (disk, Server::resumed(window, service, &state)),
        None => (new_disk(boot)?, Server::new(Window::new(WINDOW)?, service)),
    };
    let bytes = mapped(disk_memory)?;
    // A run with nothing handed over has a new disk: GENERATION says so, so no client takes it for the last.
    if !handed_over && service.start() > 1 {
        server.disk_changed();
    }
    // After a crash: ESTALE unasked, for a client waiting on an answer the dead run never sent.
    server.announce(channel)?;
    println!("ramdiskd: run {}, generation {:#x}, {} MiB: {}", service.start(), server.generation(), bytes.len() >> 20,
        if handed_over { "the last run's disk and window" } else { "a new disk and window" });
    let size = bytes.len() as u64;
    server.serve(&mut RamDisk { bytes }, channel, service)?;
    // Nothing is in flight between requests: hand the disk and the window to the next run.
    let mut writer = Writer::default();
    writer.u64(size).handle(disk_memory).handle(server.window().memory).u64(u64::from_le_bytes(server.handoff_state()));
    match service.stopped(&writer.bytes, &writer.handles) {
        Ok(()) => println!("ramdiskd: run {} stopped; the disk goes to the next run", service.start()),
        Err(error) => println!("ramdiskd: run {} stopped without a handoff ({error:?}); the disk is lost", service.start()),
    }
    Ok(())
}

fn main(bootstrap: Handle) -> i32 {
    let boot = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let mut service = Service::from(&boot);
    let left = service.handoff();
    match run(&boot, &service, left) {
        Ok(()) => 0,
        Err(error) => {
            println!("ramdiskd: ended {error:?}");
            1
        }
    }
}
