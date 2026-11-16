//! audio-fake: a playback provider for VM tests of stream clients across its restart (aarch64/test-virtio.py
//! `audio-restart`). It registers the `audio` broker service on `@x=services` (audiod::factory) and serves audiod's
//! version 2 wire on each program's connection (STREAM_OPEN, then STREAM_WRITE on each stream), plays each stream's
//! queue at 48 kHz into nothing, and logs what each run received. Run it as an init `service`; `%start-ms=N` makes
//! each later run wait N ms before it registers, as a slow device reset would. Connections end with each run.
//!
//! The two ways a stream ends with its provider's run take turns, so one test sees both: an odd run's streams close
//! with it (the client sees PeerClosed); an even run hands its stream endpoints to the next run, which doesn't know
//! them and refuses their writes (NotFound), as a provider would whose new run can't take an old stream's state.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use audiod::factory::Registration;
use audiod::stream::{self as st, Endpoint, Mixer, Request};
use dross_abi::{Error, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, service::Service, sys};
dross_rt::main!(main);

const FACTORY_BIT: u64 = 1;
const STOP_BIT: u64 = 2;
const STREAM_BIT: u64 = 4;

struct Client {
    channel: Handle,
    /// The mixer's key, or None for a stream a previous run made, which this run refuses.
    key: Option<u64>,
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("audio-fake bootstrap");
    let Some(admin) = b.handle("services") else {
        println!("audio-fake: needs @x=services (a broker admin connection)");
        return 1;
    };
    let mut service = Service::from(&b);
    let run = service.start();
    let notify = sys::notify_create().expect("notification");
    if let Some(stop) = service.stop_channel() {
        sys::channel_bind(stop, notify, STOP_BIT).expect("bind stop");
    }
    let mut clients: Vec<Client> = Vec::new();
    if let Some(handoff) = service.handoff() {
        println!("audio-fake: run {run}: {} streams handed over, which this run doesn't know", handoff.handles.len());
        for channel in handoff.handles {
            let _ = sys::channel_bind(channel, notify, STREAM_BIT);
            clients.push(Client { channel, key: None });
        }
    }
    // `%start-ms`: a later run takes this long to come up, as a driver resetting its device would; requests wait.
    if run > 1
        && let Some(ms) = b.value_u64("start-ms")
    {
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(ms));
    }
    let registration = match Registration::register(admin, run > 1) {
        Ok(registration) => registration,
        Err(error) => {
            println!("audio-fake: run {run}: no registration: {error:?}");
            return 1;
        }
    };
    sys::channel_bind(registration.handle(), notify, FACTORY_BIT).expect("bind the registration");
    // Each program's connection, served as a factory.
    let mut factories: Vec<Handle> = Vec::new();
    println!("audio-fake: run {run} serving");
    let mut mixer = Mixer::new();
    let (mut next_key, mut frames, mut writes) = (1u64, 0u64, 0u64);
    let mut played = sys::clock();
    let mut report = played + 1_000_000_000;
    let mut scratch = alloc::vec![[0i32; 4]; 4800];
    loop {
        let _ = sys::notify_wait(notify, sys::after_ms(10));
        if service.stop_requested() {
            println!("audio-fake: run {run} stopping: {frames} frames in {writes} writes");
            if run % 2 == 0 {
                let handles: Vec<Handle> = clients.iter().map(|c| c.channel).collect();
                match service.stopped(b"audio-fake", &handles) {
                    Ok(()) => println!("audio-fake: run {run} handed {} streams to the next run", handles.len()),
                    Err(error) => println!("audio-fake: run {run} handoff failed: {error:?}"),
                }
            }
            return 0;
        }
        // Play what is queued, as a device would, so a client that writes ahead is held back.
        let now = sys::clock();
        let mut due = ((now - played) * 48 / 1_000_000) as usize;
        played += due as u64 * 1_000_000 / 48;
        while due > 0 {
            let n = due.min(scratch.len());
            mixer.mix(&mut scratch[..n]);
            due -= n;
        }
        // New connections, then new streams on each.
        for connection in registration.accept(16usize.saturating_sub(factories.len())) {
            let factory = connection.into_raw();
            let _ = sys::channel_bind(factory, notify, FACTORY_BIT);
            println!("audio-fake: run {run}: a program connected");
            factories.push(factory);
        }
        factories.retain(|&factory| serve_factory(factory, run, notify, &mut mixer, &mut clients, &mut next_key));
        // Writes on each stream.
        clients.retain(|client| {
            loop {
                let mut bytes = [0u8; 64];
                let mut handles = [Handle(0); 1];
                let (n, count) = match sys::channel_read(client.channel, &mut bytes, &mut handles, 0) {
                    Ok(read) => read,
                    Err(Error::ShouldWait | Error::TimedOut) => return true,
                    Err(_) => {
                        if let Some(key) = client.key {
                            mixer.close(key);
                            println!("audio-fake: run {run}: stream {key} closed");
                        }
                        let _ = sys::close(client.channel);
                        return false;
                    }
                };
                let id = if n >= 16 { u64::from_le_bytes(bytes[8..16].try_into().unwrap()) } else { 0 };
                let status = match (Request::check(&bytes[..n], count, Endpoint::Stream, sys::clock()), client.key) {
                    (Err(error), _) => error as i32,
                    (Ok(_), None) => Error::NotFound as i32,
                    (Ok(r), Some(key)) if r.op == st::STREAM_WRITE => {
                        match copy_in(handles[0], r.value as u64 * 4).and_then(|pcm| mixer.write(key, &pcm)) {
                            Ok(_) => {
                                frames += r.value as u64;
                                writes += 1;
                                0
                            }
                            Err(error) => error as i32,
                        }
                    }
                    (Ok(_), Some(_)) => 0,
                };
                for handle in &handles[..count] {
                    let _ = sys::close(*handle);
                }
                let queued = client.key.and_then(|key| mixer.queued(key)).unwrap_or(0) as u32;
                let _ = sys::channel_write(client.channel, &st::reply(id, status, queued, mixer.volume), &[]);
            }
        });
        if now >= report {
            report = now + 1_000_000_000;
            println!("audio-fake: run {run}: {frames} frames in {writes} writes, {} streams", mixer.streams());
        }
    }
}

