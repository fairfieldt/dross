//! Insert and Replace modes.
use super::{Key, Mode, Vim, ops::Region};
use crate::{
    buffer::{Pos, Undone},
    chars::{cells, class, col_at_vcol, next_grapheme, prev_grapheme, vcol_of},
    m,
};
use alloc::{string::String, vec::Vec};

/// A block being typed into: what's typed in its first line goes to the others afterward.
#[derive(Clone, Copy, Debug)]
pub struct BlockEdit {
    pub region: Region,
    pub line: usize,
    pub col: usize,
    pub before: usize,
    pub append: bool,
}

#[derive(Default)]
pub struct InsertState {
    /// How many times what's typed goes in, counting down.
    pub count: usize,
    /// The command that started it, for `o` to repeat with a new line.
    command: char,
    /// Where it began: `Ctrl-U` and `Ctrl-W` stop here once.
    start: Pos,
    /// What's typed, in keys, to go in again for a count.
    typed: Vec<Key>,
    /// The repeat of a count is running, so these keys are already known.
    repeating: bool,
    /// What's been inserted so far, for the `.` register.
    inserted: String,
    /// The indent on an otherwise empty line came by itself, and goes away if nothing's typed.
    pub did_ai: bool,
    /// An arrow key moved the cursor: the next typed key starts a new undo step.
    pub arrow_used: bool,
    typed_space: bool,
    typed_space_next: bool,
    /// `Ctrl-O`: Insert mode comes back after one command.
    pub restart: bool,
    /// What Replace mode wrote over, to give back with Backspace. `None` where it went past the line's end.
    replaced: Vec<Option<String>>,
    /// `Ctrl-V` was typed, and here's what's gathered of a number.
    literal: Option<String>,
    /// `Ctrl-R` was typed.
    register_next: bool,
    pub block: Option<BlockEdit>,
    /// Whether Replace mode was what started this.
    replace: bool,
}

impl Vim {
    /// Starts Insert mode by command: `i`, `a`, `I`, `A`, `o`, `O`, `R`, `gi` (1) and `gI` (2).
    pub(super) fn start_insert(&mut self, kind: char, count: usize) {
        match kind {
            'A' => {
                let line = self.cursor().line;
                let len = self.buffer().line_len(line);
                self.set_cursor(Pos::new(line, len));
                self.want_curswant();
            }
            'I' => self.begin_line(true, false),
            '\u{2}' => {
                let line = self.cursor().line;
                self.set_cursor(Pos::new(line, 0));
                self.want_curswant();
            }
            '\u{1}' => {
                if let Some(place) = self.buffer().last_insert {
                    let line = place.line.min(self.line_count() - 1);
                    let col = place.col.min(self.buffer().line_len(line));
                    self.set_cursor(Pos::new(line, col));
                }
            }
            'a' => {
                let cursor = self.cursor();
                let line = self.line(cursor.line);
                let col = next_grapheme(&line, cursor.col);
                drop(line);
                self.set_cursor(Pos::new(cursor.line, col));
            }
            'o' | 'O' => self.open_line(kind == 'O'),
            _ => {}
        }
        self.ins.command = kind;
        self.start_insert_mode(kind == 'R', count);
    }

    /// Starts Insert mode where the cursor is, for what's already made room, such as `c`.
    pub(super) fn start_insert_here(&mut self, count: usize) {
        self.ins.command = 'i';
        self.start_insert_mode(false, count);
    }

    fn start_insert_mode(&mut self, replace: bool, count: usize) {
        self.mode = if replace { Mode::Replace } else { Mode::Insert };
        let ins = &mut self.ins;
        ins.count = count.max(1);
        ins.typed.clear();
        ins.inserted.clear();
        ins.repeating = false;
        ins.replaced.clear();
        ins.literal = None;
        ins.register_next = false;
        ins.replace = replace;
        ins.arrow_used = false;
        ins.start = self.windows[self.tabs[self.tab].current].as_ref().map_or(Pos::default(), |w| w.cursor);
        let cursor = self.cursor();
        self.buffer_mut().change_start = cursor;
    }

