//! The seat: keyboard and mouse reports as the desktop's input packets (`desktop/core/src/protocol.rs`), for the
//! display server on the `seat` channel. Keys go as physical usages, and the display server has the layout; a held
//! key repeats after 500 ms, 30 times a second; the pointer moves over the display and stays on it.

use dross_rt::{Handle, sys};
use oscar_desktop::protocol::{Input, Key, KeyState, Message, Mods, Packet};

const REPEAT_DELAY_NS: u64 = 500_000_000;
const REPEAT_EVERY_NS: u64 = 33_000_000;
/// A mouse's fourth and fifth buttons, in a report.
const BACK: u8 = 8;
const FORWARD: u8 = 16;

pub struct Seat {
    ch: Handle,
    width: i32,
    height: i32,
    x: i32,
    y: i32,
    down: bool,
    secondary: bool,
    /// The back and forward buttons.
    sides: u8,
    /// The newest held key and when it repeats next.
    held: Option<(u8, u64)>,
    /// The modifier keys, as a report has them.
    modifiers: u8,
    pending_keyboard: Option<Input>,
    pending_gamepad: Option<Input>,
    pending_touch: alloc::vec::Vec<Input>,
}

impl Seat {
    pub fn new(ch: Handle, width: u32, height: u32) -> Seat {
        let (width, height) = (width.max(1) as i32, height.max(1) as i32);
        let seat = Seat {
            ch,
            width,
            height,
            x: width / 2,
            y: height / 2,
            down: false,
            secondary: false,
            sides: 0,
            held: None,
            modifiers: 0,
            pending_keyboard: None,
            pending_gamepad: None,
            pending_touch: alloc::vec::Vec::new(),
        };
        // The pointer starts where this says, so that a wheel before any move finds the right window.
        seat.send(Input::Pointer { x: seat.x, y: seat.y, down: false });
        seat
    }

    pub fn touch_frame(&mut self, input: Input) {
        let Input::TouchFrame { device, .. } = input else {
            return;
        };
        if let Some(old) = self
            .pending_touch
            .iter_mut()
            .find(|p| matches!(p,Input::TouchFrame{device:d,..} if *d==device))
        {
            if !matches!(old, Input::TouchFrame { cancel: true, .. }) {
                *old = input;
            }
        } else if self.pending_touch.len() < 64 {
            self.pending_touch.push(input);
        }
        self.flush_keyboard();
    }

    fn send(&self, input: Input) {
        if let Ok(bytes) = Packet::new(0, 0, Message::Input(input)).encode() {
            // A full channel drops the event rather than stalling the USB driver.
            let _ = sys::channel_write(self.ch, &bytes, &[]);
        }
    }