/// Answers what one program asked on its connection. False once the program has gone.
fn serve_factory(factory: Handle, run: u64, notify: Handle, mixer: &mut Mixer, clients: &mut Vec<Client>, next_key: &mut u64) -> bool {
    let mut bytes = [0u8; 64];
    let mut handles = [Handle(0); 1];
    loop {
        let (n, count) = match sys::channel_read(factory, &mut bytes, &mut handles, 0) {
            Ok(read) => read,
            Err(Error::ShouldWait | Error::TimedOut) => return true,
            Err(_) => {
                let _ = sys::close(factory);
                return false;
            }
        };
        for handle in &handles[..count] {
            let _ = sys::close(*handle);
        }
        let id = if n >= 16 { u64::from_le_bytes(bytes[8..16].try_into().unwrap()) } else { 0 };
        let mut handed = Vec::new();
        let status = match Request::check(&bytes[..n], count, Endpoint::Factory, sys::clock()) {
            Ok(r) if r.op == st::STREAM_OPEN => match mixer.open(*next_key).and_then(|()| sys::channel_create()) {
                Ok((ours, theirs)) => {
                    let _ = sys::channel_bind(ours, notify, STREAM_BIT);
                    clients.push(Client { channel: ours, key: Some(*next_key) });
                    println!("audio-fake: run {run}: stream {next_key} opened");
                    *next_key += 1;
                    handed.push(theirs);
                    0
                }
                Err(error) => {
                    mixer.close(*next_key);
                    error as i32
                }
            },
            Ok(_) => 0,
            Err(error) => error as i32,
        };
        let _ = sys::channel_write(factory, &st::reply(id, status, 0, mixer.volume), &handed);
    }
}

fn copy_in(memory: Handle, bytes: u64) -> Result<Vec<u8>, Error> {
    let map_bytes = bytes.div_ceil(4096) * 4096;
    let at = sys::vm_map(memory, 0, map_bytes, 0, vm::READ)?;
    // SAFETY: the mapping is at least `bytes` long, and read once here.
    let pcm = unsafe { core::slice::from_raw_parts(at as *const u8, bytes as usize) }.to_vec();
    let _ = sys::vm_unmap(at, map_bytes);
    Ok(pcm)
}
