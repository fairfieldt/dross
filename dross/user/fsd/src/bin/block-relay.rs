//! block-relay: a block protocol provider (user/fsd/README.md, "Block channel") in front of another, run as an init
//! `service`, for VM tests of what a client does when its provider restarts (DRIVER-RESTART.md, "Clients reconnect").
//! It forwards each request from `@client` to `@upstream` through its own 1 MiB window, served by the shared block server
//! (dross_rt::protocol::block::Server), so GENERATION is this run's and every run is new to the client.
//!
//! `%mode=handover` leaves its window to the next run, which serves the client at once, as apple-usbd's disk does.
//! `%mode=fresh` keeps nothing of its own: the next run makes a new window and answers ESTALE to reads, writes and
//! flushes until the client asks for it with INFO, as a provider that can't hand its window over must. Either way the
//! window of the provider behind is handed on, as virtiod and usbd send theirs with the first INFO only. `%delay-ms=MS` holds
//! each write that long first, so a test's restart lands while writes are in flight. `%mode=refuse` is apple-ans's
//! restarted run: from the second run on it answers every request, INFO included, with ESTALE and touches nothing, so
//! its client's disk stays failed until the machine resets.
//! A `fail` message on the optional `@arm` channel makes subsequent device flushes fail with EIO.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::vm;
use dross_rt::{Handle, bootstrap::Bootstrap, println, protocol::block, service::{Reader, Service, Writer}, sys};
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

/// The provider behind, as the shared server's device: blocks copied between this run's window and its.
struct Relayed<'a> {
    up: &'a mut Upstream,
    delay: u64,
    served: u64,
    arm: Option<Handle>,
    fail_flush: bool,
}

impl Relayed<'_> {
    fn transfer(&mut self, op: u8, lba: u64, bytes: usize) -> i64 {
        if bytes > self.up.window.len() {
            return EINVAL;
        }
        let mut request = [0u8; 13];
        request[0] = op;
        request[1..9].copy_from_slice(&lba.to_le_bytes());
        request[9..].copy_from_slice(&((bytes / self.up.block_size as usize) as u32).to_le_bytes());
        self.served += 1;
        forward(self.up, &request)
    }
}

impl block::Device for Relayed<'_> {
    fn geometry(&mut self) -> Result<block::Geometry, i64> {
        Ok(block::Geometry { block_size: self.up.block_size, blocks: self.up.blocks })
    }
    fn read(&mut self, lba: u64, window: &mut [u8]) -> i64 {
        let status = self.transfer(block::READ, lba, window.len());
        if status == 0 {
            window.copy_from_slice(&self.up.window[..window.len()]);
        }
        status
    }
    fn write(&mut self, lba: u64, window: &[u8]) -> i64 {
        if window.len() > self.up.window.len() {
            return EINVAL;
        }
        if self.delay > 0 {
            dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(self.delay));
        }
        self.up.window[..window.len()].copy_from_slice(window);
        self.transfer(block::WRITE, lba, window.len())
    }
    fn flush(&mut self) -> i64 {
        self.fail_flush |= self.arm.is_some_and(|arm| {
            let mut command = [0; 4];
            sys::channel_read(arm, &mut command, &mut [], 0) == Ok((4, 0)) && &command == b"fail"
        });
        if self.fail_flush {
            println!("block-relay: refusing flush");
            return -5;
        }
        forward(self.up, &[block::FLUSH])
    }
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

/// Registers `name` (the block protocol) on the broker admin view `services`; the provider end its offers come on.
fn register(boot: &Bootstrap, name: &str) -> Option<dross_rt::owned::OwnedHandle> {
    use dross_rt::{deadline::{Deadline, Duration}, owned::OwnedHandle, protocol::{directory, schema}};
    let services = boot.handle("services")?;
    // Resumed: a restarted run registers again on the same view (DRIVER-RESTART.md, "Clients reconnect").
    // SAFETY: init gave this process the handle; nothing else owns it.
    let mut admin = directory::Client::resumed(unsafe { OwnedHandle::from_raw(services) });
    let (ours, theirs) = sys::channel_create().ok()?;
    // SAFETY: just made; this process alone holds it.
    let theirs = unsafe { OwnedHandle::from_raw(theirs) };
    match admin.register(name, schema::PROTOCOL_BLOCK, directory::ENDPOINT_RIGHTS, theirs,
        Deadline::from_now(Duration::from_secs(10))) {
        Ok(()) => {
            // The admin view stays open for as long as the registration does.
            core::mem::forget(admin);
            // SAFETY: just made; this process alone holds it.
            Some(unsafe { OwnedHandle::from_raw(ours) })
        }
        Err(error) => {
            println!("block-relay: register {name}: {error:?}");
            None
        }
    }
}

