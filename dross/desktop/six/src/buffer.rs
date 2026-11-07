//! One file's text: a rope that always ends with a line feed, its undo tree, marks and what the lexer knows, and the rules
//! for reading and writing the file's bytes.
//!
//! Places in the text are a line and a byte in it, as in Vim. Line endings aren't part of the rope but a fact about the
//! file: a file whose every line ends in CRLF keeps doing so, and a last line with no ending keeps having none.
use crate::lex::{Kind, Language};
use alloc::{borrow::Cow, string::String, vec::Vec};
use core::ops::Range;
use ropey::Rope;

/// A place in the text. `col` is a byte offset into the line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    pub line: usize,
    pub col: usize,
}
impl Pos {
    pub const fn new(line: usize, col: usize) -> Self {
        Self { line, col }
    }
}

/// How far past an edit colors are worked out straight away. A comment opened near the top of a long file changes all of
/// it, and the rest waits until it's shown.
const RELEX_AHEAD: usize = 128;

/// Lines that changed since a view last looked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineChange {
    pub first: usize,
    /// How many lines from `first` were replaced, and by how many.
    pub removed: usize,
    pub added: usize,
    /// Lines past those whose colors changed; `usize::MAX` if it could be all of them.
    pub recolored: usize,
}

#[derive(Clone, Debug)]
struct Change {
    at: usize,
    old: String,
    new: String,
}

#[derive(Clone, Debug, Default)]
struct Step {
    changes: Vec<Change>,
    /// Where the cursor was when this began, which Vim's `u` goes back to.
    cursor: Pos,
    parent: Option<usize>,
    /// The child last made or gone through, which `Ctrl-R` follows.
    redo: Option<usize>,
    /// The buffer had no lines before this, or after it.
    empty_before: bool,
    empty_after: bool,
}

/// The file's facts that aren't its text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileRules {
    /// Every line ends in CRLF.
    pub crlf: bool,
    /// The last line has no ending.
    pub no_eol: bool,
}

/// What it took to read a file's bytes as text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotText;

/// What can be undone with `u` and the like, with where the cursor belongs afterwards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Undone {
    pub cursor: Pos,
    /// Use the first non-blank of the line rather than the column.
    pub first_non_blank: bool,
    pub first_line: usize,
    pub last_line: usize,
}

pub const MARKS: usize = 26;

pub struct Buffer {
    rope: Rope,
    pub path: Option<String>,
    pub rules: FileRules,
    /// The text is no lines at all rather than one empty line, which is what an empty file writes.
    pub no_lines: bool,
    steps: Vec<Step>,
    /// Step 0 is the state as it was opened.
    current: usize,
    open_step: bool,
    saved: Option<usize>,
    /// Lowercase marks.
    pub marks: [Option<Pos>; MARKS],
    /// `[` and `]`.
    pub change_start: Pos,
    pub change_end: Pos,
    /// `.`: where the last change was.
    pub last_change: Option<Pos>,
    /// `^`: where Insert mode last ended.
    pub last_insert: Option<Pos>,
    /// Where the cursor was when the buffer was last left: the `"` mark.
    pub last_cursor: Pos,
    /// `<` and `>`, with the kind of selection.
    pub visual: Option<(Pos, Pos, u8)>,
    /// `g;` and `g,`.
    pub change_list: Vec<Pos>,
    /// Lines the gutter marks, in order, with how bad it is: 1 is an error.
    pub marked_lines: Vec<(usize, u8)>,
    /// Those changed since a view last looked.
    pub marks_changed: bool,
    /// Where the cursor goes once the file is read, for what opened it to a place.
    pub wanted_cursor: Option<Pos>,
    /// The file has been read, if there's a file.
    pub loaded: bool,
    /// What `U` puts back: a line as it was before the latest run of changes to it, and where the cursor was.
    pub saved_line: Option<(usize, String, usize)>,
    pub language: Language,
    /// The lexer's state at the start of each line, right as far as `lexed`.
    states: Vec<u16>,
    lexed: usize,
    changes: Vec<LineChange>,
    /// Counts changes, so that a view can tell it has seen this text.
    pub generation: u64,
}

