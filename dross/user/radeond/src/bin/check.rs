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
//! With `@engine`, it is also the window server using the 2D engine (oscar-scanout's ENGINE): in the heap, a fill, a
//! copy between surfaces and copies within one that overlap themselves, each read back and compared with the same done
//! by the CPU; a fill past the heap's end refused; on the screen, a black rectangle filled and the top left tile copied
//! (`shown`: test-qemu.py expects them), and the time a 640x480 copy from the heap and a whole-screen fill take, beside
//! the CPU writing the same 640x480; and after the restart and the crash, the next run's engine at work.
//!
//! Where radeond lends staging memory (the PCI GART, on the machine: QEMU has none), the engine copying from it: a
//! 640x480 picture the CPU wrote there copied into the heap and onto the screen, read back and compared, and timed; then
//! a panel of the numbers for a camera to read (`panel`), and after the restart and the crash the next run's staging
//! memory at work.
//!
//! `native-check radeond-check 0 @scanout=scanout @cursor=cursor @engine=engine @ctl=initctl %width=W %height=H`, with
//! `channel ctl` and `initctl ctl` before it.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::vm;
use dross_rt::initctl::{self, CONNECT, REPLY_BYTES, REQUEST, REQUEST_BYTES, Record};
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::Duration, println, sys, thread};
use oscar_desktop::server::cursor_image;
use oscar_scanout as scanout;
use scanout::engine::{Area, Op, Target};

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

