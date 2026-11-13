//! A microphone that's sometimes in use, for VMs: the capture service's `microphone/state` name on the broker
//! (`audiod::capture`, CAPTURE_STATE and CAPTURE_WATCH), with no microphone and no audio behind it. Bootstrap:
//! `services`, a broker admin connection; values `start-ms` and `for-ms`: a capture that starts that long after this
//! program does and lasts that long. Without `start-ms` nothing ever captures.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use audiod::capture::{CAPTURE_START, CAPTURE_STOP, Captures, Endpoint, Request};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::{self, Channel, OwnedHandle},
    println,
    protocol::{directory, schema::PROTOCOL_MICROPHONE},
    sys,
};
dross_rt::main!(main);

/// The pretend program's session.
const CAPTURER: u64 = 1;

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("microphone fake bootstrap");
    let _ = sys::close(boot);
    let Some(services) = b.handle("services") else {
        println!("tray-mic-fake: no services connection");
        return 1;
    };
    // SAFETY: the bootstrap's handle, used only here.
    let mut admin = directory::Client::new(unsafe { OwnedHandle::from_raw(services) });
    let Ok((provider, theirs)) = Channel::pair() else { return 1 };
    if admin
        .register("microphone/state", PROTOCOL_MICROPHONE, directory::ENDPOINT_RIGHTS, theirs.into_untyped(), Deadline::from_now(Duration::from_secs(10)))
        .is_err()
    {
        println!("tray-mic-fake: register failed");
        return 1;
    }
    // The admin connection stays open for as long as the service exists.
    core::mem::forget(admin);
    let provider = provider.into_untyped();
    let mut captures = Captures::new(3);
    let _ = captures.open(CAPTURER, Endpoint::Capture);
    let started = sys::clock();
    let window = b.value_u64("start-ms").map(|start| (start * 1_000_000, (start + b.value_u64("for-ms").unwrap_or(5000)) * 1_000_000));
    let mut capturing = false;
    let mut monitors: Vec<(u64, OwnedHandle)> = Vec::new();
    let mut next_key = CAPTURER + 1;
    println!("tray-mic-fake: serving microphone/state");
    loop {
        let now = sys::clock();
        let wanted = window.is_some_and(|(start, end)| (start..end).contains(&(now - started)));
        if wanted != capturing {
            capturing = wanted;
            let op = if capturing { CAPTURE_START } else { CAPTURE_STOP };
            let _ = captures.handle(CAPTURER, Request { op, id: 1, deadline: now + 1_000_000_000, value: 0 });
            println!("tray-mic-fake: {}", if capturing { "capturing" } else { "stopped" });
        }
        while let Ok(message) = owned::receive(provider.as_handle(), Deadline::IMMEDIATE) {
            let Ok(offer) = directory::decode_offer(message) else { continue };
            let status = if captures.open(next_key, Endpoint::Monitor).is_ok() {
                monitors.push((next_key, offer.endpoint));
                next_key += 1;
                0
            } else {
                dross_rt::protocol::schema::STATUS_UNAVAILABLE
            };
            if let Ok(reply) = directory::offer_reply(offer.id, status) {
                let _ = owned::try_send(provider.as_handle(), reply);
            }
        }
        let mut gone = Vec::new();
        for (key, endpoint) in &monitors {
            let raw = endpoint.as_handle().as_raw();
            let mut bytes = [0u8; 64];
            loop {
                match sys::channel_read(raw, &mut bytes, &mut [], 0) {
                    Ok((n, handles)) => {
                        let id = if n >= 16 { u64::from_le_bytes(bytes[8..16].try_into().unwrap()) } else { 0 };
                        let reply = match Request::check(&bytes[..n], handles, Endpoint::Monitor, now) {
                            Ok(request) => captures.handle(*key, request),
                            Err(error) => Some(captures.refuse(id, error)),
                        };
                        if let Some(reply) = reply {
                            let _ = sys::channel_write(raw, &reply, &[]);
                        }
                    }
                    Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => break,
                    Err(_) => {
                        gone.push(*key);
                        break;
                    }
                }
            }
        }
        for key in gone {
            captures.close(key);
            monitors.retain(|(other, _)| *other != key);
        }
        for (key, reply) in captures.watches(sys::clock()) {
            if let Some((_, endpoint)) = monitors.iter().find(|(other, _)| *other == key) {
                let _ = sys::channel_write(endpoint.as_handle().as_raw(), &reply, &[]);
            }
        }
        dross_rt::thread::sleep(Duration::from_millis(20));
    }
}
