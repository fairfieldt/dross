//! Keyboard layouts, between the seats and the window server. A seat reports which physical keys moved, as USB HID
//! usages. This says what they mean on the user's layout: the logical key and the text it types, if any. A layout is
//! only data (`layouts.rs`), so adding one means adding a table.
use crate::layouts::{self, US};
use crate::protocol::{Key, KeyState, Mods};
use alloc::{string::String, vec, vec::Vec};

/// What a key makes at one modifier level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    None,
    /// One or several scalars.
    Text(&'static str),
    /// Types nothing yet, and changes what the next key types. This is what it is by itself.
    Dead(char),
}

/// One physical key on a layout: plain, with Shift, with AltGr, and with both.
pub struct Row {
    pub usage: u8,
    pub levels: [Level; 4],
}

pub struct Layout {
    pub name: &'static str,
    /// Right Alt reaches the third and fourth levels, rather than being Alt.
    pub altgr: bool,
    /// What's different from the US layout. A key not here is what it is there.
    pub rows: &'static [Row],
    /// Each dead key, and what it makes of the next key, as pairs of scalars: the next key, then the result.
    pub dead: &'static [(char, &'static str)],
    /// Goes through the test composer while a text control has focus.
    pub composes: bool,
}
impl Layout {
    fn row(&self, usage: u8) -> Option<&'static Row> {
        self.rows
            .iter()
            .chain(US.rows)
            .find(|row| row.usage == usage)
    }
    /// What a dead key makes of the text of the next key. With nothing to make, both are typed.
    fn compose(&self, dead: char, next: &str) -> String {
        if next == " " {
            return String::from(dead);
        }
        let pairs = self
            .dead
            .iter()
            .find(|(key, _)| *key == dead)
            .map_or("", |(_, pairs)| pairs);
        let mut scalars = pairs.chars();
        while let (Some(from), Some(to)) = (scalars.next(), scalars.next()) {
            let mut one = [0; 4];
            if next == from.encode_utf8(&mut one) {
                return String::from(to);
            }
        }
        let mut both = String::from(dead);
        both.push_str(next);
        both
    }
}

/// What a key means now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Typed {
    pub key: Key,
    pub mods: Mods,
    /// What it types. Sometimes several scalars, as with a composed dead key that didn't compose.
    pub text: Option<String>,
}

enum Made {
    Key(Key),
    Text(&'static str),
    Dead(char),
}

// A keyboard report's modifier byte.
const SHIFTS: u8 = 0x22;
const CTRLS: u8 = 0x11;
const LEFT_ALT: u8 = 0x04;
const RIGHT_ALT: u8 = 0x40;
const SUPERS: u8 = 0x88;

const CAPS_LOCK: u8 = 0x39;
const NUM_LOCK: u8 = 0x53;

/// A key that means the same on every layout.
fn named(usage: u8) -> Option<Key> {
    Some(match usage {
        0x28 | 0x58 => Key::Enter,
        0x29 => Key::Escape,
        0x2a => Key::Backspace,
        0x2b => Key::Tab,
        CAPS_LOCK => Key::CapsLock,
        0x3a..=0x45 => Key::Function(usage - 0x39),
        0x46 => Key::PrintScreen,
        0x47 => Key::ScrollLock,
        0x48 => Key::Pause,
        0x49 => Key::Insert,
        0x4a => Key::Home,
        0x4b => Key::PageUp,
        0x4c => Key::Delete,
        0x4d => Key::End,
        0x4e => Key::PageDown,
        0x4f => Key::Right,
        0x50 => Key::Left,
        0x51 => Key::Down,
        0x52 => Key::Up,
        NUM_LOCK => Key::NumLock,
        0x65 => Key::Menu,
        0x66 => Key::Power,
        0x80 => Key::VolumeUp,
        0x81 => Key::VolumeDown,
        0x68..=0x73 => Key::Function(usage - 0x68 + 13),
        0xe0 | 0xe4 => Key::Control,
        0xe1 | 0xe5 => Key::Shift,
        0xe2 | 0xe6 => Key::Alt,
        0xe3 | 0xe7 => Key::Super,
        _ => return None,
    })
}

/// A keypad key, which also means the same on every layout: with Num Lock its digits, without it what's printed
/// beside them.
fn keypad(usage: u8, num_lock: bool) -> Option<Made> {
    const DIGITS: [&str; 10] = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];
    Some(match usage {
        0x54 => Made::Text("/"),
        0x55 => Made::Text("*"),
        0x56 => Made::Text("-"),
        0x57 => Made::Text("+"),
        0x59..=0x62 if num_lock => Made::Text(DIGITS[usage as usize - 0x59]),
        0x63 if num_lock => Made::Text("."),
        0x59 => Made::Key(Key::End),
        0x5a => Made::Key(Key::Down),
        0x5b => Made::Key(Key::PageDown),
        0x5c => Made::Key(Key::Left),
        0x5d => Made::Key(Key::Unidentified),
        0x5e => Made::Key(Key::Right),
        0x5f => Made::Key(Key::Home),
        0x60 => Made::Key(Key::Up),
        0x61 => Made::Key(Key::PageUp),
        0x62 => Made::Key(Key::Insert),
        0x63 => Made::Key(Key::Delete),
        _ => return None,
    })
}

