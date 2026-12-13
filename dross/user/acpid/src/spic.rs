//! Sony's Programmable I/O Control (SPIC, `SNY6001`), as the VAIO C1 series' "type 2" has it: a 32-port window,
//! set up through the embedded controller (EC 0x9b selects the interrupt, 0x9c and 0x9d hold the window's base; the
//! DSDT's `_SRS`/`_DIS` write them), that reports the Fn keys, the jog dial and other buttons, and switches Bluetooth's
//! power. The register protocol and event codes are what Linux's sonypi driver uses for these machines
//! (drivers/char/sonypi.c, v6.12); this is a separate implementation of them.
//!
//! - Commands go to the window's base + 4 ("port 2"), their argument and answer through the base ("port 1"); bit 1
//!   of port 2 is busy.
//! - An event is the byte at the base and its kind the byte at base + 0x12, read when the window's interrupt fires.

/// The window's size, and where the event kind is read in it.
pub const WINDOW: u16 = 0x20;
pub const KIND: u16 = 0x12;
const COMMAND: u16 = 4;
const BUSY: u8 = 1 << 1;
/// How long a command waits for the controller to stop being busy: 10000 polls 1 us apart.
pub const WAIT_US: u32 = 10_000;

/// The EC's interrupt select value for each line the SPIC can use (the DSDT's SIRT: 0x10 << index).
pub fn irq_select(line: u8) -> Option<u8> {
    match line {
        6 => Some(0x10),
        9 => Some(0x20),
        10 => Some(0x40),
        11 => Some(0x80),
        _ => None,
    }
}

