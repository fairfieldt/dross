//! The window server's input as the events SDL's video driver sends on (`platform/dross.h`).
//!
//! A keyboard report holds every key that's down, so what changed since the last one is what happened.
use std::collections::VecDeque;

const BUTTON_LEFT: u8 = 1;
const BUTTON_RIGHT: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Quit,
    Focus(bool),
    /// A key, by USB usage, which is SDL's scancode.
    Key {
        scancode: u8,
        down: bool,
    },
    Text(char),
    Motion {
        x: i32,
        y: i32,
    },
    Button {
        button: u8,
        down: bool,
    },
    Wheel(i32),
    Resized {
        width: u32,
        height: u32,
    },
}

impl Event {
    /// `struct oscar_event`'s fields.
    pub fn fields(self) -> [i32; 3] {
        match self {
            Event::Quit => [0, 0, 0],
            Event::Focus(focused) => [1, focused as i32, 0],
            Event::Key { scancode, down } => [2, scancode as i32, down as i32],
            Event::Text(character) => [3, character as i32, 0],
            Event::Motion { x, y } => [4, x, y],
            Event::Button { button, down } => [5, button as i32, down as i32],
            Event::Wheel(delta) => [6, delta, 0],
            Event::Resized { width, height } => [7, width as i32, height as i32],
        }
    }
}

#[derive(Default)]
pub struct Translator {
    pub events: VecDeque<Event>,
    modifiers: u8,
    keys: [u8; 6],
    position: Option<(i32, i32)>,
    down: bool,
    secondary: bool,
    /// The window server says when the other button is let go. One from before it did says only that it was pressed.
    hears_release: bool,
}

impl Translator {
    pub fn new(hears_release: bool) -> Self {
        Self {
            hears_release,
            ..Self::default()
        }
    }

    /// Losing focus releases everything, as nothing will say it was let go.
    pub fn focus(&mut self, focused: bool) {
        if !focused {
            self.keyboard(0, [0; 6]);
            if std::mem::take(&mut self.down) {
                self.events.push_back(Event::Button {
                    button: BUTTON_LEFT,
                    down: false,
                });
            }
            self.secondary(false);
        }
        self.events.push_back(Event::Focus(focused));
    }

    pub fn keyboard(&mut self, modifiers: u8, keys: [u8; 6]) {
        for bit in 0..8 {
            let now = modifiers & (1 << bit) != 0;
            if now != (self.modifiers & (1 << bit) != 0) {
                self.events.push_back(Event::Key {
                    scancode: 0xe0 + bit,
                    down: now,
                });
            }
        }
        let previous = self.keys;
        for &scancode in previous.iter().filter(|&&k| k != 0 && !keys.contains(&k)) {
            self.events.push_back(Event::Key {
                scancode,
                down: false,
            });
        }
        for &scancode in keys.iter().filter(|&&k| k != 0 && !previous.contains(&k)) {
            self.events.push_back(Event::Key {
                scancode,
                down: true,
            });
        }
        (self.modifiers, self.keys) = (modifiers, keys);
    }

    pub fn text(&mut self, text: &str) {
        self.events
            .extend(text.chars().filter(|c| !c.is_control()).map(Event::Text));
    }

    fn motion(&mut self, x: i32, y: i32) {
        if self.position.replace((x, y)) == Some((x, y)) {
            return;
        }
        // Only the last of the moves the program hasn't asked for yet matters: it may be busy for seconds.
        match self.events.back_mut() {
            Some(Event::Motion { x: at_x, y: at_y }) => (*at_x, *at_y) = (x, y),
            _ => self.events.push_back(Event::Motion { x, y }),
        }
    }

    pub fn pointer(&mut self, x: i32, y: i32, down: bool) {
        self.motion(x, y);
        if down != self.down {
            self.down = down;
            self.events.push_back(Event::Button {
                button: BUTTON_LEFT,
                down,
            });
        }
    }

    /// A touch cancelled: the button is let go where it is.
    pub fn cancel(&mut self) {
        if let Some((x, y)) = self.position {
            self.pointer(x, y, false);
        }
    }

