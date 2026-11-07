//! Moving through the text a grapheme at a time, as Vim's `inc` and `dec` do, and the word motions built on that. A place can
//! be just past a line's last character, which is how word motions tell the end of a line.
use crate::{
    buffer::{Buffer, Pos},
    chars::{class, next_grapheme, prev_grapheme},
};
use alloc::borrow::Cow;

pub struct Walker<'a> {
    buffer: &'a Buffer,
    pub pos: Pos,
    line: Cow<'a, str>,
    big: bool,
}

/// How a step went.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    Moved,
    /// To just past the last character of the line.
    AtLineEnd,
    /// Onto another line.
    Crossed,
    /// There's nowhere further.
    Stuck,
}

impl<'a> Walker<'a> {
    pub fn new(buffer: &'a Buffer, pos: Pos) -> Self {
        Self { buffer, pos, line: buffer.line(pos.line), big: false }
    }

    /// For the capital motions: everything that isn't white space is one class.
    pub fn big(mut self, big: bool) -> Self {
        self.big = big;
        self
    }

    fn set_line(&mut self, line: usize) {
        self.pos.line = line;
        self.line = self.buffer.line(line);
    }

    /// The character here, or `\0` past the end of the line.
    pub fn at(&self) -> char {
        self.line.get(self.pos.col..).and_then(|rest| rest.chars().next()).unwrap_or('\0')
    }

    pub fn line(&self) -> &str {
        &self.line
    }

    pub fn class(&self) -> u32 {
        let class = class(self.at());
        if class != 0 && self.big { 1 } else { class }
    }

    /// One step on, as Vim's `inc`.
    pub fn inc(&mut self) -> Step {
        if self.pos.col < self.line.len() {
            self.pos.col = next_grapheme(&self.line, self.pos.col);
            return if self.pos.col < self.line.len() { Step::Moved } else { Step::AtLineEnd };
        }
        if self.pos.line + 1 < self.buffer.line_count() {
            self.set_line(self.pos.line + 1);
            self.pos.col = 0;
            return Step::Crossed;
        }
        Step::Stuck
    }

    /// One step back, as Vim's `dec`.
    pub fn dec(&mut self) -> Step {
        if self.pos.col > 0 {
            self.pos.col = prev_grapheme(&self.line, self.pos.col);
            return Step::Moved;
        }
        if self.pos.line > 0 {
            self.set_line(self.pos.line - 1);
            self.pos.col = self.line.len();
            return Step::Crossed;
        }
        Step::Stuck
    }

    fn on_empty_line(&self) -> bool {
        self.pos.col == 0 && self.line.is_empty()
    }

    fn skip_class(&mut self, class: u32, forward: bool) -> bool {
        while self.class() == class {
            let step = if forward { self.inc() } else { self.dec() };
            if step == Step::Stuck {
                return true;
            }
        }
        false
    }

    /// `w`: false if it started at the last character of the file. With `eol`, doesn't go past the end of the line on the last
    /// count, for an operator.
    pub fn forward_word(&mut self, count: usize, eol: bool) -> bool {
        let mut count = count;
        while count > 0 {
            count -= 1;
            let start = self.class();
            let last_line = self.pos.line + 1 == self.buffer.line_count();
            let step = self.inc();
            if step == Step::Stuck || (step != Step::Moved && last_line) {
                return false;
            }
            if step != Step::Moved && eol && count == 0 {
                return true;
            }
            if start != 0 {
                while self.class() == start {
                    let step = self.inc();
                    if step == Step::Stuck || (step != Step::Moved && eol && count == 0) {
                        return true;
                    }
                }
            }
            while self.class() == 0 {
                if self.on_empty_line() {
                    break;
                }
                let step = self.inc();
                if step == Step::Stuck || (step != Step::Moved && last_line) {
                    return true;
                }
            }
        }
        true
    }

    /// `b`: false if it started at the start of the file.
    pub fn back_word(&mut self, count: usize, stop: bool) -> bool {
        let mut stop = stop;
        for _ in 0..count {
            let start = self.class();
            if self.dec() == Step::Stuck {
                return false;
            }
            let mut finished = false;
            if !stop || start == self.class() || start == 0 {
                while self.class() == 0 {
                    if self.on_empty_line() {
                        finished = true;
                        break;
                    }
                    if self.dec() == Step::Stuck {
                        return true;
                    }
                }
                if !finished && self.skip_class(self.class(), false) {
                    return true;
                }
            }
            if !finished {
                self.inc();
            }
            stop = false;
        }
        true
    }

    /// `e`: false if there's no further to go. `stop` stays at the end of the word it's on.
    pub fn end_word(&mut self, count: usize, stop: bool, empty: bool) -> bool {
        let mut stop = stop;
        for _ in 0..count {
            let start = self.class();
            if self.inc() == Step::Stuck {
                return false;
            }
            let mut finished = false;
            if self.class() == start && start != 0 {
                if self.skip_class(start, true) {
                    return false;
                }
            } else if !stop || start == 0 {
                while self.class() == 0 {
                    if empty && self.on_empty_line() {
                        finished = true;
                        break;
                    }
                    if self.inc() == Step::Stuck {
                        return false;
                    }
                }
                if !finished && self.skip_class(self.class(), true) {
                    return false;
                }
            }
            if !finished {
                self.dec();
            }
            stop = false;
        }
        true
    }

    /// `ge`: false if it started at the start of the file. `eol` stops at the end of a line.
    pub fn back_end_word(&mut self, count: usize, eol: bool) -> bool {
        for _ in 0..count {
            let start = self.class();
            let step = self.dec();
            if step == Step::Stuck {
                return false;
            }
            if eol && step == Step::Crossed {
                return true;
            }
            if start != 0 {
                while self.class() == start {
                    let step = self.dec();
                    if step == Step::Stuck || (eol && step == Step::Crossed) {
                        return true;
                    }
                }
            }
            while self.class() == 0 {
                if self.on_empty_line() {
                    break;
                }
                let step = self.dec();
                if step == Step::Stuck || (eol && step == Step::Crossed) {
                    return true;
                }
            }
        }
        true
    }
}
