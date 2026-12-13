//! radeond-check: the window server's part in radeond's QEMU test (test-qemu.py). It acquires the surface, draws a
//! known pattern and presents it; restarts radeond through init (the lease carries over: PRESENT goes on); kills it
//! (the lease ends: a LEASE_ENDED notice, then a new ACQUIRE finds the pattern still in the surface). After each
//! step a `radeond-check: shown` line asks for a screendump, which the test compares with the pattern, and the
//! check waits five seconds for it.
//!
//! With `@cursor`, it is also the window server moving the hardware cursor: no cursor before the first frame; an arrow,
//! then a shape half off the screen's top left corner, then a burst of moves of which only the last counts; the cursor
//! staying where it was across the restart and the crash; and none once the display is released. Each `shown` line says
//! where the cursor's 64x64 image should be (`cursor at X,Y`) or that there is none.
//!
//! `native-check radeond-check 0 @scanout=scanout @cursor=cursor @ctl=initctl %width=W %height=H`, with `channel ctl`
//! and `initctl ctl` before it.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::vm;
use dross_rt::initctl::{CONNECT, Op, REPLY_BYTES, REQUEST, REQUEST_BYTES, Record};
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::Duration, println, sys, thread};
use oscar_desktop::server::cursor_image;
use oscar_scanout as scanout;

dross_rt::main!(main);

/// The pattern test-qemu.py expects, xRGB: x in red, y in green, which 256-pixel tile in blue.
fn pattern(x: u32, y: u32) -> u32 {
    (x & 0xff) << 16 | (y & 0xff) << 8 | ((x >> 8) * 32 + (y >> 8) * 16) & 0xff
}