    /// `o` and `O`: a new line, with the indent the option wants.
    fn open_line(&mut self, above: bool) {
        let cursor = self.cursor();
        let line = self.line(cursor.line);
        // As wide as this line's, in tabs or spaces as the options say rather than as this line has it.
        let indent = if self.options.autoindent {
            let white = line.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
            self.indent_text(vcol_of(&line, white, self.options.tabstop))
        } else {
            String::new()
        };
        let len = line.len();
        drop(line);
        let at = if above { Pos::new(cursor.line, 0) } else { Pos::new(cursor.line, len) };
        let text = if above {
            let mut text = indent.clone();
            text.push('\n');
            text
        } else {
            let mut text = String::from("\n");
            text.push_str(&indent);
            text
        };
        self.edit(at, at, &text);
        let line_no = if above { cursor.line } else { cursor.line + 1 };
        self.set_cursor(Pos::new(line_no, indent.len()));
        self.ins.did_ai = self.options.autoindent;
        self.want_curswant();
    }

    /// One key in Insert or Replace mode.
    pub(super) fn insert_key(&mut self, key: Key) {
        if !self.ins.repeating {
            self.ins.typed.push(key);
            if let Some(building) = &mut self.building {
                building.keys.push(key);
            }
        }
        // Whether the key before this one typed a space.
        self.ins.typed_space = core::mem::take(&mut self.ins.typed_space_next);
        if let Some(mut gathered) = self.ins.literal.take() {
            self.literal_key(key, &mut gathered);
            return;
        }
        if core::mem::take(&mut self.ins.register_next) {
            self.insert_register(key);
            return;
        }
        match key {
            Key::Esc | Key::Ctrl('c') => self.leave_insert(key == Key::Ctrl('c')),
            Key::Char(c) => self.insert_char(c),
            Key::Enter | Key::Ctrl('j') => self.insert_newline(),
            Key::Tab => self.insert_tab(),
            Key::Backspace => self.insert_backspace(Erase::Char),
            Key::Ctrl('w') => self.insert_backspace(Erase::Word),
            Key::Ctrl('u') => self.insert_backspace(Erase::Line),
            Key::Delete => self.insert_delete(),
            Key::Ctrl('t') => self.insert_shift(false),
            Key::Ctrl('d') => self.insert_shift(true),
            Key::Ctrl('r') => self.ins.register_next = true,
            Key::Ctrl('o') => self.insert_one_command(),
            Key::Ctrl('v') | Key::Ctrl('q') => self.ins.literal = Some(String::new()),
            Key::Ctrl('e') => self.insert_from_line(true),
            Key::Ctrl('y') => self.insert_from_line(false),
            Key::Ctrl('a') => self.insert_last_inserted(false),
            Key::Ctrl('@') => self.insert_last_inserted(true),
            Key::Insert => {
                self.mode = if self.mode == Mode::Insert { Mode::Replace } else { Mode::Insert };
                self.ins.replace = self.mode == Mode::Replace;
            }
            Key::Left | Key::Right | Key::Up | Key::Down | Key::Home | Key::End | Key::WordLeft | Key::WordRight | Key::FileStart | Key::FileEnd | Key::PageUp | Key::PageDown => {
                self.insert_arrow(key);
            }
            _ => {}
        }
    }

    fn insert_char(&mut self, c: char) {
        self.ins.typed_space_next = c == ' ';
        self.clear_ai_if_typing(c);
        let mut one = [0; 4];
        let text: &str = c.encode_utf8(&mut one);
        self.insert_text_at_cursor(text);
        if !self.ins.repeating {
            self.ins.inserted.push(c);
        }
    }

    /// Typed text goes in at the cursor. In Replace mode it writes over what's there, and a composing scalar goes with what's before.
    pub(super) fn insert_text_at_cursor(&mut self, text: &str) {
        let cursor = self.cursor();
        if self.mode == Mode::Replace {
            let line = self.line(cursor.line);
            let is_combining = text.chars().next().is_some_and(|c| cells(c) == 0);
            if cursor.col < line.len() && !is_combining {
                let end = next_grapheme(&line, cursor.col);
                let old = String::from(&line[cursor.col..end]);
                drop(line);
                self.edit(cursor, Pos::new(cursor.line, end), text);
                self.ins.replaced.push(Some(old));
                self.set_cursor(Pos::new(cursor.line, cursor.col + text.len()));
                self.want_curswant();
                return;
            }
            drop(line);
            self.ins.replaced.push(None);
        }
        self.edit(cursor, cursor, text);
        self.set_cursor(Pos::new(cursor.line, cursor.col + text.len()));
        self.want_curswant();
    }

