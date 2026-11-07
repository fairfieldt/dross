//! Ex commands: what goes after `:`.
use super::{
    After, Effect, Key, Layout, Mode, Register, RegKind, Tab, Vim, Window,
    search::Pattern,
    keys,
};
use crate::{buffer::{Buffer, LineChange, Pos}, chars::next_grapheme, lex::Language, m};
use alloc::{format, string::{String, ToString}, vec, vec::Vec};

/// The last `:s`, for `&` and the like.
#[derive(Clone, Debug)]
pub struct Substitute {
    pub pattern: String,
    pub replacement: String,
    pub flags: String,
}

/// A range of lines, as typed: `None` if there was none.
#[derive(Clone, Copy, Debug, Default)]
struct Range {
    first: usize,
    last: usize,
    given: usize,
}

impl Vim {
    /// Runs a command line, without the colon.
    pub(super) fn ex_line(&mut self, text: &str) {
        let line = text.trim_start_matches([' ', ':']);
        if line.starts_with('"') || line.is_empty() {
            return;
        }
        // `|` separates commands, except after those that take it as text.
        let mut rest = line;
        loop {
            let (command, next) = split_bar(rest);
            self.ex_command(command);
            if self.failed {
                break;
            }
            match next {
                Some(next) => rest = next,
                None => break,
            }
        }
        self.fix_cursor();
    }

    fn line_number(&mut self, text: &str, at: &mut usize) -> Result<Option<i64>, ()> {
        let bytes = text.as_bytes();
        let mut value: Option<i64> = None;
        match bytes.get(*at) {
            Some(b'.') => {
                value = Some(self.cursor().line as i64 + 1);
                *at += 1;
            }
            Some(b'$') => {
                value = Some(self.line_count() as i64);
                *at += 1;
            }
            Some(b'\'') => {
                let mark = text[*at + 1..].chars().next().ok_or(())?;
                let (_, pos) = self.mark(mark).ok_or(())?;
                value = Some(pos.line as i64 + 1);
                *at += 1 + mark.len_utf8();
            }
            Some(c @ (b'/' | b'?')) => {
                let delimiter = *c as char;
                let (pattern, tail) = super::search::split_search(&text[*at + 1..], delimiter);
                let used = text.len() - *at - tail.as_ref().map_or(0, String::len);
                *at += used;
                if !pattern.is_empty() {
                    self.search.text = pattern;
                }
                let search = self.search.text.clone();
                let pattern = self.pattern_for(&search).map_err(|_| ())?;
                let from = Pos::new(self.cursor().line, self.buffer().line_len(self.cursor().line));
                let backward = delimiter == '?';
                let from = if backward { Pos::new(self.cursor().line, 0) } else { from };
                let found = self.search_from(&pattern, from, backward, false).ok_or(())?;
                value = Some(found.line as i64 + 1);
            }
            Some(b'0'..=b'9') => {
                let start = *at;
                while bytes.get(*at).is_some_and(u8::is_ascii_digit) {
                    *at += 1;
                }
                value = text[start..*at].parse().ok();
            }
            _ => {}
        }
        // Offsets.
        loop {
            while bytes.get(*at) == Some(&b' ') {
                *at += 1;
            }
            let sign = match bytes.get(*at) {
                Some(b'+') => 1,
                Some(b'-') => -1,
                Some(b'0'..=b'9') if value.is_some() => 1,
                _ => break,
            };
            if matches!(bytes.get(*at), Some(b'+' | b'-')) {
                *at += 1;
            }
            let start = *at;
            while bytes.get(*at).is_some_and(u8::is_ascii_digit) {
                *at += 1;
            }
            let amount: i64 = if start == *at { 1 } else { text[start..*at].parse().unwrap_or(0) };
            let base = value.unwrap_or(self.cursor().line as i64 + 1);
            value = Some(base + sign * amount);
        }
        Ok(value)
    }

