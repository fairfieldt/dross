//! block-relay: a block protocol provider (user/fsd/README.md, "Block channel") in front of another, run as an init
//! `service`, for VM tests of what a client does when its provider restarts (DRIVER-RESTART.md, "Clients reconnect").
//! It forwards each request from `@client` to `@upstream` through its own 1 MiB window, and answers GENERATION with
//! this run's generation (Service::generation), so every run is new to the client.
//!
//! `%mode=handover` leaves its window to the next run, which serves the client at once, as apple-usbd's disk does.
//! `%mode=fresh` keeps nothing of its own: the next run makes a new window and answers ESTALE to reads, writes and
//! flushes until the client asks for it with INFO, as a provider that can't hand its window over must. Either way the
//! window of the provider behind is handed on, as virtiod and usbd send theirs with the first INFO only. `%delay-ms=MS` holds
//! each write that long first, so a test's restart lands while writes are in flight. `%mode=refuse` is apple-ans's
//! restarted run: from the second run on it answers every request, INFO included, with ESTALE and touches nothing, so
//! its client's disk stays failed until the machine resets.
//! `@admin` and `%register=NAME` (instead of `@client`) register NAME as a block service on that broker admin
//! connection and serve the first client the broker hands over, as ufsd serves block/userdata on the phones: the
//! client's channel closes with each run, and the client connects again through its view.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::{rights, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, service::{Reader, Service, Writer}, sys};
dross_rt::main!(main);

const WINDOW: u64 = 1 << 20;
const ESTALE: i64 = -116;
const EINVAL: i64 = -22;

struct Upstream {
    channel: Handle,
    window: &'static mut [u8],
    block_size: u32,
    blocks: u64,
}

fn map(memory: Handle, size: u64) -> Option<&'static mut [u8]> {
    let at = sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE).ok()?;
    // SAFETY: a mapping that stays for the life of the program.
    Some(unsafe { core::slice::from_raw_parts_mut(at as *mut u8, size as usize) })
}

/// INFO to the provider behind, which sends its window only the first time: a later run brings the handle `kept`.
fn upstream(channel: Handle, kept: Option<Handle>) -> Option<(Upstream, Handle)> {
    let mut reply = [0u8; 20];
    let mut handles = [Handle(0); 1];
    sys::channel_write(channel, &[0], &[]).ok()?;
    let (n, nh) = sys::channel_read(channel, &mut reply, &mut handles, dross_rt::FOREVER).ok()?;
    if n != 20 || reply[..8] != [0; 8] {
        return None;
    }
    let memory = if nh == 1 { handles[0] } else { kept? };
    let size = sys::mem_size(memory).ok()?;
    Some((Upstream {
        channel,
        window: map(memory, size)?,
        block_size: u32::from_le_bytes(reply[8..12].try_into().unwrap()),
        blocks: u64::from_le_bytes(reply[12..20].try_into().unwrap()),
    }, memory))
}

fn forward(up: &mut Upstream, request: &[u8]) -> i64 {
    if sys::channel_write(up.channel, request, &[]).is_err() {
        return -5;
    }
    let mut reply = [0u8; 8];
    match sys::channel_read(up.channel, &mut reply, &mut [], dross_rt::FOREVER) {
        Ok((8, _)) => i64::from_le_bytes(reply),
        _ => -5,
    }
}

