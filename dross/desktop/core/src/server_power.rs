//! The power key and the system's own windows.
//!
//! The power key asks the launcher for its Shut Down / Restart / Cancel dialog (`take_power_request`). What a press
//! does depends on the kind of machine, which the session says (`set_power_key`): on a computer ([`PowerKey::Dialog`])
//! a press asks at once; on a phone ([`PowerKey::Lock`]) a short press locks the screen, or wakes the lock screen, and
//! holding the key for [`HOLD_NS`] asks. A platform's own long hold (forced power-off or reset) is below all this.
//!
//! The lock screen covers everything in black, as a phone's screen is off, until the screen is touched or the key
//! pressed again: then it says how to unlock, for [`LOCK_FACE_NS`]. A swipe up of a fifth of the screen unlocks; so
//! does Enter on a keyboard. Nothing under it hears any input meanwhile.
//!
//! A system window (a client connected with `set_system`, the launcher's power dialog) opens in the middle of the
//! screen at its own size, above every other window, the lock screen included, and keeps focus: while one is open,
//! presses anywhere else go nowhere and bring it forward, and the window server's own keys (switching windows, the
//! launcher's hot key) do nothing.
use super::*;
use crate::protocol::TouchPhase;

/// How long the phone's power key is held before it asks for the dialog rather than locking.
pub const HOLD_NS: u64 = 800_000_000;
/// How long the lock screen says how to unlock after a touch or a press.
pub const LOCK_FACE_NS: u64 = 10_000_000_000;

/// What the power key does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PowerKey {
    /// A press asks for the power dialog: a computer.
    #[default]
    Dialog,
    /// A short press locks the screen; holding it asks for the dialog: a phone.
    Lock,
}

/// The lock screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Lock {
    /// Until when it says how to unlock; otherwise it's black.
    pub face_until: Option<u64>,
    /// Where a touch or a press that may be a swipe began, by touch ID (pointer: none).
    pub swipe: Option<(Option<u32>, i32)>,
}

#[derive(Default)]
pub(super) struct Power {
    pub key: PowerKey,
    /// When the power key went down, if it's down, and whether holding it has already asked.
    pub down: Option<(u64, bool)>,
    pub wanted: bool,
    /// The focused window before the first system dialog opened (None on Home).
    pub previous_focus: Option<u32>,
    pub now: u64,
    /// A press outside a system window, whose release and moves go nowhere either: the pointer's (None), or a touch's.
    pub refused: Vec<Option<u32>>,
}