/// A surface: its pixels, mapped, its size and pitch, and what its pixels are.
struct Surface {
    pixels: *mut u8,
    width: u32,
    height: u32,
    pitch: u32,
    format: scanout::Format,
}
impl Surface {
    /// The pattern's pixel at (x, y) in this surface's format.
    fn expected(&self, x: u32, y: u32) -> u32 {
        self.format.encode(pattern(x, y))
    }
    fn at(&self, x: u32, y: u32) -> usize {
        (y * self.pitch + x) as usize
    }
    /// # Safety
    /// (x, y) is inside the surface.
    unsafe fn write(&self, x: u32, y: u32, pixel: u32) {
        // SAFETY: the surface is mapped for pitch x height pixels of its format.
        unsafe {
            match self.format {
                scanout::Format::Xrgb8888 => (self.pixels as *mut u32).add(self.at(x, y)).write_volatile(pixel),
                scanout::Format::Rgb565 => (self.pixels as *mut u16).add(self.at(x, y)).write_volatile(pixel as u16),
            }
        }
    }
    /// # Safety
    /// As `write`.
    unsafe fn read(&self, x: u32, y: u32) -> u32 {
        // SAFETY: as `write`.
        unsafe {
            match self.format {
                scanout::Format::Xrgb8888 => (self.pixels as *const u32).add(self.at(x, y)).read_volatile(),
                scanout::Format::Rgb565 => (self.pixels as *const u16).add(self.at(x, y)).read_volatile() as u32,
            }
        }
    }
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
    let format = scanout::Format::from_flags(word(36)).expect("ACQUIRE: a format this check knows");
    assert!(pitch >= width && pitch as u64 * height as u64 * format.bytes() as u64 <= bytes,
            "ACQUIRE: {width}x{height}, pitch {pitch}, {bytes} bytes");
    let address = sys::vm_map(handles[0], 0, bytes, 0, vm::READ | vm::WRITE).expect("map the surface");
    Surface { pixels: address as *mut u8, width, height, pitch, format }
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

/// Moves the cursor: `shape`'s hot spot to (x, y). Returns where the image's top left corner goes.
fn point(cursor: Handle, shape: u32, x: i32, y: i32) -> (i32, i32) {
    sys::channel_write(cursor, &scanout::cursor::encode(shape, x, y), &[]).expect("cursor message");
    let mut image = alloc::vec![0u32; 64 * 64];
    let (hot_x, hot_y) = cursor_image(shape, 64, &mut image);
    (x - hot_x, y - hot_y)
}

/// The cursor's part of a `shown` line: where its image is, after a moment for radeond to move it.
fn at((x, y): (i32, i32)) -> alloc::string::String {
    thread::sleep(Duration::from_millis(200));
    alloc::format!("cursor at {x},{y}")
}

/// Draws the pattern again, as a frame would. QEMU redraws only 63 of the 64 lines a moved cursor left
/// (hw/display/ati.c, `ati_cursor_invalidate`), so a line where it drew the cursor between two moves stays until the
/// memory under it is written; on the machine the CRTC draws the cursor afresh each frame.
fn draw(surface: &Surface) {
    for y in 0..surface.height {
        for x in 0..surface.width {
            // SAFETY: (x, y) is inside the surface.
            unsafe { surface.write(x, y, surface.expected(x, y)) };
        }
    }
}

fn release(channel: Handle) {
    send(channel, scanout::RELEASE, 0);
    let (mut reply, mut handles) = ([0u8; 48], [Handle(0); 1]);
    let (n, _) = receive(channel, &mut reply, &mut handles);
    assert!(n == 8 && i64::from_le_bytes(reply[..8].try_into().unwrap()) == 0, "RELEASE");
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("radeond-check bootstrap");
    let channel = b.handle("scanout").expect("scanout channel");
    let cursor = b.handle("cursor");
    let size = (b.value_u64("width").expect("%width") as u32, b.value_u64("height").expect("%height") as u32);

    let surface = acquire(channel);
    assert_eq!((surface.width, surface.height), size, "the surface's size");
    draw(&surface);
    let frame = present(channel);
    println!("radeond-check: drew the pattern on {}x{}, pitch {}, {} bits, frame {frame}", surface.width, surface.height,
             surface.pitch, surface.format.bytes() * 8);
    shown("the pattern, no cursor");

    // Where the cursor is from here, for the `shown` lines: none without the channel.
    let mut placed = alloc::string::String::from("no cursor");
    if let Some(cursor) = cursor {
        // The arrow, whose hot spot is its tip.
        let arrow = at(point(cursor, 0, 200, 100));
        draw(&surface);
        shown(&alloc::format!("the pattern, {arrow}"));
        // The east-west arrows, centred on their hot spot, a few pixels from the top left corner: half off the screen.
        let corner = point(cursor, 1, 3, 2);
        assert!(corner.0 < 0 && corner.1 < 0, "the shape's image starts off the screen");
        let corner = at(corner);
        draw(&surface);
        shown(&alloc::format!("the pattern, {corner}"));
        // A burst of moves, as a fast pointer sends them: the last is where it ends up. A full channel drops a move, as
        // the window server's does; the last is sent again once the burst has drained.
        for step in 0..200 {
            let _ = sys::channel_write(cursor, &scanout::cursor::encode(step % 7, step as i32 * 5, step as i32 * 2), &[]);
        }
        thread::sleep(Duration::from_millis(100));
        placed = at(point(cursor, 0, 1000, 500));
        draw(&surface);
        shown(&alloc::format!("the pattern, {placed}"));
    }

    initctl(&b, Op::Restart);
    let resumed = present(channel);
    assert_eq!(resumed, frame + 1, "PRESENT after a restart");
    println!("radeond-check: the lease carried over the restart, frame {resumed}");
    shown(&alloc::format!("the pattern after a restart, {placed}"));

    initctl(&b, Op::Kill);
    let mut notice = [0u8; 48];
    let (n, _) = receive(channel, &mut notice, &mut [Handle(0); 1]);
    assert_eq!(&notice[..n], &scanout::LEASE_ENDED, "the notice after a crash");
    let surface = acquire(channel);
    assert_eq!((surface.width, surface.height), size, "the surface's size after a crash");
    let changed = (0..surface.height)
        .flat_map(|y| (0..surface.width).map(move |x| (x, y)))
        // SAFETY: as above, for the surface acquired again.
        .filter(|&(x, y)| unsafe { surface.read(x, y) } != surface.expected(x, y))
        .count();
    assert_eq!(changed, 0, "pixels changed by the crash and restart");
    let frame = present(channel);
    println!("radeond-check: after a crash, the lease ended and a new one holds the same pattern, frame {frame}");
    shown(&alloc::format!("the pattern after a crash, {placed}"));

    // Released, the display shows no cursor.
    release(channel);
    shown("the pattern after a release, no cursor");
    println!("radeond-check: passed");
    0
}
