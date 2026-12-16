//! SEAT (`protocol/schema.def`): input for the window server's trusted seat channel. The records are
//! `desktop/core/src/protocol.rs`'s packets (`OSCR` header, serial and window zero), which the window server decodes;
//! desktop/core's tests check this encoder against that decoder byte for byte.
//!
//! `Seat` turns keyboard, mouse, tablet, gamepad and touch reports into records. Keys go as physical usages, and the
//! window server has the layout and repeats held keys. Mice and trackpads send how far they moved, and the window
//! server keeps the pointer on the display.
//!
//! Several writers share the seat, and init holds it open while one restarts (DRIVER-RESTART.md §4). Each writer
//! names itself (`writer_id`) and stamps every record with that and its run, and a new run's first record is
//! `SeatReset`: the window server then releases whatever the writer's earlier runs held, so a key down when a driver
//! crashed doesn't repeat for ever.

use crate::{Error, Handle, protocol::schema, sys};
use alloc::vec::Vec;

pub const MAGIC: [u8; 4] = *b"OSCR";
/// The window server's protocol version (`oscar_desktop::protocol::VERSION`).
pub const VERSION: u16 = schema::MAJOR_SEAT;
pub const HEADER: usize = 20;
/// The window server's codes for the back and forward keys (`Key::Back`, `Key::Forward`).
pub const KEY_BACK: u32 = 0x11_001a;
pub const KEY_FORWARD: u32 = 0x11_001b;
/// The menu key's code (`Key::Menu`). Its release with no physical key is the mouse's other button let go.
pub const KEY_MENU: u32 = 0x11_0011;
/// `SecondaryPress`'s `x` from a writer that says when the button is let go (`oscar_desktop::protocol::SECONDARY_HELD`).
pub const SECONDARY_HELD: i32 = 1;
/// The modifier bits a `Key` record may carry: shift, control, alt, super and caps lock.
pub const MODS: u8 = 0x1f;
pub const MAX_CONTACTS: usize = 16;

/// A mouse's fourth and fifth buttons, in a report.
const BACK: u8 = 8;
const FORWARD: u8 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum KeyState {
    Press = 0,
    Repeat = 1,
    Release = 2,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TouchPoint {
    pub id: u32,
    pub x: i32,
    pub y: i32,
}

/// One device's complete contact frame. Cancel invalidates all its contacts and has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TouchFrame {
    pub device: u32,
    pub time: u64,
    pub count: u8,
    pub contacts: [TouchPoint; MAX_CONTACTS],
    pub cancel: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Record {
    /// Where an absolute device points on the display.
    Pointer { x: i32, y: i32, down: bool },
    /// A key with a meaning but no layout: `code` is the window server's key code, `usage` 0 if no physical key.
    Key { usage: u8, code: u32, state: KeyState, mods: u8 },
    /// The keyboard's whole state, as a boot report has it.
    KeyboardState { modifiers: u8, keys: [u8; 6] },
    /// The mouse's other button: `x` is `SECONDARY_HELD` and `y` zero. `SECONDARY_RELEASE` follows.
    SecondaryPress { x: i32, y: i32 },
    Gamepad { buttons: u32, axes: [i16; 6] },
    /// A key moved, as a USB HID keyboard usage, with a report's modifier byte.
    SeatKey { usage: u8, state: KeyState, modifiers: u8 },
    /// A mouse or trackpad moved this far, in its own counts.
    SeatMotion { dx: i32, dy: i32, down: bool },
    SeatWheel { delta: i32, trackpad: bool },
    TouchFrame(TouchFrame),
    /// First on each run: what this writer's earlier runs held is let go.
    SeatReset,
}

/// The mouse's other button let go. A key, as the back and forward buttons are, because a window server from before this
/// must be able to read it: what it can't read ends it, and a driver may be newer than the session it restarts in.
pub const SECONDARY_RELEASE: Record = Record::Key { usage: 0, code: KEY_MENU, state: KeyState::Release, mods: 0 };

/// A writer's id on the seat, the same on every run: FNV-1a of a name unique among the seat's writers. Never 0, which
/// is a writer that doesn't say.
pub fn writer_id(name: &str) -> u32 {
    let hash = name.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193));
    hash.max(1)
}

/// Puts a writer and run into an encoded record's header: a relay passes records on as its own.
pub fn stamp(bytes: &mut [u8], writer: u32, run: u32) {
    if bytes.len() >= HEADER {
        bytes[8..12].copy_from_slice(&run.to_le_bytes());
        bytes[12..16].copy_from_slice(&writer.to_le_bytes());
    }
}