/// Registers `%register` on `@admin` (resumed: init keeps the connection across runs) and waits for the broker to hand
/// over the first client.
fn accept(boot: &Bootstrap) -> Option<Handle> {
    use dross_rt::{deadline::{Deadline, Duration}, owned::{self, Channel, OwnedHandle}, protocol::{directory, schema}};
    let (admin, name) = (boot.handle("admin")?, boot.value("register")?);
    // SAFETY: the bootstrap handed this process the handle; nothing else owns it.
    let mut directory = directory::Client::resumed(unsafe { OwnedHandle::from_raw(admin) });
    let (ours, theirs) = Channel::pair().ok()?;
    directory
        .register(name, schema::PROTOCOL_BLOCK, directory::ENDPOINT_RIGHTS, theirs.into_untyped(), Deadline::from_now(Duration::from_secs(10)))
        .inspect_err(|e| println!("block-relay: {name} not registered: {e:?}"))
        .ok()?;
    core::mem::forget(directory);
    let provider = ours.into_untyped();
    loop {
        let offer = directory::decode_offer(owned::receive(provider.as_handle(), Deadline::FOREVER).ok()?).ok()?;
        let Ok(reply) = directory::offer_reply(offer.id, 0) else { continue };
        if owned::try_send(provider.as_handle(), reply).is_ok() {
            println!("block-relay: a client connected to {name}");
            core::mem::forget(provider);
            return Some(offer.endpoint.into_raw());
        }
    }
}

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("block-relay bootstrap");
    let mut run = Service::from(&boot);
    let Some(up) = boot.handle("upstream") else {
        println!("block-relay: needs @upstream");
        return 1;
    };
    let brokered = boot.handle("client").is_none();
    let Some(client) = boot.handle("client").or_else(|| accept(&boot)) else {
        println!("block-relay: needs @client, or @admin and %register");
        return 1;
    };
    let handover = boot.value("mode") == Some("handover");
    if boot.value("mode") == Some("refuse") && run.start() > 1 {
        println!("block-relay: run {} refuses everything", run.start());
        let Ok(wake) = sys::notify_create() else { return 1 };
        let _ = sys::channel_bind(client, wake, 1);
        if let Some(stop) = run.stop_channel() {
            let _ = sys::channel_bind(stop, wake, 0);
        }
        let mut request = [0u8; 16];
        while !run.stop_requested() {
            while sys::channel_read(client, &mut request, &mut [], 0).is_ok() {
                let _ = sys::channel_write(client, &ESTALE.to_le_bytes(), &[]);
            }
            let _ = sys::notify_wait(wake, sys::after_ms(100));
        }
        return 0;
    }
    let delay = boot.value_u64("delay-ms").unwrap_or(0);
    // What the last run left, read through Reader (counted and typed where the runtime checks handoffs): whether it
    // handed its own window over, the window of the provider behind, then its own.
    let handoff = run.handoff();
    let mut reader = handoff.as_ref().map(Reader::new);
    let (kept_up, kept_own) = match reader.as_mut() {
        Some(reader) => {
            let own = reader.u64() == Some(1);
            let up = reader.handle();
            (up, if own { reader.handle() } else { None })
        }
        None => (None, None),
    };
    let Some((mut up, up_memory)) = upstream(up, kept_up) else {
        println!("block-relay: the provider behind gave no window");
        return 1;
    };
    let left = kept_own.filter(|_| handover);
    let (memory, informed) = match left {
        Some(memory) => (memory, true),
        None => match sys::mem_create(WINDOW, 0) {
            Ok(memory) => (memory, false),
            Err(error) => {
                println!("block-relay: window: {error:?}");
                return 1;
            }
        },
    };
    let Some(window) = map(memory, WINDOW) else { return 1 };
    // A client through the broker is a new connection every run: it gets the window with its INFO.
    let mut informed = informed && !brokered;
    let generation = run.generation(1);
    println!("block-relay: run {} ({}), generation {generation:#x}, {} window", run.start(),
        if handover { "handover" } else { "fresh" }, if left.is_some() { "the last run's" } else { "a new" });
    let Ok(wake) = sys::notify_create() else { return 1 };
    let _ = sys::channel_bind(client, wake, 1);
    if let Some(stop) = run.stop_channel() {
        let _ = sys::channel_bind(stop, wake, 0);
    }
    let mut request = [0u8; 16];
    let (mut served, mut refused) = (0u64, 0u64);
    loop {
        if run.stop_requested() {
            break;
        }
        let Ok((length, _)) = sys::channel_read(client, &mut request, &mut [], 0) else {
            let _ = sys::notify_wait(wake, sys::after_ms(100));
            continue;
        };
        let request = &request[..length];
        let status = match (request.len(), request.first()) {
            (1, Some(0)) => {
                let mut reply = [0u8; 20];
                reply[8..12].copy_from_slice(&up.block_size.to_le_bytes());
                reply[12..20].copy_from_slice(&up.blocks.to_le_bytes());
                // As usbd: the window goes only to a client that doesn't hold it.
                let copy = if informed { None } else { sys::dup(memory, rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER).ok() };
                let _ = sys::channel_write(client, &reply, copy.as_slice());
                informed = true;
                continue;
            }
            (1, Some(4)) => {
                let mut reply = [0u8; 16];
                reply[8..].copy_from_slice(&generation.to_le_bytes());
                let _ = sys::channel_write(client, &reply, &[]);
                continue;
            }
            _ if !informed => {
                refused += 1;
                ESTALE
            }
            (13, Some(&op @ (1 | 2))) => {
                let count = u32::from_le_bytes(request[9..13].try_into().unwrap()) as usize;
                let bytes = count * up.block_size as usize;
                if bytes > window.len() || bytes > up.window.len() {
                    EINVAL
                } else {
                    if op == 2 {
                        if delay > 0 {
                            dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(delay));
                        }
                        up.window[..bytes].copy_from_slice(&window[..bytes]);
                    }
                    let status = forward(&mut up, request);
                    if op == 1 && status == 0 {
                        window[..bytes].copy_from_slice(&up.window[..bytes]);
                    }
                    served += 1;
                    status
                }
            }
            (1, Some(3)) => forward(&mut up, request),
            _ => EINVAL,
        };
        let _ = sys::channel_write(client, &status.to_le_bytes(), &[]);
    }
    println!("block-relay: run {} stopping: served {served}, refused {refused}", run.start());
    // Moved, not copied: the provider behind sent its window without the right to duplicate it.
    let mut writer = Writer::default();
    writer.u64(handover as u64).handle(up_memory);
    if handover {
        writer.handle(memory);
    }
    if let Err(error) = run.stopped(&writer.bytes, &writer.handles) {
        println!("block-relay: no handoff ({error:?}); the next run starts cold");
    }
    0
}
