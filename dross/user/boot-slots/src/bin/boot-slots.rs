//! boot-slots: marks the A/B boot slot this boot came from successful, once the boot is good, as Android's boot control
//! HAL does, so the phone's bootloader stops counting the slot's retries down. It writes nothing itself: it asks the
//! storage owner, whose fenced access is the only way to the GPT (ufsd's `storage/boot-slot`, user/ufsd/src/phone.rs,
//! which marks only the slot it was told the bootloader booted and changes one attribute bit in both copies).
//!
//! ```text
//! service boot-slots @bootgood=bootgood @slotsview=boot-slot-view %slot=$qcom-slot
//! ```
//!
//! `@bootgood`: init's `send bootgood good` once the shell is up and the disk has been waited for. `@boot-slot-view`:
//! a broker view whose rules name `storage/boot-slot`. `%slot`: `a` or `b`. A service: after its answer it stays idle
//! until init asks it to stop, so init doesn't start it again; a restarted run waits for the word again (marking a
//! marked slot writes nothing).
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::{directory, schema},
    service::Service,
    sys,
};
dross_rt::main!(main);

const SERVICE: &str = "storage/boot-slot";
/// How long the storage owner is tried for: it may be starting, or restarting.
const CONNECT_MS: u64 = 30_000;

fn connect(view: Handle) -> Option<Handle> {
    let give_up = sys::after_ms(CONNECT_MS);
    loop {
        // SAFETY: the view is this process's; the client is forgotten below, so it stays open.
        let mut client = directory::Client::resumed(unsafe { OwnedHandle::from_raw(view) });
        let result = client.connect(SERVICE, schema::PROTOCOL_BOOT_SLOT, directory::ENDPOINT_RIGHTS, Deadline::from_now(Duration::from_secs(3)));
        core::mem::forget(client);
        match result {
            Ok(connection) => return Some(connection.endpoint.into_raw()),
            Err(e) if sys::clock() >= give_up => {
                println!("boot-slots: {SERVICE}: {e:?}");
                return None;
            }
            Err(_) => dross_rt::thread::sleep(Duration::from_millis(200)),
        }
    }
}

/// Asks the storage owner to mark `slot`; true once it has (or it already was).
fn mark(view: Handle, slot: u8) -> bool {
    let Some(channel) = connect(view) else { return false };
    let mut reply = [0u8; 32];
    let answer = sys::channel_write(channel, &[slot], &[]).and_then(|()| sys::channel_read(channel, &mut reply, &mut [], dross_rt::FOREVER));
    let _ = sys::close(channel);
    let field = |at: usize| u64::from_le_bytes(reply[at..at + 8].try_into().unwrap());
    match answer {
        Ok((32, _)) if field(0) == 0 => {
            let slot = slot as char;
            if field(24) == 0 {
                println!("boot-slots: slot {slot} already marked successful (attributes {:#018x})", field(16));
            } else {
                println!("boot-slots: slot {slot} marked successful (attributes {:#018x} -> {:#018x})", field(8), field(16));
            }
            true
        }
        Ok((32, _)) => {
            println!("boot-slots: slot {} not marked: the storage owner said {}", slot as char, field(0) as i64);
            false
        }
        other => {
            println!("boot-slots: slot {} not marked: {other:?}", slot as char);
            false
        }
    }
}

fn main(handle: Handle) -> i32 {
    let Ok(boot) = Bootstrap::read(handle) else { return 1 };
    let service = Service::from(&boot);
    let (Some(good), Some(view)) = (boot.handle("bootgood"), boot.handle("boot-slot-view")) else {
        println!("boot-slots: needs @bootgood and @boot-slot-view");
        return 1;
    };
    let slot = match boot.value("slot") {
        Some("a") => Some(b'a'),
        Some("b") => Some(b'b'),
        other => {
            println!("boot-slots: slot {other:?} unknown; nothing will be marked");
            None
        }
    };
    // Wait for the word or for init's stop, whichever comes first.
    let Ok(wake) = sys::notify_create() else { return 1 };
    let _ = sys::channel_bind(good, wake, 1);
    if let Some(stop) = service.stop_channel() {
        let _ = sys::channel_bind(stop, wake, 2);
    }
    let mut word = [0u8; 16];
    let mut marked = false;
    loop {
        if service.stop_requested() {
            return 0;
        }
        match sys::channel_read(good, &mut word, &mut [], 0) {
            Ok((n, _)) if &word[..n] == b"good" && !marked => {
                if let Some(slot) = slot {
                    marked = mark(view, slot);
                }
            }
            Ok(_) | Err(_) => {}
        }
        let _ = sys::notify_wait(wake, dross_rt::FOREVER);
    }
}
