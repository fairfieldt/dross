//! What the window server does with a seat's input before its own policy sees it, the same for every seat: where the
//! pointer is, how fast it moves and which way content scrolls, and key repeat. No clock: the caller passes `now`, in
//! nanoseconds.
use crate::protocol::{Input, Key, KeyState, Message, Mods, Packet, SECONDARY_HELD, TouchPhase, TouchPoint};
use alloc::vec::Vec;

pub const DEFAULT_REPEAT_DELAY_MS: u32 = 500;
pub const DEFAULT_REPEAT_RATE: u32 = 30;
pub const DEFAULT_POINTER_SPEED: u8 = 5;
/// Pointer speed 1 to 10 as a multiple of the device's motion, in sixteenths: 5 is the motion as it comes, 1 a
/// quarter of it and 10 three times it.
const SPEED: [i32; 10] = [4, 7, 10, 13, 16, 22, 29, 35, 42, 48];

/// The pointer's place, kept here so that every seat moves the same pointer.
pub struct SeatPointer {
    width: i32,
    height: i32,
    x: i32,
    y: i32,
    /// What scaling left over, in sixteenths of a pixel, so that slow motion still moves.
    rest: (i32, i32),
    down: bool,
    speed: u8,
    natural: bool,
}
/// How a seat says the mouse's other button was let go, beside the back and forward buttons, which are keys too.
const SECONDARY_RELEASE: Input = Input::Key { usage: 0, logical: Key::Menu, state: KeyState::Release, mods: Mods(0) };

/// What a seat sent that isn't its input.
#[derive(Debug, PartialEq, Eq)]
pub struct NotInput;

impl SeatPointer {
    /// A pointer in the middle of a screen this many pixels wide and high.
    pub fn new(width: u32, height: u32) -> Self {
        let (width, height) = (width.max(1) as i32, height.max(1) as i32);
        Self {
            width,
            height,
            x: width / 2,
            y: height / 2,
            rest: (0, 0),
            down: false,
            speed: DEFAULT_POINTER_SPEED,
            natural: false,
        }
    }
    /// Where the pointer is now, as `Input::Pointer`.
    pub fn place(&self) -> Input {
        Input::Pointer { x: self.x, y: self.y, down: self.down }
    }
    /// 1 to 10; anything else is ignored.
    pub fn set_speed(&mut self, speed: u8) {
        if (1..=10).contains(&speed) {
            self.speed = speed;
            self.rest = (0, 0);
        }
    }
    /// Content follows the fingers: every wheel and trackpad scrolls the other way from the default.
    pub fn set_natural_scroll(&mut self, natural: bool) {
        self.natural = natural;
    }
    /// A seat's message as the server's input: `Ok(None)` for motion too small to move the pointer yet.
    pub fn input(&mut self, message: Message) -> Result<Option<Input>, NotInput> {
        Ok(Some(match message {
            Message::SeatMotion { dx, dy, down } => {
                let factor = SPEED[self.speed as usize - 1];
                let scaled = |d: i32, rest: &mut i32| {
                    // Toward zero, so that turning back doesn't jump a pixel.
                    let total = d as i64 * factor as i64 + *rest as i64;
                    *rest = (total % 16) as i32;
                    total / 16
                };
                let (mx, my) = (scaled(dx, &mut self.rest.0), scaled(dy, &mut self.rest.1));
                let x = (self.x as i64 + mx).clamp(0, self.width as i64 - 1) as i32;
                let y = (self.y as i64 + my).clamp(0, self.height as i64 - 1) as i32;
                if (x, y, down) == (self.x, self.y, self.down) {
                    return Ok(None);
                }
                (self.x, self.y, self.down) = (x, y, down);
                self.place()
            }
            Message::Input(Input::Pointer { x, y, down }) => {
                self.x = x.clamp(0, self.width - 1);
                self.y = y.clamp(0, self.height - 1);
                self.down = down;
                self.rest = (0, 0);
                self.place()
            }
            // A seat from before `SeatWheel` says nothing of what turned.
            Message::SeatWheel { delta, .. } | Message::Input(Input::Wheel { delta, .. }) => Input::Wheel {
                x: 0,
                y: 0,
                delta: if self.natural { delta.saturating_neg() } else { delta },
            },
            Message::Input(SECONDARY_RELEASE) => Input::SecondaryRelease { x: 0, y: 0 },
            Message::Input(input) => input,
            _ => return Err(NotInput),
        }))
    }
}

