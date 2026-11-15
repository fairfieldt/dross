//! audio-check: a program with the `audio` reach that plays a 1 kHz tone for `SECONDS` through the shared playback
//! client (audiod::playback), as an app does, for VM tests of a stream across its provider's restart
//! (aarch64/test-virtio.py `audio-restart`). The launcher starts it and gives it `audio` and `audio-view`. It writes
//! 10 ms at a time on the clock, and says how many frames were queued and dropped, how many gaps it came through,
//! and whether any write failed.
#![no_std]
#![no_main]
extern crate alloc;
use audiod::playback::{self, Wrote};
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::Deadline, println, sys};
dross_rt::main!(main);

const SECONDS: u64 = 30;
const CHUNK: usize = 480;

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("audio-check bootstrap");
    let _ = sys::close(boot);
    // No window: nothing to show.
    if let Some(window) = b.handle("window") {
        let _ = sys::close(window);
    }
    let Some(mut audio) = playback::from_bootstrap(&b) else {
        println!("audio-check: no audio given");
        return 1;
    };
    println!("audio-check: audio {}, audio-view {}", b.handle("audio").is_some(), b.handle("audio-view").is_some());
    // 1 kHz at 48 kHz is 48 frames a cycle: ten whole cycles a chunk.
    let mut pcm = [0u8; CHUNK * 4];
    for (i, frame) in pcm.chunks_exact_mut(4).enumerate() {
        let phase = (i % 48) as i32;
        let sample = (if phase < 24 { phase - 12 } else { 36 - phase } * 273) as i16;
        frame[..2].copy_from_slice(&sample.to_le_bytes());
        frame[2..].copy_from_slice(&sample.to_le_bytes());
    }
    let start = sys::clock();
    let end = start + SECONDS * 1_000_000_000;
    let mut tick = start;
    let (mut queued, mut dropped, mut full, mut failed) = (0u64, 0u64, 0u64, 0u64);
    let mut said = false;
    while sys::clock() < end {
        match audio.write(&pcm) {
            Ok(Wrote::Queued(_)) => {
                queued += CHUNK as u64;
                if !said && queued >= 48_000 {
                    said = true;
                    println!("audio-check: streaming");
                }
            }
            Ok(Wrote::Full(_)) => full += 1,
            Ok(Wrote::Dropped(n)) => dropped += n as u64,
            Err(error) => {
                failed += 1;
                println!("audio-check: write failed: {error:?}");
                break;
            }
        }
        tick += CHUNK as u64 * 1_000_000_000 / 48_000;
        let now = sys::clock();
        if tick < now {
            // Behind (an open waited): play on from now.
            tick = now;
        }
        dross_rt::thread::sleep_until(Deadline::at_monotonic_ns(tick));
    }
    println!(
        "audio-check: done: {queued} frames queued, {dropped} dropped, {full} full, {} gaps, {failed} failed",
        audio.recovered
    );
    (failed != 0) as i32
}
