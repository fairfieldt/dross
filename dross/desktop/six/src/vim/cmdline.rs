//! The command line: `:`, `/` and `?`. When the program has a field for it, the field does the typing and hands over the text;
//! keys from a macro type it here.
use super::{
    Key, Mode, Vim,
    ops::{Op, OpRequest, Target},
    VisualKind,
};
use crate::chars::{next_grapheme, prev_grapheme};
use alloc::{format, string::String, vec::Vec};

const MAX_HISTORY: usize = 200;

#[derive(Default)]
pub struct CmdLine {
    /// `:`, `/` or `?`.
    pub kind: char,
    pub text: String,
    /// In bytes.
    pub cursor: usize,
    /// Waiting for the pattern: an operator, its count and register.
    pending: Option<(Op, Option<VisualKind>, usize, Option<char>)>,
    count: usize,
    ctrl_r: bool,
    ctrl_v: bool,
    commands: Vec<String>,
    searches: Vec<String>,
    /// Where going through history has got to, and what was being typed.
    at: Option<usize>,
    typed: String,
}

impl CmdLine {
    fn history_mut(&mut self) -> &mut Vec<String> {
        if self.kind == ':' { &mut self.commands } else { &mut self.searches }
    }
}

impl Vim {
    pub(super) fn start_colon(&mut self, count: usize) {
        let mut text = String::new();
        if let Mode::Visual(_) = self.mode {
            self.stop_visual();
            text.push_str("'<,'>");
        } else if count == 1 {
            text.push('.');
        } else if count > 1 {
            text = format!(".,.+{}", count - 1);
        }
        self.cmdline.kind = ':';
        self.cmdline.cursor = text.len();
        self.cmdline.text = text;
        self.cmdline.pending = None;
        self.cmdline.at = None;
        self.mode = Mode::CmdLine;
    }

    pub(super) fn start_search_prompt(&mut self, backward: bool, count: usize, register: Option<char>, op: Option<(Op, Option<VisualKind>)>) {
        self.cmdline.kind = if backward { '?' } else { '/' };
        self.cmdline.text.clear();
        self.cmdline.cursor = 0;
        self.cmdline.count = count;
        self.cmdline.at = None;
        self.cmdline.pending = op.map(|(op, force)| (op, force, count, register));
        self.mode = Mode::CmdLine;
    }

    /// One key for the command line.
    pub(super) fn cmdline_key(&mut self, key: Key) {
        if let Some(building) = &mut self.building {
            building.keys.push(key);
        }
        if core::mem::take(&mut self.cmdline.ctrl_v) {
            let c = key.to_char();
            self.cmdline_insert(c);
            return;
        }
        if core::mem::take(&mut self.cmdline.ctrl_r) {
            self.cmdline_register(key);
            return;
        }
        match key {
            Key::Enter | Key::Ctrl('j') => self.cmdline_run(),
            Key::Esc | Key::Ctrl('c') => self.cmdline_cancel(),
            Key::Backspace => {
                if self.cmdline.text.is_empty() {
                    self.cmdline_cancel();
                } else if self.cmdline.cursor > 0 {
                    let col = prev_grapheme(&self.cmdline.text, self.cmdline.cursor);
                    self.cmdline.text.replace_range(col..self.cmdline.cursor, "");
                    self.cmdline.cursor = col;
                }
            }
            Key::Delete => {
                if self.cmdline.cursor < self.cmdline.text.len() {
                    let end = next_grapheme(&self.cmdline.text, self.cmdline.cursor);
                    self.cmdline.text.replace_range(self.cmdline.cursor..end, "");
                }
            }
            Key::Ctrl('u') => {
                self.cmdline.text.replace_range(..self.cmdline.cursor, "");
                self.cmdline.cursor = 0;
            }
            Key::Ctrl('w') => {
                let text = &self.cmdline.text;
                let mut col = self.cmdline.cursor;
                while col > 0 && text.as_bytes()[col - 1] == b' ' {
                    col -= 1;
                }
                if col > 0 {
                    let word = |at: usize| text[at..].chars().next().map_or(0, crate::chars::class);
                    let before = prev_grapheme(text, col);
                    let class = word(before);
                    col = before;
                    while col > 0 {
                        let previous = prev_grapheme(text, col);
                        if word(previous) != class {
                            break;
                        }
                        col = previous;
                    }
                }
                let cursor = self.cmdline.cursor;
                self.cmdline.text.replace_range(col..cursor, "");
                self.cmdline.cursor = col;
            }
            Key::Left => self.cmdline.cursor = prev_grapheme(&self.cmdline.text, self.cmdline.cursor),
            Key::Right => self.cmdline.cursor = next_grapheme(&self.cmdline.text, self.cmdline.cursor),
            Key::Home | Key::Ctrl('b') => self.cmdline.cursor = 0,
            Key::End | Key::Ctrl('e') => self.cmdline.cursor = self.cmdline.text.len(),
            Key::Up | Key::Ctrl('p') => self.cmdline_history(true),
            Key::Down | Key::Ctrl('n') => self.cmdline_history(false),
            Key::Ctrl('r') => self.cmdline.ctrl_r = true,
            Key::Ctrl('v') | Key::Ctrl('q') => self.cmdline.ctrl_v = true,
            Key::Tab => self.cmdline_insert('\t'),
            Key::Char(c) => self.cmdline_insert(c),
            _ => {}
        }
    }