fn valid_usage(usage: u8) -> bool {
    usage == 0 || (4..=0xe7).contains(&usage)
}

impl Record {
    /// The packet from a writer that doesn't say which it is, or None for a record the window server would refuse as
    /// malformed.
    pub fn encode(&self) -> Option<Vec<u8>> {
        self.encode_from(0, 0)
    }
    /// The packet from this writer's run.
    pub fn encode_from(&self, writer: u32, run: u32) -> Option<Vec<u8>> {
        let mut p = Vec::new();
        let put = |p: &mut Vec<u8>, n: u32| p.extend_from_slice(&n.to_le_bytes());
        let op = match *self {
            Record::Pointer { x, y, down } => {
                put(&mut p, x as u32);
                put(&mut p, y as u32);
                p.push(u8::from(down));
                schema::SEAT_POINTER
            }
            Record::Key { usage, code, state, mods } => {
                if !valid_usage(usage) || mods & !MODS != 0 {
                    return None;
                }
                put(&mut p, code);
                p.extend_from_slice(&[usage, state as u8, mods]);
                schema::SEAT_KEY
            }
            Record::KeyboardState { modifiers, keys } => {
                if keys.iter().any(|k| *k != 0 && !(4..=0xdf).contains(k)) {
                    return None;
                }
                p.push(modifiers);
                p.extend_from_slice(&keys);
                schema::SEAT_KEYBOARD_STATE
            }
            Record::SecondaryPress { x, y } => {
                put(&mut p, x as u32);
                put(&mut p, y as u32);
                schema::SEAT_SECONDARY_PRESS
            }
            Record::Gamepad { buttons, axes } => {
                if buttons & !0x00ff_ffff != 0 || axes[4..].iter().any(|v| *v < 0) {
                    return None;
                }
                put(&mut p, buttons);
                for axis in axes {
                    p.extend_from_slice(&axis.to_le_bytes());
                }
                schema::SEAT_GAMEPAD
            }
            Record::SeatKey { usage, state, modifiers } => {
                if !valid_usage(usage) || usage == 0 {
                    return None;
                }
                p.extend_from_slice(&[usage, state as u8, modifiers]);
                schema::SEAT_SEAT_KEY
            }
            Record::SeatMotion { dx, dy, down } => {
                put(&mut p, dx as u32);
                put(&mut p, dy as u32);
                p.push(u8::from(down));
                schema::SEAT_SEAT_MOTION
            }
            Record::SeatWheel { delta, trackpad } => {
                put(&mut p, delta as u32);
                p.push(u8::from(trackpad));
                schema::SEAT_SEAT_WHEEL
            }
            Record::TouchFrame(TouchFrame { device, time, count, contacts, cancel }) => {
                if count as usize > MAX_CONTACTS || (cancel && count != 0) {
                    return None;
                }
                put(&mut p, device);
                p.extend_from_slice(&time.to_le_bytes());
                p.extend_from_slice(&[count, u8::from(cancel)]);
                for (i, c) in contacts[..count as usize].iter().enumerate() {
                    if contacts[..i].iter().any(|a| a.id == c.id) {
                        return None;
                    }
                    put(&mut p, c.id);
                    put(&mut p, c.x as u32);
                    put(&mut p, c.y as u32);
                }
                schema::SEAT_TOUCH_FRAME
            }
            Record::SeatReset => schema::SEAT_SEAT_RESET,
        };
        let mut out = Vec::with_capacity(HEADER + p.len());
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&(op as u16).to_le_bytes());
        out.extend_from_slice(&run.to_le_bytes());
        out.extend_from_slice(&writer.to_le_bytes());
        put(&mut out, p.len() as u32);
        out.extend_from_slice(&p);
        Some(out)
    }
}

/// How long a new run waits for the seat to take its reset before going on and sending it with the next record.
const RESET_WAIT_NS: u64 = 100_000_000;

/// One writer on a seat channel.
pub struct Seat {
    ch: Handle,
    writer: u32,
    run: u32,
    /// The reset the channel hasn't taken yet: nothing else goes before it.
    reset_pending: bool,
    down: bool,
    secondary: bool,
    /// The window server has the other button's press and not yet its release.
    secondary_sent: bool,
    /// The back and forward buttons.
    sides: u8,
    /// The modifier keys, as a report has them.
    modifiers: u8,
    pending_keyboard: Option<Record>,
    pending_gamepad: Option<Record>,
    pending_touch: Vec<TouchFrame>,
    /// How many inputs this run has written: the id of its trace marks.
    written: u32,
}