/// Repeats the newest held key, as the settings say, whichever seat it is on.
pub struct KeyRepeat {
    delay: u64,
    every: u64,
    /// The key, the modifiers a repeat carries, and when it repeats next.
    held: Option<(u8, u64)>,
    modifiers: u8,
}
impl Default for KeyRepeat {
    fn default() -> Self {
        let mut repeat = Self { delay: 0, every: 0, held: None, modifiers: 0 };
        repeat.set_delay_ms(DEFAULT_REPEAT_DELAY_MS);
        repeat.set_rate(DEFAULT_REPEAT_RATE);
        repeat
    }
}
impl KeyRepeat {
    /// 200 to 1000 ms; anything else is ignored. A key already held keeps the delay it had.
    pub fn set_delay_ms(&mut self, ms: u32) {
        if (200..=1000).contains(&ms) {
            self.delay = ms as u64 * 1_000_000;
        }
    }
    /// 2 to 40 a second; anything else is ignored.
    pub fn set_rate(&mut self, per_second: u32) {
        if (2..=40).contains(&per_second) {
            self.every = 1_000_000_000 / per_second as u64;
        }
    }
    /// Takes note of input on its way to the server. False for a repeat from a seat: this makes the server's own, so a
    /// seat that still repeats would double them.
    pub fn observe(&mut self, input: &Input, now: u64) -> bool {
        match *input {
            Input::SeatKey { state: KeyState::Repeat, .. } => return false,
            Input::SeatKey { usage, state, modifiers } => {
                self.modifiers = modifiers;
                match state {
                    KeyState::Press if repeats(usage) => self.held = Some((usage, now.saturating_add(self.delay))),
                    KeyState::Release if self.held.is_some_and(|(held, _)| held == usage) => self.held = None,
                    _ => {}
                }
            }
            // A seat whose release was lost to a full channel, or that was reset, still says the key is up here.
            Input::KeyboardState { keys, .. } => {
                if self.held.is_some_and(|(held, _)| !keys.contains(&held)) {
                    self.held = None;
                }
            }
            _ => {}
        }
        true
    }
    /// The repeat that's due, if one is. A late call makes one, not a burst.
    pub fn due(&mut self, now: u64) -> Option<Input> {
        let (usage, at) = self.held?;
        if now < at {
            return None;
        }
        self.held = Some((usage, now.saturating_add(self.every)));
        Some(Input::SeatKey { usage, state: KeyState::Repeat, modifiers: self.modifiers })
    }
    /// When the next repeat is due, if a key is held.
    pub fn deadline(&self) -> Option<u64> {
        self.held.map(|(_, at)| at)
    }
}

/// Keys that type or move, as opposed to modifiers and the power key, whose holding means something else.
fn repeats(usage: u8) -> bool {
    (4..=0xdf).contains(&usage) && usage != 0x66
}

/// Writers a seat keeps apart; more than this share no state with the rest and are never released.
const MAX_WRITERS: usize = 32;
/// Keys one writer can hold at once, as far as this keeps count.
const MAX_HELD: usize = 32;

