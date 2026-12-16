//! The window server's input as the events vkQuake hears through its SDL calls.
//!
//! A keyboard report holds every key that's down, so what changed since the last one is what happened. The pointer
//! has a position, so its motion is the difference. The seat keeps the pointer on the display, so looking around
//! with the mouse stops at the display's edge.
use std::collections::VecDeque;

/// SDL's number for the mouse's first button. It calls the wheel's button 2.
const BUTTON_LEFT: u8 = 1;
const BUTTON_RIGHT: u8 = 3;

/// What the engine hears. `sdl.c` turns one into an `SDL_Event`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Quit,
    Focus(bool),
    /// A key, by USB usage, which is SDL's scancode.
    Key { scancode: u8, down: bool, keycode: i32 },
    /// A character typed, for the console and chat.
    Text(u8),
    Motion { x: i32, y: i32, dx: i32, dy: i32 },
    Button { button: u8, down: bool, x: i32, y: i32 },
    Wheel(i32),
    /// The first report from a gamepad.
    GamepadAdded,
}

impl Event {
    /// `sdl.c`'s fields: kind and four numbers.
    pub fn fields(self) -> [i32; 5] {
        match self {
            Event::Quit => [0, 0, 0, 0, 0],
            Event::Focus(focused) => [1, focused as i32, 0, 0, 0],
            Event::Key { scancode, down, keycode } => [2, scancode as i32, down as i32, keycode, 0],
            Event::Text(character) => [3, character as i32, 0, 0, 0],
            Event::Motion { x, y, dx, dy } => [4, x, y, dx, dy],
            Event::Button { button, down, x, y } => [5, button as i32, down as i32, x, y],
            Event::Wheel(delta) => [6, delta, 0, 0, 0],
            Event::GamepadAdded => [7, 0, 0, 0, 0],
        }
    }
}

/// What the keycode of a key is: its character on a US keyboard, for yes and no prompts.
fn keycode(usage: u8) -> i32 {
    match usage {
        4..=29 => (b'a' + usage - 4) as i32,
        30..=38 => (b'1' + usage - 30) as i32,
        39 => b'0' as i32,
        _ => 0,
    }
}