pub trait Io {
    /// A byte at `offset` in the window.
    fn read(&mut self, offset: u16) -> u8;
    fn write(&mut self, offset: u16, value: u8);
    fn delay_us(&mut self, us: u32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Busy;

fn wait<I: Io>(io: &mut I) -> Result<(), Busy> {
    for _ in 0..WAIT_US {
        if io.read(COMMAND) & BUSY == 0 {
            return Ok(());
        }
        io.delay_us(1);
    }
    Err(Busy)
}
/// A command without an argument; the answer.
pub fn call1<I: Io>(io: &mut I, command: u8) -> Result<u8, Busy> {
    wait(io)?;
    io.write(COMMAND, command);
    let _ = io.read(COMMAND);
    Ok(io.read(0))
}
/// A command with an argument; the answer.
pub fn call2<I: Io>(io: &mut I, command: u8, argument: u8) -> Result<u8, Busy> {
    wait(io)?;
    io.write(COMMAND, command);
    wait(io)?;
    io.write(0, argument);
    Ok(io.read(0))
}
/// A command with two arguments; the answer.
pub fn call3<I: Io>(io: &mut I, command: u8, argument: u8, value: u8) -> Result<u8, Busy> {
    wait(io)?;
    io.write(COMMAND, command);
    wait(io)?;
    io.write(0, argument);
    wait(io)?;
    io.write(0, value);
    Ok(io.read(0))
}
/// The camera module's commands, which its driver (mb86393) sends through acpid's `camera` channel: its power
/// (0x91, argument 1 on, 0 off), whether it is on (0x92, argument 0), a module register read (0x8f, the register) and
/// written (0x90, the register and the value). Sony's XP driver and Linux's sonypi use these; nothing else is let
/// through. Returns None for a command that isn't one of them.
pub fn camera<I: Io>(io: &mut I, command: u8, argument: u8, value: u8) -> Option<Result<u8, Busy>> {
    match (command, argument, value) {
        (0x91, 0 | 1, 0) | (0x92, 0, 0) | (0x8f, 0..=0x10, 0) => Some(call2(io, command, argument)),
        (0x90, 0..=0x10, _) => Some(call3(io, command, argument, value)),
        _ => None,
    }
}
/// After the window is set up: events on.
pub fn enable<I: Io>(io: &mut I) -> Result<(), Busy> {
    call1(io, 0x82)?;
    call2(io, 0x81, 0xff)?;
    call1(io, 0x82)?;
    Ok(())
}
/// No more events (before the window is taken down).
pub fn disable<I: Io>(io: &mut I) -> Result<(), Busy> {
    call2(io, 0x81, 0).map(drop)
}
/// Retain the EC's window for _PTS. Wait for the event-off command's last byte too.
pub fn park<I: Io>(io: &mut I) -> Result<(), Busy> {
    disable(io)?;
    wait(io)
}
/// Called only after checking the EC's resource registers. Discard any pre-sleep event
/// before enabling input (the interrupt binding survives but its PIC edge might not).
pub fn reactivate<I: Io>(io: &mut I, bt: bool) -> Result<(), Busy> {
    park(io)?;
    let _ = io.read(0);
    let _ = io.read(KIND);
    bluetooth(io, bt)?;
    enable(io)?;
    wait(io)
}
/// Bluetooth's power.
pub fn bluetooth<I: Io>(io: &mut I, on: bool) -> Result<(), Busy> {
    call2(io, 0x96, on as u8)?;
    call1(io, 0x82).map(drop)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Whatever was held was let go.
    Released,
    Lid { closed: bool },
    /// The jog dial turned: positive away from the user, with how fast (1 to 3), and whether it was held in.
    Jog { steps: i8, pressed: bool },
    JogPressed,
    Capture(Capture),
    /// Fn with Escape (0), F1 to F12 (1 to 12).
    Function(u8),
    FnReleased,
    /// Fn with another key: '1', '2', 'D', 'E', 'F', 'S', 'B', or Fn alone (0).
    FnWith(u8),
    Bluetooth(Bluetooth),
    Program(u8),
    Back,
    Help,
    Zoom,
    ThumbPhrase,
    MemoryStick { inserted: bool },
    Battery { inserted: bool },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capture {
    HalfPressed,
    Pressed,
    HalfReleased,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bluetooth {
    Pressed,
    On,
    Off,
}

fn jog(code: u8) -> Option<Event> {
    let pressed = code & 0x40 != 0;
    Some(match code & !0x40 {
        0x00 if pressed => Event::JogPressed,
        0x1f => Event::Jog { steps: 1, pressed },
        0x1e => Event::Jog { steps: 2, pressed },
        0x1d => Event::Jog { steps: 3, pressed },
        0x01 => Event::Jog { steps: -1, pressed },
        0x02 => Event::Jog { steps: -2, pressed },
        0x03 => Event::Jog { steps: -3, pressed },
        _ => return None,
    })
}
fn function(code: u8) -> Option<Event> {
    Some(match code {
        0x10..=0x1c => Event::Function(code - 0x10),
        0x1f => Event::FnReleased,
        0x21 => Event::FnWith(b'1'),
        0x22 => Event::FnWith(b'2'),
        0x31 => Event::FnWith(b'D'),
        0x32 => Event::FnWith(b'E'),
        0x33 => Event::FnWith(b'F'),
        0x34 => Event::FnWith(b'S'),
        0x35 => Event::FnWith(b'B'),
        0x36 => Event::FnWith(0),
        _ => return None,
    })
}
fn program(code: u8) -> Option<Event> {
    Some(match code {
        0x01 | 0x5c => Event::Program(1),
        0x02 => Event::Program(2),
        0x04 => Event::Program(3),
        _ => return None,
    })
}

/// The event an interrupt reported: `code` from the window's base, `kind` from base + 0x12. Kinds are tried in the
/// order type 2 machines need (a code can mean different things for kinds that overlap); None for one nobody knows.
pub fn decode(code: u8, kind: u8) -> Option<Event> {
    let is = |bits: u8| kind & bits == bits;
    if code == 0 {
        return Some(Event::Released);
    }
    let tries: [(u8, fn(u8) -> Option<Event>); 13] = [
        (0x38, |c| match c {
            0x51 => Some(Event::Lid { closed: true }),
            0x50 => Some(Event::Lid { closed: false }),
            _ => None,
        }),
        (0x11, jog),
        (0x61, |c| match c {
            0x05 => Some(Event::Capture(Capture::HalfPressed)),
            0x07 => Some(Event::Capture(Capture::Pressed)),
            0x01 => Some(Event::Capture(Capture::HalfReleased)),
            _ => None,
        }),
        (0x21, function),
        (0x31, |c| match c {
            0x55 => Some(Event::Bluetooth(Bluetooth::Pressed)),
            0x59 => Some(Event::Bluetooth(Bluetooth::On)),
            0x5a => Some(Event::Bluetooth(Bluetooth::Off)),
            _ => None,
        }),
        (0x08, program),
        (0x11, |c| (c == 0x20).then_some(Event::Back)),
        (0x21, |c| (c == 0x3b).then_some(Event::Help)),
        (0x21, |c| (c == 0x39).then_some(Event::Zoom)),
        (0x20, |c| (c == 0x3a).then_some(Event::ThumbPhrase)),
        (0x31, |c| match c {
            0x53 => Some(Event::MemoryStick { inserted: true }),
            0x54 => Some(Event::MemoryStick { inserted: false }),
            _ => None,
        }),
        (0x41, |c| match c {
            0x20 => Some(Event::Battery { inserted: true }),
            0x30 => Some(Event::Battery { inserted: false }),
            _ => None,
        }),
        (0x31, program),
    ];
    tries.iter().filter(|(bits, _)| is(*bits)).find_map(|(_, events)| events(code))
}

/// What reaches the seat: Fn with F1 to F12 as F13 to F24 (keyboard usages 0x68 to 0x73), the jog dial as a wheel,
/// pressing it as the middle button. Everything else is only logged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Key(u8),
    /// Let go of the key and the button.
    Release,
    Wheel { steps: i8, middle: bool },
    Middle,
    Nothing,
}
pub fn input(event: Event) -> Input {
    match event {
        Event::Function(n @ 1..=12) => Input::Key(0x67 + n),
        Event::Released | Event::FnReleased => Input::Release,
        Event::Jog { steps, pressed } => Input::Wheel { steps, middle: pressed },
        Event::JogPressed => Input::Middle,
        _ => Input::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    extern crate std;
    use std::vec::Vec;

    /// A SPIC that is busy for `busy` polls after each command byte and answers from `answers`.
    struct Fake {
        writes: Vec<(u16, u8)>,
        busy: u32,
        busy_after: u32,
        answers: VecDeque<u8>,
        waited: u32,
    }
    impl Io for Fake {
        fn read(&mut self, offset: u16) -> u8 {
            match offset {
                COMMAND if self.busy > 0 => {
                    self.busy -= 1;
                    BUSY
                }
                COMMAND => 0,
                0 => self.answers.pop_front().unwrap_or(0),
                _ => 0xff,
            }
        }
        fn write(&mut self, offset: u16, value: u8) {
            self.writes.push((offset, value));
            self.busy = self.busy_after;
        }
        fn delay_us(&mut self, us: u32) {
            self.waited += us;
        }
    }
    fn fake(busy_after: u32) -> Fake {
        Fake { writes: Vec::new(), busy: 0, busy_after, answers: VecDeque::new(), waited: 0 }
    }

    #[test]
    fn commands_wait_for_the_busy_bit_and_go_out_in_sonypis_order() {
        let mut io = fake(3);
        enable(&mut io).unwrap();
        assert_eq!(io.writes, [(4, 0x82), (4, 0x81), (0, 0xff), (4, 0x82)]);
        assert!(io.waited > 0, "each byte waited for the controller");
        let mut io = fake(0);
        bluetooth(&mut io, true).unwrap();
        bluetooth(&mut io, false).unwrap();
        disable(&mut io).unwrap();
        assert_eq!(io.writes, [(4, 0x96), (0, 1), (4, 0x82), (4, 0x96), (0, 0), (4, 0x82), (4, 0x81), (0, 0)]);
    }
    #[test]
    fn a_controller_that_stays_busy_fails_the_command_after_ten_milliseconds() {
        let mut io = fake(u32::MAX);
        io.busy = u32::MAX;
        assert_eq!(call1(&mut io, 0x82), Err(Busy));
        assert_eq!(io.waited, WAIT_US);
        assert!(io.writes.is_empty(), "nothing written to a busy controller");
    }
    #[test]
    fn park_waits_for_the_final_byte_and_resume_replays_policy_before_input() {
        let mut io = fake(3);
        park(&mut io).unwrap();
        assert_eq!(io.busy, 0);
        assert_eq!(io.writes, [(4, 0x81), (0, 0)]);
        for on in [true, false] {
            io.writes.clear();
            reactivate(&mut io, on).unwrap();
            assert_eq!(io.writes, [(4, 0x81), (0, 0), (4, 0x96), (0, u8::from(on)), (4, 0x82), (4, 0x82), (4, 0x81), (0, 0xff), (4, 0x82)]);
            assert_eq!(io.busy, 0);
        }
        let mut io = fake(u32::MAX);
        assert_eq!(reactivate(&mut io, true), Err(Busy));
        assert_eq!(io.writes, [(4, 0x81)], "no policy/enable commands after an incomplete disable");
    }

    #[test]
    fn answers_come_from_port_1() {
        let mut io = fake(0);
        io.answers.extend([0x5a]);
        assert_eq!(call2(&mut io, 0x8f, 0x10), Ok(0x5a));
    }
    #[test]
    fn camera_commands_are_sonypis_and_only_those() {
        let mut io = fake(0);
        io.answers.extend([0, 1, 0x02, 0]);
        assert_eq!(camera(&mut io, 0x91, 1, 0), Some(Ok(0)));
        assert_eq!(camera(&mut io, 0x92, 0, 0), Some(Ok(1)));
        assert_eq!(camera(&mut io, 0x8f, 7, 0), Some(Ok(0x02)));
        assert_eq!(camera(&mut io, 0x90, 0x10, 0x5a), Some(Ok(0)));
        assert_eq!(io.writes, [(4, 0x91), (0, 1), (4, 0x92), (0, 0), (4, 0x8f), (0, 7), (4, 0x90), (0, 0x10), (0, 0x5a)]);
        let mut io = fake(0);
        assert_eq!(camera(&mut io, 0x96, 1, 0), None, "Bluetooth's power is not the camera's");
        assert_eq!(camera(&mut io, 0x91, 2, 0), None);
        assert_eq!(camera(&mut io, 0x8f, 0x11, 0), None);
        assert_eq!(camera(&mut io, 0x90, 0x20, 1), None);
        assert_eq!(camera(&mut io, 0x8f, 7, 1), None, "a read has no value");
        assert!(io.writes.is_empty());
    }
    #[test]
    fn events_decode_by_kind_then_code() {
        assert_eq!(decode(0x00, 0x00), Some(Event::Released));
        assert_eq!(decode(0x51, 0x38), Some(Event::Lid { closed: true }));
        assert_eq!(decode(0x1f, 0x11), Some(Event::Jog { steps: 1, pressed: false }));
        assert_eq!(decode(0x42, 0x11), Some(Event::Jog { steps: -2, pressed: true }));
        assert_eq!(decode(0x5d, 0x11), Some(Event::Jog { steps: 3, pressed: true }));
        assert_eq!(decode(0x40, 0x11), Some(Event::JogPressed));
        assert_eq!(decode(0x20, 0x11), Some(Event::Back), "jog codes come first, then the back button");
        assert_eq!(decode(0x07, 0x61), Some(Event::Capture(Capture::Pressed)));
        assert_eq!(decode(0x01, 0x61), Some(Event::Capture(Capture::HalfReleased)));
        assert_eq!(decode(0x01, 0x31), Some(Event::Jog { steps: -1, pressed: false }), "0x31 has 0x11's bits: jog first");
        assert_eq!(decode(0x15, 0x21), Some(Event::Function(5)));
        assert_eq!(decode(0x10, 0x21), Some(Event::Function(0)));
        assert_eq!(decode(0x1f, 0x21), Some(Event::FnReleased));
        assert_eq!(decode(0x36, 0x21), Some(Event::FnWith(0)));
        assert_eq!(decode(0x3b, 0x21), Some(Event::Help));
        assert_eq!(decode(0x59, 0x31), Some(Event::Bluetooth(Bluetooth::On)));
        assert_eq!(decode(0x53, 0x31), Some(Event::MemoryStick { inserted: true }));
        assert_eq!(decode(0x04, 0x31), Some(Event::Program(3)), "program keys are also reported with 0x31");
        assert_eq!(decode(0x5c, 0x08), Some(Event::Program(1)));
        assert_eq!(decode(0x30, 0x41), Some(Event::Battery { inserted: false }));
        assert_eq!(decode(0x3a, 0x20), Some(Event::ThumbPhrase));
        assert_eq!(decode(0x77, 0x21), None);
        assert_eq!(decode(0x15, 0x02), None, "a kind no table has");
    }
    #[test]
    fn fn_keys_become_f13_to_f24_and_the_jog_dial_a_wheel() {
        assert_eq!(input(Event::Function(1)), Input::Key(0x68));
        assert_eq!(input(Event::Function(12)), Input::Key(0x73));
        assert_eq!(input(Event::Function(0)), Input::Nothing, "Fn+Esc has no key of its own");
        assert_eq!(input(Event::Released), Input::Release);
        assert_eq!(input(Event::Jog { steps: -3, pressed: true }), Input::Wheel { steps: -3, middle: true });
        assert_eq!(input(Event::JogPressed), Input::Middle);
        assert_eq!(input(Event::Bluetooth(Bluetooth::Pressed)), Input::Nothing);
    }
    #[test]
    fn the_four_lines_the_dsdt_offers_have_their_select_bits() {
        assert_eq!([6, 9, 10, 11].map(irq_select), [Some(0x10), Some(0x20), Some(0x40), Some(0x80)]);
        assert_eq!(irq_select(5), None);
    }
}