    /// Reads a range off the front of a command. Returns the range and what's left.
    fn parse_range<'a>(&mut self, text: &'a str) -> Result<(Range, &'a str), ()> {
        let mut at = 0;
        let bytes = text.as_bytes();
        while bytes.get(at) == Some(&b' ') {
            at += 1;
        }
        let here = self.cursor().line + 1;
        let lines = self.line_count();
        let mut range = Range { first: here, last: here, given: 0 };
        if bytes.get(at) == Some(&b'%') {
            at += 1;
            range = Range { first: 1, last: lines, given: 2 };
        } else {
            let mut previous: Option<usize> = None;
            loop {
                let number = self.line_number(text, &mut at)?;
                let separator = bytes.get(at).copied();
                if number.is_none() && !matches!(separator, Some(b',' | b';')) {
                    break;
                }
                let line = number.map_or(here as i64, |n| n);
                if line < 0 || line as usize > lines {
                    self.fail_note(m::bad_range());
                    return Err(());
                }
                let line = line as usize;
                range.first = previous.unwrap_or(line);
                range.last = line;
                range.given += 1;
                previous = Some(line);
                match separator {
                    Some(b',') => at += 1,
                    Some(b';') => {
                        at += 1;
                        self.window_mut().cursor.line = line.max(1) - 1;
                    }
                    _ => break,
                }
            }
        }
        if range.given > 1 && range.first > range.last {
            core::mem::swap(&mut range.first, &mut range.last);
        }
        Ok((range, text[at..].trim_start()))
    }

    fn ex_command(&mut self, text: &str) {
        let Ok((range, rest)) = self.parse_range(text) else {
            self.fail();
            return;
        };
        // A bare line number goes there.
        if rest.is_empty() {
            if range.given > 0 {
                self.set_previous_mark();
                let lines = self.line_count();
                self.window_mut().cursor.line = range.last.clamp(1, lines) - 1;
                self.begin_line(true, true);
            }
            return;
        }
        // The command's name: letters, or one sign.
        let name_end = rest
            .char_indices()
            .find(|(_, c)| !c.is_ascii_alphabetic())
            .map_or(rest.len(), |(at, _)| at);
        let (mut name, mut args) = if name_end == 0 {
            let first = rest.chars().next().map_or(0, char::len_utf8);
            (&rest[..first], &rest[first..])
        } else {
            (&rest[..name_end], &rest[name_end..])
        };
        // `:s/` and `:g/`, with what looks like a name stopping at their delimiter.
        for short in ["s", "g", "v", "k"] {
            if name.starts_with(short) && !is_known_name(name) && !matches!(name, "grep" | "Grep") {
                name = &rest[..short.len()];
                args = &rest[short.len()..];
                break;
            }
        }
        let bang = args.starts_with('!') && name != "!";
        if bang {
            args = &args[1..];
        }
        let args_raw = args;
        let args = args.trim();
        // What's Six's own comes first, with capital letters, as in Vim for what isn't Vim's.
        match name {
            "Files" | "Find" => {
                self.effects.push(Effect::FindFile);
                return;
            }
            "Tree" => {
                self.effects.push(Effect::ToggleTree);
                return;
            }
            "Grep" | "grep" => {
                self.effects.push(Effect::Grep(String::from(args)));
                return;
            }
            "cn" | "cnext" => {
                self.effects.push(Effect::StepHit { forward: true });
                return;
            }
            "cp" | "cprevious" => {
                self.effects.push(Effect::StepHit { forward: false });
                return;
            }
            "make" | "mak" => {
                let mut command = self.options.makeprg.clone();
                if !args.is_empty() {
                    command.push(' ');
                    command.push_str(args);
                }
                self.effects.push(Effect::Run(command));
                return;
            }
            "!" => {
                self.effects.push(Effect::Run(String::from(args)));
                return;
            }
            "Git" => {
                self.effects.push(Effect::GitStatus);
                return;
            }
            "Problems" => {
                self.effects.push(Effect::Problems);
                return;
            }
            "cclose" | "ccl" => {
                self.effects.push(Effect::ClosePanel);
                return;
            }
            _ => {}
        }
        match expand_name(name) {
            "write" => self.ex_write(args, bang, After::Nothing),
            "wq" | "xit" => {
                let wanted = expand_name(name) == "wq" || self.buffer().modified() || !args.is_empty();
                if wanted {
                    self.ex_write(args, bang, After::CloseWindow);
                } else {
                    self.close_window(bang);
                }
            }
            "wall" => self.ex_write_all(After::Nothing),
            "wqall" | "xall" => self.ex_write_all(After::Quit),
            "quit" => self.close_window(bang),
            "qall" | "quitall" | "cquit" => self.quit_all(bang),
            "close" => self.close_only(bang),
            "only" => self.only_window(),
            "edit" => self.ex_edit(args, bang),
            "enew" => self.ex_new_buffer(bang),
            "tabnew" | "tabedit" => self.tab_new(args),
            "tabnext" => {
                let count = args.parse::<usize>().unwrap_or(0);
                let tabs = self.tabs.len();
                let target = if count > 0 { count.saturating_sub(1).min(tabs - 1) } else { (self.tab + 1) % tabs };
                self.go_to_tab(target);
            }
            "tabprevious" | "tabNext" => {
                let tabs = self.tabs.len();
                let count = args.parse::<usize>().unwrap_or(1);
                self.go_to_tab((self.tab + tabs - count % tabs) % tabs);
            }
            "tabfirst" => self.go_to_tab(0),
            "tablast" => self.go_to_tab(self.tabs.len() - 1),
            "tabclose" => self.tab_close(bang),
            "tabonly" => self.tab_only(bang),
            "split" => self.split_window(false, (!args.is_empty()).then_some(args)),
            "vsplit" => self.split_window(true, (!args.is_empty()).then_some(args)),
            "new" => self.new_window(false, args),
            "vnew" => self.new_window(true, args),
            "bdelete" | "bwipeout" => self.buffer_delete(bang),
            "bnext" => self.buffer_step(1),
            "bprevious" | "bNext" => self.buffer_step(-1),
            "buffer" => self.buffer_go(args),
            "set" | "setlocal" => self.ex_set(args),
            "nohlsearch" => self.search.highlight = false,
            "undo" => {
                self.undo(1);
            }
            "redo" => {
                self.redo(1);
            }
            "substitute" => self.ex_substitute(range, args_raw),
            "&" | "&&" => {
                let flags = if args_raw.starts_with('&') { "&" } else { "" };
                let rest = args_raw.trim_start_matches('&');
                self.substitute_again(range, &format!("{flags}{rest}"), false);
            }
            "~" => self.substitute_again(range, args_raw, true),
            "global" => self.ex_global(range, args_raw, bang),
            "vglobal" => self.ex_global(range, args_raw, true),
            "delete" => self.ex_delete(range, args),
            "yank" => self.ex_yank(range, args),
            "join" => self.ex_join(range, args, !bang),
            ">" | "<" => self.ex_shift(range, name == "<", args_raw),
            "move" => self.ex_move(range, args),
            "copy" | "t" => self.ex_copy(range, args),
            "put" => self.ex_put(range, args, bang),
            "normal" => self.ex_normal(range, args_raw.strip_prefix(' ').unwrap_or(args_raw)),
            "mark" | "k" => {
                let Some(mark) = args.chars().next() else {
                    self.fail();
                    return;
                };
                let saved = self.cursor();
                self.window_mut().cursor = Pos::new(range.last.max(1) - 1, 0);
                if !self.set_mark(mark) {
                    self.fail();
                }
                self.window_mut().cursor = saved;
            }
            "sort" => self.ex_sort(range, args, bang),
            "registers" | "display" => self.say(m::not_supported()),
            _ => {
                self.fail_note(m::unknown_command(String::from(name)));
            }
        }
    }

    // Files.

    fn ex_write(&mut self, args: &str, force: bool, after: After) {
        let id = self.buffer_id();
        let path = if args.is_empty() { self.buffer().path.clone() } else { Some(String::from(args)) };
        let then_close = after;
        match path {
            Some(path) => self.effects.push(Effect::Write { buffer: id, path, then_close, force }),
            None => {
                if self.ask_for_names {
                    self.effects.push(Effect::AskPath { buffer: id, then_close });
                } else {
                    self.fail_note(m::no_file_name());
                }
            }
        }
    }

    fn ex_write_all(&mut self, after: After) {
        let mut any = false;
        let ids: Vec<usize> = (0..self.buffers.len()).filter(|id| self.buffers[*id].as_ref().is_some_and(Buffer::modified)).collect();
        let last = ids.last().copied();
        for id in ids {
            let Some(buffer) = self.buffers[id].as_ref() else { continue };
            match buffer.path.clone() {
                Some(path) => {
                    let then_close = if Some(id) == last { after } else { After::Nothing };
                    self.effects.push(Effect::Write { buffer: id, path, then_close, force: false });
                    any = true;
                }
                None => {
                    self.fail_note(m::no_file_name());
                    return;
                }
            }
        }
        if !any && after == After::Quit {
            self.effects.push(Effect::Quit);
        }
    }

    /// A buffer is still shown somewhere other than this window.
    fn shown_elsewhere(&self, buffer: usize, window: usize) -> bool {
        self.windows.iter().enumerate().any(|(id, w)| id != window && w.as_ref().is_some_and(|w| w.buffer == buffer))
    }

    /// `:q`: this window goes, refused if that would lose changes.
    pub fn close_window(&mut self, force: bool) {
        let window = self.window_id();
        let buffer = self.buffer_id();
        if !force && self.buffer().modified() && !self.shown_elsewhere(buffer, window) {
            self.fail_note(m::unsaved_use_force());
            return;
        }
        self.leave_for_close();
        self.close_window_layout(window);
    }

    fn leave_for_close(&mut self) {
        if matches!(self.mode, Mode::Insert | Mode::Replace | Mode::Visual(_)) {
            self.mode = Mode::Normal;
        }
    }

    fn close_only(&mut self, force: bool) {
        let mut panes = Vec::new();
        self.tabs[self.tab].layout.panes(&mut panes);
        if panes.len() <= 1 && self.tabs.len() <= 1 {
            self.fail_note(m::last_window());
            return;
        }
        self.close_window(force);
    }

    fn only_window(&mut self) {
        let mut panes = Vec::new();
        self.tabs[self.tab].layout.panes(&mut panes);
        let current = self.window_id();
        for id in panes {
            if id != current {
                self.windows[id] = None;
            }
        }
        self.tabs[self.tab].layout = Layout::Pane(current);
        self.effects.push(Effect::Layout);
    }

    pub fn quit_all(&mut self, force: bool) {
        if !force && self.any_modified() {
            self.fail_note(m::unsaved_use_force());
            return;
        }
        self.effects.push(Effect::Quit);
    }

    fn ex_edit(&mut self, args: &str, force: bool) {
        if args.is_empty() {
            // Again from the disk.
            let Some(path) = self.buffer().path.clone() else {
                self.fail_note(m::no_file_name());
                return;
            };
            if !force && self.buffer().modified() {
                self.fail_note(m::unsaved_use_force());
                return;
            }
            let id = self.buffer_id();
            self.effects.push(Effect::Read { buffer: id, path });
            return;
        }
        self.edit_file(args, force);
    }

    /// Shows a file in this window, opening it if it isn't open.
    pub fn edit_file(&mut self, path: &str, force: bool) {
        let window = self.window_id();
        let current = self.buffer_id();
        let hide = force || !self.buffer().modified() || self.shown_elsewhere(current, window);
        if !hide {
            self.fail_note(m::unsaved_use_force());
            return;
        }
        match self.buffer_of(path) {
            Some(id) => self.switch_to_buffer(id),
            None => {
                let id = self.new_buffer(Some(path));
                self.switch_to_buffer(id);
                self.effects.push(Effect::Read { buffer: id, path: String::from(path) });
            }
        }
    }

    fn ex_new_buffer(&mut self, force: bool) {
        let window = self.window_id();
        let current = self.buffer_id();
        if !force && self.buffer().modified() && !self.shown_elsewhere(current, window) {
            self.fail_note(m::unsaved_use_force());
            return;
        }
        let id = self.new_buffer(None);
        self.switch_to_buffer(id);
    }

    /// This window now shows another buffer, at the place it was last left.
    pub(super) fn switch_to_buffer(&mut self, id: usize) {
        if self.buffer_at(id).is_none() || id == self.buffer_id() {
            return;
        }
        let cursor = self.cursor();
        self.buffer_mut().last_cursor = cursor;
        self.buffer_mut().sync();
        let place = self.buffers[id].as_ref().map_or(Pos::default(), |b| b.last_cursor);
        let old_previous = self.window().buffer;
        let window = self.window_mut();
        window.buffer = id;
        window.cursor = place;
        window.top = place.line.saturating_sub(window.rows / 2);
        window.set_curswant = true;
        window.changes = vec![LineChange { first: 0, removed: usize::MAX, added: usize::MAX, recolored: usize::MAX }];
        self.alternate = Some(old_previous);
        self.fix_cursor();
        self.effects.push(Effect::Layout);
    }

    /// The last buffer shown in this window: Ctrl-^.
    pub(super) fn alt_file(&mut self) {
        match self.alternate {
            Some(id) if self.buffer_at(id).is_some() => {
                let window = self.window_id();
                let current = self.buffer_id();
                if self.buffer().modified() && !self.shown_elsewhere(current, window) {
                    self.fail_note(m::unsaved_use_force());
                    return;
                }
                self.switch_to_buffer(id);
            }
            _ => self.fail(),
        }
    }

    /// A new tab, with a file if one's named.
    pub fn tab_new(&mut self, path: &str) {
        self.leave_for_close();
        let buffer = match path {
            "" => self.new_buffer(None),
            path => match self.buffer_of(path) {
                Some(id) => id,
                None => {
                    let id = self.new_buffer(Some(path));
                    self.effects.push(Effect::Read { buffer: id, path: String::from(path) });
                    id
                }
            },
        };
        let mut window = Window::new(buffer);
        window.rows = self.window().rows;
        window.changes = vec![LineChange { first: 0, removed: usize::MAX, added: usize::MAX, recolored: usize::MAX }];
        self.windows.push(Some(window));
        let id = self.windows.len() - 1;
        let number = self.new_tab_id();
        self.tabs.insert(self.tab + 1, Tab { id: number, layout: Layout::Pane(id), current: id, previous: None });
        self.tab += 1;
        self.effects.push(Effect::Layout);
    }

    /// `:tabclose`: all of this tab's panes go, unless that would lose changes or it's the last.
    pub fn tab_close(&mut self, force: bool) {
        if self.tabs.len() <= 1 {
            self.fail_note(m::last_tab());
            return;
        }
        self.close_tab_at(self.tab, force);
    }

    fn close_tab_at(&mut self, index: usize, force: bool) -> bool {
        let mut panes = Vec::new();
        self.tabs[index].layout.panes(&mut panes);
        if !force {
            for id in &panes {
                let Some(buffer) = self.windows[*id].as_ref().map(|w| w.buffer) else { continue };
                let modified = self.buffers[buffer].as_ref().is_some_and(Buffer::modified);
                let elsewhere = self.windows.iter().enumerate().any(|(other, w)| {
                    !panes.contains(&other) && w.as_ref().is_some_and(|w| w.buffer == buffer)
                });
                if modified && !elsewhere {
                    self.fail_note(m::unsaved_use_force());
                    return false;
                }
            }
        }
        self.leave_for_close();
        for id in panes {
            self.windows[id] = None;
        }
        self.tabs.remove(index);
        if self.tab >= self.tabs.len() {
            self.tab = self.tabs.len() - 1;
        } else if index < self.tab {
            self.tab -= 1;
        }
        self.effects.push(Effect::Layout);
        true
    }

    fn tab_only(&mut self, force: bool) {
        let mut index = self.tabs.len();
        while index > 0 {
            index -= 1;
            if index != self.tab && !self.close_tab_at(index, force) {
                return;
            }
        }
    }

    /// The tab at this place has its close box used. True if it went.
    pub fn close_tab(&mut self, index: usize, force: bool) -> bool {
        if self.tabs.len() <= 1 {
            let mut panes = Vec::new();
            self.tabs[0].layout.panes(&mut panes);
            if !force && self.any_modified() {
                self.fail_note(m::unsaved_use_force());
                return false;
            }
            self.effects.push(Effect::Quit);
            return true;
        }
        self.close_tab_at(index, force)
    }

    fn new_window(&mut self, side_by_side: bool, path: &str) {
        self.split_window(side_by_side, None);
        if path.is_empty() {
            let id = self.new_buffer(None);
            self.switch_to_buffer(id);
        } else {
            self.edit_file(path, true);
        }
    }

    fn buffer_delete(&mut self, force: bool) {
        let window = self.window_id();
        let id = self.buffer_id();
        if !force && self.buffer().modified() {
            self.fail_note(m::unsaved_use_force());
            return;
        }
        let next = (0..self.buffers.len()).rev().find(|other| *other != id && self.buffers[*other].is_some());
        let next = match next {
            Some(next) => next,
            None => self.new_buffer(None),
        };
        // Other windows of this buffer go to the same one.
        let others: Vec<usize> = (0..self.windows.len()).filter(|other| self.windows[*other].as_ref().is_some_and(|w| w.buffer == id)).collect();
        self.switch_to_buffer(next);
        for other in others {
            if other != window
                && let Some(w) = self.windows[other].as_mut()
            {
                w.buffer = next;
                w.cursor = Pos::default();
                w.changes = vec![LineChange { first: 0, removed: usize::MAX, added: usize::MAX, recolored: usize::MAX }];
            }
        }
        self.buffers[id] = None;
    }

    fn buffer_step(&mut self, step: isize) {
        let total = self.buffers.len() as isize;
        let current = self.buffer_id() as isize;
        let mut at = current;
        for _ in 0..total {
            at = (at + step).rem_euclid(total);
            if self.buffers[at as usize].is_some() {
                break;
            }
        }
        let window = self.window_id();
        let id = self.buffer_id();
        if self.buffer().modified() && !self.shown_elsewhere(id, window) {
            self.fail_note(m::unsaved_use_force());
            return;
        }
        self.switch_to_buffer(at as usize);
    }

    fn buffer_go(&mut self, args: &str) {
        let found = match args.parse::<usize>() {
            Ok(number) => number.checked_sub(1).filter(|id| self.buffer_at(*id).is_some()),
            Err(_) => (0..self.buffers.len()).find(|id| {
                self.buffers[*id].as_ref().and_then(|b| b.path.as_deref()).is_some_and(|path| path.contains(args))
            }),
        };
        match found {
            Some(id) => self.switch_to_buffer(id),
            None => self.fail_note(m::no_such_buffer()),
        }
    }

    /// A file has been written: it's saved, and what was waiting on that goes ahead.
    pub fn file_written(&mut self, id: usize, path: &str, after: After) {
        if let Some(buffer) = self.buffer_at_mut(id) {
            if buffer.path.is_none() {
                buffer.path = Some(String::from(path));
                let language = Language::of_path(path);
                buffer.set_language(language);
            }
            if buffer.path.as_deref() == Some(path) {
                buffer.mark_saved();
            }
        }
        match after {
            After::Nothing => {}
            After::CloseWindow => {
                let window = self.window_id();
                self.close_window_layout(window);
            }
            After::Quit => self.effects.push(Effect::Quit),
        }
        self.finish_keys();
    }

    // Options.

    fn ex_set(&mut self, args: &str) {
        // A backslash keeps a space in a word.
        let mut word = String::new();
        let mut chars = args.chars().peekable();
        loop {
            match chars.next() {
                Some('\\') if chars.peek() == Some(&' ') => {
                    word.push_str("\\ ");
                    chars.next();
                }
                Some(' ') | None => {
                    if !word.is_empty() && !self.set_option(&word) {
                        self.fail_note(m::unknown_option(word));
                        return;
                    }
                    word.clear();
                    if chars.peek().is_none() {
                        return;
                    }
                }
                Some(c) => word.push(c),
            }
        }
    }

    /// One `:set` word: `number`, `nonumber`, `invnumber`, `ts=4`. False if it's unknown.
    pub fn set_option(&mut self, word: &str) -> bool {
        if let Some((name, value)) = word.split_once('=') {
            match name {
                "makeprg" | "mp" => {
                    self.options.makeprg = value.replace("\\ ", " ");
                    return true;
                }
                "rundir" => {
                    self.options.rundir = String::from(value);
                    return true;
                }
                "rootdir" => {
                    self.options.rootdir = String::from(value.trim_end_matches('/'));
                    return true;
                }
                _ => {}
            }
            let Ok(number) = value.parse::<usize>() else { return false };
            let o = &mut self.options;
            match name {
                "tabstop" | "ts" if number > 0 && number <= 64 => o.tabstop = number,
                "shiftwidth" | "sw" if number <= 64 => o.shiftwidth = if number == 0 { o.tabstop } else { number },
                "softtabstop" | "sts" if number <= 64 => o.softtabstop = number,
                "scrolloff" | "so" if number <= 1000 => o.scrolloff = number,
                _ => return false,
            }
            self.forget_view();
            return true;
        }
        let (name, value) = if let Some(name) = word.strip_prefix("no") {
            (name, Some(false))
        } else if let Some(name) = word.strip_prefix("inv") {
            (name, None)
        } else if let Some(name) = word.strip_suffix('!') {
            (name, None)
        } else {
            (word, Some(true))
        };
        let o = &mut self.options;
        let flag = match name {
            "expandtab" | "et" => &mut o.expandtab,
            "autoindent" | "ai" => &mut o.autoindent,
            "shiftround" | "sr" => &mut o.shiftround,
            "ignorecase" | "ic" => &mut o.ignorecase,
            "smartcase" | "scs" => &mut o.smartcase,
            "wrapscan" | "ws" => &mut o.wrapscan,
            "hlsearch" | "hls" => &mut o.hlsearch,
            "incsearch" | "is" => &mut o.incsearch,
            "number" | "nu" => &mut o.number,
            "relativenumber" | "rnu" => &mut o.relativenumber,
            "startofline" | "sol" => &mut o.startofline,
            "gdefault" | "gd" => &mut o.gdefault,
            "joinspaces" | "js" => &mut o.joinspaces,
            "tildeop" | "top" => &mut o.tildeop,
            "lsp" => &mut o.lsp,
            _ => return false,
        };
        *flag = value.unwrap_or(!*flag);
        self.forget_view();
        true
    }

    fn forget_view(&mut self) {
        for window in self.windows.iter_mut().flatten() {
            window.changes.push(LineChange { first: 0, removed: usize::MAX, added: usize::MAX, recolored: usize::MAX });
        }
    }

    // Lines.

    fn apply_count_range(&self, range: Range, args: &str) -> (Range, String) {
        // `:d x 3`: a register, then a count that counts from the range's last line.
        let mut rest = args.trim();
        let mut register = String::new();
        if let Some(first) = rest.chars().next()
            && !first.is_ascii_digit()
        {
            register.push(first);
            rest = rest[first.len_utf8()..].trim();
        }
        let mut result = range;
        if let Ok(count) = rest.parse::<usize>() {
            result.first = range.last;
            result.last = (range.last + count.max(1) - 1).min(self.line_count());
        }
        (result, register)
    }

    fn ex_delete(&mut self, range: Range, args: &str) {
        let (range, register) = self.apply_count_range(range, args);
        let register = register.chars().next();
        self.set_previous_mark();
        let (first, last) = (range.first.max(1) - 1, range.last.max(1) - 1);
        let lines = (first..=last).map(|line| self.line(line).into_owned()).collect();
        let value = Register { lines, kind: RegKind::Line };
        if register != Some('_') {
            self.regs.deleted(register, value, true, false);
        }
        self.delete_lines(first, last - first + 1);
        self.begin_line(true, true);
        self.note_change(self.cursor());
    }

    fn ex_yank(&mut self, range: Range, args: &str) {
        let (range, register) = self.apply_count_range(range, args);
        let (first, last) = (range.first.max(1) - 1, range.last.max(1) - 1);
        let lines = (first..=last).map(|line| self.line(line).into_owned()).collect();
        self.regs.yanked(register.chars().next(), Register { lines, kind: RegKind::Line });
    }

    fn ex_join(&mut self, range: Range, args: &str, spaces: bool) {
        let mut first = range.first.max(1) - 1;
        let mut last = range.last.max(1) - 1;
        if let Ok(count) = args.parse::<usize>() {
            first = last;
            last = first + count.max(1) - 1;
        } else if range.given < 2 {
            last = first + 1;
        }
        let lines = self.line_count();
        last = last.min(lines - 1);
        if first == last {
            return;
        }
        self.window_mut().cursor.line = first;
        self.join_lines(last - first + 1, spaces);
        self.begin_line(true, true);
    }

    fn ex_shift(&mut self, range: Range, left: bool, args: &str) {
        self.set_previous_mark();
        let extra = args.bytes().take_while(|b| *b == if left { b'<' } else { b'>' }).count();
        let amount = extra + 1;
        let (first, last) = (range.first.max(1) - 1, range.last.max(1) - 1);
        for line_no in first..=last {
            if !self.buffer().is_line_empty(line_no) {
                self.shift_line(line_no, left, amount);
            }
        }
        self.window_mut().cursor.line = last;
        self.begin_line(true, true);
        self.note_change(Pos::new(first, 0));
    }

    fn address(&mut self, text: &str) -> Option<usize> {
        let mut at = 0;
        let number = self.line_number(text, &mut at).ok()??;
        if number < 0 || number as usize > self.line_count() || !text[at..].trim().is_empty() {
            self.fail_note(m::bad_range());
            return None;
        }
        Some(number as usize)
    }

    fn ex_move(&mut self, range: Range, args: &str) {
        let Some(target) = self.address(args) else {
            self.fail();
            return;
        };
        let (first, last) = (range.first.max(1) - 1, range.last.max(1) - 1);
        let count = last - first + 1;
        if target > first && target <= last + 1 && target != last + 1 {
            self.fail_note(m::bad_range());
            return;
        }
        if target == last + 1 {
            self.window_mut().cursor.line = last;
            self.begin_line(true, true);
            return;
        }
        let text: Vec<String> = (first..=last).map(|line| self.line(line).into_owned()).collect();
        let lines = Register { lines: text.clone(), kind: RegKind::Line };
        // Put first, then take away, so the file is never empty in between.
        self.window_mut().cursor.line = target.saturating_sub(1).min(self.line_count() - 1);
        self.do_put(&lines, target == 0, 1, false, Default::default());
        let first_now = if target <= first { first + count } else { first };
        self.delete_lines(first_now, count);
        let lines_now = self.line_count();
        let end = if target <= first { target + count } else { target };
        self.window_mut().cursor.line = end.saturating_sub(1).min(lines_now - 1);
        self.begin_line(true, true);
        self.note_change(self.cursor());
    }

    fn ex_copy(&mut self, range: Range, args: &str) {
        let Some(target) = self.address(args) else {
            self.fail();
            return;
        };
        let (first, last) = (range.first.max(1) - 1, range.last.max(1) - 1);
        let text: Vec<String> = (first..=last).map(|line| self.line(line).into_owned()).collect();
        let count = text.len();
        let lines = Register { lines: text, kind: RegKind::Line };
        self.window_mut().cursor.line = target.saturating_sub(1).min(self.line_count() - 1);
        self.do_put(&lines, target == 0, 1, false, Default::default());
        let lines_now = self.line_count();
        self.window_mut().cursor.line = (target + count).saturating_sub(1).min(lines_now - 1);
        self.begin_line(true, true);
    }

    fn ex_put(&mut self, range: Range, args: &str, above: bool) {
        let name = args.chars().next();
        let value = match name {
            None => self.regs.get('"').cloned(),
            Some(c) => self.read_special_register(c),
        };
        // `:0put` is `:1put!`. It goes there whether or not there's anything to put.
        let above = above || range.last == 0;
        self.window_mut().cursor.line = range.last.max(1) - 1;
        self.fix_cursor();
        let cursor = self.cursor();
        self.buffer_mut().change_start = cursor;
        self.buffer_mut().change_end = cursor;
        let Some(mut value) = value.filter(|value| !value.lines.is_empty()) else {
            self.fail_note(m::register_empty());
            return;
        };
        value.kind = RegKind::Line;
        let count = value.lines.len();
        self.do_put(&value, above, 1, false, Default::default());
        // The cursor goes to the last line put.
        let first_new = self.cursor().line;
        self.window_mut().cursor.line = first_new + count - 1;
        self.begin_line(true, true);
    }

    fn ex_sort(&mut self, range: Range, args: &str, reverse: bool) {
        let (first, last) = if range.given == 0 {
            (0, self.line_count() - 1)
        } else {
            (range.first.max(1) - 1, range.last.max(1) - 1)
        };
        let (ignore, unique) = (args.contains('i'), args.contains('u'));
        let numeric = args.contains('n');
        let mut lines: Vec<String> = (first..=last).map(|line| self.line(line).into_owned()).collect();
        if numeric {
            let value = |line: &str| -> Option<i64> {
                let start = line.find(|c: char| c.is_ascii_digit())?;
                let negative = start > 0 && line.as_bytes()[start - 1] == b'-';
                let digits: String = line[start..].chars().take_while(char::is_ascii_digit).collect();
                let number: i64 = digits.parse().ok()?;
                Some(if negative { -number } else { number })
            };
            lines.sort_by_key(|line| value(line).unwrap_or(i64::MIN));
        } else if ignore {
            lines.sort_by_cached_key(|line| line.to_lowercase());
        } else {
            lines.sort();
        }
        if reverse {
            lines.reverse();
        }
        if unique {
            lines.dedup();
        }
        let text = lines.join("\n");
        let start = Pos::new(first, 0);
        let end = Pos::new(last, self.buffer().line_len(last));
        self.set_cursor(start);
        self.edit(start, end, &text);
        self.begin_line(true, true);
        self.note_change(start);
    }

    /// `:normal`: its keys, from the start of a line for each in the range, as if typed, up to where they stop. A command left
    /// unfinished is dropped, and Insert mode ends.
    fn ex_normal(&mut self, range: Range, keys_text: &str) {
        let keys: Vec<Key> = keys::parse_literal(keys_text);
        if keys.is_empty() {
            return;
        }
        if range.given == 0 {
            self.run_normal_keys(&keys);
            return;
        }
        // Each line of the range in turn, as lines come and go.
        let mut pending: Vec<usize> = (range.first.max(1) - 1..=range.last.max(1) - 1).collect();
        pending.reverse();
        let buffer = self.buffer_id();
        while let Some(line) = pending.pop() {
            if line >= self.line_count() {
                continue;
            }
            self.window_mut().cursor = Pos::new(line, 0);
            self.run_normal_keys(&keys);
            self.track_lines(buffer, &mut pending);
        }
    }

    fn run_normal_keys(&mut self, keys: &[Key]) {
        let outer: VecDequeKeys = core::mem::take(&mut self.queue);
        let was = self.in_ex_normal;
        self.in_ex_normal = true;
        self.command.clear();
        for key in keys {
            self.queue.push_back(*key);
        }
        self.run_queue();
        if matches!(self.mode, Mode::Insert | Mode::Replace | Mode::CmdLine) {
            self.run_key(Key::Esc);
            self.run_queue();
        }
        if matches!(self.mode, Mode::Visual(_)) {
            self.stop_visual();
        }
        self.command.clear();
        self.in_ex_normal = was;
        self.failed = false;
        self.queue = outer;
    }

    /// Moves lines still to be visited to where they've gone, keeping the changes for views too.
    fn track_lines(&mut self, buffer: usize, pending: &mut Vec<usize>) {
        let Some(found) = self.buffers[buffer].as_mut() else { return };
        let changes = found.take_changes();
        for change in &changes {
            if change.removed == usize::MAX {
                continue;
            }
            pending.retain_mut(|line| {
                if *line >= change.first + change.removed {
                    *line = *line + change.added - change.removed;
                    true
                } else {
                    *line < change.first + change.added.min(change.removed) || *line < change.first
                }
            });
        }
        for window in self.windows.iter_mut().flatten() {
            if window.buffer == buffer {
                window.changes.extend_from_slice(&changes);
            }
        }
    }

    // `:g`.

    fn ex_global(&mut self, range: Range, args: &str, invert: bool) {
        let mut chars = args.chars();
        let Some(delimiter) = chars.next() else {
            self.fail();
            return;
        };
        let body = chars.as_str();
        let (pattern_text, command) = match super::search::split_search(body, delimiter) {
            (pattern, Some(command)) => (pattern, command),
            (pattern, None) => (pattern, String::new()),
        };
        if !pattern_text.is_empty() {
            self.search.text = pattern_text;
        }
        let text = self.search.text.clone();
        let Ok(pattern) = self.pattern_for(&text) else {
            self.fail();
            return;
        };
        let (first, last) = if range.given == 0 {
            (0, self.line_count() - 1)
        } else {
            (range.first.max(1) - 1, range.last.max(1) - 1)
        };
        let mut pending: Vec<usize> = (first..=last)
            .filter(|line| pattern.find(&self.line(*line), 0).is_some() != invert)
            .collect();
        if pending.is_empty() {
            self.fail_note(m::pattern_not_found(text));
            return;
        }
        pending.reverse();
        self.set_previous_mark();
        let command = if command.trim().is_empty() { String::from("p") } else { command };
        let buffer = self.buffer_id();
        // What it ran on last: the cursor stays there.
        while let Some(line) = pending.pop() {
            if line >= self.line_count() {
                continue;
            }
            self.window_mut().cursor = Pos::new(line, 0);
            self.ex_line(&command);
            self.failed = false;
            self.track_lines(buffer, &mut pending);
        }
        // What `:normal` left stays. `:s`, `:d` and the like go to the line's start.
        if command.trim_start().starts_with("norm") {
            self.fix_cursor();
        } else {
            self.begin_line(true, true);
        }
    }

    // `:s`.

    fn ex_substitute(&mut self, range: Range, args: &str) {
        let trimmed = args.trim_start();
        let Some(delimiter) = trimmed.chars().next() else {
            self.substitute_again(range, "", false);
            return;
        };
        if delimiter.is_ascii_alphanumeric() || matches!(delimiter, '"' | '|' | '\\' | ' ') {
            // `:s` with flags only, and a count.
            self.substitute_again(range, trimmed, false);
            return;
        }
        let body = &trimmed[delimiter.len_utf8()..];
        let (pattern, rest) = split_sub(body, delimiter);
        let (replacement, flags) = match rest {
            Some(rest) => {
                let (replacement, rest) = split_sub(rest, delimiter);
                (replacement, rest.unwrap_or(""))
            }
            None => (String::new(), ""),
        };
        let pattern = if pattern.is_empty() { self.search.text.clone() } else { pattern };
        if pattern.is_empty() {
            self.fail_note(m::no_previous_search());
            return;
        }
        // `~` in a replacement is the one before.
        let replacement = expand_tilde(&replacement, self.last_substitute.as_ref().map_or("", |sub| sub.replacement.as_str()));
        self.search.text = pattern.clone();
        self.search.highlight = true;
        let sub = Substitute { pattern, replacement, flags: String::new() };
        self.last_substitute = Some(sub.clone());
        self.substitute_lines(range, &sub, flags);
    }

    /// `:s` with nothing new, `:&&` and `:~`.
    fn substitute_again(&mut self, range: Range, flags: &str, with_search: bool) {
        let Some(mut sub) = self.last_substitute.clone() else {
            self.fail_note(m::no_previous_substitute());
            return;
        };
        if with_search {
            sub.pattern = self.search.text.clone();
        }
        self.substitute_lines(range, &sub, flags);
    }

    /// `&` and `g&`.
    pub(super) fn repeat_substitute(&mut self, whole: bool) {
        let here = self.cursor().line + 1;
        if whole {
            let lines = self.line_count();
            let Some(mut sub) = self.last_substitute.clone() else {
                self.fail();
                return;
            };
            sub.pattern = self.search.text.clone();
            self.substitute_lines(Range { first: 1, last: lines, given: 2 }, &sub, "&");
            return;
        }
        self.substitute_again(Range { first: here, last: here, given: 1 }, "", false);
    }

    fn substitute_lines(&mut self, range: Range, sub: &Substitute, flags: &str) {
        let mut all = self.options.gdefault;
        let mut ignore = None;
        let mut only_count = false;
        let mut keep = false;
        let mut rest = flags.trim_start();
        while let Some(flag) = rest.chars().next() {
            match flag {
                '&' => keep = true,
                'g' => all = !all,
                'i' => ignore = Some(true),
                'I' => ignore = Some(false),
                'n' => only_count = true,
                'e' | 'r' | 'p' | '#' | 'l' => {}
                'c' => {
                    self.fail_note(m::not_supported());
                    return;
                }
                _ => break,
            }
            rest = &rest[flag.len_utf8()..];
        }
        if keep {
            let previous = self.last_substitute.as_ref().map_or("", |s| s.flags.as_str());
            if previous.contains('g') {
                all = !self.options.gdefault;
            }
        }
        let (mut first, mut last) = (range.first.max(1) - 1, range.last.max(1) - 1);
        if let Ok(count) = rest.trim().parse::<usize>()
            && count > 0
        {
            first = last;
            last = (first + count - 1).min(self.line_count() - 1);
        }
        let mut keep_flags = String::new();
        if all != self.options.gdefault {
            keep_flags.push('g');
        }
        if let Some(saved) = &mut self.last_substitute {
            saved.flags = keep_flags;
        }
        let pattern = match ignore {
            Some(ignore) => Pattern::new(&sub.pattern, ignore, false, false).map_err(|_| ()),
            None => self.pattern_for(&sub.pattern).map_err(|_| ()),
        };
        let Ok(pattern) = pattern else {
            self.fail();
            return;
        };
        if pattern.multiline() {
            self.fail_note(m::not_supported());
            return;
        }
        let mut line_no = first;
        let mut stop = last;
        let mut any = false;
        let mut last_changed = None;
        let mut replaced = 0;
        while line_no <= stop && line_no < self.line_count() {
            let text = self.line(line_no).into_owned();
            let Some((new, count)) = substitute_in_line(&text, &pattern, &sub.replacement, all) else {
                line_no += 1;
                continue;
            };
            if !any && !only_count {
                self.set_previous_mark();
            }
            any = true;
            replaced += count;
            let breaks = new.bytes().filter(|b| *b == b'\n').count();
            last_changed = Some(line_no + breaks);
            if !only_count {
                let start = Pos::new(line_no, 0);
                self.window_mut().cursor.line = line_no;
                self.edit(start, Pos::new(line_no, text.len()), &new);
                line_no += breaks;
                stop += breaks;
            }
            line_no += 1;
        }
        if !any {
            let text = sub.pattern.clone();
            self.fail_note(m::pattern_not_found(text));
            return;
        }
        if only_count {
            self.say(m::match_count(replaced as i64));
            return;
        }
        if let Some(line) = last_changed {
            self.window_mut().cursor.line = line.min(self.line_count() - 1);
            self.begin_line(true, true);
            self.note_change(Pos::new(line.min(self.line_count() - 1), 0));
        }
    }

}