/// What one writer's input holds down now.
#[derive(Default)]
struct Held {
    /// `SeatKey` usages pressed and not released.
    keys: Vec<u8>,
    /// `Key`s with a meaning but maybe no physical key (a mouse's back and forward buttons).
    named: Vec<(u8, Key)>,
    /// The last `KeyboardState` had something down.
    keyboard: bool,
    /// The pointer's button, as the writer last sent it.
    pointer: bool,
    /// The other button, if the writer says when it's let go.
    secondary: bool,
    /// The last `Gamepad` wasn't at rest.
    gamepad: bool,
    /// Touch devices with contacts down, and the time of their last frame.
    frames: Vec<(u32, u64)>,
    /// `Touch` contacts down: the last event of each.
    touches: Vec<Input>,
}
impl Held {
    fn note(&mut self, message: &Message) {
        match *message {
            Message::Input(Input::SecondaryPress { x, .. }) => self.secondary = x == SECONDARY_HELD,
            Message::Input(SECONDARY_RELEASE) => self.secondary = false,
            Message::Input(Input::SeatKey { usage, state, .. }) => match state {
                KeyState::Press if !self.keys.contains(&usage) && self.keys.len() < MAX_HELD => self.keys.push(usage),
                KeyState::Release => self.keys.retain(|held| *held != usage),
                _ => {}
            },
            Message::Input(Input::Key { usage, logical, state, .. }) => match state {
                KeyState::Press if !self.named.contains(&(usage, logical)) && self.named.len() < MAX_HELD => {
                    self.named.push((usage, logical))
                }
                KeyState::Release => self.named.retain(|held| *held != (usage, logical)),
                _ => {}
            },
            Message::Input(Input::KeyboardState { modifiers, keys }) => {
                self.keyboard = modifiers != 0 || keys.iter().any(|k| *k != 0)
            }
            Message::SeatMotion { down, .. } | Message::Input(Input::Pointer { down, .. }) => self.pointer = down,
            Message::Input(Input::Gamepad { buttons, axes }) => self.gamepad = buttons != 0 || axes != [0; 6],
            Message::Input(Input::TouchFrame { device, time, count, cancel, .. }) => {
                self.frames.retain(|(held, _)| *held != device);
                if count > 0 && !cancel && self.frames.len() < MAX_HELD {
                    self.frames.push((device, time));
                }
            }
            Message::Input(touch @ Input::Touch { device, id, phase, .. }) => {
                self.touches.retain(|t| !matches!(*t, Input::Touch { device: d, id: i, .. } if (d, i) == (device, id)));
                if matches!(phase, TouchPhase::Down | TouchPhase::Move) && self.touches.len() < MAX_HELD {
                    self.touches.push(touch);
                }
            }
            _ => {}
        }
    }
    /// Lets go of everything, as the messages that do it; nothing is held afterwards.
    fn release(&mut self, mut deliver: impl FnMut(Message)) -> usize {
        let mut count = 0;
        let mut send = |message| {
            count += 1;
            deliver(message)
        };
        for touch in self.touches.drain(..) {
            if let Input::Touch { device, id, x, y, time, .. } = touch {
                send(Message::Input(Input::Touch { device, id, x, y, phase: TouchPhase::Cancel, time }));
            }
        }
        for (device, time) in self.frames.drain(..) {
            let contacts = [TouchPoint::default(); 16];
            send(Message::Input(Input::TouchFrame { device, time, count: 0, contacts, cancel: true }));
        }
        if core::mem::take(&mut self.pointer) {
            send(Message::SeatMotion { dx: 0, dy: 0, down: false });
        }
        if core::mem::take(&mut self.secondary) {
            send(Message::Input(SECONDARY_RELEASE));
        }
        for usage in self.keys.drain(..) {
            send(Message::Input(Input::SeatKey { usage, state: KeyState::Release, modifiers: 0 }));
        }
        for (usage, logical) in self.named.drain(..) {
            send(Message::Input(Input::Key { usage, logical, state: KeyState::Release, mods: Mods(0) }));
        }
        // The empty state is what a game hears, and it stops a repeat whose release was lost.
        if core::mem::take(&mut self.keyboard) {
            send(Message::Input(Input::KeyboardState { modifiers: 0, keys: [0; 6] }));
        }
        if core::mem::take(&mut self.gamepad) {
            send(Message::Input(Input::Gamepad { buttons: 0, axes: [0; 6] }));
        }
        count
    }
}

struct Writer {
    id: u32,
    run: u32,
    held: Held,
}

/// A writer's new run, which let go of what its earlier runs held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reset {
    pub writer: u32,
    pub run: u32,
    /// How many releases it took.
    pub released: usize,
}