/// What a record is, for a trace mark's arg (dross_abi::trace): kind << 16 | code.
pub fn trace_code(record: &Record) -> u32 {
    use dross_abi::trace::*;
    let key = |usage: u8, state: KeyState| KIND_KEY << 16 | usage as u32 | if state == KeyState::Release { RELEASE } else { 0 };
    match *record {
        SECONDARY_RELEASE => KIND_BUTTON << 16 | 2 | RELEASE,
        Record::SeatKey { usage, state, .. } | Record::Key { usage, state, .. } => key(usage, state),
        Record::SeatMotion { down, .. } => KIND_MOTION << 16 | down as u32,
        Record::Pointer { down, .. } => KIND_POINTER << 16 | down as u32,
        Record::SeatWheel { .. } => KIND_WHEEL << 16,
        Record::SecondaryPress { .. } => KIND_BUTTON << 16 | 2,
        _ => KIND_OTHER << 16,
    }
}

impl Seat {
    /// This run of the writer `name` (unique among the seat's writers, the same on every run; see `writer_id`), which
    /// init numbers from 1 (`service-start`). Sends the reset first.
    pub fn new(ch: Handle, name: &str, run: u64) -> Seat {
        let mut seat = Seat {
            ch,
            writer: writer_id(name),
            run: run.clamp(1, u32::MAX as u64) as u32,
            reset_pending: true,
            down: false,
            secondary: false,
            secondary_sent: false,
            sides: 0,
            modifiers: 0,
            pending_keyboard: None,
            pending_gamepad: None,
            pending_touch: Vec::new(),
            written: 0,
        };
        let end = sys::clock().saturating_add(RESET_WAIT_NS);
        while !seat.reset() && sys::clock() < end {
            sys::yield_now();
        }
        seat
    }
    /// The seat channel named `seat` in a program's bootstrap, as this run of the writer `name`.
    pub fn from_bootstrap(b: &crate::bootstrap::Bootstrap, name: &str) -> Option<Seat> {
        Some(Seat::new(b.handle("seat")?, name, b.value_u64("service-start").unwrap_or(1)))
    }
    /// This writer's id and run, as its records carry them.
    pub fn identity(&self) -> (u32, u32) {
        (self.writer, self.run)
    }
    /// Sends the reset if it's still waiting; true once the seat has it.
    fn reset(&mut self) -> bool {
        if self.reset_pending {
            let bytes = Record::SeatReset.encode_from(self.writer, self.run).unwrap();
            self.reset_pending = sys::channel_write(self.ch, &bytes, &[]).is_err();
        }
        !self.reset_pending
    }
    fn write(&mut self, record: &Record) -> Result<(), Error> {
        let bytes = record.encode_from(self.writer, self.run).ok_or(Error::InvalidArgs)?;
        if !self.reset() {
            return Err(Error::ShouldWait);
        }
        // The input's start on the kernel's trace clock (vaio/perf): as the driver hands it on, before the write, which
        // may run the window server at once. A keyboard's whole state goes beside each of its keys and isn't marked
        // again; a record a full channel refuses is marked all the same.
        if !matches!(record, Record::KeyboardState { .. }) {
            self.written = self.written.wrapping_add(1);
            sys::trace_mark(dross_abi::trace::INPUT, self.written, trace_code(record), self.writer);
        }
        sys::channel_write(self.ch, &bytes, &[])?;
        Ok(())
    }

    /// Keeps the newest frame per device until the channel takes it; a cancel is never replaced.
    pub fn touch_frame(&mut self, frame: TouchFrame) {
        if let Some(old) = self.pending_touch.iter_mut().find(|p| p.device == frame.device) {
            if !old.cancel {
                *old = frame;
            }
        } else if self.pending_touch.len() < 64 {
            self.pending_touch.push(frame);
        }
        self.flush_keyboard();
    }

    fn send(&mut self, record: Record) {
        // A full channel drops the event rather than stalling the driver.
        let _ = self.write(&record);
    }