impl Buffer {
    /// An empty buffer.
    pub fn new() -> Self {
        let mut buffer = Self::with_rope(Rope::from_str("\n"));
        buffer.no_lines = true;
        buffer
    }

    fn with_rope(rope: Rope) -> Self {
        let lines = rope.len_lines();
        let mut states = Vec::new();
        states.resize(lines + 1, 0);
        Self {
            rope,
            path: None,
            rules: FileRules::default(),
            no_lines: false,
            steps: alloc::vec![Step::default()],
            current: 0,
            open_step: false,
            saved: Some(0),
            marks: [None; MARKS],
            change_start: Pos::default(),
            change_end: Pos::default(),
            last_change: None,
            last_insert: None,
            last_cursor: Pos::default(),
            visual: None,
            change_list: Vec::new(),
            marked_lines: Vec::new(),
            marks_changed: false,
            wanted_cursor: None,
            loaded: false,
            saved_line: None,
            language: Language::Plain,
            states,
            lexed: 0,
            changes: Vec::new(),
            generation: 0,
        }
    }

    /// A buffer of a file's bytes, which must be UTF-8.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, NotText> {
        let text = core::str::from_utf8(bytes).map_err(|_| NotText)?;
        Ok(Self::from_text(text))
    }

    /// A buffer of a file's text. An empty file is no lines, and an ending on every line is the file's choice to keep.
    pub fn from_text(text: &str) -> Self {
        if text.is_empty() {
            return Self::new();
        }
        let no_eol = !text.ends_with('\n');
        let crlf = all_crlf(text.as_bytes());
        let mut buffer = if crlf {
            let mut clean = String::with_capacity(text.len() + 1);
            let mut rest = text;
            while let Some(at) = memchr::memchr(b'\n', rest.as_bytes()) {
                clean.push_str(&rest[..at - 1]);
                clean.push('\n');
                rest = &rest[at + 1..];
            }
            clean.push_str(rest);
            if no_eol {
                clean.push('\n');
            }
            Self::with_rope(Rope::from_str(&clean))
        } else if no_eol {
            let mut rope = Rope::from_str(text);
            rope.insert(rope.len_chars(), "\n");
            Self::with_rope(rope)
        } else {
            Self::with_rope(Rope::from_str(text))
        };
        buffer.rules.crlf = crlf;
        buffer.rules.no_eol = no_eol;
        buffer
    }

    /// The text as the file holds it, in pieces, for a `write` that may be on another thread.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot { rope: self.rope.clone(), rules: self.rules, no_lines: self.no_lines }
    }

    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    /// How many lines there are: at least one.
    pub fn line_count(&self) -> usize {
        self.rope.len_lines() - 1
    }

    /// A line without its ending. Past the end, nothing.
    pub fn line(&self, line: usize) -> Cow<'_, str> {
        if line >= self.line_count() {
            return Cow::Borrowed("");
        }
        let slice = self.rope.line(line);
        match slice.as_str() {
            Some(text) => Cow::Borrowed(text.strip_suffix('\n').unwrap_or(text)),
            None => {
                let mut text = String::from(slice);
                if text.ends_with('\n') {
                    text.pop();
                }
                Cow::Owned(text)
            }
        }
    }

    pub fn line_len(&self, line: usize) -> usize {
        if line >= self.line_count() {
            return 0;
        }
        self.rope.line_to_byte(line + 1) - self.rope.line_to_byte(line) - 1
    }

    pub fn is_line_empty(&self, line: usize) -> bool {
        self.line_len(line) == 0
    }

    /// The whole text, each line with a line feed.
    pub fn text(&self) -> String {
        String::from(&self.rope)
    }

    pub fn offset(&self, pos: Pos) -> usize {
        let line = pos.line.min(self.line_count());
        let at = self.rope.line_to_byte(line) + pos.col.min(self.line_len(line));
        // `go` counts bytes, so a place can land inside a character. The whole character is what it means.
        self.rope.char_to_byte(self.rope.byte_to_char(at))
    }

    pub fn pos_at(&self, offset: usize) -> Pos {
        let offset = offset.min(self.rope.len_bytes());
        let offset = self.rope.char_to_byte(self.rope.byte_to_char(offset));
        let line = self.rope.byte_to_line(offset).min(self.line_count() - 1);
        Pos::new(line, offset - self.rope.line_to_byte(line))
    }

    /// The text between two places.
    pub fn slice(&self, start: Pos, end: Pos) -> String {
        let (start, end) = (self.offset(start), self.offset(end));
        if start >= end {
            return String::new();
        }
        String::from(self.rope.byte_slice(start..end))
    }

    /// Whether the text differs from what's on the disk.
    pub fn modified(&self) -> bool {
        self.saved != Some(self.current) || self.open_step_has_changes()
    }

    fn open_step_has_changes(&self) -> bool {
        self.open_step && !self.steps[self.current].changes.is_empty()
    }

    /// The text as it stands is what the file holds.
    pub fn mark_saved(&mut self) {
        self.sync();
        self.saved = Some(self.current);
    }

    /// Ends the undo step, if one is open: what comes next is undone separately.
    pub fn sync(&mut self) {
        if self.open_step {
            self.open_step = false;
            self.steps[self.current].empty_after = self.no_lines;
        }
    }

    /// Replaces the text between two places. `cursor` is where the cursor is, for an undo step this begins.
    pub fn replace(&mut self, start: Pos, end: Pos, text: &str, cursor: Pos) {
        let (from, to) = (self.offset(start), self.offset(end));
        let (from, to) = (from.min(to), from.max(to));
        let old = if from == to { String::new() } else { String::from(self.rope.byte_slice(from..to)) };
        if old.is_empty() && text.is_empty() {
            return;
        }
        // The rope always ends with a line feed: an edit that would take it away is given it back.
        let mut new = String::from(text);
        if to == self.rope.len_bytes() && !new.ends_with('\n') && old.ends_with('\n') {
            new.push('\n');
        }
        self.begin_step(cursor);
        self.no_lines = false;
        self.apply(from, &old, &new);
        let step = &mut self.steps[self.current];
        if let Some(last) = step.changes.last_mut()
            && last.old.is_empty()
            && old.is_empty()
            && last.at + last.new.len() == from
        {
            // Typing runs together, so a long insert isn't a change for each key.
            last.new.push_str(&new);
        } else {
            step.changes.push(Change { at: from, old, new });
        }
    }

    /// The buffer now counts as holding no lines, as after deleting them all.
    pub fn set_no_lines(&mut self) {
        self.no_lines = true;
    }

    /// An undo step that changes nothing.
    pub fn empty_step(&mut self, cursor: Pos) {
        self.sync();
        self.begin_step(cursor);
        self.sync();
    }

    pub fn begin_step(&mut self, cursor: Pos) {
        if self.open_step {
            return;
        }
        let parent = self.current;
        self.steps.push(Step { cursor, parent: Some(parent), empty_before: self.no_lines, ..Step::default() });
        let at = self.steps.len() - 1;
        self.steps[parent].redo = Some(at);
        self.current = at;
        self.open_step = true;
    }

    fn apply(&mut self, at: usize, old: &str, new: &str) {
        let first = self.rope.byte_to_line(at);
        let col = at - self.rope.line_to_byte(first);
        let removed_breaks = memchr::memchr_iter(b'\n', old.as_bytes()).count();
        let added_breaks = memchr::memchr_iter(b'\n', new.as_bytes()).count();
        let start_char = self.rope.byte_to_char(at);
        if !old.is_empty() {
            let end_char = self.rope.byte_to_char(at + old.len());
            self.rope.remove(start_char..end_char);
        }
        if !new.is_empty() {
            self.rope.insert(start_char, new);
        }
        self.generation += 1;
        self.adjust_marks(first, col, removed_breaks, added_breaks, new.len());
        // Lines from `first` were replaced. An edit ending in a line feed at a line's start touches no line after it.
        let whole = col == 0 && (old.is_empty() || old.ends_with('\n')) && (new.is_empty() || new.ends_with('\n'));
        let removed = removed_breaks + usize::from(!whole);
        let added = added_breaks + usize::from(!whole);
        let recolored = self.relex_after(first, removed, added);
        if self.changes.len() >= 64 {
            self.changes.clear();
            self.changes.push(LineChange { first: 0, removed: usize::MAX, added: usize::MAX, recolored: usize::MAX });
        } else if self.changes.first().is_none_or(|c| c.removed != usize::MAX) {
            self.changes.push(LineChange { first, removed, added, recolored });
        }
    }

    fn adjust_marks(&mut self, first: usize, col: usize, removed: usize, added: usize, added_bytes: usize) {
        let _ = added_bytes;
        if removed == 0 && added == 0 {
            return;
        }
        let last_removed = first + removed;
        let move_mark = |mark: &mut Pos| -> bool {
            if mark.line > last_removed {
                mark.line = mark.line + added - removed;
            } else if mark.line == last_removed && removed > 0 {
                mark.line = first + added;
                mark.col = col;
            } else if mark.line > first {
                return false;
            } else if mark.line == first && removed == 0 && mark.col >= col && added > 0 {
                mark.line += added;
                mark.col -= col;
            }
            true
        };
        for mark in &mut self.marks {
            if let Some(place) = mark
                && !move_mark(place)
            {
                *mark = None;
            }
        }
        for mark in [&mut self.last_change, &mut self.last_insert] {
            if let Some(place) = mark
                && !move_mark(place)
            {
                *mark = Some(Pos::new(first, 0));
            }
        }
        self.change_list.retain_mut(|place| move_mark(place));
        if let Some((start, end, _)) = &mut self.visual {
            if !move_mark(start) {
                *start = Pos::new(first, 0);
            }
            if !move_mark(end) {
                *end = Pos::new(first, 0);
            }
        }
    }

    /// Takes back the current step. `cursor` is the cursor now.
    pub fn undo(&mut self, cursor: Pos) -> Option<Undone> {
        self.sync();
        let parent = self.steps[self.current].parent?;
        let at = self.current;
        let done = self.swap_step(at, true, cursor);
        self.current = parent;
        self.steps[parent].redo = Some(at);
        self.no_lines = self.steps[at].empty_before;
        Some(done)
    }

    /// Goes forward again along the branch last used.
    pub fn redo(&mut self, cursor: Pos) -> Option<Undone> {
        self.sync();
        let at = self.steps[self.current].redo?;
        let done = self.swap_step(at, false, cursor);
        self.current = at;
        self.no_lines = self.steps[at].empty_after;
        Some(done)
    }

    /// Applies a step in either direction, working out where the cursor goes in the way Vim does: the saved cursor if it's in
    /// what changed, else the first line that did.
    fn swap_step(&mut self, step: usize, back: bool, cursor: Pos) -> Undone {
        let changes = core::mem::take(&mut self.steps[step].changes);
        let saved = self.steps[step].cursor;
        let mut lowest = usize::MAX;
        let mut chosen = Pos::new(cursor.line, cursor.col);
        let mut use_saved = false;
        let (mut first_line, mut last_line) = (usize::MAX, 0);
        let count = changes.len();
        for at in 0..count {
            let change = if back { &changes[count - 1 - at] } else { &changes[at] };
            let (to_remove, to_add) = if back { (&change.new, &change.old) } else { (&change.old, &change.new) };
            let top = self.rope.byte_to_line(change.at.min(self.rope.len_bytes()));
            let breaks = memchr::memchr_iter(b'\n', to_add.as_bytes()).count();
            let starts_line = change.at == self.rope.line_to_byte(top);
            let new_lines = breaks + usize::from(!(starts_line && (to_add.is_empty() || to_add.ends_with('\n'))));
            if top < lowest {
                // In Vim's numbers `top` is the line above the change. `saved.line + 1` is the saved cursor's number.
                if saved.line + 1 >= top && saved.line + 1 <= top + new_lines + 1 {
                    use_saved = true;
                    chosen = saved;
                    lowest = saved.line;
                } else if new_lines > 0 || (lowest == usize::MAX && at + 1 == count) {
                    use_saved = false;
                    lowest = top;
                    chosen = Pos::new(top, 0);
                }
            }
            self.apply(change.at, to_remove, to_add);
            first_line = first_line.min(top);
            last_line = last_line.max(top + breaks);
        }
        self.steps[step].changes = changes;
        let lines = self.line_count();
        let mut first_non_blank = !use_saved;
        if saved.line + 1 == chosen.line && chosen.line > 0 {
            chosen.line -= 1;
        }
        if chosen.line == saved.line {
            chosen.col = saved.col;
            first_non_blank = false;
        }
        if chosen.line >= lines {
            chosen = Pos::new(lines - 1, 0);
            first_non_blank = true;
        }
        self.change_start = Pos::new(first_line.min(lines - 1), 0);
        self.change_end = Pos::new(last_line.min(lines - 1), 0);
        Undone { cursor: chosen, first_non_blank, first_line, last_line }
    }

    /// Goes to the text state just before or after this one in the order they were made, down any branch: `g-` and `g+`.
    pub fn undo_in_time(&mut self, back: bool, cursor: Pos) -> Option<Undone> {
        self.sync();
        let target = if back {
            self.current.checked_sub(1)?
        } else if self.current + 1 < self.steps.len() {
            self.current + 1
        } else {
            return None;
        };
        // Up to where the two meet, then down.
        let mut path = Vec::new();
        let mut down = Some(target);
        let ancestor = loop {
            let at = down?;
            if self.is_ancestor(at, self.current) {
                break at;
            }
            path.push(at);
            down = self.steps[at].parent;
        };
        let mut done = None;
        let mut cursor = cursor;
        while self.current != ancestor {
            done = self.undo(cursor);
            if let Some(done) = done {
                cursor = done.cursor;
            }
        }
        for at in path.into_iter().rev() {
            self.steps[self.current].redo = Some(at);
            done = self.redo(cursor);
            if let Some(done) = done {
                cursor = done.cursor;
            }
        }
        done
    }

    fn is_ancestor(&self, ancestor: usize, of: usize) -> bool {
        let mut at = Some(of);
        while let Some(step) = at {
            if step == ancestor {
                return true;
            }
            at = self.steps[step].parent;
        }
        false
    }

    /// Whether anything can be undone or redone.
    pub fn can_undo(&self) -> bool {
        self.steps[self.current].parent.is_some()
    }
    pub fn can_redo(&self) -> bool {
        self.steps[self.current].redo.is_some()
    }

    /// Replaces all of it with what the disk now holds, as `:e!` does. Undo starts over.
    pub fn reload(&mut self, other: Buffer) {
        self.rope = other.rope;
        self.rules = other.rules;
        self.no_lines = other.no_lines;
        self.steps = alloc::vec![Step::default()];
        self.current = 0;
        self.open_step = false;
        self.saved = Some(0);
        self.change_list.clear();
        self.states.clear();
        self.states.resize(self.rope.len_lines() + 1, 0);
        self.lexed = 0;
        self.generation += 1;
        self.change_start = Pos::default();
        self.change_end = Pos::new(self.line_count() - 1, 0);
        self.changes.push(LineChange { first: 0, removed: usize::MAX, added: usize::MAX, recolored: usize::MAX });
    }

    /// What changed since this was last asked. All views take the same list.
    pub fn take_changes(&mut self) -> Vec<LineChange> {
        core::mem::take(&mut self.changes)
    }

    /// Lexes from what's known up to this line, so that its start state is right.
    fn lex_to(&mut self, line: usize) {
        let line = line.min(self.line_count());
        while self.lexed < line {
            let at = self.lexed;
            let mut state = self.states[at];
            let text = self.line(at);
            self.language.line(&text, &mut state, &mut |_, _| {});
            self.states[at + 1] = state;
            self.lexed = at + 1;
        }
    }

    /// Gives what the language is, or starts over if it's changed.
    pub fn set_language(&mut self, language: Language) {
        self.language = language;
        self.states.clear();
        self.states.resize(self.rope.len_lines() + 1, 0);
        self.lexed = 0;
    }

    /// Calls `token` with each token of a line that has a color.
    pub fn tokens(&mut self, line: usize, token: &mut dyn FnMut(Range<usize>, Kind)) {
        if self.language == Language::Plain {
            return;
        }
        self.lex_to(line);
        let mut state = self.states[line.min(self.line_count())];
        let text = self.line(line);
        self.language.line(&text, &mut state, token);
    }

    /// After lines were replaced: fixes the table, and lexes until a line ends in the state it used to. Returns how many lines
    /// past the edit have new colors.
    fn relex_after(&mut self, first: usize, removed: usize, added: usize) -> usize {
        if added != removed {
            let end = (first + 1 + removed).min(self.states.len());
            let start = (first + 1).min(end);
            // The lines replaced keep nothing of their old states but the last, which is what a later line started from.
            self.states.splice(start..end, core::iter::repeat_n(0, added));
        }
        if self.language == Language::Plain {
            return 0;
        }
        if self.lexed < first {
            return 0;
        }
        let was_lexed = self.lexed;
        let was_lexed = if was_lexed > first + removed { was_lexed + added - removed } else { first };
        self.lexed = first;
        let last_new = first + added;
        let lines = self.line_count();
        let mut at = first;
        while at < lines {
            let mut state = self.states[at];
            let text = self.line(at);
            self.language.line(&text, &mut state, &mut |_, _| {});
            let same = self.states[at + 1] == state;
            self.states[at + 1] = state;
            self.lexed = at + 1;
            at += 1;
            if at >= last_new && same && was_lexed >= at {
                // From here on the states are still right.
                self.lexed = was_lexed;
                return at - last_new;
            }
            if at > last_new + RELEX_AHEAD {
                return usize::MAX;
            }
        }
        at.saturating_sub(last_new)
    }
}

