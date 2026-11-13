//! A microphone for VMs: audiod's capture services (`microphone` and `microphone/state`) with a 1 kHz triangle
//! wave at a tenth of full scale on three channels, produced in real time while a session captures. Bootstrap:
//! `services`, a broker admin connection.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use audiod::capture::{RATE, server::Server};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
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
    let Ok(mut server) = Server::register(services, CHANNELS, false) else {
        println!("mic-fake: register failed");
        return 1;
    };
    println!("mic-fake: serving microphone and microphone/state");
    let mut started: Option<u64> = None;
    let mut frames = 0u64;
    let mut samples = Vec::new();
    loop {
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