type VecDequeKeys = alloc::collections::VecDeque<Key>;

/// A replacement's text with its escapes dealt with, for one match. `None` if there's no match in the line.
fn substitute_in_line(text: &str, pattern: &Pattern, replacement: &str, all: bool) -> Option<(String, usize)> {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    let mut copied = 0;
    let mut count = 0;
    while let Some((found, groups)) = pattern.captures(text, from) {
        // A match that starts past the last one's end leaves what's between.
        out.push_str(&text[copied..found.start]);
        apply_replacement(replacement, text, &groups, &mut out);
        count += 1;
        copied = found.end;
        if !all {
            break;
        }
        if found.end == found.start {
            if found.end >= text.len() {
                break;
            }
            let next = next_grapheme(text, found.end);
            out.push_str(&text[found.end..next]);
            copied = next;
            from = next;
        } else {
            from = found.end;
            // Vim doesn't match again at the very end of a line after a match that reached it, unless what's matched is empty.
            if from >= text.len() {
                break;
            }
        }
    }
    if count == 0 {
        return None;
    }
    out.push_str(&text[copied..]);
    Some((out, count))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaseMode {
    None,
    Upper,
    Lower,
}

fn apply_replacement(replacement: &str, text: &str, groups: &[Option<(usize, usize)>], out: &mut String) {
    let mut chars = replacement.chars();
    let mut held = CaseMode::None;
    let mut once = CaseMode::None;
    let push = |piece: &str, out: &mut String, held: CaseMode, once: &mut CaseMode| {
        for c in piece.chars() {
            let mode = if *once != CaseMode::None { *once } else { held };
            *once = CaseMode::None;
            match mode {
                CaseMode::Upper => out.extend(c.to_uppercase()),
                CaseMode::Lower => out.extend(c.to_lowercase()),
                CaseMode::None => out.push(c),
            }
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '&' => {
                if let Some(Some((start, end))) = groups.first() {
                    push(&text[*start..*end], out, held, &mut once);
                }
            }
            '\r' => push("\n", out, held, &mut once),
            '\\' => match chars.next() {
                Some('&') => push("&", out, held, &mut once),
                Some(d @ '0'..='9') => {
                    let index = d.to_digit(10).unwrap_or(0) as usize;
                    if let Some(Some((start, end))) = groups.get(index) {
                        push(&text[*start..*end], out, held, &mut once);
                    }
                }
                Some('n') => push("\0", out, held, &mut once),
                Some('r') => push("\n", out, held, &mut once),
                Some('t') => push("\t", out, held, &mut once),
                Some('\\') => push("\\", out, held, &mut once),
                Some('u') => once = CaseMode::Upper,
                Some('l') => once = CaseMode::Lower,
                Some('U') => held = CaseMode::Upper,
                Some('L') => held = CaseMode::Lower,
                Some('e') | Some('E') => held = CaseMode::None,
                Some(other) => {
                    let mut one = [0; 4];
                    push(other.encode_utf8(&mut one), out, held, &mut once);
                }
                None => {}
            },
            other => {
                let mut one = [0; 4];
                push(other.encode_utf8(&mut one), out, held, &mut once);
            }
        }
    }
}

fn expand_tilde(replacement: &str, previous: &str) -> String {
    let mut out = String::new();
    let mut chars = replacement.chars();
    while let Some(c) = chars.next() {
        match c {
            '~' => out.push_str(previous),
            '\\' => match chars.next() {
                Some('~') => out.push('~'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            },
            other => out.push(other),
        }
    }
    out
}

/// The text up to an unescaped delimiter, with the escape on the delimiter removed, and what's after it.
fn split_sub(text: &str, delimiter: char) -> (String, Option<&str>) {
    let mut out = String::new();
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some((_, next)) if next == delimiter => out.push(next),
                Some((_, next)) => {
                    out.push('\\');
                    out.push(next);
                }
                None => out.push('\\'),
            }
            continue;
        }
        if c == delimiter {
            return (out, Some(&text[at + c.len_utf8()..]));
        }
        out.push(c);
    }
    (out, None)
}

