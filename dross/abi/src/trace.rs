//! Trace marks (sys::TRACE_MARK, sys::TRACE_READ): the kernel's fixed ring of timestamped records, for following one
//! input from its driver to the display on one clock (kernel/src/trace_ring.rs; vaio/perf/README.md, "The trace").
//!
//! A record is RECORD_BYTES, little-endian: the record's number (u32), `stage`, the marking process's id, `id`,
//! `arg`, `arg2` (u32 each), and the kernel's clock in nanoseconds (u64). What `id` and the args hold is the stage's.

pub const RECORD_BYTES: usize = 32;

/// A driver is handing an input to the seat (marked just before the write, which can run the window server at once).
/// id: the writer's count of its inputs; arg: KIND_* << 16 | code (a key's HID usage, with bit 15 set for a release, or
/// a pointer's button); arg2: the seat writer's id.
pub const INPUT: u32 = 1;
/// The test injector (oscar-seat-inject) is about to write a scripted input on the seat, skipping every driver; the
/// seat's INPUT mark follows. id: the script step's id; arg: the step's kind << 16 | flags << 8 | HID usage; arg2: a
/// pointer's x << 16 | y (as SEAT's), or the step's arg.
pub const INJECTED: u32 = 2;
/// The window server read an input off the seat. id: its count of seat inputs; arg as INPUT's; arg2: a pointer's
/// x << 16 | y.
pub const SEAT: u32 = 3;
/// The window server wrote an input to a client: id: the SEAT record's id (also the packet's serial, which the client
/// marks); arg: the client's connection id.
pub const DELIVERED: u32 = 4;
/// A client took an input off its channel. id: the packet's serial, the DELIVERED id; arg: its window.
pub const APP_INPUT: u32 = 5;
/// A client sent a present. id: its serial; arg: its window; arg2: the damaged pixels it named (0: all).
pub const APP_PRESENT: u32 = 6;
/// The window server took a client's present. id: the frame it will be composed in; arg: the client's connection id;
/// arg2: the client's serial.
pub const PRESENT: u32 = 7;
/// The window server started composing a frame. id: the frame.
pub const COMPOSE: u32 = 8;
/// It finished composing it into its canvas. id: the frame; arg: damaged pixels; arg2: rectangles.
pub const COMPOSED: u32 = 9;
/// It finished copying the frame's damage into the display. id: the frame; arg: pixels copied; arg2: the damage's
/// first row << 16 | its last row.
pub const COPIED: u32 = 10;
/// A display driver answered the window server's PRESENT. id: the driver's frame; arg: the line the display was
/// scanning then (0 at the top of the picture); arg2: the lines in the whole frame (vertical total).
pub const SCANOUT: u32 = 11;
/// A display driver's mode. id: the pixel clock in kHz; arg: width << 16 | height; arg2: horizontal total << 16 |
/// vertical total. Marked when it starts and again from time to time, so a ring that wrapped still has one.
pub const MODE: u32 = 12;
/// A device's interrupt line stayed shut (masked) LINE_MARK_US or more, from its interrupt to its driver's answer
/// (the PC's 8259s: kernel/src/platform/pc/irq.rs). Marked at the answer. id: the line; arg: how long, in
/// microseconds; the record's process: the driver that answered.
pub const LINE: u32 = 13;
pub const LINE_MARK_US: u32 = 4000;
/// A display driver set its hardware cursor's position: the pointer is where the scan next passes it, with no frame.
/// id: the pointer's place, x << 16 | y (as SEAT's arg2); arg: the shape; arg2: the window server's messages it covers.
pub const CURSOR: u32 = 14;
/// A scenario's own mark (vaio/perf): id and the args are the scenario's. A root shell writes them to /dev/trace, and
/// the injector marks its scripts' MARK and END steps as INJECTED's.
pub const SCENARIO: u32 = 20;

/// Desktop launch boundaries (guest monotonic clock). id = launch_phase; arg = byte count at IMAGE_READ,
/// shell request id at REQUEST. Anonymous events: correlate only a single foreground launch at a time.
pub const LAUNCH: u32 = 21;
pub mod launch_phase {
    pub const REQUEST: u32 = 1;
    pub const CATALOG: u32 = 2;
    pub const START: u32 = 3;
    pub const IMAGE: u32 = 4;
    pub const IMAGE_READ: u32 = 5;
    pub const IMAGE_READY: u32 = 6;
    pub const TOOLKIT: u32 = 7;
    pub const SPAWN: u32 = 8;
    pub const SPAWNED: u32 = 9;
}

/// INPUT's and SEAT's kinds.
pub const KIND_KEY: u32 = 1;
pub const KIND_MOTION: u32 = 2;
pub const KIND_BUTTON: u32 = 3;
pub const KIND_WHEEL: u32 = 4;
pub const KIND_POINTER: u32 = 5;
pub const KIND_OTHER: u32 = 15;
/// In a key's code: released.
pub const RELEASE: u32 = 1 << 15;
