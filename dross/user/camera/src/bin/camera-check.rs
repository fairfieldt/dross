// SPDX-License-Identifier: GPL-2.0-or-later
//! Exercises the camera service through broker views. Exit 0 if every step behaves.
//! Bootstrap: `view`, a broker view with `camera:camera` and `camera/status:camera`; optional `denied`, a
//! view without `camera`, which must be refused. `%frames=N` (default 8), `%mode=N` (default 0).
//! `%save=NAME`, with `files:files` in the view, writes the last frame to that file as raw NV12.
//! Logs frame statistics, never frame content. A camera without controls (`SET_CONTROLS` answers `UNSUPPORTED` and
//! `CONTROLS` the defaults, as PROTOCOL.md allows) passes with its controls left as they were.
//! Run from an init `service` line with `%run-from-start=N`, it waits until init's Nth start of it, then checks once
//! and waits for good: on a shared machine, shipping it (`ship.py --restart camera-check`) is what runs the check.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::{Deadline, Duration}, owned::OwnedHandle, println,
    protocol::{directory, filesystem::{Directory, open_flags}, schema}, sys};
use oscar_camera::{Controls, Error, SERVICE, STATUS_SERVICE, client::Camera};
dross_rt::main!(main);

fn deadline() -> Deadline {
    Deadline::from_now(Duration::from_secs(10))
}

fn connect(broker: &mut directory::Client, name: &str, tries: usize) -> Option<Camera> {
    (0..tries).find_map(|_| match broker.connect(name, schema::PROTOCOL_CAMERA, directory::ENDPOINT_RIGHTS, deadline()) {
        Ok(connection) => Some(Camera::new(connection.endpoint)),
        Err(_) => {
            dross_rt::thread::sleep(Duration::from_millis(200));
            None
        }
    })
}

/// Writes one frame where the files service keeps this program's files, and says what was written.
fn save(broker: &mut directory::Client, name: &str, pixels: &[u8]) -> Result<(), &'static str> {
    let files = broker.connect("files", schema::PROTOCOL_FILES, directory::ENDPOINT_RIGHTS, deadline()).map_err(|_| "files connect")?;
    let mut files = Directory::new(files.endpoint).map_err(|_| "files")?;
    let mut file = files.open(name, open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE, deadline()).map_err(|_| "create the file")?;
    for (index, chunk) in pixels.chunks(1 << 20).enumerate() {
        file.write_all((index as u64) << 20, chunk, deadline()).map_err(|_| "write the file")?;
    }
    file.sync(deadline()).map_err(|_| "sync the file")?;
    drop(file);
    files.sync(deadline()).map_err(|_| "sync the directory")?;
    // FNV-1a, to compare with the copy taken off the machine.
    let sum = pixels.iter().fold(0xcbf2_9ce4_8422_2325u64, |sum, &byte| (sum ^ byte as u64).wrapping_mul(0x0000_0100_0000_01b3));
    println!("camera-check: saved {} bytes as {name}, FNV-1a {sum:016x}", pixels.len());
    Ok(())
}