    fn clear_ai_if_typing(&mut self, _c: char) {
        self.ins.did_ai = false;
    }

    fn insert_newline(&mut self) {
        let cursor = self.cursor();
        let line = self.line(cursor.line).into_owned();
        let indent_len = line.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
        let autoindent = self.options.autoindent;
        let was_ai = self.ins.did_ai;
        self.ins.did_ai = false;
        if !self.ins.repeating {
            self.ins.inserted.push('\n');
        }
        // What's after the cursor moves down; with an indent, it loses its white.
        let mut from = cursor.col;
        if autoindent {
            let bytes = line.as_bytes();
            while from < bytes.len() && matches!(bytes[from], b' ' | b'\t') {
                from += 1;
            }
        }
        let indent = if autoindent { self.indent_text(vcol_of(&line, indent_len.min(cursor.col), self.options.tabstop)) } else { String::new() };
        let mut text = String::from("\n");
        text.push_str(&indent);
        // A line that was only an indent we made loses it.
        let start_of_gap = if autoindent && was_ai && cursor.col == indent_len { 0 } else { cursor.col };
        if self.mode == Mode::Replace {
            // Enter in Replace mode doesn't replace anything: it splits the line.
            self.ins.replaced.push(None);
        }
        self.edit(Pos::new(cursor.line, start_of_gap), Pos::new(cursor.line, from), &text);
        self.set_cursor(Pos::new(cursor.line + 1, indent.len()));
        self.ins.did_ai = autoindent;
        self.want_curswant();
    }

    fn insert_tab(&mut self) {
        self.ins.did_ai = false;
        let (expand, soft, tabstop) = (self.options.expandtab, self.options.softtabstop, self.options.tabstop);
        if !self.ins.repeating {
            self.ins.inserted.push('\t');
        }
        if !expand && soft == 0 {
            self.insert_text_at_cursor("\t");
            return;
        }
        let cursor = self.cursor();
        let line = self.line(cursor.line);
        let vcol = vcol_of(&line, cursor.col, tabstop);
        drop(line);
        let step = if soft > 0 { soft } else { tabstop };
        let width = step - vcol % step;
        if expand {
            for _ in 0..width {
                self.insert_text_at_cursor(" ");
            }
        } else {
            // Soft tabs without expanding: spaces, turned to a tab when that fills one.
            let spaces = " ".repeat(width);
            self.insert_text_at_cursor(&spaces);
            self.tidy_soft_tab();
        }
    }

    fn tidy_soft_tab(&mut self) {
        let cursor = self.cursor();
        let line = self.line(cursor.line);
        let bytes = line.as_bytes();
        let mut white = cursor.col;
        while white > 0 && matches!(bytes[white - 1], b' ' | b'\t') {
            white -= 1;
        }
        let tabstop = self.options.tabstop;
        let start_vcol = vcol_of(&line, white, tabstop);
        let end_vcol = vcol_of(&line, cursor.col, tabstop);
        drop(line);
        let tabs = end_vcol / tabstop - start_vcol / tabstop;
        let mut text = "\t".repeat(tabs);
        text.push_str(&" ".repeat(if tabs > 0 { end_vcol % tabstop } else { end_vcol - start_vcol }));
        self.edit(Pos::new(cursor.line, white), cursor, &text);
        self.set_cursor(Pos::new(cursor.line, white + text.len()));
    }

