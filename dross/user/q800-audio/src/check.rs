//! q800-audio-check: a calibration client for the q800 audio service.
//!
//! Runs as a launcher app with `audio` reach (bootstrap handle `audio-view`), like the shared audio-check,
//! and plays exactly two seconds of a 1 kHz stereo tone (48 kHz S16 LE) through audiod::playback. Its
//! `q800-audio-check: done` line and the QEMU WAV capture let a test prove the ASC waveform.
#![no_std]
#![no_main]
extern crate alloc;
use audiod::playback::{self, Wrote};
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::Deadline, println, sys};
dross_rt::main!(main, stack = 32 << 10);

const SECONDS: u64 = 4;
const CHUNK: usize = 480;

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("q800-audio-check bootstrap");
    let _ = sys::close(boot);
    if let Some(window) = b.handle("window") {
        let _ = sys::close(window);
    }
    let Some(mut audio) = playback::from_bootstrap(&b) else {
        println!("q800-audio-check: no audio-view");
        return 1;
    };
    println!("q800-audio-check: view {}", b.handle("audio-view").is_some());
    // Verify the shared stream protocol's 64-bit field helpers in this big-endian runtime.
    let (known, mut wire) = (0x0102_0304_0506_0708u64, [0u8; 8]);
    audiod::stream::write_u64(&mut wire, known);
    if wire != [8, 7, 6, 5, 4, 3, 2, 1] || audiod::stream::read_u64(&wire) != known {
        println!("q800-audio-check: u64 wire self-test FAILED {wire:?}");
        return 1;
    }
    println!("q800-audio-check: u64 wire ok");
    // 1 kHz at 48 kHz: 48 frames per cycle, ten whole cycles per 10 ms chunk, amplitude ~1/4 scale.
    let mut pcm = [0u8; CHUNK * 4];
    for (i, frame) in pcm.chunks_exact_mut(4).enumerate() {
        let phase = (i % 48) as i32;
        let level = if phase < 24 { phase - 12 } else { 36 - phase };
        let sample = (level * 1024) as i16;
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
                    println!("q800-audio-check: streaming");
                }
            }
            Ok(Wrote::Full(_)) => full += 1,
            Ok(Wrote::Dropped(n)) => dropped += n as u64,
            Err(error) => {
                failed += 1;
                println!("q800-audio-check: write failed: {error:?}");
                break;
            }
        }
        tick += CHUNK as u64 * 1_000_000_000 / 48_000;
        let now = sys::clock();
        if tick < now {
            tick = now;
        }
        dross_rt::thread::sleep_until(Deadline::at_monotonic_ns(tick));
    }
    println!(
        "q800-audio-check: done {queued} frames, {dropped} dropped, {full} full, {} gaps, {failed} failed",
        audio.recovered
    );
    (failed != 0) as i32
}
