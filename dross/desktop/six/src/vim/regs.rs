//! Registers, and the rules for which ones a delete or a yank writes to.
use alloc::{format, string::String, vec::Vec};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RegKind {
    #[default]
    Char,
    Line,
    /// Block, this many cells wide.
    Block(usize),
}

/// A register's text: lines, and how they go back into the buffer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Register {
    pub lines: Vec<String>,
    pub kind: RegKind,
}
impl Register {
    pub fn char(text: &str) -> Self {
        let lines = text.split('\n').map(String::from).collect();
        Self { lines, kind: RegKind::Char }
    }
    /// As Vim's `getreg()` gives it: lines joined, with a line feed after each in a linewise register.
    pub fn text(&self) -> String {
        let mut out = self.lines.join("\n");
        if self.kind == RegKind::Line && !self.lines.is_empty() {
            out.push('\n');
        }
        out
    }
    /// As Vim's `getregtype()` gives it.
    pub fn type_name(&self) -> String {
        match self.kind {
            RegKind::Char => String::from("v"),
            RegKind::Line => String::from("V"),
            RegKind::Block(width) => format!("\u{16}{}", width + 1),
        }
    }
    /// A register as text to put in a command or a macro.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

#[derive(Default)]
pub struct Registers {
    /// `a` to `z`.
    named: [Register; 26],
    /// `0` to `9`.
    numbered: [Register; 10],
    small: Register,
    /// `.`, the last inserted text.
    pub inserted: Register,
    /// `:`, the last command line.
    pub command: Register,
    /// `"` points at the register last written, by name.
    pub unnamed: Option<char>,
}

impl Registers {
    /// A register by its name, for reading. `+`, `*`, `%`, `/` and `_` are the caller's to know.
    pub fn get(&self, name: char) -> Option<&Register> {
        match name {
            'a'..='z' => Some(&self.named[name as usize - 'a' as usize]),
            'A'..='Z' => Some(&self.named[name as usize - 'A' as usize]),
            '0'..='9' => Some(&self.numbered[name as usize - '0' as usize]),
            '-' => Some(&self.small),
            '.' => Some(&self.inserted),
            ':' => Some(&self.command),
            '"' => self.get(self.unnamed.unwrap_or('0')),
            _ => None,
        }
    }

    fn slot(&mut self, name: char) -> Option<&mut Register> {
        match name {
            'a'..='z' => Some(&mut self.named[name as usize - 'a' as usize]),
            'A'..='Z' => Some(&mut self.named[name as usize - 'A' as usize]),
            '0'..='9' => Some(&mut self.numbered[name as usize - '0' as usize]),
            '-' => Some(&mut self.small),
            _ => None,
        }
    }

    /// Writes a register by name. A capital letter adds to its lowercase register.
    pub fn write(&mut self, name: char, value: Register) {
        if name.is_ascii_uppercase() {
            if let Some(slot) = self.slot(name) {
                append(slot, value);
            }
            self.unnamed = Some(name.to_ascii_lowercase());
            return;
        }
        if let Some(slot) = self.slot(name) {
            *slot = value;
            self.unnamed = Some(name);
        }
    }

    /// A yank: to the register named, or else to `0`.
    pub fn yanked(&mut self, name: Option<char>, value: Register) {
        match name {
            Some(name) => self.write(name, value),
            None => self.write('0', value),
        }
    }

    /// A delete. `big` is one with a line break in it, or from a motion Vi treats as big, and `within_line` is one that stays on
    /// one line. Named, it goes there as well.
    pub fn deleted(&mut self, name: Option<char>, value: Register, big: bool, within_line: bool) {
        let upper = name.is_some_and(|name| name.is_ascii_uppercase());
        if let Some(name) = name {
            self.write(name, value.clone());
        }
        // Vim's own docs say otherwise, but a delete into a named register does this too.
        if big || name.is_some() {
            for at in (1..9).rev() {
                self.numbered[at + 1] = core::mem::take(&mut self.numbered[at]);
            }
            self.numbered[1] = value.clone();
            if !upper {
                self.unnamed = Some('1');
            }
        }
        if name.is_none() && within_line {
            self.write('-', value);
        }
    }

    /// Writes a register without `"` coming to mean it, as recording a macro does.
    pub fn set_quietly(&mut self, name: char, value: Register) {
        let unnamed = self.unnamed;
        self.write(name, value);
        self.unnamed = unnamed;
    }
}

fn append(slot: &mut Register, value: Register) {
    if value.kind == RegKind::Line && slot.kind != RegKind::Line {
        slot.kind = RegKind::Line;
    }
    if slot.lines.is_empty() {
        *slot = value;
        return;
    }
    let mut lines = value.lines.into_iter();
    if slot.kind != RegKind::Line
        && let Some(first) = lines.next()
        && let Some(last) = slot.lines.last_mut()
    {
        last.push_str(&first);
    }
    slot.lines.extend(lines);
}