    fn insert_backspace(&mut self, erase: Erase) {
        let cursor = self.cursor();
        if self.mode == Mode::Replace {
            self.replace_erase(erase);
            return;
        }
        let start = self.ins.start;
        if cursor.col == 0 {
            if cursor.line == 0 {
                self.ins.typed.pop();
                if let Some(building) = &mut self.building {
                    building.keys.pop();
                }
                return;
            }
            // Over the line break.
            let above = self.buffer().line_len(cursor.line - 1);
            let at = Pos::new(cursor.line - 1, above);
            self.edit(at, cursor, "");
            self.set_cursor(at);
            self.want_curswant();
            self.ins.did_ai = false;
            if cursor.line == start.line {
                self.ins.start = at;
            }
            self.ins.inserted.pop();
            return;
        }
        let line = self.line(cursor.line).into_owned();
        let bytes = line.as_bytes();
        let in_start_line = cursor.line == start.line;
        // Ctrl-W and Ctrl-U stop once at where insert began.
        let stop = if in_start_line && cursor.col > start.col { start.col } else { 0 };
        let col = match erase {
            Erase::Char => {
                // Backspace over a soft tab's worth of spaces.
                let soft = self.options.softtabstop;
                if soft > 0 && bytes[cursor.col - 1] == b' ' && !self.ins.typed_space {
                    let tabstop = self.options.tabstop;
                    let vcol = vcol_of(&line, cursor.col, tabstop);
                    let want = (vcol - 1) / soft * soft;
                    let mut col = cursor.col;
                    while col > 0 && bytes[col - 1] == b' ' && vcol_of(&line, col - 1, tabstop) >= want {
                        col -= 1;
                    }
                    col.max(stop.min(cursor.col - 1))
                } else {
                    // A composing scalar goes by itself, as Vim's `delcombine` doesn't: the whole grapheme goes.
                    prev_grapheme(&line, cursor.col)
                }
            }
            Erase::Word => {
                let mut col = cursor.col;
                while col > stop && matches!(bytes[col - 1], b' ' | b'\t') {
                    col -= 1;
                }
                if col > stop {
                    let before = prev_grapheme(&line, col);
                    let word = line[before..].chars().next().map_or(0, class);
                    col = before;
                    while col > stop {
                        let previous = prev_grapheme(&line, col);
                        if line[previous..].chars().next().map_or(0, class) != word {
                            break;
                        }
                        col = previous;
                    }
                }
                col
            }
            Erase::Line => {
                let indent = bytes.iter().take_while(|b| matches!(b, b' ' | b'\t')).count();
                if cursor.col > indent && self.options.autoindent && indent > stop { indent } else { stop }
            }
        };
        let mut col = if col == cursor.col { prev_grapheme(&line, cursor.col) } else { col };
        // Where insert began can be inside a character that's since been joined up.
        while !line.is_char_boundary(col) {
            col -= 1;
        }
        // Taking text before where insert began moves that place, so Ctrl-U can go on.
        if in_start_line && col < start.col {
            self.ins.start = Pos::new(cursor.line, col);
        }
        let at = Pos::new(cursor.line, col);
        self.edit(at, cursor, "");
        self.set_cursor(at);
        self.want_curswant();
        self.ins.did_ai = false;
        for _ in 0..line[col..cursor.col].chars().count() {
            self.ins.inserted.pop();
        }
    }

    /// Replace mode's Ctrl-W and Ctrl-U go back as many characters as Insert mode's would, stopping once at where it began.
    fn replace_erase(&mut self, erase: Erase) {
        if erase == Erase::Char || self.cursor().col == 0 {
            self.replace_backspace();
            return;
        }
        let start = self.ins.start;
        let mut word = None;
        loop {
            let cursor = self.cursor();
            let line = self.line(cursor.line);
            let before = prev_grapheme(&line, cursor.col);
            let c = line[before..].chars().next().unwrap_or(' ');
            drop(line);
            if erase == Erase::Word {
                match word {
                    None if !matches!(c, ' ' | '\t') => word = Some(class(c)),
                    Some(kind) if class(c) != kind => break,
                    _ => {}
                }
            }
            self.replace_backspace();
            let cursor = self.cursor();
            if cursor.col == 0 || (cursor.line == start.line && cursor.col == start.col) {
                break;
            }
        }
        let cursor = self.cursor();
        if cursor.line == start.line && cursor.col < start.col {
            self.ins.start = cursor;
        }
    }