/// The next client the broker offers, accepted. None if this run is asked to stop first.
fn accept(provider: &dross_rt::owned::OwnedHandle, run: &Service) -> Option<Handle> {
    use dross_rt::{deadline::Deadline, owned, protocol::directory};
    loop {
        if run.stop_requested() {
            return None;
        }
        match owned::receive(provider.as_handle(), Deadline::from_now(dross_rt::deadline::Duration::from_millis(100))) {
            Ok(message) => {
                let Ok(offer) = directory::decode_offer(message) else { continue };
                if let Ok(reply) = directory::offer_reply(offer.id, 0) {
                    let _ = owned::try_send(provider.as_handle(), reply);
                }
                println!("block-relay: a client connected through the broker");
                return Some(offer.endpoint.into_raw());
            }
            Err(_) => {}
        }
    }
}

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("block-relay bootstrap");
    let mut run = Service::from(&boot);
    // `%register=NAME` serves through the broker instead, on the admin view `@x=services`: the client connects with
    // its view, and its channel dies with this run, as fsd's on the phone does with its disk's provider.
    let provider = boot.value("register").and_then(|name| register(&boot, name));
    if boot.value("register").is_some() && provider.is_none() {
        return 1;
    }
    let (Some(client), Some(up)) = (boot.handle("client").or_else(|| provider.as_ref().and_then(|p| accept(p, &run))),
        boot.handle("upstream")) else {
        println!("block-relay: needs @client (or %register and @services) and @upstream");
        return 1;
    };
    let mut client = client;
    let handover = boot.value("mode") == Some("handover");
    if boot.value("mode") == Some("refuse") && run.start() > 1 {
        println!("block-relay: run {} refuses everything", run.start());
        // As a block server's announce: a client may be waiting on an answer the dead run never sent.
        let _ = sys::channel_write(client, &ESTALE.to_le_bytes(), &[]);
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
    // Bit 0: the last run left its own window; bit 1: its client held that window (block::Server::handoff_state).
    let (kept_up, kept_own, held) = match reader.as_mut() {
        Some(reader) => {
            let flags = reader.u64().unwrap_or(0);
            let up = reader.handle();
            (up, if flags & 1 != 0 { reader.handle() } else { None }, flags & 2 != 0)
        }
        None => (None, None, false),
    };
    let Some((mut up, up_memory)) = upstream(up, kept_up) else {
        println!("block-relay: the provider behind gave no window");
        return 1;
    };
    let left = kept_own.filter(|_| handover);
    // The shared server's rules (dross_rt::protocol::block::Server), as every provider's: a window taken over is served
    // at once only if the client held it, and GENERATION and transfers answer ESTALE until it does.
    let window = match left {
        Some(memory) => block::Window::adopt(memory),
        None => block::Window::new(WINDOW as usize),
    };
    let window = match window {
        Ok(window) => window,
        Err(error) => {
            println!("block-relay: window: {error:?}");
            return 1;
        }
    };
    let mut server = match left {
        Some(_) => block::Server::resumed(window, &run, &block::handoff_state_of(held)),
        None => block::Server::new(window, &run),
    };
    println!("block-relay: run {} ({}), generation {:#x}, {} window", run.start(),
        if handover { "handover" } else { "fresh" }, server.generation(), if left.is_some() { "the last run's" } else { "a new" });
    let _ = server.announce(client);
    let Ok(wake) = sys::notify_create() else { return 1 };
    let _ = sys::channel_bind(client, wake, 1);
    if let Some(stop) = run.stop_channel() {
        let _ = sys::channel_bind(stop, wake, 0);
    }
    let mut device = Relayed { up: &mut up, delay, served: 0, arm: boot.handle("arm"), fail_flush: false };
    let mut request = [0u8; 16];
    let mut refused = 0u64;
    loop {
        if run.stop_requested() {
            break;
        }
        let (length, _) = match sys::channel_read(client, &mut request, &mut [], 0) {
            Ok(read) => read,
            // A broker client that has gone: the next one connects through the broker, and gets a window first.
            Err(dross_rt::Error::PeerClosed) if provider.is_some() => {
                let _ = sys::close(client);
                let Some(next) = provider.as_ref().and_then(|p| accept(p, &run)) else { break };
                client = next;
                let _ = sys::channel_bind(client, wake, 1);
                server.new_client();
                continue;
            }
            Err(_) => {
                let _ = sys::notify_wait(wake, sys::after_ms(100));
                continue;
            }
        };
        let request = &request[..length];
        if block::reset_nonce(request).is_some() {
            println!("block-relay: the client started again (RESET); its next INFO gets the window");
        }
        let answer = server.answer(&mut device, request);
        if answer.bytes()[..8] == block::ESTALE.to_le_bytes() {
            refused += 1;
        }
        let _ = server.send(client, answer);
    }
    let served = device.served;
    println!("block-relay: run {} stopping: served {served}, refused {refused}", run.start());
    // Moved, not copied: the provider behind sent its window without the right to duplicate it.
    let mut writer = Writer::default();
    let held = block::handoff_held(&server.handoff_state());
    writer.u64(handover as u64 | ((handover && held) as u64) << 1).handle(up_memory);
    if handover {
        writer.handle(server.window().memory);
    }
    if let Err(error) = run.stopped(&writer.bytes, &writer.handles) {
        println!("block-relay: no handoff ({error:?}); the next run starts cold");
    }
    0
}