fn run(b: &Bootstrap) -> Result<(), &'static str> {
    let view = b.handle("view").ok_or("no view")?;
    // SAFETY: the bootstrap's handles, used only here.
    let mut broker = directory::Client::resumed(unsafe { OwnedHandle::from_raw(view) });
    if let Some(denied) = b.handle("denied") {
        let mut other = directory::Client::resumed(unsafe { OwnedHandle::from_raw(denied) });
        let mut status = connect(&mut other, STATUS_SERVICE, 150).ok_or("status connect without authority")?;
        if connect(&mut other, SERVICE, 1).is_some() { return Err("a view without camera authority reached the camera"); }
        if status.start(0, deadline()).err() != Some(Error::Denied) { return Err("a status connection could start the camera"); }
        if status.describe(deadline()).err() != Some(Error::Denied) { return Err("a status connection could describe the camera"); }
        if status.set_controls(Controls::default(), deadline()).err() != Some(Error::Denied) {
            return Err("a status connection could change the camera's controls");
        }
        println!("camera-check: without authority: camera refused, status allowed");
    }
    let mut status = connect(&mut broker, STATUS_SERVICE, 150).ok_or("status connect")?;
    let mut camera = connect(&mut broker, SERVICE, 150).ok_or("connect")?;
    let before = status.status(deadline()).map_err(|_| "status")?;
    if before.streaming { return Err("streaming before start"); }
    let modes = camera.describe(deadline()).map_err(|_| "describe")?;
    for (index, mode) in modes.iter().enumerate() {
        println!("camera-check: mode {index}: {}x{} stride {} at {}.{:03} Hz", mode.width, mode.height, mode.stride,
            mode.millihertz / 1000, mode.millihertz % 1000);
    }
    // Controls belong to the camera: note them, change them during the stream, and put them back after.
    let original = camera.controls(deadline()).map_err(|_| "controls")?;
    println!("camera-check: controls {original:?}");
    let changed = Controls { low_light: !original.low_light, flicker_hz: if original.flicker_hz == 60 { 50 } else { 60 }, ..original };
    let index = b.value_u64("mode").unwrap_or(0) as u32;
    let count = b.value_u64("frames").unwrap_or(8).clamp(2, 600);
    if camera.frame(0, deadline()).err() != Some(Error::BadState) { return Err("a frame before start"); }
    let started = sys::clock();
    let stream = camera.start(index, deadline()).map_err(|_| "start")?;
    if !status.status(deadline()).map_err(|_| "status")?.streaming { return Err("not streaming after start"); }
    let mut second = connect(&mut broker, SERVICE, 5).ok_or("second connect")?;
    if second.start(index, deadline()).err() != Some(Error::Busy) { return Err("a second client could start"); }
    let (mut first, mut last, mut sequence) = (0, 0, 0);
    let mut adjustable = true;
    for number in 1..=count {
        let frame = camera.frame(2_000, deadline()).map_err(|_| "frame")?;
        if frame.sequence <= sequence { return Err("frame sequence did not advance"); }
        sequence = frame.sequence;
        if number == 1 { first = frame.timestamp; }
        last = frame.timestamp;
        let pixels = stream.pixels(&frame).ok_or("frame buffer")?;
        let (stride, width, height) = (stream.mode.stride as usize, stream.mode.width as usize, stream.mode.height as usize);
        let (mut sum, mut low, mut high, mut samples) = (0u64, 255u8, 0u8, 0u64);
        for row in (0..height).step_by(4) {
            for &value in pixels[row * stride..row * stride + width].iter().step_by(4) {
                sum += value as u64;
                low = low.min(value);
                high = high.max(value);
                samples += 1;
            }
        }
        if number == count && let Some(name) = b.value("save") {
            save(&mut broker, name, pixels)?;
        }
        if number == count / 2 {
            match camera.set_controls(changed, deadline()) {
                Ok(now) if now == changed => println!("camera-check: frame {number}: controls changed to {changed:?}"),
                Ok(_) => return Err("controls not as set"),
                // A camera without controls (PROTOCOL.md): they stay the defaults.
                Err(Error::Unsupported) if original == Controls::default() => {
                    adjustable = false;
                    println!("camera-check: frame {number}: the camera has no controls");
                }
                Err(_) => return Err("set controls while streaming"),
            }
        }
        if number <= 8 || number == count {
            println!("camera-check: frame {number}: sequence {} buffer {} luma mean {} min {low} max {high}", frame.sequence,
                frame.buffer, sum / samples);
        }
    }
    let rate = (count - 1) * 1_000_000_000_000 / (last - first).max(1);
    println!("camera-check: {count} frames of {}x{}, first after {} ms, {}.{:03} frames/s", stream.mode.width, stream.mode.height,
        (first.saturating_sub(started)) / 1_000_000, rate / 1000, rate % 1000);
    camera.stop(deadline()).map_err(|_| "stop")?;
    if !adjustable {
        if camera.controls(deadline()).map_err(|_| "controls")? != original { return Err("controls changed on a camera without them"); }
    } else {
        if camera.controls(deadline()).map_err(|_| "controls")? != changed { return Err("controls did not outlast the session"); }
        camera.set_controls(original, deadline()).map_err(|_| "restore controls")?;
    }
    let after = status.status(deadline()).map_err(|_| "status")?;
    if after.streaming { return Err("streaming after stop"); }
    if after.frames < before.frames + count { return Err("frame count did not advance"); }
    // A client that goes away without stopping must not leave the camera on.
    let abandoned = second.start(index, deadline()).map_err(|_| "second start")?;
    second.frame(2_000, deadline()).map_err(|_| "second frame")?;
    drop(abandoned);
    drop(second);
    let until = sys::after_ms(3_000);
    while status.status(deadline()).map_err(|_| "status")?.streaming {
        if sys::clock() >= until { return Err("camera stayed on after its client left"); }
        dross_rt::thread::sleep(Duration::from_millis(20));
    }
    println!("camera-check: camera off after its client left");
    Ok(())
}

/// Waits, doing nothing, until init asks it to stop.
fn idle(service: &dross_rt::service::Service) -> i32 {
    let pause = sys::notify_create().expect("notification");
    while !service.stop_requested() {
        let _ = sys::notify_wait(pause, sys::after_ms(1_000));
    }
    0
}

fn main(handle: Handle) -> i32 {
    let b = Bootstrap::read(handle).expect("camera-check bootstrap");
    let service = dross_rt::service::Service::from(&b);
    let from = b.value_u64("run-from-start").unwrap_or(1);
    if service.supervised() && service.start() < from {
        println!("camera-check: waiting; ship camera-check to run the check");
        return idle(&service);
    }
    let code = check(&b);
    if service.supervised() && from > 1 { idle(&service); }
    code
}

fn check(b: &Bootstrap) -> i32 {
    match run(b) {
        Ok(()) => {
            println!("camera-check: pass");
            0
        }
        Err(what) => {
            println!("camera-check: FAIL: {what}");
            1
        }
    }
}