    /// Backspace in Replace mode gives back what was written over.
    fn replace_backspace(&mut self) {
        let cursor = self.cursor();
        let Some(old) = self.ins.replaced.pop() else {
            // Past where typing started it only moves the cursor.
            if cursor.col > 0 {
                let line = self.line(cursor.line);
                let col = prev_grapheme(&line, cursor.col);
                drop(line);
                self.set_cursor(Pos::new(cursor.line, col));
            } else if cursor.line > 0 {
                let len = self.buffer().line_len(cursor.line - 1);
                self.set_cursor(Pos::new(cursor.line - 1, len));
            }
            self.want_curswant();
            return;
        };
        if cursor.col == 0 {
            if cursor.line > 0 {
                let above = self.buffer().line_len(cursor.line - 1);
                let at = Pos::new(cursor.line - 1, above);
                self.edit(at, cursor, "");
                self.set_cursor(at);
            }
            return;
        }
        let line = self.line(cursor.line);
        let col = prev_grapheme(&line, cursor.col);
        drop(line);
        let at = Pos::new(cursor.line, col);
        self.edit(at, cursor, old.as_deref().unwrap_or(""));
        self.set_cursor(at);
        self.want_curswant();
    }

    fn insert_delete(&mut self) {
        let cursor = self.cursor();
        let line = self.line(cursor.line);
        if cursor.col >= line.len() {
            drop(line);
            if cursor.line + 1 < self.line_count() {
                self.edit(cursor, Pos::new(cursor.line + 1, 0), "");
            }
            return;
        }
        let end = next_grapheme(&line, cursor.col);
        drop(line);
        self.edit(cursor, Pos::new(cursor.line, end), "");
    }

    fn insert_shift(&mut self, left: bool) {
        let cursor = self.cursor();
        let line = self.line(cursor.line);
        let old_indent = line.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
        drop(line);
        let sw = self.options.shiftwidth.max(1);
        let width = self.line_indent(cursor.line);
        // Goes to a multiple of the shift width.
        let new = if left { width.saturating_sub(1) / sw * sw } else { (width / sw + 1) * sw };
        self.set_indent(cursor.line, new);
        let line = self.line(cursor.line);
        let new_indent = line.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
        drop(line);
        let col = if cursor.col >= old_indent { cursor.col + new_indent - old_indent } else { new_indent.min(cursor.col) };
        self.set_cursor(Pos::new(cursor.line, col));
        self.want_curswant();
    }

    fn insert_register(&mut self, key: Key) {
        let name = match key {
            Key::Char(c) => c,
            // Ctrl-R Ctrl-R and the like take the name next: the text goes in literally either way.
            Key::Ctrl('r') | Key::Ctrl('o') | Key::Ctrl('p') => {
                self.ins.register_next = true;
                return;
            }
            _ => return,
        };
        if matches!(name, '+' | '*') && self.clipboard_ready() {
            let keys = alloc::vec![Key::Ctrl('r'), Key::Char(name)];
            self.wait_for_clipboard(keys);
            return;
        }
        let value = match name {
            '+' | '*' => {
                let text = core::mem::take(&mut self.clipboard);
                self.clipboard_used = true;
                Some(super::ops::clipboard_register(&text))
            }
            '/' | '%' => self.read_special_register(name),
            name => self.regs.get(name).cloned(),
        };
        let Some(value) = value else { return };
        let text = value.text();
        self.ins.did_ai = false;
        self.insert_multiline(&text);
    }

    /// Text with line breaks, as a paste into Insert mode: exactly what it says, with no indent added.
    pub fn insert_multiline(&mut self, text: &str) {
        let cursor = self.cursor();
        self.edit(cursor, cursor, text);
        let breaks = text.bytes().filter(|b| *b == b'\n').count();
        let col = match text.rfind('\n') {
            Some(at) => text.len() - at - 1,
            None => cursor.col + text.len(),
        };
        self.set_cursor(Pos::new(cursor.line + breaks, col));
        self.want_curswant();
        self.ins.inserted.push_str(text);
    }