impl Default for Buffer {
    fn default() -> Self {
        Self::new()
    }
}

/// What writing a buffer needs, which another thread can hold while the text goes on changing.
#[derive(Clone)]
pub struct Snapshot {
    rope: Rope,
    rules: FileRules,
    no_lines: bool,
}
impl Snapshot {
    /// The file's bytes in pieces.
    pub fn chunks(&self, mut piece: impl FnMut(&[u8])) {
        if self.no_lines {
            return;
        }
        let total = self.rope.len_bytes();
        let mut sent = 0;
        for chunk in self.rope.chunks() {
            let bytes = chunk.as_bytes();
            let bytes = if self.rules.no_eol && sent + bytes.len() == total {
                &bytes[..bytes.len() - 1]
            } else {
                bytes
            };
            sent += chunk.len();
            if self.rules.crlf {
                let mut rest = bytes;
                while let Some(at) = memchr::memchr(b'\n', rest) {
                    piece(&rest[..at]);
                    piece(b"\r\n");
                    rest = &rest[at + 1..];
                }
                piece(rest);
            } else {
                piece(bytes);
            }
        }
    }

    /// The file's bytes all together.
    pub fn to_vec(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.rope.len_bytes());
        self.chunks(|piece| out.extend_from_slice(piece));
        out
    }
}

/// Every line has a line feed after a carriage return, and there's at least one.
fn all_crlf(bytes: &[u8]) -> bool {
    let mut any = false;
    for at in memchr::memchr_iter(b'\n', bytes) {
        if at == 0 || bytes[at - 1] != b'\r' {
            return false;
        }
        any = true;
    }
    any
}