    /// A boot keyboard report: modifiers, then up to six pressed usages. Sends the keys that moved.
    pub fn keyboard(&mut self, report: &[u8; 8], last: &[u8; 8]) {
        // Retain the newest complete physical state until the channel accepts it.
        // Coalescing snapshots cannot strand a released game key after backpressure.
        if report[2..].iter().all(|k| *k == 0 || (4..=0xdf).contains(k)) {
            self.pending_keyboard =
                Some(Record::KeyboardState { modifiers: report[0], keys: report[2..8].try_into().unwrap() });
            self.flush_keyboard();
        }
        self.modifiers = report[0];
        for bit in 0..8 {
            let mask = 1 << bit;
            if (report[0] ^ last[0]) & mask != 0 {
                let state = if report[0] & mask != 0 { KeyState::Press } else { KeyState::Release };
                self.send_key(0xe0 + bit, state);
            }
        }
        for &k in &last[2..8] {
            if usable(k) && !report[2..8].contains(&k) {
                self.send_key(k, KeyState::Release);
            }
        }
        for &k in &report[2..8] {
            if usable(k) && !last[2..8].contains(&k) {
                self.send_key(k, KeyState::Press);
            }
        }
    }

    fn send_key(&mut self, usage: u8, state: KeyState) {
        self.send(Record::SeatKey { usage, state, modifiers: self.modifiers });
    }

    /// A mouse report: buttons, relative x and y, and how far the wheel turned.
    pub fn mouse(&mut self, buttons: u8, dx: i32, dy: i32, wheel: i32) {
        self.relative(buttons, dx, dy, wheel, false);
    }
    /// The same from a trackpad, whose wheel is two fingers moving.
    pub fn trackpad(&mut self, buttons: u8, dx: i32, dy: i32, wheel: i32) {
        self.relative(buttons, dx, dy, wheel, true);
    }
    fn relative(&mut self, buttons: u8, dx: i32, dy: i32, wheel: i32, trackpad: bool) {
        let down = buttons & 1 != 0;
        // A report that only turns the wheel doesn't move the pointer or press anything.
        if dx != 0 || dy != 0 || down != self.down {
            self.down = down;
            self.send(Record::SeatMotion { dx, dy, down });
        }
        self.buttons(buttons);
        if wheel != 0 {
            self.send(Record::SeatWheel { delta: wheel, trackpad });
        }
    }
    /// A tablet's report: buttons, where it points on the display, and how far the wheel turned.
    pub fn tablet(&mut self, buttons: u8, x: i32, y: i32, wheel: i32) {
        let down = buttons & 1 != 0;
        self.down = down;
        self.send(Record::Pointer { x, y, down });
        self.buttons(buttons);
        if wheel != 0 {
            self.send(Record::SeatWheel { delta: wheel, trackpad: false });
        }
    }
    /// The buttons other than the first.
    fn buttons(&mut self, buttons: u8) {
        let secondary = buttons & 2 != 0;
        if secondary && !self.secondary {
            self.release_secondary();
            self.secondary_sent |= self.write(&Record::SecondaryPress { x: SECONDARY_HELD, y: 0 }).is_ok();
        }
        self.secondary = secondary;
        if !secondary {
            self.release_secondary();
        }
        let sides = buttons & (BACK | FORWARD);
        for (button, code) in [(BACK, KEY_BACK), (FORWARD, KEY_FORWARD)] {
            if (sides ^ self.sides) & button != 0 {
                let state = if sides & button != 0 { KeyState::Press } else { KeyState::Release };
                self.send(Record::Key { usage: 0, code, state, mods: 0 });
            }
        }
        self.sides = sides;
    }

    /// Says the other button was let go, if its press was said; a full channel hears it later (`flush`).
    fn release_secondary(&mut self) {
        if self.secondary_sent && self.write(&SECONDARY_RELEASE).is_ok() {
            self.secondary_sent = false;
        }
    }