/// The seat's writers apart (`protocol::Message::SeatReset`): what each holds, so that when one starts again, or the
/// seat closes, nothing it pressed stays down. A writer's id and run are its packets' `window` and `serial`; a writer
/// that doesn't say is id 0, released only when the seat closes.
#[derive(Default)]
pub struct SeatWriters {
    writers: Vec<Writer>,
}
impl SeatWriters {
    /// A packet from the seat, as the messages to take in order: releases for what the writer's earlier runs held when
    /// this is a new run, then the packet's own message, except a reset's. A reset starts a run; so does a higher run
    /// number, in case a full channel kept the reset back.
    pub fn take(&mut self, packet: Packet, mut deliver: impl FnMut(Message)) -> Option<Reset> {
        let (id, run) = (packet.window, packet.serial);
        let reset = packet.message == Message::SeatReset;
        let index = match self.writers.iter().position(|w| w.id == id) {
            Some(index) => Some(index),
            None if self.writers.len() < MAX_WRITERS => {
                self.writers.push(Writer { id, run, held: Held::default() });
                Some(self.writers.len() - 1)
            }
            None => None,
        };
        let mut started = None;
        if let Some(writer) = index.map(|i| &mut self.writers[i]) {
            if reset || run > writer.run {
                writer.run = run;
                let released = writer.held.release(&mut deliver);
                started = Some(Reset { writer: id, run, released });
            }
            writer.held.note(&packet.message);
        } else if reset {
            started = Some(Reset { writer: id, run, released: 0 });
        }
        if !reset {
            deliver(packet.message);
        }
        started
    }
    /// The seat closed: every writer lets go. How many releases it took.
    pub fn close(&mut self, mut deliver: impl FnMut(Message)) -> usize {
        self.writers.drain(..).map(|mut w| w.held.release(&mut deliver)).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    const MS: u64 = 1_000_000;

    fn key(usage: u8, state: KeyState) -> Input {
        Input::SeatKey { usage, state, modifiers: 0 }
    }
    fn motion(dx: i32, dy: i32) -> Message {
        Message::SeatMotion { dx, dy, down: false }
    }

    #[test]
    fn a_held_key_repeats_after_the_delay_at_the_rate() {
        let mut r = KeyRepeat::default();
        assert!(r.observe(&key(4, KeyState::Press), 0));
        assert_eq!(r.deadline(), Some(500 * MS));
        assert_eq!(r.due(499 * MS), None);
        assert_eq!(r.due(500 * MS), Some(key(4, KeyState::Repeat)));
        assert_eq!(r.deadline(), Some(500 * MS + 33_333_333));
        assert_eq!(r.due(520 * MS), None);
        // Late: one repeat, and the next a whole interval on.
        assert_eq!(r.due(900 * MS), Some(key(4, KeyState::Repeat)));
        assert_eq!(r.due(901 * MS), None);
        r.set_delay_ms(200);
        r.set_rate(10);
        r.observe(&key(5, KeyState::Press), 1000 * MS);
        assert_eq!(r.deadline(), Some(1200 * MS));
        r.due(1200 * MS).unwrap();
        assert_eq!(r.deadline(), Some(1300 * MS));
        // Out of range changes nothing.
        r.set_delay_ms(100);
        r.set_rate(41);
        r.observe(&key(6, KeyState::Press), 0);
        assert_eq!(r.deadline(), Some(200 * MS));
        r.due(200 * MS).unwrap();
        assert_eq!(r.deadline(), Some(300 * MS));
    }

    #[test]
    fn the_newest_key_repeats_and_its_release_stops_it() {
        let mut r = KeyRepeat::default();
        r.observe(&key(4, KeyState::Press), 0);
        r.observe(&key(5, KeyState::Press), 100 * MS);
        assert_eq!(r.due(600 * MS), Some(key(5, KeyState::Repeat)));
        // Letting go of the older key changes nothing.
        r.observe(&key(4, KeyState::Release), 610 * MS);
        assert!(r.due(700 * MS).is_some());
        r.observe(&key(5, KeyState::Release), 710 * MS);
        assert_eq!((r.due(2000 * MS), r.deadline()), (None, None));
        // Modifiers don't repeat, and a repeat carries the ones held now.
        r.observe(&key(0x2c, KeyState::Press), 0);
        r.observe(&Input::SeatKey { usage: 0xe1, state: KeyState::Press, modifiers: 2 }, 10 * MS);
        assert_eq!(r.due(500 * MS), Some(Input::SeatKey { usage: 0x2c, state: KeyState::Repeat, modifiers: 2 }));
        // The power key doesn't either.
        r.observe(&key(0x66, KeyState::Press), 600 * MS);
        assert!(matches!(r.due(2000 * MS), Some(Input::SeatKey { usage: 0x2c, .. })));
    }

    #[test]
    fn a_seat_reset_stops_it_and_a_seat_repeat_is_dropped() {
        let mut r = KeyRepeat::default();
        r.observe(&key(4, KeyState::Press), 0);
        assert!(!r.observe(&key(4, KeyState::Repeat), 500 * MS));
        assert!(r.observe(&Input::KeyboardState { modifiers: 0, keys: [4, 0, 0, 0, 0, 0] }, 0));
        assert!(r.deadline().is_some());
        r.observe(&Input::KeyboardState { modifiers: 0, keys: [0; 6] }, 0);
        assert_eq!(r.deadline(), None);
    }

    #[test]
    fn pointer_speed_scales_motion_and_keeps_what_is_left_over() {
        let mut p = SeatPointer::new(100, 80);
        assert_eq!(p.place(), Input::Pointer { x: 50, y: 40, down: false });
        // 5 is the motion as it comes.
        assert_eq!(p.input(motion(3, -2)), Ok(Some(Input::Pointer { x: 53, y: 38, down: false })));
        p.set_speed(1);
        // A quarter: four single counts make a pixel, none lost.
        for _ in 0..3 {
            assert_eq!(p.input(motion(1, 0)), Ok(None));
        }
        assert_eq!(p.input(motion(1, 0)), Ok(Some(Input::Pointer { x: 54, y: 38, down: false })));
        // Back one count is back a quarter, not a whole pixel.
        assert_eq!(p.input(motion(-1, 0)), Ok(None));
        assert_eq!(p.input(motion(-4, 0)), Ok(Some(Input::Pointer { x: 53, y: 38, down: false })));
        p.set_speed(10);
        assert_eq!(p.input(motion(2, 1)), Ok(Some(Input::Pointer { x: 59, y: 41, down: false })));
        p.set_speed(11);
        assert_eq!(p.input(motion(1, 0)), Ok(Some(Input::Pointer { x: 62, y: 41, down: false })), "11 changes nothing");
        // A button change at no motion is still heard.
        assert_eq!(p.input(Message::SeatMotion { dx: 0, dy: 0, down: true }), Ok(Some(Input::Pointer { x: 62, y: 41, down: true })));
    }

    #[test]
    fn the_pointer_stays_on_the_screen_and_tablets_place_it() {
        let mut p = SeatPointer::new(100, 80);
        assert_eq!(p.input(motion(-1000, i32::MAX)), Ok(Some(Input::Pointer { x: 0, y: 79, down: false })));
        assert_eq!(p.input(motion(-5, 5)), Ok(None));
        p.set_speed(10);
        assert_eq!(p.input(motion(i32::MIN, i32::MIN)), Ok(Some(Input::Pointer { x: 0, y: 0, down: false })));
        // Absolute, unscaled, then relative from there.
        let tablet = Message::Input(Input::Pointer { x: 30, y: 200, down: false });
        assert_eq!(p.input(tablet), Ok(Some(Input::Pointer { x: 30, y: 79, down: false })));
        p.set_speed(5);
        assert_eq!(p.input(motion(1, -1)), Ok(Some(Input::Pointer { x: 31, y: 78, down: false })));
        assert_eq!(p.input(Message::Close), Err(NotInput));
        assert_eq!(p.input(Message::Input(key(4, KeyState::Press))), Ok(Some(key(4, KeyState::Press))));
    }

    #[test]
    fn seat_messages_round_trip() {
        use crate::protocol::Packet;
        for message in [
            Message::SeatMotion { dx: -3, dy: i32::MAX, down: true },
            Message::SeatWheel { delta: -2, trackpad: true },
            Message::SeatWheel { delta: 1, trackpad: false },
            Message::SeatReset,
            Message::Input(Input::Pointer { x: 4, y: 5, down: false }),
            Message::Input(Input::Wheel { x: 0, y: 0, delta: -1 }),
        ] {
            let bytes = Packet::new(0, 0, message.clone()).encode().unwrap();
            assert_eq!(Packet::decode(&bytes).unwrap().message, message);
        }
    }

    fn from(writer: u32, run: u32, message: Message) -> Packet {
        Packet::new(run, writer, message)
    }
    fn take(writers: &mut SeatWriters, packet: Packet) -> (Option<Reset>, Vec<Message>) {
        let mut out = Vec::new();
        let reset = writers.take(packet, |m| out.push(m));
        (reset, out)
    }
    fn seat_key(usage: u8, state: KeyState) -> Message {
        Message::Input(key(usage, state))
    }

    #[test]
    fn a_writers_new_run_lets_go_of_what_the_old_one_held() {
        let mut w = SeatWriters::default();
        let (usb, mtp) = (7, 9);
        assert_eq!(take(&mut w, from(usb, 1, Message::SeatReset)), (Some(Reset { writer: usb, run: 1, released: 0 }), vec![]));
        let frame = Input::TouchFrame { device: 3, time: 40, count: 1, contacts: [TouchPoint { id: 1, x: 2, y: 3 }; 16], cancel: false };
        let back = Input::Key { usage: 0, logical: Key::Back, state: KeyState::Press, mods: Mods(0) };
        for message in [
            seat_key(4, KeyState::Press),
            seat_key(0xe1, KeyState::Press),
            seat_key(5, KeyState::Press),
            seat_key(5, KeyState::Release),
            Message::Input(Input::KeyboardState { modifiers: 2, keys: [4, 0, 0, 0, 0, 0] }),
            Message::SeatMotion { dx: 1, dy: 0, down: true },
            Message::Input(Input::SecondaryPress { x: SECONDARY_HELD, y: 0 }),
            Message::Input(back),
            Message::Input(Input::Gamepad { buttons: 1, axes: [0; 6] }),
            Message::Input(frame),
        ] {
            // Everything passes on as it came.
            assert_eq!(take(&mut w, from(usb, 1, message.clone())), (None, vec![message]));
        }
        // Another writer's key, which its own runs alone release.
        take(&mut w, from(mtp, 1, seat_key(6, KeyState::Press)));
        let (reset, out) = take(&mut w, from(usb, 2, Message::SeatReset));
        assert_eq!(reset, Some(Reset { writer: usb, run: 2, released: 8 }));
        // Key 5 was released already.
        assert_eq!(out, vec![
            Message::Input(Input::TouchFrame { device: 3, time: 40, count: 0, contacts: [TouchPoint::default(); 16], cancel: true }),
            Message::SeatMotion { dx: 0, dy: 0, down: false },
            Message::Input(SECONDARY_RELEASE),
            seat_key(4, KeyState::Release),
            seat_key(0xe1, KeyState::Release),
            Message::Input(Input::Key { usage: 0, logical: Key::Back, state: KeyState::Release, mods: Mods(0) }),
            Message::Input(Input::KeyboardState { modifiers: 0, keys: [0; 6] }),
            Message::Input(Input::Gamepad { buttons: 0, axes: [0; 6] }),
        ]);
        // Nothing is let go twice, and the other writer still holds its key.
        assert_eq!(take(&mut w, from(usb, 3, Message::SeatReset)).1, vec![]);
        assert_eq!(take(&mut w, from(mtp, 2, Message::SeatReset)).1, vec![seat_key(6, KeyState::Release)]);
    }

    #[test]
    fn the_other_button_is_released_once_and_only_for_a_writer_that_says_so() {
        let press = |x| Message::Input(Input::SecondaryPress { x, y: 0 });
        let mut w = SeatWriters::default();
        // Let go by the writer itself, and a click from a driver that says nothing more: nothing is left held.
        for message in [press(SECONDARY_HELD), Message::Input(SECONDARY_RELEASE), press(0)] {
            take(&mut w, from(7, 1, message));
        }
        assert_eq!(w.close(|_| panic!("nothing is held")), 0);
        // The window server hears the key as the button.
        let mut p = SeatPointer::new(100, 80);
        assert_eq!(p.input(Message::Input(SECONDARY_RELEASE)), Ok(Some(Input::SecondaryRelease { x: 0, y: 0 })));
        let menu = Input::SeatKey { usage: 0x65, state: KeyState::Release, modifiers: 0 };
        assert_eq!(p.input(Message::Input(menu)), Ok(Some(menu)), "the keyboard's own menu key is a key");
    }

    #[test]
    fn a_higher_run_without_its_reset_is_a_new_run_and_a_lower_one_is_not() {
        let mut w = SeatWriters::default();
        take(&mut w, from(7, 2, seat_key(4, KeyState::Press)));
        // A writer sharing the id from an older run doesn't take the newer one's keys.
        assert_eq!(take(&mut w, from(7, 1, Message::SeatMotion { dx: 1, dy: 1, down: false })).0, None);
        let (reset, out) = take(&mut w, from(7, 3, seat_key(5, KeyState::Press)));
        assert_eq!(reset, Some(Reset { writer: 7, run: 3, released: 1 }));
        assert_eq!(out, vec![seat_key(4, KeyState::Release), seat_key(5, KeyState::Press)]);
    }

    #[test]
    fn a_closed_seat_lets_go_of_every_writer_and_the_repeat_stops() {
        let mut w = SeatWriters::default();
        let mut repeat = KeyRepeat::default();
        for (writer, packet) in [(0, seat_key(4, KeyState::Press)), (7, Message::Input(Input::Pointer { x: 1, y: 2, down: true }))] {
            take(&mut w, from(writer, 0, packet.clone()));
            if let Message::Input(input) = packet {
                repeat.observe(&input, 0);
            }
        }
        take(&mut w, from(9, 1, Message::Input(Input::Touch { device: 1, id: 2, x: 3, y: 4, phase: TouchPhase::Down, time: 5 })));
        assert!(repeat.deadline().is_some());
        let mut out = Vec::new();
        assert_eq!(w.close(|m| out.push(m)), 3);
        assert_eq!(out, vec![
            seat_key(4, KeyState::Release),
            Message::SeatMotion { dx: 0, dy: 0, down: false },
            Message::Input(Input::Touch { device: 1, id: 2, x: 3, y: 4, phase: TouchPhase::Cancel, time: 5 }),
        ]);
        for message in &out {
            if let Message::Input(input) = message {
                repeat.observe(input, 1);
            }
        }
        assert_eq!(repeat.deadline(), None);
        // The pointer's release goes up where the pointer is.
        let mut p = SeatPointer::new(100, 80);
        p.input(Message::Input(Input::Pointer { x: 1, y: 2, down: true })).unwrap();
        assert_eq!(p.input(out[1].clone()), Ok(Some(Input::Pointer { x: 1, y: 2, down: false })));
        assert_eq!(w.close(|_| panic!("released twice")), 0);
    }

    #[test]
    fn natural_scrolling_turns_every_wheel_around() {
        let mut p = SeatPointer::new(100, 80);
        let wheel = |delta| Ok(Some(Input::Wheel { x: 0, y: 0, delta }));
        for trackpad in [false, true] {
            assert_eq!(p.input(Message::SeatWheel { delta: 2, trackpad }), wheel(2));
        }
        assert_eq!(p.input(Message::Input(Input::Wheel { x: 0, y: 0, delta: -1 })), wheel(-1));
        p.set_natural_scroll(true);
        for trackpad in [false, true] {
            assert_eq!(p.input(Message::SeatWheel { delta: 2, trackpad }), wheel(-2));
        }
        assert_eq!(p.input(Message::Input(Input::Wheel { x: 0, y: 0, delta: -1 })), wheel(1));
        assert_eq!(p.input(Message::SeatWheel { delta: i32::MIN, trackpad: false }), wheel(i32::MAX));
    }
}