    fn insert_one_command(&mut self) {
        // Ctrl-O past the end of the line stays there; otherwise the cursor stays put as well.
        let cursor = self.cursor();
        let line_len = self.buffer().line_len(cursor.line);
        self.mode = Mode::Normal;
        self.ins.restart = true;
        self.pending_insert_return = true;
        self.ins.arrow_used = true;
        self.ins.count = 1;
        let _ = line_len;
    }

    /// `Ctrl-O`'s one command is done.
    pub(super) fn return_to_insert(&mut self) {
        self.pending_insert_return = false;
        self.ins.restart = false;
        self.mode = if self.ins.replace { Mode::Replace } else { Mode::Insert };
        self.ins.start = self.cursor();
        self.ins.arrow_used = true;
    }

    fn literal_key(&mut self, key: Key, gathered: &mut String) {
        let done = |vim: &mut Self, c: char| {
            let mut one = [0; 4];
            let text: &str = c.encode_utf8(&mut one);
            vim.ins.did_ai = false;
            vim.insert_text_at_cursor(text);
            vim.ins.inserted.push(c);
        };
        match key {
            Key::Char(c @ '0'..='9') if gathered.len() < 3 && !gathered.starts_with(['u', 'U', 'x', 'X']) => {
                gathered.push(c);
                if gathered.len() == 3 {
                    let code = gathered.parse::<u32>().unwrap_or(0).min(255);
                    done(self, char::from_u32(code).unwrap_or('\0'));
                } else {
                    self.ins.literal = Some(core::mem::take(gathered));
                }
            }
            Key::Char(c) if gathered.is_empty() && matches!(c, 'u' | 'U' | 'x' | 'X') => {
                gathered.push(c);
                self.ins.literal = Some(core::mem::take(gathered));
            }
            Key::Char(c) if matches!(gathered.chars().next(), Some('u' | 'U' | 'x' | 'X')) && c.is_ascii_hexdigit() => {
                gathered.push(c);
                let wanted = match gathered.chars().next() {
                    Some('u') => 5,
                    Some('U') => 9,
                    _ => 3,
                };
                if gathered.len() == wanted {
                    let code = u32::from_str_radix(&gathered[1..], 16).unwrap_or(0);
                    done(self, char::from_u32(code).unwrap_or('\u{fffd}'));
                } else {
                    self.ins.literal = Some(core::mem::take(gathered));
                }
            }
            other => {
                if !gathered.is_empty() {
                    let code = if gathered.starts_with(|c: char| c.is_ascii_digit()) {
                        gathered.parse::<u32>().unwrap_or(0)
                    } else {
                        u32::from_str_radix(&gathered[1..], 16).unwrap_or(0)
                    };
                    done(self, char::from_u32(code).unwrap_or('\u{fffd}'));
                    self.queue.push_front(other);
                } else {
                    let c = other.to_char();
                    // The literal character for a line feed is what a file holds as a NUL. Nothing past that needs care.
                    done(self, if c == '\n' { '\0' } else { c });
                }
            }
        }
    }

    fn insert_from_line(&mut self, below: bool) {
        let cursor = self.cursor();
        let lines = self.line_count();
        // Nothing to take from isn't an error that stops what's coming.
        if (below && cursor.line + 1 >= lines) || (!below && cursor.line == 0) {
            return;
        }
        let other = if below { cursor.line + 1 } else { cursor.line - 1 };
        let tabstop = self.options.tabstop;
        let vcol = vcol_of(&self.cursor_line(), cursor.col, tabstop);
        let line = self.line(other);
        let col = col_at_vcol(&line, vcol, tabstop);
        if col >= line.len() {
            return;
        }
        let end = next_grapheme(&line, col);
        let text = String::from(&line[col..end]);
        drop(line);
        self.ins.did_ai = false;
        self.insert_text_at_cursor(&text);
        self.ins.inserted.push_str(&text);
        // A repeat types the letter it was, rather than taking another from what's now there.
        self.ins.typed.pop();
        self.ins.typed.extend(text.chars().map(Key::Char));
        if let Some(building) = &mut self.building {
            building.keys.pop();
            building.keys.extend(text.chars().map(Key::Char));
        }
    }