impl Server {
    /// What the power key does on this machine.
    pub fn set_power_key(&mut self, key: PowerKey) {
        self.power.key = key;
    }
    /// This client's windows are the system's: centered, above everything and modal to it all.
    pub fn set_system(&mut self, client: Client) {
        self.system.push(client);
        self.centered.push(client);
    }
    /// Whether the power key asked for the dialog since last asked. Only with a launcher listening.
    pub fn take_power_request(&mut self) -> bool {
        core::mem::take(&mut self.power.wanted) && self.desktop.launcher
    }
    /// Whether the lock screen is up.
    pub fn locked(&self) -> bool {
        self.desktop.lock.is_some()
    }
    /// Locks the screen now.
    pub fn lock(&mut self) {
        if self.desktop.lock.is_none() {
            self.desktop.lock = Some(Lock::default());
            self.add_damage(self.screen.bounds());
        }
    }
    /// The clock, which the window server gives before each turn's input: holding the power key, and the lock
    /// screen's words, go by it.
    pub fn tick(&mut self, now: u64) {
        self.power.now = now;
        if let Some((at, false)) = self.power.down
            && self.power.key == PowerKey::Lock
            && now.saturating_sub(at) >= HOLD_NS
        {
            self.power.down = Some((at, true));
            self.power.wanted = true;
        }
        if let Some(lock) = &mut self.desktop.lock
            && lock.face_until.is_some_and(|until| now >= until)
        {
            lock.face_until = None;
            self.add_damage(self.screen.bounds());
        }
    }
    /// When `tick` next has something to do, if anything.
    pub fn power_deadline(&self) -> Option<u64> {
        let hold = match self.power.down {
            Some((at, false)) if self.power.key == PowerKey::Lock => Some(at.saturating_add(HOLD_NS)),
            _ => None,
        };
        let face = self.desktop.lock.and_then(|lock| lock.face_until);
        match (hold, face) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
    /// The power key went down or up. Taken here; the focused window hears it too unless the screen is locked.
    pub(super) fn power_key(&mut self, state: KeyState, out: &mut Vec<Delivery>) {
        let now = self.power.now;
        match (self.power.key, state) {
            (PowerKey::Dialog, KeyState::Press) => self.power.wanted = true,
            (PowerKey::Lock, KeyState::Press) => self.power.down = Some((now, false)),
            (PowerKey::Lock, KeyState::Release) => {
                // A short press: lock, or show the locked screen's words. A hold has already asked for the dialog.
                if let Some((_, false)) = self.power.down.take() {
                    if self.phone_lock_enabled() {
                        if self.system_window().is_none() { self.phone_power_press(out); }
                    } else if self.desktop.lock.is_some() {
                        self.show_lock_face();
                    } else if self.system_window().is_none() {
                        self.lock();
                    }
                }
            }
            _ => {}
        }
    }
    fn show_lock_face(&mut self) {
        let until = self.power.now.saturating_add(LOCK_FACE_NS);
        if let Some(lock) = &mut self.desktop.lock {
            lock.face_until = Some(until);
            self.add_damage(self.screen.bounds());
        }
    }
    fn unlock(&mut self) {
        self.desktop.lock = None;
        self.add_damage(self.screen.bounds());
    }
    /// The topmost system window.
    pub(super) fn system_window(&self) -> Option<u32> {
        self.windows.iter().rfind(|w| w.system).map(|w| w.id)
    }
    fn is_system(&self, id: u32) -> bool {
        self.windows.iter().any(|w| w.id == id && w.system)
    }
    /// Where focus may go: while a system window is open, only to one.
    pub(super) fn focus_allowed(&self, id: Option<u32>) -> Option<u32> {
        match self.system_window() {
            Some(system) if !id.is_some_and(|id| self.is_system(id)) => Some(system),
            _ => id,
        }
    }
    /// The power key, as the layout makes it out of a seat key or as it comes named.
    fn power_input(&self, input: &Input) -> bool {
        match *input {
            Input::Key { logical, .. } => logical == Key::Power,
            Input::SeatKey { usage, .. } => usage == 0x66,
            _ => false,
        }
    }
    /// Whether this input stops here, for a system window or the lock screen: a press outside the system window, or
    /// anything the lock screen takes.
    pub(super) fn power_guard(&mut self, input: &Input, out: &mut Vec<Delivery>) -> bool {
        // A touch frame becomes touches, which come back through here.
        if matches!(input, Input::TouchFrame { .. } | Input::KeyboardState { .. }) || self.power_input(input) {
            return false;
        }
        if let Some(system) = self.system_window() {
            return self.system_guard(system, input, out);
        }
        if self.desktop.lock.is_some() {
            self.lock_input(input);
            return true;
        }
        false
    }
    fn system_guard(&mut self, system: u32, input: &Input, out: &mut Vec<Delivery>) -> bool {
        let inside = |s: &Self, x: i32, y: i32| s.windows.iter().any(|w| w.system && w.frame().contains(x, y));
        let (who, at, down, up) = match *input {
            Input::Pointer { x, y, down } => (None, (x, y), down && !self.down, !down),
            Input::Touch { id, x, y, phase, .. } => (
                Some(id),
                (x, y),
                phase == TouchPhase::Down,
                matches!(phase, TouchPhase::Up | TouchPhase::Cancel),
            ),
            Input::Wheel { .. } | Input::SecondaryPress { .. } => {
                return !inside(self, self.pointer.0, self.pointer.1);
            }
            // Keys go to the focused window, which is the system window.
            _ => return false,
        };
        if self.power.refused.contains(&who) {
            if up {
                self.power.refused.retain(|r| *r != who);
            }
            return true;
        }
        if down && !inside(self, at.0, at.1) {
            self.power.refused.push(who);
            self.raise(system);
            self.set_focus(Some(system), out);
            return true;
        }
        !inside(self, at.0, at.1) && self.capture != Some(system)
    }
    /// Input while locked: a touch, a press or a key shows how to unlock; a swipe up, or Enter, unlocks.
    fn lock_input(&mut self, input: &Input) {
        let height = self.screen.height() as i32;
        let swiped = |from: i32, to: i32| from - to >= height / 5;
        let Some(lock) = self.desktop.lock else { return };
        match *input {
            Input::Touch { id, y, phase, .. } => match phase {
                TouchPhase::Down => {
                    self.desktop.lock.as_mut().unwrap().swipe = Some((Some(id), y));
                    self.show_lock_face();
                }
                TouchPhase::Move | TouchPhase::Up => {
                    if let Some((Some(who), from)) = lock.swipe
                        && who == id
                    {
                        if swiped(from, y) {
                            self.unlock();
                        } else if phase == TouchPhase::Up {
                            self.desktop.lock.as_mut().unwrap().swipe = None;
                        }
                    }
                }
                TouchPhase::Cancel => self.desktop.lock.as_mut().unwrap().swipe = None,
            },
            Input::Pointer { y, down, .. } => {
                match (lock.swipe, down) {
                    (None, true) if !self.down => {
                        self.desktop.lock.as_mut().unwrap().swipe = Some((None, y));
                        self.show_lock_face();
                    }
                    (Some((None, from)), _) if swiped(from, y) => self.unlock(),
                    (Some((None, _)), false) => self.desktop.lock.as_mut().unwrap().swipe = None,
                    _ => {}
                }
                self.down = down;
            }
            Input::Key { logical: Key::Enter, state: KeyState::Press, .. } => self.unlock(),
            Input::SeatKey { usage: 0x28 | 0x58, state: KeyState::Press, .. } => self.unlock(),
            Input::Key { state: KeyState::Press, .. } | Input::SeatKey { state: KeyState::Press, .. } => self.show_lock_face(),
            _ => {}
        }
    }
}

/// The lock screen: black, and while it's awake, what it is and how to unlock it.
pub(super) fn paint_lock(lock: &Lock, c: &mut impl Painter) {
    let bounds = c.bounds();
    c.fill(bounds, 0x000000);
    if lock.face_until.is_none() {
        return;
    }
    let lines: [(&str, u32); 2] = [("Locked", 0xd8d8d8), ("Swipe up to unlock", 0x9a9a9a)];
    let char_w = crate::canvas::char_w();
    let middle = bounds.y + bounds.h as i32 * 2 / 3;
    for (row, (text, color)) in lines.iter().enumerate() {
        let width = text.chars().count() as i32 * char_w;
        let x = bounds.x + (bounds.w as i32 - width) / 2;
        let y = middle + row as i32 * 24;
        c.text(x, y, text, *color, bounds);
    }
    // A bar where the swipe starts.
    let bar = Rect::new(bounds.x + bounds.w as i32 / 2 - 40, bounds.y + bounds.h as i32 - 24, 80, 4);
    c.fill(bar, 0x6e6e6e);
}