/// `SDL_CONTROLLER_BUTTON_*` to the bit of the window server's gamepad report: A B X Y L1 R1 Select Start Steam QAM L3
/// R3 Up Right Down Left L4 L5 R4 R5 left-pad right-pad L2 R2. Touchpad is either pad.
const BUTTON_BITS: [&[u32]; 21] = [
    &[0],      // A
    &[1],      // B
    &[2],      // X
    &[3],      // Y
    &[6],      // back
    &[8],      // guide
    &[7],      // start
    &[10],     // left stick
    &[11],     // right stick
    &[4],      // left shoulder
    &[5],      // right shoulder
    &[12],     // up
    &[14],     // down
    &[15],     // left
    &[13],     // right
    &[9],      // misc
    &[18],     // upper right paddle
    &[16],     // upper left paddle
    &[19],     // lower right paddle
    &[17],     // lower left paddle
    &[20, 21], // touchpad
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gamepad {
    pub buttons: u32,
    /// LX LY RX RY LT RT, which are SDL's axes in SDL's order and sense.
    pub axes: [i16; 6],
}

impl Gamepad {
    pub fn button(&self, button: i32) -> bool {
        usize::try_from(button)
            .ok()
            .and_then(|button| BUTTON_BITS.get(button))
            .is_some_and(|bits| bits.iter().any(|bit| self.buttons & (1 << bit) != 0))
    }
    pub fn axis(&self, axis: i32) -> i16 {
        usize::try_from(axis).ok().and_then(|axis| self.axes.get(axis)).copied().unwrap_or(0)
    }
}

#[derive(Default)]
pub struct Translator {
    pub events: VecDeque<Event>,
    modifiers: u8,
    keys: [u8; 6],
    /// Where the pointer last was, if it's known since focus last changed.
    pointer: Option<(i32, i32)>,
    last_position: (i32, i32),
    down: bool,
    secondary: bool,
    /// The window server says when the other button is let go. One from before it did says only that it was pressed.
    hears_release: bool,
    pub gamepad: Option<Gamepad>,
}

impl Translator {
    pub fn new(hears_release: bool) -> Self {
        Self { hears_release, ..Self::default() }
    }

    pub fn close(&mut self) {
        self.events.push_back(Event::Quit);
    }

    /// Losing focus releases everything, as nothing will say it was let go.
    pub fn focus(&mut self, focused: bool) {
        if !focused {
            self.keyboard(0, [0; 6]);
            let (x, y) = self.last_position;
            if self.down {
                self.down = false;
                self.events.push_back(Event::Button { button: BUTTON_LEFT, down: false, x, y });
            }
            self.secondary(false, x, y);
            self.pointer = None;
        }
        self.events.push_back(Event::Focus(focused));
    }

    pub fn keyboard(&mut self, modifiers: u8, keys: [u8; 6]) {
        for bit in 0..8 {
            let was = self.modifiers & (1 << bit) != 0;
            let now = modifiers & (1 << bit) != 0;
            if was != now {
                self.key(0xe0 + bit, now);
            }
        }
        let previous = self.keys;
        for &usage in previous.iter().filter(|&&k| k != 0 && !keys.contains(&k)) {
            self.key(usage, false);
        }
        for &usage in keys.iter().filter(|&&k| k != 0 && !previous.contains(&k)) {
            self.key(usage, true);
        }
        self.modifiers = modifiers;
        self.keys = keys;
    }

    fn key(&mut self, scancode: u8, down: bool) {
        self.events.push_back(Event::Key { scancode, down, keycode: keycode(scancode) });
    }

    /// A character the seat produced, repeats included. Only ones the engine's console takes.
    pub fn character(&mut self, character: char) {
        if character.is_ascii_graphic() || character == ' ' {
            self.events.push_back(Event::Text(character as u8));
        }
    }

    pub fn pointer(&mut self, x: i32, y: i32, down: bool) {
        self.last_position = (x, y);
        if let Some((from_x, from_y)) = self.pointer
            && (from_x, from_y) != (x, y)
        {
            let (dx, dy) = (x - from_x, y - from_y);
            // Motion the engine hasn't asked for yet adds up: it may be busy for seconds.
            match self.events.back_mut() {
                Some(Event::Motion { x: at_x, y: at_y, dx: total_x, dy: total_y }) => {
                    (*at_x, *at_y) = (x, y);
                    *total_x += dx;
                    *total_y += dy;
                }
                _ => self.events.push_back(Event::Motion { x, y, dx, dy }),
            }
        }
        self.pointer = Some((x, y));
        if down != self.down {
            self.down = down;
            self.events.push_back(Event::Button { button: BUTTON_LEFT, down, x, y });
        }
    }

    fn secondary(&mut self, down: bool, x: i32, y: i32) {
        if down != self.secondary {
            self.secondary = down;
            self.events.push_back(Event::Button { button: BUTTON_RIGHT, down, x, y });
        }
    }

    pub fn secondary_press(&mut self, x: i32, y: i32) {
        self.secondary(true, x, y);
        if !self.hears_release {
            self.secondary(false, x, y);
        }
    }

    pub fn secondary_release(&mut self, x: i32, y: i32) {
        self.secondary(false, x, y);
    }

    pub fn wheel(&mut self, delta: i32) {
        self.events.push_back(Event::Wheel(delta));
    }

    pub fn gamepad_report(&mut self, buttons: u32, axes: [i16; 6]) {
        if self.gamepad.is_none() {
            self.events.push_back(Event::GamepadAdded);
        }
        self.gamepad = Some(Gamepad { buttons, axes });
    }

    /// Where the pointer is on the window, for menus.
    pub fn position(&self) -> (i32, i32, bool) {
        (self.last_position.0, self.last_position.1, self.down)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(t: &mut Translator) -> Vec<Event> {
        t.events.drain(..).collect()
    }

    fn key(scancode: u8, down: bool) -> Event {
        Event::Key { scancode, down, keycode: keycode(scancode) }
    }

    #[test]
    fn a_keyboard_report_says_what_changed() {
        let mut t = Translator::default();
        t.keyboard(0, [4, 0, 0, 0, 0, 0]);
        assert_eq!(drain(&mut t), [Event::Key { scancode: 4, down: true, keycode: 'a' as i32 }]);
        t.keyboard(0, [4, 5, 0, 0, 0, 0]);
        assert_eq!(drain(&mut t), [key(5, true)]);
        t.keyboard(0, [5, 0, 0, 0, 0, 0]);
        assert_eq!(drain(&mut t), [key(4, false)]);
        t.keyboard(0, [5, 0, 0, 0, 0, 0]);
        assert_eq!(drain(&mut t), []);
    }

    #[test]
    fn modifiers_are_their_own_keys() {
        let mut t = Translator::default();
        t.keyboard(0b0000_0010, [0; 6]);
        assert_eq!(drain(&mut t), [key(0xe1, true)]);
        t.keyboard(0b0100_0000, [0; 6]);
        assert_eq!(drain(&mut t), [key(0xe1, false), key(0xe6, true)]);
    }

    #[test]
    fn losing_focus_lets_everything_go_and_forgets_the_pointer() {
        let mut t = Translator::default();
        t.keyboard(1, [26, 0, 0, 0, 0, 0]);
        t.pointer(10, 20, true);
        drain(&mut t);
        t.focus(false);
        assert_eq!(
            drain(&mut t),
            [
                key(0xe0, false),
                key(26, false),
                Event::Button { button: 1, down: false, x: 10, y: 20 },
                Event::Focus(false)
            ]
        );
        // The next position has nothing to be a motion from.
        t.pointer(300, 300, false);
        assert_eq!(drain(&mut t), []);
    }

    #[test]
    fn pointer_motion_is_the_difference() {
        let mut t = Translator::default();
        t.pointer(100, 100, false);
        assert_eq!(drain(&mut t), []);
        t.pointer(103, 98, false);
        assert_eq!(drain(&mut t), [Event::Motion { x: 103, y: 98, dx: 3, dy: -2 }]);
        t.pointer(103, 98, false);
        assert_eq!(drain(&mut t), []);
    }

    #[test]
    fn motion_not_yet_taken_adds_up() {
        let mut t = Translator::default();
        t.pointer(0, 0, false);
        for x in 1..=1000 {
            t.pointer(x, x / 2, false);
        }
        assert_eq!(drain(&mut t), [Event::Motion { x: 1000, y: 500, dx: 1000, dy: 500 }]);
        t.pointer(1001, 500, false);
        t.wheel(1);
        t.pointer(1002, 500, false);
        assert_eq!(
            drain(&mut t),
            [
                Event::Motion { x: 1001, y: 500, dx: 1, dy: 0 },
                Event::Wheel(1),
                Event::Motion { x: 1002, y: 500, dx: 1, dy: 0 }
            ]
        );
    }

    #[test]
    fn a_press_comes_after_the_motion_that_led_to_it() {
        let mut t = Translator::default();
        t.pointer(0, 0, false);
        t.pointer(5, 5, true);
        assert_eq!(
            drain(&mut t),
            [Event::Motion { x: 5, y: 5, dx: 5, dy: 5 }, Event::Button { button: 1, down: true, x: 5, y: 5 }]
        );
        t.pointer(5, 5, false);
        assert_eq!(drain(&mut t), [Event::Button { button: 1, down: false, x: 5, y: 5 }]);
    }

    #[test]
    fn the_other_button_is_held_until_its_release() {
        let mut t = Translator::new(true);
        let right = |down, x, y| Event::Button { button: 3, down, x, y };
        t.secondary_press(7, 8);
        t.secondary_release(9, 8);
        assert_eq!(drain(&mut t), [right(true, 7, 8), right(false, 9, 8)]);
        // Let go when focus goes, and once.
        t.secondary_press(7, 8);
        t.focus(false);
        t.secondary_release(7, 8);
        assert_eq!(drain(&mut t), [right(true, 7, 8), right(false, 0, 0), Event::Focus(false)]);
    }

    #[test]
    fn the_other_button_is_a_press_and_a_release() {
        let mut t = Translator::default();
        t.secondary_press(7, 8);
        assert_eq!(
            drain(&mut t),
            [Event::Button { button: 3, down: true, x: 7, y: 8 }, Event::Button { button: 3, down: false, x: 7, y: 8 }]
        );
    }

    #[test]
    fn only_characters_the_console_takes_are_text() {
        let mut t = Translator::default();
        t.character('q');
        t.character(' ');
        t.character('\u{e9}');
        t.character('\n');
        assert_eq!(drain(&mut t), [Event::Text(b'q'), Event::Text(b' ')]);
    }

    #[test]
    fn the_first_gamepad_report_adds_it() {
        let mut t = Translator::default();
        t.gamepad_report(1, [100, -100, 0, 0, 0, 32767]);
        assert_eq!(drain(&mut t), [Event::GamepadAdded]);
        t.gamepad_report(0, [0; 6]);
        assert_eq!(drain(&mut t), []);
    }

    #[test]
    fn gamepad_buttons_and_axes_are_sdls() {
        let up = 1 << 12;
        let right_pad = 1 << 21;
        let pad = Gamepad { buttons: 1 | up | right_pad, axes: [1, 2, 3, 4, 5, 6] };
        assert!(pad.button(0), "A");
        assert!(!pad.button(1), "B");
        assert!(pad.button(11), "up");
        assert!(!pad.button(12), "down");
        assert!(pad.button(20), "either pad");
        assert!(!pad.button(21), "past the last");
        assert!(!pad.button(-1));
        assert_eq!(pad.axis(5), 6);
        assert_eq!(pad.axis(6), 0);
    }

    #[test]
    fn every_event_has_a_kind_of_its_own() {
        let events = [
            Event::Quit,
            Event::Focus(true),
            Event::Key { scancode: 4, down: true, keycode: 97 },
            Event::Text(97),
            Event::Motion { x: 1, y: 2, dx: 3, dy: 4 },
            Event::Button { button: 1, down: true, x: 2, y: 3 },
            Event::Wheel(1),
            Event::GamepadAdded,
        ];
        for (kind, event) in events.iter().enumerate() {
            assert_eq!(event.fields()[0], kind as i32);
        }
        assert_eq!(events[4].fields(), [4, 1, 2, 3, 4]);
        assert_eq!(events[2].fields(), [2, 4, 1, 97, 0]);
    }
}
