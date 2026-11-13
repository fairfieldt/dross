// SPDX-License-Identifier: GPL-2.0-or-later
//! Exercises the microphone services as programs see them. `view` reaches
//! `microphone` and `microphone/state`; `denied` is an ordinary program's view
//! without microphone reach. Captures `%ms` (default 1500), prints levels, and
//! checks the indicator state before, during and after. No audio is kept.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use apple_aop::{audio, level};
use audiod::capture::{self, client};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::{directory, schema::PROTOCOL_MICROPHONE},
    sys,
};
dross_rt::main!(main);

fn soon() -> u64 {
    sys::after_ms(1000)
}
fn connect(view: &mut directory::Client, name: &str) -> Result<OwnedHandle, String> {
    view.connect(name, PROTOCOL_MICROPHONE, directory::ENDPOINT_RIGHTS, Deadline::from_now(Duration::from_secs(5)))
        .map(|c| c.endpoint)
        .map_err(|e| alloc::format!("{name}: {e:?}"))
}
fn run(b: &Bootstrap) -> Result<(), String> {
    let take = |name: &str| b.handle(name).map(|h| directory::Client::new(unsafe { OwnedHandle::from_raw(h) })).ok_or(alloc::format!("no {name} view"));
    let mut view = take("view")?;
    // The owner registers once the AOP is up: wait for it.
    let until = sys::after_ms(30_000);
    let state = loop {
        match connect(&mut view, "microphone/state") {
            Ok(endpoint) => break endpoint,
            Err(error) if sys::clock() >= until => return Err(error),
            Err(error) if view.is_retired() => return Err(error),
            Err(_) => dross_rt::thread::sleep(Duration::from_millis(250)),
        }
    };
    let mic = connect(&mut view, "microphone")?;
    let (state, mic): (Handle, Handle) = (state.as_handle().as_raw(), mic.as_handle().as_raw());
    if let Ok(mut denied) = take("denied") {
        match connect(&mut denied, "microphone") {
            Err(_) => println!("mic-check: a view without microphone reach is refused"),
            Ok(_) => return Err(String::from("a view without microphone reach connected")),
        }
    }
    if client::start(state, soon()).is_ok() || client::read(state, 16, soon()).is_ok() {
        return Err(String::from("the state endpoint accepted a capture request"));
    }
    println!("mic-check: the state endpoint refuses capture requests");
    let count = |when: &str, want: u16| match client::state(state, soon()) {
        Ok(n) if n == want => Ok(()),
        other => Err(alloc::format!("state {when}: {other:?}, expected {want}")),
    };
    count("before", 0)?;
    client::start(mic, soon()).map_err(|e| alloc::format!("start: {e:?}"))?;
    count("during", 1)?;
    let ms = b.value_u64("ms").unwrap_or(1500).min(5000);
    let frames = ms * audio::RATE as u64 / 1000;
    let mut meter = level::Meter::new();
    let (start, until) = (sys::clock(), sys::after_ms(ms + 2000));
    let mut dropped = 0u32;
    while meter.frames() < frames {
        if sys::clock() >= until {
            let _ = client::stop(mic, soon());
            return Err(alloc::format!("{} of {frames} frames arrived", meter.frames()));
        }
        let (reply, mut samples) = client::read(mic, capture::MAX_READ_FRAMES, soon()).map_err(|e| alloc::format!("read: {e:?}"))?;
        if reply.channels as usize != audio::CHANNELS || reply.rate != audio::RATE {
            return Err(alloc::format!("format {} channels at {} Hz", reply.channels, reply.rate));
        }
        dropped += reply.dropped as u32;
        meter.add_s16(&samples);
        samples.fill(0);
        if reply.frames == 0 {
            dross_rt::thread::sleep(Duration::from_millis(10));
        }
    }
    let elapsed = (sys::clock() - start) / 1_000_000;
    client::stop(mic, soon()).map_err(|e| alloc::format!("stop: {e:?}"))?;
    count("after", 0)?;
    println!("mic-check: {} frames in {elapsed} ms through the service, {dropped} dropped, {} exactly zero", meter.frames(), meter.zeros);
    for c in 0..audio::CHANNELS {
        let s = meter.channel(c);
        let mut line = String::new();
        for (hz, db) in level::BANDS.iter().zip(s.bands_db) {
            line.push_str(&alloc::format!(" {hz}:{db:.0}"));
        }
        println!("mic-check {c}: rms {:.1} dBFS, peak {:.1} dBFS; dBFS at Hz{line}", s.rms_db, s.peak_db);
    }
    if meter.zeros * 2 > meter.frames() * audio::CHANNELS as u64 {
        return Err(String::from("mostly silence: nothing was captured"));
    }
    Ok(())
}
fn main(handle: Handle) -> i32 {
    let b = Bootstrap::read(handle).expect("bootstrap");
    match run(&b) {
        Ok(()) => {
            println!("mic-check: PASS; state 0 before, 1 during, 0 after");
            0
        }
        Err(error) => {
            println!("mic-check: FAIL: {error}");
            1
        }
    }
}
