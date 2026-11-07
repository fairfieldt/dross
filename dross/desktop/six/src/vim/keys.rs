//! Keys as the editor's commands see them, and the writing of them used by registers, tests and the Vim comparison.
use alloc::{string::String, vec::Vec};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// What a key typed.
    Char(char),
    /// Ctrl with this ASCII character, in lower case.
    Ctrl(char),
    Esc,
    Enter,
    Tab,
    Backspace,
    Delete,
    Insert,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    /// Shift or Ctrl with the left or right arrow, which go by words.
    WordLeft,
    WordRight,
    /// Ctrl with Home or End, which go to the ends of the file.
    FileStart,
    FileEnd,
}

// Scalars a register holds for keys that have none. Private use, as nothing else means anything by them.
const SPECIAL: u32 = 0xf700;
const SPECIALS: [Key; 15] = [
    Key::Delete,
    Key::Insert,
    Key::Left,
    Key::Right,
    Key::Up,
    Key::Down,
    Key::Home,
    Key::End,
    Key::PageUp,
    Key::PageDown,
    Key::WordLeft,
    Key::WordRight,
    Key::FileStart,
    Key::FileEnd,
    Key::Backspace,
];

impl Key {
    /// A key as a register holds it: what Vim would hold for a character or a control code.
    pub fn to_char(self) -> char {
        match self {
            Key::Char(c) => c,
            Key::Ctrl(c) => {
                let code = (c as u32).wrapping_sub(0x60) & 0x7f;
                if c.is_ascii_lowercase() {
                    char::from_u32(code).unwrap_or('\0')
                } else {
                    char::from_u32((c as u32) & 0x1f).unwrap_or('\0')
                }
            }
            Key::Esc => '\x1b',
            Key::Enter => '\r',
            Key::Tab => '\t',
            other => {
                let at = SPECIALS.iter().position(|k| *k == other).unwrap_or(0) as u32;
                char::from_u32(SPECIAL + at).unwrap_or('\0')
            }
        }
    }

    /// The key a register's scalar stands for.
    pub fn from_char(c: char) -> Self {
        let code = c as u32;
        match c {
            '\x1b' => Key::Esc,
            '\r' => Key::Enter,
            '\t' => Key::Tab,
            '\x08' | '\x7f' => Key::Backspace,
            '\x01'..='\x1a' => Key::Ctrl(char::from_u32(code + 0x60).unwrap_or('@')),
            '\0' => Key::Ctrl('@'),
            '\x1c'..='\x1f' => Key::Ctrl(char::from_u32(code + 0x40).unwrap_or('@')),
            _ if (SPECIAL..SPECIAL + SPECIALS.len() as u32).contains(&code) => SPECIALS[(code - SPECIAL) as usize],
            _ => Key::Char(c),
        }
    }

    /// With Ctrl-[ as Esc and so on, as a terminal would see it.
    pub fn normal(self) -> Self {
        match self {
            Key::Ctrl('[') => Key::Esc,
            Key::Ctrl('m') => Key::Enter,
            Key::Ctrl('i') => Key::Tab,
            Key::Ctrl('h') => Key::Backspace,
            other => other,
        }
    }

    pub fn is_esc(self) -> bool {
        matches!(self, Key::Esc | Key::Ctrl('c'))
    }
}

/// Keys written as they are in Vim's documentation: `d2w<Esc>`, `<C-r>`, `<CR>`. A `<` that isn't one stands for itself.
pub fn parse(text: &str) -> Vec<Key> {
    let mut keys = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '<'
            && let Some(end) = rest.find('>')
            && let Some(key) = named(&rest[1..end])
        {
            keys.push(key);
            rest = &rest[end + 1..];
            continue;
        }
        keys.push(Key::from_char(c).normal());
        rest = &rest[c.len_utf8()..];
    }
    keys
}

fn named(name: &str) -> Option<Key> {
    Some(match name {
        "Esc" => Key::Esc,
        "CR" | "Enter" => Key::Enter,
        "Tab" => Key::Tab,
        "BS" => Key::Backspace,
        "Del" => Key::Delete,
        "Insert" => Key::Insert,
        "Left" => Key::Left,
        "Right" => Key::Right,
        "Up" => Key::Up,
        "Down" => Key::Down,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        "lt" => Key::Char('<'),
        "Space" => Key::Char(' '),
        _ => {
            let c = name.strip_prefix("C-")?;
            let mut chars = c.chars();
            let first = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            Key::Ctrl(first.to_ascii_lowercase()).normal()
        }
    })
}

/// The scalars a run of keys makes in a register.
pub fn to_text(keys: &[Key]) -> String {
    keys.iter().map(|key| key.to_char()).collect()
}

/// Keys for `:normal`, which takes each scalar as it is.
pub fn parse_literal(text: &str) -> Vec<Key> {
    text.chars().map(|c| Key::from_char(c).normal()).collect()
}