    /// A boot keyboard report: modifiers, then up to six pressed usages. Sends the keys that moved.
    pub fn keyboard(&mut self, report: &[u8; 8], last: &[u8; 8]) {
        // Retain the newest complete physical state until the channel accepts it.
        // Coalescing snapshots cannot strand a released game key after backpressure.
        if report[2..].iter().all(|k| *k == 0 || (4..=0xdf).contains(k)) {
            self.pending_keyboard = Some(Input::KeyboardState { modifiers:report[0],keys:report[2..8].try_into().unwrap() });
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
                // Stop repeating once the repeating key is released.
                if self.held.is_some_and(|(held, _)| held == k) {
                    self.held = None;
                }
            }
        }
        for &k in &report[2..8] {
            if usable(k) && !last[2..8].contains(&k) {
                self.send_key(k, KeyState::Press);
                self.held = Some((k, sys::clock() + REPEAT_DELAY_NS));
            }
        }
    }

    fn send_key(&self, usage: u8, state: KeyState) {
        self.send(Input::SeatKey { usage, state, modifiers: self.modifiers });
    }

    /// A mouse report: buttons, relative x and y, and how far the wheel turned.
    pub fn mouse(&mut self, buttons: u8, dx: i32, dy: i32, wheel: i32) {
        self.x = self.x.saturating_add(dx).clamp(0, self.width - 1);
        self.y = self.y.saturating_add(dy).clamp(0, self.height - 1);
        let down = buttons & 1 != 0;
        // A report that only turns the wheel doesn't move the pointer or press anything.
        if dx != 0 || dy != 0 || down != self.down || wheel == 0 {
            self.down = down;
            self.send(Input::Pointer { x: self.x, y: self.y, down });
        }
        let secondary = buttons & 2 != 0;
        if secondary && !self.secondary {
            self.send(Input::SecondaryPress { x: 0, y: 0 });
        }
        self.secondary = secondary;
        let sides = buttons & (BACK | FORWARD);
        for (button, logical) in [(BACK, Key::Back), (FORWARD, Key::Forward)] {
            let moved = (sides ^ self.sides) & button != 0;
            if moved {
                let state = if sides & button != 0 { KeyState::Press } else { KeyState::Release };
                self.send(Input::Key { usage: 0, logical, state, mods: Mods::default() });
            }
        }
        self.sides = sides;
        if wheel != 0 {
            self.send(Input::Wheel { x: 0, y: 0, delta: wheel });
        }
    }

    /// Sends a repeat if one is due; the time of the next one, if a key is held.
    pub fn gamepad(&mut self, state: deck_input::Controller) {
        self.pending_gamepad=Some(Input::Gamepad{buttons:state.buttons,axes:state.axes});
        self.flush_keyboard();
    }
    /// A reset loses the old device's held input state. Deliver releases before
    /// fresh leaf TDs or a successful resume acknowledgement; do not leave a
    /// repeating key active across reset or drop a pointer release under load.
    pub fn release_reset_hid(&mut self,keyboard:bool,mouse:bool,end:u64)->Result<(),dross_rt::Error> {
        if keyboard {self.held=None;self.modifiers=0;self.pending_keyboard=None;}
        for input in [keyboard.then_some(Input::KeyboardState{modifiers:0,keys:[0;6]}),
            mouse.then_some(Input::Pointer{x:self.x,y:self.y,down:false})].into_iter().flatten() {
            let bytes=Packet::new(0,0,Message::Input(input)).encode().map_err(|_|dross_rt::Error::InvalidArgs)?;
            loop {
                match sys::channel_write(self.ch,&bytes,&[]) {
                    Ok(())=>break,
                    Err(dross_rt::Error::ShouldWait) if sys::clock()<end=>sys::yield_now(),
                    Err(dross_rt::Error::ShouldWait)=>return Err(dross_rt::Error::TimedOut),
                    Err(error)=>return Err(error),
                }
            }
        }
        if mouse {self.down=false;}
        Ok(())
    }
    fn flush_keyboard(&mut self) {
        self.pending_touch.retain(|input| {
            Packet::new(0, 0, Message::Input(*input))
                .encode()
                .map_or(true, |bytes| {
                    sys::channel_write(self.ch, &bytes, &[]).is_err()
                })
        });
        if let Some(input) = self.pending_keyboard {
            if let Ok(bytes) = Packet::new(0, 0, Message::Input(input)).encode() {
                if sys::channel_write(self.ch, &bytes, &[]).is_ok() {
                    self.pending_keyboard = None;
                }
            }
        }
        if let Some(input)=self.pending_gamepad {
            if let Ok(bytes)=Packet::new(0,0,Message::Input(input)).encode() {
                if sys::channel_write(self.ch,&bytes,&[]).is_ok() { self.pending_gamepad=None; }
            }
        }
    }
    pub fn repeat(&mut self) -> Option<u64> {
        self.flush_keyboard();
        let now=sys::clock();
        if let Some((usage,at))=self.held {
            if now>=at { self.send_key(usage,KeyState::Repeat); self.held=Some((usage,now+REPEAT_EVERY_NS)); }
        }
        let repeat = self.held.map(|(_, at)| at);
        match (
            repeat,
            self.pending_keyboard.is_some()
                || self.pending_gamepad.is_some()
                || !self.pending_touch.is_empty(),
        ) {
            (Some(at), true) => Some(at.min(now + 1_000_000)),
            (None, true) => Some(now + 1_000_000),
            (at, false) => at,
        }
    }

}

/// A key, as opposed to no key or a report that too many are down.
fn usable(k: u8) -> bool {
    (4..=0xdf).contains(&k)
}