    fn secondary(&mut self, down: bool) {
        if down != self.secondary {
            self.secondary = down;
            self.events.push_back(Event::Button {
                button: BUTTON_RIGHT,
                down,
            });
        }
    }

    pub fn secondary_press(&mut self, x: i32, y: i32) {
        self.motion(x, y);
        self.secondary(true);
        if !self.hears_release {
            self.secondary(false);
        }
    }

    pub fn secondary_release(&mut self, x: i32, y: i32) {
        self.motion(x, y);
        self.secondary(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(t: &mut Translator) -> Vec<Event> {
        t.events.drain(..).collect()
    }

    #[test]
    fn a_keyboard_report_says_what_changed() {
        let mut t = Translator::default();
        t.keyboard(0b10, [4, 0, 0, 0, 0, 0]);
        assert_eq!(
            drain(&mut t),
            [
                Event::Key {
                    scancode: 0xe1,
                    down: true
                },
                Event::Key {
                    scancode: 4,
                    down: true
                }
            ]
        );
        t.keyboard(0, [5, 0, 0, 0, 0, 0]);
        assert_eq!(
            drain(&mut t),
            [
                Event::Key {
                    scancode: 0xe1,
                    down: false
                },
                Event::Key {
                    scancode: 4,
                    down: false
                },
                Event::Key {
                    scancode: 5,
                    down: true
                }
            ]
        );
    }

    #[test]
    fn a_press_comes_after_the_motion_that_led_to_it() {
        let mut t = Translator::default();
        t.pointer(1, 1, false);
        t.pointer(5, 6, true);
        assert_eq!(
            drain(&mut t),
            [
                Event::Motion { x: 5, y: 6 },
                Event::Button {
                    button: 1,
                    down: true
                }
            ]
        );
        t.pointer(5, 6, false);
        assert_eq!(
            drain(&mut t),
            [Event::Button {
                button: 1,
                down: false
            }]
        );
        t.secondary_press(7, 8);
        assert_eq!(
            drain(&mut t),
            [
                Event::Motion { x: 7, y: 8 },
                Event::Button {
                    button: 3,
                    down: true
                },
                Event::Button {
                    button: 3,
                    down: false
                }
            ]
        );
    }

    #[test]
    fn the_other_button_is_held_until_its_release() {
        let mut t = Translator::new(true);
        let right = |down| Event::Button { button: 3, down };
        t.secondary_press(7, 8);
        t.pointer(9, 9, false);
        t.secondary_release(10, 9);
        assert_eq!(
            drain(&mut t),
            [
                Event::Motion { x: 7, y: 8 },
                right(true),
                Event::Motion { x: 10, y: 9 },
                right(false)
            ]
        );
        // Let go when focus goes, and once.
        t.secondary_press(10, 9);
        t.focus(false);
        t.secondary_release(10, 9);
        assert_eq!(
            drain(&mut t),
            [right(true), right(false), Event::Focus(false)]
        );
    }

    #[test]
    fn losing_focus_lets_everything_go() {
        let mut t = Translator::default();
        t.keyboard(0, [26, 0, 0, 0, 0, 0]);
        t.pointer(1, 2, true);
        drain(&mut t);
        t.focus(false);
        assert_eq!(
            drain(&mut t),
            [
                Event::Key {
                    scancode: 26,
                    down: false
                },
                Event::Button {
                    button: 1,
                    down: false
                },
                Event::Focus(false)
            ]
        );
    }

    #[test]
    fn text_is_what_was_typed_without_control_characters() {
        let mut t = Translator::default();
        t.text("a\u{e9}\n");
        assert_eq!(drain(&mut t), [Event::Text('a'), Event::Text('\u{e9}')]);
    }

    #[test]
    fn every_event_has_the_kind_dross_h_gives_it() {
        let events = [
            Event::Quit,
            Event::Focus(true),
            Event::Key {
                scancode: 1,
                down: true,
            },
            Event::Text('a'),
            Event::Motion { x: 1, y: 2 },
            Event::Button {
                button: 1,
                down: true,
            },
            Event::Wheel(1),
            Event::Resized {
                width: 1,
                height: 2,
            },
        ];
        for (kind, event) in events.iter().enumerate() {
            assert_eq!(event.fields()[0], kind as i32);
        }
    }
}