    fn cmdline_insert(&mut self, c: char) {
        let at = self.cmdline.cursor;
        self.cmdline.text.insert(at, c);
        self.cmdline.cursor += c.len_utf8();
    }

    fn cmdline_register(&mut self, key: Key) {
        let text = match key {
            // The word under the cursor.
            Key::Ctrl('w') => self.word_under_cursor().map_or(String::new(), |(_, word)| word),
            Key::Char('/') | Key::Char('%') => {
                let name = key.to_char();
                self.read_special_register(name).map_or(String::new(), |value| value.lines.join("\n"))
            }
            Key::Char(name) => self.regs.get(name).map_or(String::new(), |value| value.text()),
            _ => String::new(),
        };
        let text = text.replace('\n', "\r");
        let at = self.cmdline.cursor;
        self.cmdline.text.insert_str(at, &text);
        self.cmdline.cursor += text.len();
    }

    /// Goes through what's been typed before that starts as this does: Up and Down.
    pub fn cmdline_history(&mut self, older: bool) {
        let at = self.cmdline.at;
        if at.is_none() {
            self.cmdline.typed = self.cmdline.text.clone();
        }
        let prefix = self.cmdline.typed.clone();
        let history = self.cmdline.history_mut();
        let total = history.len();
        let mut index = at.unwrap_or(total);
        let found = loop {
            if older {
                if index == 0 {
                    break None;
                }
                index -= 1;
            } else {
                index += 1;
                if index >= total {
                    break Some(total);
                }
            }
            if history[index].starts_with(&prefix) {
                break Some(index);
            }
        };
        let Some(found) = found else { return };
        let text = if found >= total { prefix } else { history[found].clone() };
        self.cmdline.at = (found < total).then_some(found);
        self.cmdline.cursor = text.len();
        self.cmdline.text = text;
    }

    /// The field's text, which is what the command line now holds, as if it had been typed.
    pub fn cmdline_set_text(&mut self, text: &str) {
        for c in text.chars() {
            let key = Key::Char(c);
            if let Some(building) = &mut self.building {
                building.keys.push(key);
            }
            if let Some((_, keys)) = &mut self.recording {
                keys.push(key);
            }
        }
        self.cmdline.text = String::from(text);
        self.cmdline.cursor = text.len();
    }

    /// Enter or Escape for a command line typed in the program's field.
    pub fn cmdline_finish(&mut self, text: Option<&str>) {
        match text {
            Some(text) => {
                self.cmdline_set_text(text);
                self.feed(Key::Enter);
            }
            None => self.feed(Key::Esc),
        }
    }

    fn cmdline_cancel(&mut self) {
        self.preview_end();
        self.mode = Mode::Normal;
        self.cmdline.text.clear();
        self.cmdline.pending = None;
        self.building = None;
        self.after_cmdline();
    }

    fn cmdline_run(&mut self) {
        self.preview_end();
        let text = core::mem::take(&mut self.cmdline.text);
        self.mode = Mode::Normal;
        let kind = self.cmdline.kind;
        if !text.is_empty() {
            let history = self.cmdline.history_mut();
            history.retain(|old| *old != text);
            history.push(text.clone());
            if history.len() > MAX_HISTORY {
                history.remove(0);
            }
        }
        match kind {
            ':' => {
                if !text.is_empty() {
                    self.regs.command = super::Register::char(&text);
                }
                self.ex_line(&text);
            }
            _ => {
                let backward = kind == '?';
                match self.cmdline.pending.take() {
                    Some((op, force, count, register)) => {
                        self.run_operator(OpRequest {
                            op,
                            register,
                            count,
                            force,
                            target: Target::SearchPrompt { backward },
                            argument: Some(text),
                        });
                    }
                    None => {
                        let count = self.cmdline.count.max(1);
                        if self.search_motion(backward, &text, count).is_none() {
                            self.fail();
                        }
                    }
                }
            }
        }
        self.after_cmdline();
    }

    fn after_cmdline(&mut self) {
        self.finish_redo();
        self.check_previous_mark();
        if self.pending_insert_return && matches!(self.mode, Mode::Normal) {
            self.return_to_insert();
        }
    }
}
