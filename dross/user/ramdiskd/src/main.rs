//! ramdiskd: a block device in memory. Bootstrap: `disk`, the channel its client (fsd, as `@CHANNEL=block`) asks on;
//! `%megabytes`, its size (default 64, at most 1024). It starts as zeros, so fsd's `%format=1` makes a filesystem on
//! it at every boot, and what is stored goes when the machine restarts. For tests of what sits on a block device,
//! and for a machine whose own disk has no driver that writes yet.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Error, FOREVER, Handle, abi::{rights, vm}, bootstrap::Bootstrap, println, sys};
use ramdiskd::{Reply, WINDOW, serve};
dross_rt::main!(main);

fn mapped(bytes: u64) -> Result<(Handle, &'static mut [u8]), Error> {
    let memory = sys::mem_create(bytes, 0)?;
    let at = sys::vm_map(memory, 0, bytes, 0, vm::READ | vm::WRITE)?;
    // SAFETY: a new mapping of this program's own, kept for its life; the window's other mapping is the client's,
    // which writes it only between its request and this program's reply.
    Ok((memory, unsafe { core::slice::from_raw_parts_mut(at as *mut u8, bytes as usize) }))
}

fn run(boot: &Bootstrap) -> Result<(), Error> {
    let channel = boot.handle("disk").ok_or(Error::BadHandle)?;
    let megabytes = boot.value_u64("megabytes").unwrap_or(64).clamp(1, 1024);
    let (_, disk) = mapped(megabytes << 20)?;
    let (window_memory, window) = mapped(WINDOW as u64)?;
    println!("ramdiskd: {megabytes} MiB in memory; nothing here outlasts a restart");
    let mut shared = false;
    let mut request = [0u8; 16];
    loop {
        let (length, _) = sys::channel_read(channel, &mut request, &mut [], FOREVER)?;
        // A new run of the client (fsd after a crash): answer RESET after what came before it, and send the window
        // again with its next INFO.
        if let Some(nonce) = dross_rt::protocol::block::reset_nonce(&request[..length]) {
            shared = false;
            sys::channel_write(channel, &dross_rt::protocol::block::reset_reply(nonce), &[])?;
            continue;
        }
        let reply = serve(disk, window, &request[..length]);
        let (bytes, n) = reply.encode();
        if matches!(reply, Reply::Info { .. }) && !shared {
            let theirs = sys::dup(window_memory, rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER)?;
            sys::channel_write(channel, &bytes[..n], &[theirs])?;
            shared = true;
        } else {
            sys::channel_write(channel, &bytes[..n], &[])?;
        }
    }
}

fn main(bootstrap: Handle) -> i32 {
    let boot = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let result = run(&boot);
    println!("ramdiskd: ended {result:?}");
    1
}