fn first_scalar(text: &str) -> Key {
    text.chars().next().map_or(Key::Unidentified, Key::Character)
}

/// Whether Caps Lock swaps these two levels: only letters that have a case do, so it leaves Arabic alone.
fn cased(plain: Level, shifted: Level) -> bool {
    let has = |level: Level, test: fn(char) -> bool| match level {
        Level::Text(text) => text.chars().next().is_some_and(test),
        _ => false,
    };
    has(plain, char::is_lowercase) && has(shifted, char::is_uppercase)
}

/// One seat's worth of layouts and lock keys. The modifier keys come with each event, so a lost event can't leave one
/// stuck.
pub struct Keyboard {
    layouts: Vec<&'static Layout>,
    at: usize,
    caps: bool,
    num: bool,
    dead: Option<char>,
}
impl Default for Keyboard {
    fn default() -> Self {
        Self {
            layouts: vec![&US],
            at: 0,
            caps: false,
            num: true,
            dead: None,
        }
    }
}
impl Keyboard {
    /// Uses these layouts, named and separated by commas, the first to start with. An unknown name is left out, and
    /// with none left it's the US layout.
    pub fn set_layouts(&mut self, names: &str) {
        let chosen: Vec<&'static Layout> = names.split(',').filter_map(layouts::find).collect();
        self.layouts = if chosen.is_empty() { vec![&US] } else { chosen };
        self.at = 0;
        self.dead = None;
    }
    /// Uses this one layout, which needs only a table.
    pub fn set_layout(&mut self, layout: &'static Layout) {
        self.layouts = vec![layout];
        self.at = 0;
        self.dead = None;
    }
    /// Goes on to the next of the session's layouts.
    pub fn next_layout(&mut self) {
        self.at = (self.at + 1) % self.layouts.len();
        self.dead = None;
    }
    pub fn layout(&self) -> &'static Layout {
        self.layouts[self.at]
    }
    /// Forgets a dead key waiting for the next key, as when focus moves on.
    pub fn forget_dead(&mut self) {
        self.dead = None;
    }
    fn mods(&self, modifiers: u8) -> Mods {
        let mut mods = 0;
        if modifiers & SHIFTS != 0 {
            mods |= Mods::SHIFT;
        }
        if modifiers & CTRLS != 0 {
            mods |= Mods::CTRL;
        }
        let alts = if self.layout().altgr { LEFT_ALT } else { LEFT_ALT | RIGHT_ALT };
        if modifiers & alts != 0 {
            mods |= Mods::ALT;
        }
        if modifiers & SUPERS != 0 {
            mods |= Mods::SUPER;
        }
        if self.caps {
            mods |= Mods::CAPS;
        }
        Mods(mods)
    }
    fn made(&self, usage: u8, modifiers: u8) -> Made {
        if let Some(key) = named(usage) {
            return Made::Key(key);
        }
        if let Some(made) = keypad(usage, self.num) {
            return made;
        }
        let layout = self.layout();
        let Some(row) = layout.row(usage) else {
            return Made::Key(Key::Unidentified);
        };
        let group = if layout.altgr && modifiers & RIGHT_ALT != 0 { 2 } else { 0 };
        let swapped = self.caps && cased(row.levels[group], row.levels[group + 1]);
        let shifted = (modifiers & SHIFTS != 0) != swapped;
        match row.levels[group + usize::from(shifted)] {
            Level::None => Made::Key(Key::Unidentified),
            Level::Text(text) => Made::Text(text),
            Level::Dead(base) => Made::Dead(base),
        }
    }
    /// A key moved. `modifiers` is the byte a keyboard report starts with. Only a press changes a lock or a dead key.
    pub fn key(&mut self, usage: u8, state: KeyState, modifiers: u8) -> Typed {
        if state == KeyState::Press {
            match usage {
                CAPS_LOCK => self.caps = !self.caps,
                NUM_LOCK => self.num = !self.num,
                _ => {}
            }
        }
        let mods = self.mods(modifiers);
        let made = self.made(usage, modifiers);
        // With Ctrl, Super or Alt held, a key is a command, and types nothing.
        let typing = !mods.shortcut() && !mods.has(Mods::ALT);
        let mut text = None;
        let key = match made {
            Made::Key(key) => {
                let modifier = matches!(
                    key,
                    Key::Shift | Key::Control | Key::Alt | Key::Super | Key::CapsLock | Key::NumLock
                );
                if !modifier && state != KeyState::Release {
                    self.dead = None;
                }
                key
            }
            Made::Dead(base) if !typing => {
                if state != KeyState::Release {
                    self.dead = None;
                }
                Key::Character(base)
            }
            Made::Dead(base) => {
                if state == KeyState::Press {
                    text = match self.dead.take() {
                        // Pressed twice, it types itself once.
                        Some(before) if before == base => Some(String::from(base)),
                        Some(before) => {
                            self.dead = Some(base);
                            Some(String::from(before))
                        }
                        None => {
                            self.dead = Some(base);
                            None
                        }
                    };
                }
                Key::Dead
            }
            Made::Text(typed) => {
                if state != KeyState::Release {
                    if typing {
                        text = Some(match self.dead.take() {
                            Some(dead) => self.layout().compose(dead, typed),
                            None => String::from(typed),
                        });
                    } else {
                        self.dead = None;
                    }
                }
                first_scalar(typed)
            }
        };
        Typed { key, mods, text }
    }
}

