// SPDX-License-Identifier: GPL-2.0-only
//! Plays a quiet stream through the shared audio service and steps the system
//! volume: a -20 dBFS 750 Hz stereo tone, 3 s at level 100, 3 s at 46
//! (about -20 dB), 2 s muted, then CLOSE. Needs `audio` (stream) and
//! `control` endpoints. Logs only reply fields.
#![no_std]
#![no_main]
extern crate alloc;
use audiod::stream::{self as st, Request};
use dross_abi::vm;
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::Deadline, owned, sys};
dross_rt::main!(main);

const CHUNK: u32 = 4800;

fn call(channel: &owned::Channel, request: Request, memory: Option<owned::Memory>) -> Option<[i32; 4]> {
    let mut message = owned::Message::try_from_bytes(&request.encode()).ok()?;
    if let Some(m) = memory {
        message.try_push_handle(m.into_untyped()).ok()?;
    }
    channel.try_send(message).ok()?;
    let reply = channel.receive(Deadline::at_monotonic_ns(sys::clock() + 3_000_000_000)).ok()?;
    let b = reply.bytes();
    let w = |at: usize| i32::from_le_bytes(b[at..at + 4].try_into().unwrap());
    Some([w(4), w(16), w(20), w(24)])
}
fn chunk(phase: &mut usize) -> Option<owned::Memory> {
    let bytes = CHUNK as u64 * 4;
    // The service maps the page-rounded length, as the protocol requires.
    let memory = owned::Memory::create(bytes.div_ceil(4096) * 4096, vm::READ | vm::WRITE).ok()?;
    let map = memory.map(0, bytes.div_ceil(4096) * 4096, vm::READ | vm::WRITE).ok()?;
    let mut frames = [[0i32; 4]; 64];
    apple_audio::speaker::tone(&mut frames, 0.1);
    let ptr = map.as_mut_ptr()?;
    for i in 0..CHUNK as usize {
        let v = (frames[(*phase + i) % 64][0] >> 16) as i16;
        for (j, byte) in [v.to_le_bytes(), v.to_le_bytes()].concat().into_iter().enumerate() {
            unsafe { ptr.add(i * 4 + j).write_volatile(byte) };
        }
    }
    *phase = (*phase + CHUNK as usize) % 64;
    drop(map);
    Some(memory)
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("bootstrap");
    let (Some(audio), Some(control)) = (b.handle("audio"), b.handle("control")) else {
        dross_rt::println!("stream-test: needs audio and control endpoints");
        return 2;
    };
    // SAFETY: init moved both endpoints to this process alone.
    let (audio, control) = unsafe { (owned::Channel::from_raw(audio), owned::Channel::from_raw(control)) };
    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_secs(4));
    let mut id = 0u64;
    let mut request = |op: u32, value: u32, flag: u32| {
        id += 1;
        Request { op, id, deadline: sys::clock() + 1_500_000_000, value, flag }
    };
    let mut phase = 0usize;
    for (level, muted, seconds) in [(100u32, 0u32, 3u64), (46, 0, 3), (46, 1, 2)] {
        let set = call(&control, request(st::VOLUME_SET, level, muted), None);
        dross_rt::println!("stream-test: volume {level} muted={muted}: {set:?}");
        let until = sys::clock() + seconds * 1_000_000_000;
        let (mut written, mut waits) = (0u64, 0u64);
        while sys::clock() < until {
            match call(&audio, request(st::STREAM_WRITE, CHUNK, 0), chunk(&mut phase)) {
                Some([0, queued, ..]) => {
                    written += CHUNK as u64;
                    if queued as u32 > 3 * CHUNK {
                        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(50));
                    }
                }
                Some([s, ..]) if s == dross_abi::Error::ShouldWait as i32 => {
                    waits += 1;
                    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(50));
                }
                other => {
                    dross_rt::println!("stream-test: write failed {other:?}");
                    return 1;
                }
            }
        }
        dross_rt::println!("stream-test: {written} frames written at level {level} muted={muted}, {waits} full-queue waits");
    }
    let closed = call(&audio, request(st::CLOSE, 0, 0), None);
    dross_rt::println!("stream-test: closed {closed:?}");
    0
}