    fn insert_last_inserted(&mut self, leave: bool) {
        let text = self.regs.inserted.lines.join("\n");
        self.ins.did_ai = false;
        self.insert_multiline(&text);
        if leave {
            self.leave_insert(false);
        }
    }

    fn insert_arrow(&mut self, key: Key) {
        // An arrow that can't go anywhere doesn't end anything.
        let cursor = self.cursor();
        let stuck = match key {
            Key::Left => cursor.col == 0,
            Key::Right => cursor.col >= self.buffer().line_len(cursor.line),
            Key::Up => cursor.line == 0,
            Key::Down => cursor.line + 1 >= self.line_count(),
            _ => false,
        };
        if stuck {
            self.ins.typed.pop();
            if let Some(building) = &mut self.building {
                building.keys.pop();
            }
            return;
        }
        // What's been typed stops being what `.` repeats, and what a count repeats. Typing goes on as a new insert.
        self.end_typed_text();
        self.ins.typed.clear();
        self.ins.did_ai = false;
        self.ins.arrow_used = true;
        self.ins.command = 'i';
        if let Some(building) = &mut self.building {
            building.count = 0;
            building.register = None;
            building.visual = None;
            building.keys.clear();
            building.keys.push(Key::Char('i'));
        }
        let cursor = self.cursor();
        let lines = self.line_count();
        match key {
            Key::Left => {
                if cursor.col > 0 {
                    let line = self.line(cursor.line);
                    let col = prev_grapheme(&line, cursor.col);
                    drop(line);
                    self.set_cursor(Pos::new(cursor.line, col));
                    self.want_curswant();
                }
            }
            Key::Right => {
                let line = self.line(cursor.line);
                if cursor.col < line.len() {
                    let col = next_grapheme(&line, cursor.col);
                    drop(line);
                    self.set_cursor(Pos::new(cursor.line, col));
                    self.want_curswant();
                }
            }
            Key::Up | Key::Down => {
                let target = if key == Key::Up { cursor.line.checked_sub(1) } else { (cursor.line + 1 < lines).then_some(cursor.line + 1) };
                if let Some(target) = target {
                    self.update_curswant();
                    self.window_mut().cursor.line = target;
                    let want = self.window().curswant;
                    self.col_advance(want);
                }
            }
            Key::Home => self.begin_line(false, false),
            Key::End => {
                let len = self.buffer().line_len(cursor.line);
                self.set_cursor(Pos::new(cursor.line, len));
                let window = self.window_mut();
                window.curswant = usize::MAX;
                window.set_curswant = false;
            }
            Key::FileStart => self.set_cursor(Pos::new(0, 0)),
            Key::FileEnd => {
                let len = self.buffer().line_len(lines - 1);
                self.set_cursor(Pos::new(lines - 1, len));
            }
            Key::WordLeft | Key::WordRight => {
                let mut walker = super::walk::Walker::new(self.buffer(), cursor);
                if key == Key::WordLeft {
                    walker.back_word(1, false);
                } else {
                    walker.forward_word(1, false);
                }
                let pos = walker.pos;
                drop(walker);
                self.set_cursor(pos);
                self.want_curswant();
            }
            Key::PageUp | Key::PageDown => {
                let rows = self.window().rows.max(1);
                let target = if key == Key::PageUp { cursor.line.saturating_sub(rows) } else { (cursor.line + rows).min(lines - 1) };
                self.update_curswant();
                self.window_mut().cursor.line = target;
                let want = self.window().curswant;
                self.col_advance(want);
            }
            _ => {}
        }
        self.ins.start = self.cursor();
        self.buffer_mut().change_start = self.cursor();
    }

    /// What's been inserted so far goes in the `.` register.
    fn end_typed_text(&mut self) {
        // Nothing typed still counts, unless an arrow or Ctrl-O has already said where this insert stopped.
        if !self.ins.inserted.is_empty() || !self.ins.arrow_used {
            let text = core::mem::take(&mut self.ins.inserted);
            self.regs.inserted = super::Register::char(&text);
        }
        let cursor = self.cursor();
        let buffer = self.buffer_mut();
        buffer.change_end = cursor;
        buffer.last_insert = Some(cursor);
    }

