//! radeond-check: the window server's part in radeond's QEMU test (test-qemu.py). It acquires the surface, draws a
//! known pattern and presents it; restarts radeond through init (the lease carries over: PRESENT goes on); kills it
//! (the lease ends: a LEASE_ENDED notice, then a new ACQUIRE finds the pattern still in the surface). After each
//! step a `radeond-check: shown` line asks for a screendump, which the test compares with the pattern, and the
//! check waits five seconds for it.
//!
//! `native-check radeond-check 0 @scanout=scanout @ctl=initctl %width=W %height=H`, with `channel ctl` and
//! `initctl ctl` before it.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::vm;
use dross_rt::initctl::{CONNECT, Op, REPLY_BYTES, REQUEST, REQUEST_BYTES, Record};
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::Duration, println, sys, thread};
use oscar_scanout as scanout;

dross_rt::main!(main);

/// The pattern test-qemu.py expects, xRGB: x in red, y in green, which 256-pixel tile in blue.
fn pattern(x: u32, y: u32) -> u32 {
    (x & 0xff) << 16 | (y & 0xff) << 8 | ((x >> 8) * 32 + (y >> 8) * 16) & 0xff
}

/// A surface: its pixels, mapped, and its size and pitch.
struct Surface {
    pixels: *mut u32,
    width: u32,
    height: u32,
    pitch: u32,
}

fn send(channel: Handle, op: u32, argument: u32) {
    let mut request = [0u8; 8];
    request[..4].copy_from_slice(&op.to_le_bytes());
    request[4..].copy_from_slice(&argument.to_le_bytes());
    sys::channel_write(channel, &request, &[]).expect("scanout request");
}

fn receive(channel: Handle, reply: &mut [u8; 48], handles: &mut [Handle; 1]) -> (usize, usize) {
    sys::channel_read(channel, reply, handles, sys::after_ms(30_000)).expect("scanout reply")
}

fn acquire(channel: Handle) -> Surface {
    send(channel, scanout::ACQUIRE, scanout::ANY);
    let (mut reply, mut handles) = ([0u8; 48], [Handle(0); 1]);
    let (n, attached) = receive(channel, &mut reply, &mut handles);
    let status = i64::from_le_bytes(reply[..8].try_into().unwrap());
    assert!(n == 48 && attached == 1 && status == 0, "ACQUIRE: {n} bytes, {attached} handles, status {status}");
    let word = |at: usize| u32::from_le_bytes(reply[at..at + 4].try_into().unwrap());
    let bytes = u64::from_le_bytes(reply[40..].try_into().unwrap());
    let (width, height, pitch) = (word(12), word(16), word(20));
    assert!(pitch >= width && pitch as u64 * height as u64 * 4 <= bytes,
            "ACQUIRE: {width}x{height}, pitch {pitch}, {bytes} bytes");
    let address = sys::vm_map(handles[0], 0, bytes, 0, vm::READ | vm::WRITE).expect("map the surface");
    Surface { pixels: address as *mut u32, width, height, pitch }
}

fn present(channel: Handle) -> u32 {
    send(channel, scanout::PRESENT, 0);
    let (mut reply, mut handles) = ([0u8; 48], [Handle(0); 1]);
    let (n, _) = receive(channel, &mut reply, &mut handles);
    let status = i64::from_le_bytes(reply[..8].try_into().unwrap());
    assert!(n == 12 && status == 0, "PRESENT: {n} bytes, status {status}");
    u32::from_le_bytes(reply[8..12].try_into().unwrap())
}

/// Asks init to do `op` to radeond and waits for its last record.
fn initctl(b: &Bootstrap, op: Op) {
    let (client, server) = sys::channel_create().expect("initctl connection");
    let mut connect = [0; 8];
    connect[..4].copy_from_slice(CONNECT);
    connect[4..].copy_from_slice(&sys::process_self_id().to_le_bytes());
    sys::channel_write(b.handle("initctl").expect("init's control channel"), &connect, &[server]).expect("connect");
    let mut request = [0; REQUEST_BYTES];
    request[..4].copy_from_slice(REQUEST);
    request[4..8].copy_from_slice(&(op as u32).to_le_bytes());
    request[16..23].copy_from_slice(b"radeond");
    sys::channel_write(client, &request, &[]).expect("initctl request");
    let mut reply = [0; REPLY_BYTES];
    let (n, _) = sys::channel_read(client, &mut reply, &mut [], sys::after_ms(90_000)).expect("initctl reply");
    assert_eq!(&reply[..n], Record::done(0).encode(), "initctl {op:?}");
}

/// Says what is on the screen, and waits for test-qemu.py's screendump.
fn shown(what: &str) {
    println!("radeond-check: shown: {what}");
    thread::sleep(Duration::from_secs(5));
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("radeond-check bootstrap");
    let channel = b.handle("scanout").expect("scanout channel");
    let size = (b.value_u64("width").expect("%width") as u32, b.value_u64("height").expect("%height") as u32);

    let surface = acquire(channel);
    assert_eq!((surface.width, surface.height), size, "the surface's size");
    for y in 0..surface.height {
        for x in 0..surface.width {
            // SAFETY: (x, y) is inside the surface, which is mapped for pitch x height pixels.
            unsafe { surface.pixels.add((y * surface.pitch + x) as usize).write_volatile(pattern(x, y)) };
        }
    }
    let frame = present(channel);
    println!("radeond-check: drew the pattern on {}x{}, pitch {}, frame {frame}", surface.width, surface.height, surface.pitch);
    shown("the pattern");

    initctl(&b, Op::Restart);
    let resumed = present(channel);
    assert_eq!(resumed, frame + 1, "PRESENT after a restart");
    println!("radeond-check: the lease carried over the restart, frame {resumed}");
    shown("the pattern after a restart");

    initctl(&b, Op::Kill);
    let mut notice = [0u8; 48];
    let (n, _) = receive(channel, &mut notice, &mut [Handle(0); 1]);
    assert_eq!(&notice[..n], &scanout::LEASE_ENDED, "the notice after a crash");
    let surface = acquire(channel);
    assert_eq!((surface.width, surface.height), size, "the surface's size after a crash");
    let changed = (0..surface.height)
        .flat_map(|y| (0..surface.width).map(move |x| (x, y)))
        // SAFETY: as above, for the surface acquired again.
        .filter(|&(x, y)| unsafe { surface.pixels.add((y * surface.pitch + x) as usize).read_volatile() } != pattern(x, y))
        .count();
    assert_eq!(changed, 0, "pixels changed by the crash and restart");
    let frame = present(channel);
    println!("radeond-check: after a crash, the lease ended and a new one holds the same pattern, frame {frame}");
    shown("the pattern after a crash");
    println!("radeond-check: passed");
    0
}