/// What a shortcut looks for when nothing answers `logical`: the Latin letter or symbol on the same physical key, so
/// that Super-C still works on an Arabic or Russian layout, and Super-Shift-Z where Shift gives `~` there. `None` if
/// `logical` is Latin already.
pub fn latin_fallback(usage: u8, logical: Key, mods: Mods) -> Option<Key> {
    let Level::Text(text) = US.row(usage)?.levels[usize::from(mods.has(Mods::SHIFT))] else {
        return None;
    };
    let latin = first_scalar(text);
    let found = match logical {
        Key::Character(c) if c.is_ascii_alphabetic() => false,
        Key::Character(c) if c.is_ascii() => matches!(latin, Key::Character(l) if l.is_ascii_alphabetic()),
        Key::Character(_) | Key::Dead | Key::Unidentified => true,
        _ => false,
    };
    found.then_some(latin)
}

/// The usage and whether Shift is held for a byte from a serial line, which is ASCII whatever the layout.
pub fn ascii_key(byte: u8) -> Option<(u8, bool)> {
    match byte {
        b'\r' | b'\n' => return Some((0x28, false)),
        8 | 127 => return Some((0x2a, false)),
        b'\t' => return Some((0x2b, false)),
        27 => return Some((0x29, false)),
        _ => {}
    }
    let mut one = [0; 4];
    let text: &str = (byte as char).encode_utf8(&mut one);
    US.rows.iter().find_map(|row| {
        row.levels[..2]
            .iter()
            .position(|level| matches!(level, Level::Text(made) if *made == text))
            .map(|shifted| (row.usage, shifted == 1))
    })
}