    /// `Esc`: repeats for a count, then back to Normal mode with the cursor on the last character typed.
    pub(super) fn leave_insert(&mut self, interrupted: bool) {
        // A count repeats what was typed, as long as it wasn't Ctrl-C.
        if !interrupted && self.ins.count > 1 {
            self.ins.count -= 1;
            if !self.ins.repeating {
                self.ins.repeating = true;
                self.ins.typed.pop();
            }
            let open = matches!(self.ins.command, 'o' | 'O');
            let mut keys: Vec<Key> = Vec::new();
            if open {
                keys.push(Key::Enter);
            }
            keys.extend_from_slice(&self.ins.typed);
            keys.push(Key::Esc);
            for key in keys.into_iter().rev() {
                self.queue.push_front(key);
            }
            return;
        }
        self.ins.repeating = false;
        // An indent nothing went after goes away.
        let cursor = self.cursor();
        if self.ins.did_ai {
            let line = self.line(cursor.line);
            let all_white = line.bytes().all(|b| matches!(b, b' ' | b'\t'));
            let len = line.len();
            drop(line);
            if all_white && len > 0 {
                self.edit(Pos::new(cursor.line, 0), Pos::new(cursor.line, len), "");
                self.set_cursor(Pos::new(cursor.line, 0));
            }
            self.ins.did_ai = false;
        }
        self.end_typed_text();
        let block = self.ins.block.take();
        let mode_was = self.mode;
        self.mode = Mode::Normal;
        let cursor = self.cursor();
        let line = self.line(cursor.line);
        let col = if cursor.col > 0 { prev_grapheme(&line, cursor.col) } else { 0 };
        drop(line);
        if !self.ins.restart || cursor.col >= self.buffer().line_len(cursor.line) {
            self.set_cursor(Pos::new(cursor.line, col));
        }
        // A short replace, a shift, or anything else about where the insert was is now over.
        if self.pending_insert_return {
            self.pending_insert_return = false;
            self.ins.restart = false;
        }
        if let Some(edit) = block
            && !interrupted
            && self.cursor().line == edit.line
        {
            let now = self.buffer().line_len(edit.line);
            if now > edit.before {
                let line = self.line(edit.line);
                let text = String::from(&line[edit.col..(edit.col + now - edit.before).min(line.len())]);
                drop(line);
                self.finish_block_insert(edit, &text);
            } else {
                self.set_cursor(Pos::new(edit.region.start.line, edit.region.start.col.min(now)));
            }
        }
        let _ = mode_was;
        self.ins.replaced.clear();
        self.ins.repeating = false;
        self.ins.arrow_used = false;
        self.want_curswant();
        let cursor = self.cursor();
        self.note_change_if_edited(cursor);
        self.finish_redo();
    }

    fn note_change_if_edited(&mut self, cursor: Pos) {
        self.note_change(cursor);
    }

    pub(super) fn leave_insert_for_pointer(&mut self) {
        self.ins.count = 1;
        self.leave_insert(false);
    }

    // Undo, which goes with the buffer but needs a window's cursor.

    pub(super) fn undo(&mut self, count: usize) -> bool {
        for _ in 0..count {
            let cursor = self.cursor();
            match self.buffer_mut().undo(cursor) {
                Some(done) => self.finish_undo(done),
                None => {
                    self.say(m::oldest_change());
                    return false;
                }
            }
        }
        true
    }

    pub(super) fn redo(&mut self, count: usize) -> bool {
        for _ in 0..count {
            let cursor = self.cursor();
            match self.buffer_mut().redo(cursor) {
                Some(done) => self.finish_undo(done),
                None => {
                    self.say(m::newest_change());
                    return false;
                }
            }
        }
        true
    }

    pub(super) fn finish_undo(&mut self, done: Undone) {
        self.set_cursor(done.cursor);
        if done.first_non_blank {
            self.begin_line(true, true);
        }
        self.fix_cursor();
        self.want_curswant();
    }
}

#[derive(PartialEq)]
enum Erase {
    Char,
    Word,
    Line,
}
