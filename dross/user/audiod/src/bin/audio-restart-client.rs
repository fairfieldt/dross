//! A playback client that keeps playing short blocks on one init-wired channel while audiod restarts under it
//! (user/service-check/test-x86-vm.py). It never reconnects: init holds the channel's other end across audiod's runs,
//! so every request after a restart reaches the new run. Logs each failure and every 20th success; exits 0 if the
//! last `%tail` plays all succeeded.
#![no_std]
#![no_main]
extern crate alloc;
use audiod::{PLAY, Request};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);

const FRAMES: u32 = 4_800;

fn play(ch: Handle, id: u64) -> sys::Result<()> {
    let bytes = (FRAMES as u64 * 4).next_multiple_of(4096);
    let memory = sys::mem_create(bytes, 0)?;
    let request = Request { op: PLAY, id, deadline: sys::after_ms(1500), frames: FRAMES };
    sys::channel_write(ch, &request.encode(), &[memory]).inspect_err(|_| { let _ = sys::close(memory); })?;
    let mut reply = [0u8; 32];
    let mut handles = [Handle(0); 4];
    loop {
        let (n, nh) = sys::channel_read(ch, &mut reply, &mut handles, sys::after_ms(3000))?;
        for &h in &handles[..nh] { let _ = sys::close(h); }
        // A late answer from an earlier request: skip it.
        if n == 32 && u64::from_le_bytes(reply[8..16].try_into().unwrap()) != id { continue; }
        let status = i32::from_le_bytes(reply[4..8].try_into().unwrap());
        return if n == 32 && status == 0 { Ok(()) } else { Err(Error::from_status(status as i64).unwrap_or(Error::InvalidArgs)) };
    }
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("audio-restart-client bootstrap");
    let ch = b.handle("audio").expect("audio channel");
    let seconds = b.value_u64("seconds").unwrap_or(40);
    let tail = b.value_u64("tail").unwrap_or(20);
    let end = sys::after_ms(seconds * 1000);
    let (mut ok, mut failed, mut streak) = (0u64, 0u64, 0u64);
    let mut id = 100;
    while sys::clock() < end {
        id += 1;
        match play(ch, id) {
            Ok(()) => {
                ok += 1;
                streak += 1;
                if streak == 1 && failed > 0 { println!("audio-client: playing again after {failed} failed"); }
                if ok % 20 == 0 { println!("audio-client: {ok} played"); }
            }
            Err(error) => {
                failed += 1;
                streak = 0;
                println!("audio-client: play {id} failed: {error:?}");
                if error == Error::PeerClosed { break; }
                let _ = sys::notify_wait(sys::notify_create().unwrap(), sys::after_ms(100));
            }
        }
    }
    println!("audio-client: {ok} played, {failed} failed, the last {streak} in a row");
    if streak >= tail { 0 } else { 1 }
}
