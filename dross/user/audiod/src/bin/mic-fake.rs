//! A microphone for VMs: audiod's capture services (`microphone` and `microphone/state`) with a 1 kHz triangle
//! wave at a tenth of full scale on three channels, produced in real time while a session captures. Bootstrap:
//! `services`, a broker admin connection. As an init `service` it can be restarted: the capture services' channels
//! and every open endpoint go to the next run, as the real microphone owner hands them over.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use audiod::capture::{RATE, server::Server};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    println,
    service::{Reader, Service, Writer},
    sys,
};
dross_rt::main!(main);

const CHANNELS: usize = 3;
const PEAK: i32 = 3277;
/// One period of 1 kHz.
const PERIOD: u64 = RATE as u64 / 1000;

fn sample(frame: u64) -> i16 {
    let phase = (frame % PERIOD) as i32;
    let quarter = PERIOD as i32 / 4;
    // Up from zero, down through zero, back up.
    let position = if phase < quarter { phase } else if phase < 3 * quarter { 2 * quarter - phase } else { phase - 4 * quarter };
    (position * PEAK / quarter) as i16
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("microphone fake bootstrap");
    let _ = sys::close(boot);
    let Some(services) = b.handle("services") else {
        println!("mic-fake: no services connection");
        return 1;
    };
    let mut supervisor = Service::from(&b);
    let mut server = match supervisor.handoff() {
        Some(handoff) => {
            let mut r = Reader::new(&handoff);
            let (Some(stopped), Some(mut server)) = (r.u64(), Server::resume(&mut r, CHANNELS)) else {
                println!("mic-fake: the handoff could not be read");
                return 1;
            };
            server.captures.gap(sys::clock().saturating_sub(stopped) * RATE as u64 / 1_000_000_000);
            println!("mic-fake: carried over, {} capturing (start {})", server.captures.capturing(), supervisor.start());
            server
        }
        None => {
            let Ok(server) = Server::register(services, CHANNELS, supervisor.start() > 1) else {
                println!("mic-fake: register failed");
                return 1;
            };
            println!("mic-fake: serving microphone and microphone/state");
            server
        }
    };
    let mut started: Option<u64> = None;
    let mut frames = 0u64;
    let mut samples = Vec::new();
    loop {
        if supervisor.stop_requested() {
            let mut w = Writer::default();
            w.u64(sys::clock());
            server.hand_over(&mut w);
            let handed = supervisor.stopped(&w.bytes, &w.handles);
            println!("mic-fake: stopped for a restart: {handed:?}");
            // The handles went with the handoff.
            core::mem::forget(server);
            return 0;
        }
        server.poll();
        let capturing = server.captures.capturing() > 0;
        match (capturing, started) {
            (true, None) => {
                started = Some(sys::clock());
                frames = 0;
                println!("mic-fake: capturing");
            }
            (false, Some(_)) => {
                started = None;
                println!("mic-fake: stopped after {frames} frames");
            }
            _ => {}
        }
        if let Some(start) = started {
            // As many frames as real time has passed, at most a tenth of a second at once.
            let due = (sys::clock() - start) * RATE as u64 / 1_000_000_000;
            let count = due.saturating_sub(frames).min(RATE as u64 / 10);
            samples.clear();
            for frame in frames..frames + count {
                samples.extend([sample(frame); CHANNELS]);
            }
            server.captures.push(&samples);
            frames += count;
        }
        server.watches();
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(5));
    }
}