    /// A gamepad's buttons and axes, kept until the channel takes them.
    pub fn gamepad(&mut self, buttons: u32, axes: [i16; 6]) {
        self.pending_gamepad = Some(Record::Gamepad { buttons, axes });
        self.flush_keyboard();
    }
    /// A reset loses the old device's held input state. Deliver releases before
    /// fresh leaf TDs or a successful resume acknowledgement; do not leave a
    /// repeating key active across reset or drop a pointer release under load.
    /// The empty keyboard state is what stops the window server's repeat.
    pub fn release_reset_hid(&mut self, keyboard: bool, mouse: bool, end: u64) -> Result<(), Error> {
        if keyboard {
            self.modifiers = 0;
            self.pending_keyboard = None;
        }
        let releases = [
            keyboard.then_some(Record::KeyboardState { modifiers: 0, keys: [0; 6] }),
            mouse.then_some(Record::SeatMotion { dx: 0, dy: 0, down: false }),
            (mouse && self.secondary_sent).then_some(SECONDARY_RELEASE),
        ];
        for record in releases.into_iter().flatten() {
            loop {
                match self.write(&record) {
                    Ok(()) => break,
                    Err(Error::ShouldWait) if sys::clock() < end => sys::yield_now(),
                    Err(Error::ShouldWait) => return Err(Error::TimedOut),
                    Err(error) => return Err(error),
                }
            }
        }
        if mouse {
            self.down = false;
            self.secondary = false;
            self.secondary_sent = false;
        }
        Ok(())
    }
    fn flush_keyboard(&mut self) {
        // A frame that doesn't encode stays queued, as it did in usbd.
        if !self.reset() {
            return;
        }
        let (ch, writer, run) = (self.ch, self.writer, self.run);
        let write = |record: Record| {
            record.encode_from(writer, run).map_or(false, |bytes| sys::channel_write(ch, &bytes, &[]).is_ok())
        };
        self.pending_touch.retain(|frame| !write(Record::TouchFrame(*frame)));
        for pending in [&mut self.pending_keyboard, &mut self.pending_gamepad] {
            if pending.is_some_and(write) {
                *pending = None;
            }
        }
    }
    /// Sends what a full channel held back; when to try again, if anything is still waiting.
    pub fn flush(&mut self) -> Option<u64> {
        self.flush_keyboard();
        if !self.secondary {
            self.release_secondary();
        }
        let waiting = self.reset_pending
            || (self.secondary_sent && !self.secondary)
            || self.pending_keyboard.is_some()
            || self.pending_gamepad.is_some()
            || !self.pending_touch.is_empty();
        waiting.then(|| sys::clock() + 1_000_000)
    }
}

/// A key, as opposed to no key or a report that too many are down.
fn usable(k: u8) -> bool {
    (4..=0xdf).contains(&k)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_and_ops_are_the_window_servers() {
        let bytes = Record::SeatWheel { delta: -2, trackpad: true }.encode().unwrap();
        assert_eq!(&bytes[..4], b"OSCR");
        assert_eq!(u16::from_le_bytes([bytes[4], bytes[5]]), 3);
        assert_eq!(u16::from_le_bytes([bytes[6], bytes[7]]), 51);
        assert_eq!(&bytes[8..16], &[0; 8]);
        assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 5);
        assert_eq!(&bytes[20..], &[0xfe, 0xff, 0xff, 0xff, 1]);
    }

    #[test]
    fn a_reset_and_every_record_carry_the_writer_and_its_run() {
        let writer = writer_id("virtiod");
        let bytes = Record::SeatReset.encode_from(writer, 2).unwrap();
        assert_eq!(u16::from_le_bytes([bytes[6], bytes[7]]), 52);
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 2, "run");
        assert_eq!(u32::from_le_bytes(bytes[12..16].try_into().unwrap()), writer);
        assert_eq!(bytes.len(), HEADER);
        // A relay passes a record on as its own.
        let mut key = Record::SeatKey { usage: 4, state: KeyState::Press, modifiers: 0 }.encode_from(writer, 1).unwrap();
        stamp(&mut key, writer_id("seat-relay"), 3);
        assert_eq!(key, Record::SeatKey { usage: 4, state: KeyState::Press, modifiers: 0 }.encode_from(writer_id("seat-relay"), 3).unwrap());
        // Ids differ between writers that differ, and 0 is left for a writer that doesn't say.
        assert_ne!(writer_id("apple-usbd-port0"), writer_id("apple-usbd-port1"));
        assert_ne!(writer_id(""), 0);
    }

    #[test]
    fn refuses_what_the_window_server_would() {
        let state = KeyState::Press;
        assert!(Record::SeatKey { usage: 0, state, modifiers: 0 }.encode().is_none());
        assert!(Record::Key { usage: 1, code: KEY_BACK, state, mods: 0 }.encode().is_none());
        assert!(Record::Key { usage: 0, code: KEY_BACK, state, mods: 0x20 }.encode().is_none());
        assert!(Record::KeyboardState { modifiers: 0, keys: [0xe0, 0, 0, 0, 0, 0] }.encode().is_none());
        assert!(Record::Gamepad { buttons: 1 << 24, axes: [0; 6] }.encode().is_none());
        assert!(Record::Gamepad { buttons: 0, axes: [0, 0, 0, 0, -1, 0] }.encode().is_none());
        let mut frame = TouchFrame { device: 1, time: 2, count: 2, contacts: [TouchPoint::default(); MAX_CONTACTS], cancel: false };
        assert!(Record::TouchFrame(frame).encode().is_none(), "two contacts with one id");
        frame.contacts[1].id = 1;
        assert!(Record::TouchFrame(frame).encode().is_some());
        frame.cancel = true;
        assert!(Record::TouchFrame(frame).encode().is_none());
    }
}