/// Asks init to do `op` to radeond (or, for the census, to the machine) and waits for its last record.
fn initctl(b: &Bootstrap, op: initctl::Op) {
    let (client, server) = sys::channel_create().expect("initctl connection");
    let mut connect = [0; 8];
    connect[..4].copy_from_slice(CONNECT);
    connect[4..].copy_from_slice(&sys::process_self_id().to_le_bytes());
    sys::channel_write(b.handle("initctl").expect("init's control channel"), &connect, &[server]).expect("connect");
    let mut request = [0; REQUEST_BYTES];
    request[..4].copy_from_slice(REQUEST);
    request[4..8].copy_from_slice(&(op as u32).to_le_bytes());
    if op != initctl::Op::Memory {
        request[16..23].copy_from_slice(b"radeond");
    }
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

/// The heap the engine lends, mapped, and the staging memory, if it lends that too; their pixels are the surface's.
struct Heap {
    pixels: *mut u8,
    heap: scanout::engine::Heap,
    format: scanout::Format,
    staging: Option<*mut u8>,
}

/// # Safety
/// Pixel `i` of `format`'s size from `base` is mapped.
unsafe fn put(base: *mut u8, format: scanout::Format, i: usize, pixel: u32) {
    // SAFETY: as the caller promises.
    unsafe {
        match format {
            scanout::Format::Xrgb8888 => (base as *mut u32).add(i).write_volatile(pixel),
            scanout::Format::Rgb565 => (base as *mut u16).add(i).write_volatile(pixel as u16),
        }
    }
}

/// # Safety
/// As `put`.
unsafe fn get(base: *mut u8, format: scanout::Format, i: usize) -> u32 {
    // SAFETY: as the caller promises.
    unsafe {
        match format {
            scanout::Format::Xrgb8888 => (base as *const u32).add(i).read_volatile(),
            scanout::Format::Rgb565 => (base as *const u16).add(i).read_volatile() as u32,
        }
    }
}

/// A picture for the staging memory, unlike the screen's: its red, green and blue are the pattern's green, blue, red.
fn turned(x: u32, y: u32) -> u32 {
    let p = pattern(x, y);
    (p & 0xffff) << 8 | p >> 16
}

/// How many of `area` of the surface differ from `expected(x, y)` (in the area's own coordinates).
fn differing(surface: &Surface, area: Area, expected: impl Fn(u32, u32) -> u32) -> usize {
    (0..area.h as u32).flat_map(|y| (0..area.w as u32).map(move |x| (x, y))).filter(|&(x, y)| {
        // SAFETY: the area is within the surface.
        let found = unsafe { surface.read(area.x as u32 + x, area.y as u32 + y) };
        found & 0xff_ffff != surface.format.encode(expected(x, y))
    }).count()
}

/// The engine copying from the staging memory: 640x480 of `turned` written there by the CPU, copied into the heap and
/// onto the screen's top left, each read back. Returns how many pixels were wrong in each, the copy's time onto the
/// screen (the fastest of three) and the CPU's time writing the staging memory, in nanoseconds.
fn staged(engine: Handle, heap: &Heap, surface: &Surface, staging: *mut u8) -> (usize, usize, u32, u64) {
    println!("radeond-check: gart: preparing staging pixels");
    let (width, height, pitch) = (640u32, 480u32, 640 * heap.format.bytes());
    assert!(pitch * height <= heap.heap.staging && pitch * height <= heap.heap.bytes, "room for 640x480");
    let start = sys::clock();
    for y in 0..height {
        for x in 0..width {
            // SAFETY: within the staging memory's mapping (asserted above).
            unsafe { put(staging, heap.format, (y * width + x) as usize, heap.format.encode(turned(x, y))) };
        }
    }
    let written = sys::clock() - start;
    // The engine reads it as a bus master: what the CPU wrote must be in memory, not only in its caches' view of it.
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    let from = Target::staging(0, pitch);
    let block = Block { offset: 0, pitch, width, height };
    println!("radeond-check: gart: requesting the copy into the heap");
    ran(engine, &[Op::Copy { from, at: (0, 0), to: block.target(), area: area(0, 0, width, height) }]);
    let expected: alloc::vec::Vec<u32> = (0..width * height).map(|i| heap.format.encode(turned(i % width, i / width))).collect();
    let in_heap = block.read(heap).iter().zip(&expected).filter(|(a, b)| *a & 0xff_ffff != **b).count();
    println!("radeond-check: gart: heap readback differed at {in_heap} pixels; requesting the scanout copies");
    let mut fastest = u32::MAX;
    for _ in 0..3 {
        let ns = ran(engine, &[Op::Copy { from, at: (0, 0), to: Target::SCANOUT, area: area(0, 0, width, height) }]);
        fastest = fastest.min(ns);
    }
    let on_screen = differing(surface, area(0, 0, width, height), turned);
    (in_heap, on_screen, fastest, written)
}

/// Digits 5 wide and 7 high, a row a byte (bit 4 the left).
const DIGITS: [[u8; 7]; 10] = [
    [0x0e, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0e],
    [0x04, 0x0c, 0x04, 0x04, 0x04, 0x04, 0x0e],
    [0x0e, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1f],
    [0x1f, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0e],
    [0x02, 0x06, 0x0a, 0x12, 0x1f, 0x02, 0x02],
    [0x1f, 0x10, 0x1e, 0x01, 0x01, 0x11, 0x0e],
    [0x06, 0x08, 0x10, 0x1e, 0x11, 0x11, 0x0e],
    [0x1f, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
    [0x0e, 0x11, 0x11, 0x0e, 0x11, 0x11, 0x0e],
    [0x0e, 0x11, 0x11, 0x0f, 0x01, 0x02, 0x0c],
];

fn fill(surface: &Surface, x: u32, y: u32, w: u32, h: u32, color: u32) {
    for row in y..(y + h).min(surface.height) {
        for column in x..(x + w).min(surface.width) {
            // SAFETY: clipped to the surface.
            unsafe { surface.write(column, row, surface.format.encode(color)) };
        }
    }
}

/// Numbers for a camera to read off the panel, on black at the right of the screen: a row each, a square of its colour
/// then the number in digits 42 pixels high.
fn panel(surface: &Surface, rows: &[(u32, u64)]) {
    const SCALE: u32 = 6;
    let left = surface.width.saturating_sub(560);
    fill(surface, left, 0, 560, 20 + rows.len() as u32 * 70, 0);
    for (i, &(color, value)) in rows.iter().enumerate() {
        let top = 20 + i as u32 * 70;
        fill(surface, left + 20, top, 42, 42, color);
        let text = alloc::format!("{value}");
        for (n, digit) in text.bytes().enumerate() {
            let glyph = DIGITS[(digit - b'0') as usize];
            let x = left + 90 + n as u32 * 6 * SCALE;
            for (dy, bits) in glyph.iter().enumerate() {
                for dx in 0..5 {
                    if bits >> (4 - dx) & 1 != 0 {
                        fill(surface, x + dx * SCALE, top + dy as u32 * SCALE, SCALE, SCALE, 0xffffff);
                    }
                }
            }
        }
    }
}

fn hello(engine: Handle) -> Heap {
    sys::channel_write(engine, &scanout::engine::HELLO.to_le_bytes(), &[]).expect("HELLO");
    let (mut reply, mut handles) = ([0u8; 64], [Handle(0); 2]);
    let (n, attached) = sys::channel_read(engine, &mut reply, &mut handles, sys::after_ms(30_000)).expect("HELLO reply");
    let heap = scanout::engine::Heap::decode(&reply[..n]).expect("HELLO's heap");
    assert_eq!(attached, if heap.staging == 0 { 1 } else { 2 }, "HELLO's memory");
    let format = match heap.pixel_bytes {
        4 => scanout::Format::Xrgb8888,
        2 => scanout::Format::Rgb565,
        other => panic!("the heap's pixels: {other} bytes"),
    };
    let address = sys::vm_map(handles[0], 0, heap.bytes as u64, 0, vm::READ | vm::WRITE).expect("map the heap");
    let staging = (heap.staging != 0).then(|| {
        sys::vm_map(handles[1], 0, heap.staging as u64, 0, vm::READ | vm::WRITE).expect("map the staging memory") as *mut u8
    });
    Heap { pixels: address as *mut u8, heap, format, staging }
}

/// Has the engine run `ops`, and says how it ended and how long the engine took.
fn run(engine: Handle, ops: &[Op]) -> scanout::engine::Done {
    sys::channel_write(engine, &scanout::engine::run_request(ops), &[]).expect("RUN");
    let mut reply = [0u8; 16];
    let (n, _) = sys::channel_read(engine, &mut reply, &mut [], sys::after_ms(30_000)).expect("RUN reply");
    scanout::engine::Done::decode(&reply[..n]).expect("RUN's answer")
}

fn ran(engine: Handle, ops: &[Op]) -> u32 {
    let done = run(engine, ops);
    assert!(done.status == 0 && done.done == ops.len() as u32, "RUN: {done:?}");
    done.ns
}

/// A surface in the heap, of the heap's pixels, as the CPU and the engine see it.
#[derive(Clone, Copy)]
struct Block {
    offset: u32,
    pitch: u32,
    width: u32,
    height: u32,
}
impl Block {
    fn target(self) -> Target {
        Target { offset: self.offset, pitch: self.pitch }
    }
    /// The pixel number of (x, y) in the heap.
    fn at(self, heap: &Heap, x: u32, y: u32) -> usize {
        ((self.offset + y * self.pitch) / heap.format.bytes() + x) as usize
    }
    fn read(self, heap: &Heap) -> alloc::vec::Vec<u32> {
        (0..self.height).flat_map(|y| (0..self.width).map(move |x| (x, y)))
            // SAFETY: within the block, which lies within the heap's mapping.
            .map(|(x, y)| unsafe { get(heap.pixels, heap.format, self.at(heap, x, y)) }).collect()
    }
    fn write(self, heap: &Heap, pixels: &[u32]) {
        for y in 0..self.height {
            for x in 0..self.width {
                // SAFETY: within the block.
                unsafe { put(heap.pixels, heap.format, self.at(heap, x, y), pixels[(y * self.width + x) as usize]) };
            }
        }
    }
}

fn area(x: u32, y: u32, w: u32, h: u32) -> Area {
    Area { x: x as u16, y: y as u16, w: w as u16, h: h as u16 }
}

/// What a copy within `pixels` (`width` a line) of `area` from `at` gives, done as if through a buffer.
fn copied(pixels: &[u32], width: u32, at: (u32, u32), area: Area) -> alloc::vec::Vec<u32> {
    let mut out = pixels.to_vec();
    for y in 0..area.h as u32 {
        for x in 0..area.w as u32 {
            out[((area.y as u32 + y) * width + area.x as u32 + x) as usize] = pixels[((at.1 + y) * width + at.0 + x) as usize];
        }
    }
    out
}

/// The engine at work in the heap: fills, copies between surfaces and overlapping ones, each compared with the CPU's;
/// then a fill past the heap's end refused.
fn exercise(engine: Handle, heap: &Heap) {
    // Pixels and colours in the heap's format: a fill's colour is a pixel of it.
    let encode = |color: u32| heap.format.encode(color);
    let a = Block { offset: 0, pitch: 320 * heap.format.bytes(), width: 300, height: 200 };
    let b = Block { offset: (a.pitch * a.height).next_multiple_of(heap.heap.offset_align), ..a };
    let mut model: alloc::vec::Vec<u32> =
        (0..a.width * a.height).map(|i| encode(pattern(i % a.width, i / a.width) ^ 0x5a5a5a)).collect();
    a.write(heap, &model);
    ran(engine, &[Op::Fill { to: a.target(), area: area(10, 20, 100, 50), color: encode(0x00c0ffee) }]);
    for y in 20..70 {
        model[(y * a.width + 10) as usize..(y * a.width + 110) as usize].fill(encode(0x00c0ffee));
    }
    assert!(a.read(heap) == model, "the engine's fill in the heap");
    ran(engine, &[Op::Copy { from: a.target(), at: (0, 0), to: b.target(), area: area(0, 0, a.width, a.height) }]);
    assert!(b.read(heap) == model, "the engine's copy between surfaces");
    // Overlapping copies within one surface, each way.
    for (at, to) in [((0, 0), (7, 5)), ((7, 5), (0, 0)), ((3, 9), (40, 9)), ((40, 9), (3, 9)), ((0, 0), (0, 60))] {
        let moved = area(to.0, to.1, 200, 100);
        model = copied(&model, a.width, at, moved);
        ran(engine, &[Op::Copy { from: a.target(), at: (at.0 as u16, at.1 as u16), to: a.target(), area: moved }]);
        assert!(a.read(heap) == model, "the engine's copy within a surface from {at:?} to {to:?}");
    }
    let past = Block { offset: heap.heap.bytes - a.pitch, ..a };
    let refused = run(engine, &[Op::Fill { to: a.target(), area: area(0, 0, 1, 1), color: 0 },
                                Op::Fill { to: past.target(), area: area(0, 0, 1, 2), color: 0 }]);
    assert_eq!((refused.status, refused.done), (scanout::engine::EINVAL, 1), "a fill past the heap's end");
    assert!(a.read(heap) == model, "nothing ran of a refused RUN");
}

/// After a restart or a crash: the new run's staging memory, from a new HELLO, at work; the pattern drawn again.
fn again(engine: Handle, surface: &Surface, after: &str, require_staging: bool) {
    let heap = hello(engine);
    assert!(!require_staging || heap.staging.is_some(), "no staging memory after {after}");
    if let Some(staging) = heap.staging {
        let (in_heap, on_screen, ..) = staged(engine, &heap, surface, staging);
        assert_eq!((in_heap, on_screen), (0, 0), "pixels copied wrong from system memory after the {after}");
        println!("radeond-check: gart: at work after the {after}");
        draw(surface);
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
    let require_staging = b.value("expect") == Some("gart");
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

    let engine = b.handle("engine").map(|engine| (engine, hello(engine)));
    assert!(!require_staging || engine.is_some(), "GART check: no engine channel");
    if let Some((engine, heap)) = &engine {
        let (engine, h) = (*engine, &heap.heap);
        assert_eq!(heap.format, surface.format, "the heap's pixels are the surface's");
        println!("radeond-check: engine: a heap of {} KiB, {} bytes a pixel, offsets in {} and pitches in {} bytes",
                 h.bytes / 1024, h.pixel_bytes, h.offset_align, h.pitch_align);
        exercise(engine, heap);
        println!("radeond-check: engine: fills and copies in the heap as the CPU does them, and a fill past it refused");
        // On the screen: the top left tile copied to (768, 300), then a black rectangle at (300, 200) over the pattern.
        ran(engine, &[Op::Copy { from: Target::SCANOUT, at: (0, 0), to: Target::SCANOUT, area: area(768, 300, 256, 256) },
                      Op::Fill { to: Target::SCANOUT, area: area(300, 200, 200, 100), color: 0 }]);
        let wrong = (0..surface.height).flat_map(|y| (0..surface.width).map(move |x| (x, y))).filter(|&(x, y)| {
            let expected = if (300..500).contains(&x) && (200..300).contains(&y) { 0 }
                else if (768..1024).contains(&x) && (300..556).contains(&y) { surface.expected(x - 768, y - 300) }
                else { surface.expected(x, y) };
            // SAFETY: within the surface.
            let found = unsafe { surface.read(x, y) };
            found & 0xff_ffff != expected
        }).count();
        assert_eq!(wrong, 0, "pixels the engine got wrong on the screen");
        shown(&alloc::format!("the pattern, the engine's black 200x100 at 300,200 and the top left tile copied to 768,300, \
                               {placed}"));
        // Timing: 640x480 from the heap to the screen, the whole screen filled, and the CPU writing the same 640x480.
        let block = Block { offset: 0, pitch: 640 * heap.format.bytes(), width: 640, height: 480 };
        let mut nanoseconds = [0u32; 2];
        if (block.pitch * block.height) <= h.bytes {
            block.write(heap, &(0..640 * 480).map(|i| surface.expected(i % 640, i / 640)).collect::<alloc::vec::Vec<_>>());
            nanoseconds[0] = ran(engine, &[Op::Copy { from: block.target(), at: (0, 0), to: Target::SCANOUT, area: area(0, 0, 640, 480) }]);
        }
        nanoseconds[1] = ran(engine, &[Op::Fill { to: Target::SCANOUT, area: area(0, 0, surface.width, surface.height),
                                                 color: surface.format.encode(0x303030) }]);
        let source: alloc::vec::Vec<u32> = (0..640 * 480).map(|i| surface.expected(i % 640, i / 640)).collect();
        let start = sys::clock();
        for y in 0..480 {
            for x in 0..640 {
                // SAFETY: within the surface.
                unsafe { surface.write(x, y, source[(y * 640 + x) as usize]) };
            }
        }
        let cpu = sys::clock() - start;
        println!("radeond-check: engine: a 640x480 copy from the heap took {} us, a {}x{} fill {} us; the CPU writing \
                  640x480 took {} us ({} bits)", nanoseconds[0] / 1000, surface.width, surface.height, nanoseconds[1] / 1000,
                 cpu / 1000, surface.format.bytes() * 8);
        draw(&surface);
        // The numbers for a camera: white, the CPU writing 640x480 on the screen; yellow, the engine copying 640x480
        // from the heap; grey, the engine filling the screen (microseconds).
        let rows = alloc::vec![(0xffffff, cpu / 1000), (0xffff00, nanoseconds[0] as u64 / 1000),
                                   (0x808080, nanoseconds[1] as u64 / 1000)];
        // Before any staged copy: orange, KiB actually lent. A missing result panel alone does not tell us
        // whether the driver offered no staging memory or a copy failed (results/vaio-radeon-accel-20261212/gart-1-screen).
        let offered = [rows[0], rows[1], rows[2], (0xff8000, u64::from(h.staging) / 1024)];
        panel(&surface, &offered);
        shown(&alloc::format!("the pattern and the numbers, {placed}"));
        assert!(!require_staging || heap.staging.is_some(), "GART check: no staging memory in HELLO");
        draw(&surface);
        match heap.staging {
            None => println!("radeond-check: gart: no staging memory (QEMU has no GART; on the machine radeond needs \
                              resource/dma-physical)"),
            Some(staging) => {
                let (in_heap, on_screen, copy, written) = staged(engine, heap, &surface, staging);
                println!("radeond-check: gart: a 640x480 copy from system memory took {} us; the CPU wrote it there in {} \
                          us; pixels wrong in the heap {in_heap}, on the screen {on_screen}", copy / 1000, written / 1000);
                // Then cyan, the engine copying 640x480 from system memory; magenta, the CPU writing it there; green
                // or red, the pixels the engine got wrong from it (none or some).
                let right = in_heap == 0 && on_screen == 0;
                let mut rows = rows;
                rows.extend([(0x00ffff, copy as u64 / 1000), (0xff00ff, written / 1000),
                             (if right { 0x00ff00 } else { 0xff0000 }, (in_heap + on_screen) as u64)]);
                panel(&surface, &rows);
                shown(&alloc::format!("the engine's copy from system memory at the top left, and the numbers, {placed}"));
                assert!(right, "pixels the engine copied wrong from system memory: {in_heap} in the heap, {on_screen} on the screen");
                draw(&surface);
            }
        }
    }

    // radeond's own memory and threads with the scanout, the cursor and the engine all at work, in the kernel's log
    // ("memory: census: ... radeond: private N KiB, ... (T threads)").
    initctl(&b, initctl::Op::Memory);

    initctl(&b, initctl::Op::Restart);
    if let Some((engine, heap)) = &engine {
        exercise(*engine, heap);
        println!("radeond-check: engine: at work after the restart");
        again(*engine, &surface, "restart", require_staging);
    }
    let resumed = present(channel);
    assert_eq!(resumed, frame + 1, "PRESENT after a restart");
    println!("radeond-check: the lease carried over the restart, frame {resumed}");
    shown(&alloc::format!("the pattern after a restart, {placed}"));

    initctl(&b, initctl::Op::Kill);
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
    if let Some((engine, heap)) = &engine {
        exercise(*engine, heap);
        println!("radeond-check: engine: at work after the crash");
        again(*engine, &surface, "crash", require_staging);
    }
    let frame = present(channel);
    println!("radeond-check: after a crash, the lease ended and a new one holds the same pattern, frame {frame}");
    shown(&alloc::format!("the pattern after a crash, {placed}"));

    // Released, the display shows no cursor.
    release(channel);
    shown("the pattern after a release, no cursor");
    println!("radeond-check: passed");
    0
}