/// Splits a line at its first `|` that's between commands.
fn split_bar(text: &str) -> (&str, Option<&str>) {
    let bytes = text.as_bytes();
    let start = bytes.iter().take_while(|b| matches!(b, b' ' | b':')).count();
    // These take the rest of the line as an argument.
    let body = &text[start..];
    let skip_range = body.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, ',' | '.' | '$' | '%' | '\'' | '+' | '-' | '<' | '>'));
    if skip_range.starts_with('g') || skip_range.starts_with('v') || skip_range.starts_with("norm") {
        let word_end = skip_range.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(skip_range.len());
        let word = &skip_range[..word_end];
        if word == "g" || word == "v" || word == "global" || word == "vglobal" || word.starts_with("norm") {
            return (text, None);
        }
    }
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 1,
            b'|' => return (&text[..at], Some(&text[at + 1..])),
            _ => {}
        }
        at += 1;
    }
    (text, None)
}

fn is_known_name(name: &str) -> bool {
    !expand_name(name).is_empty() && expand_name(name) != "\0"
}

/// A command's full name, from any abbreviation Vim allows.
fn expand_name(name: &str) -> &'static str {
    const COMMANDS: &[(&str, usize)] = &[
        ("write", 1),
        ("wq", 2),
        ("xit", 1),
        ("wall", 2),
        ("wqall", 3),
        ("xall", 2),
        ("quit", 1),
        ("qall", 2),
        ("quitall", 5),
        ("cquit", 2),
        ("close", 3),
        ("only", 2),
        ("edit", 1),
        ("enew", 3),
        ("tabnew", 6),
        ("tabedit", 4),
        ("tabnext", 4),
        ("tabprevious", 4),
        ("tabNext", 4),
        ("tabfirst", 4),
        ("tablast", 4),
        ("tabclose", 4),
        ("tabonly", 4),
        ("split", 2),
        ("vsplit", 2),
        ("new", 3),
        ("vnew", 3),
        ("bdelete", 2),
        ("bwipeout", 2),
        ("bnext", 2),
        ("bprevious", 2),
        ("bNext", 2),
        ("buffer", 1),
        ("set", 2),
        ("setlocal", 4),
        ("nohlsearch", 3),
        ("undo", 1),
        ("redo", 3),
        ("substitute", 1),
        ("global", 1),
        ("vglobal", 1),
        ("delete", 1),
        ("yank", 1),
        ("join", 1),
        ("move", 1),
        ("copy", 2),
        ("t", 1),
        ("put", 2),
        ("normal", 4),
        ("mark", 2),
        ("k", 1),
        ("sort", 3),
        ("registers", 3),
        ("display", 2),
    ];
    if matches!(name, ">" | "<" | "&" | "~") {
        return match name {
            ">" => ">",
            "<" => "<",
            "&" => "&",
            _ => "~",
        };
    }
    for (full, least) in COMMANDS {
        if name.len() >= *least && full.starts_with(name) {
            return full;
        }
    }
    "\0"
}

// Numbers in messages go through catalogs as whole numbers.
#[allow(dead_code)]
fn _text(number: usize) -> String {
    number.to_string()
}
