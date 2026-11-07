//! The editor: buffers, windows, modes and everything keys do to them, with no toolkit in sight. Keys go in with
//! [`Vim::feed`], and what the program has to do comes out as [`Effect`]s. Vim's behavior is the specification, tested against
//! Vim itself (`tests/oracle.rs`, and `tests/oracle/generate.py` to make the cases).
use crate::{
    buffer::{Buffer, LineChange, Pos},
    chars::{cells, col_at_vcol, grapheme_cells, next_grapheme, prev_grapheme, vcol_of},
    m,
};
use alloc::{borrow::Cow, collections::VecDeque, string::String, vec, vec::Vec};
use oscar_intl::Msg;

mod cmdline;
mod ex;
mod insert;
pub mod keys;
mod matching;
mod motion;
mod normal;
mod objects;
mod ops;
mod regs;
mod search;
mod walk;

pub use keys::Key;
pub use regs::{RegKind, Register};
pub use search::Pattern;

/// How many keys one thing typed may run to, through macros, before it's stopped. A macro that calls itself and never fails
/// would otherwise take the window with it.
const MAX_KEYS_RUN: usize = 4_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Insert,
    Replace,
    /// Character, line or block.
    Visual(VisualKind),
    CmdLine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VisualKind {
    Char,
    Line,
    Block,
}

/// What can be set with `:set` and in the configuration file. The defaults are what Vim has when it's told to read no
/// configuration, apart from what's marked.
#[derive(Clone, Debug)]
pub struct Options {
    pub tabstop: usize,
    pub shiftwidth: usize,
    pub softtabstop: usize,
    pub expandtab: bool,
    pub autoindent: bool,
    pub shiftround: bool,
    pub ignorecase: bool,
    pub smartcase: bool,
    pub wrapscan: bool,
    pub hlsearch: bool,
    pub incsearch: bool,
    pub number: bool,
    pub relativenumber: bool,
    pub startofline: bool,
    pub gdefault: bool,
    pub joinspaces: bool,
    pub tildeop: bool,
    pub scrolloff: usize,
    /// What `:make` runs, and where Linux programs run.
    pub makeprg: String,
    pub rundir: String,
    /// The Linux path of the directory this program's files are relative to.
    pub rootdir: String,
    /// Whether to start a language server for Rust.
    pub lsp: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            tabstop: 8,
            shiftwidth: 8,
            softtabstop: 0,
            expandtab: false,
            autoindent: false,
            shiftround: false,
            ignorecase: false,
            smartcase: false,
            wrapscan: true,
            hlsearch: false,
            incsearch: false,
            number: false,
            relativenumber: false,
            startofline: true,
            gdefault: false,
            joinspaces: false,
            tildeop: false,
            scrolloff: 0,
            makeprg: String::from("cargo build"),
            rundir: String::from("/home"),
            rootdir: String::from("/home"),
            lsp: false,
        }
    }
}

/// What the program must do for the editor, which can't do it itself.
#[derive(Clone, Debug)]
pub enum Effect {
    /// Read this file into this buffer, which is new.
    Read { buffer: usize, path: String },
    /// Write this buffer's text to this file. `then_close` closes the window it's in once that's worked.
    Write { buffer: usize, path: String, then_close: After, force: bool },
    /// Ask where to save this buffer, as it has no name yet.
    AskPath { buffer: usize, then_close: After },
    /// Put this text on the system clipboard.
    Copy(String),
    /// Get the system clipboard: `Vim::clipboard_arrived` then goes on with what was waiting for it.
    Paste,
    /// The tabs or panes changed.
    Layout,
    /// Close the whole program.
    Quit,
    /// Show the file finder.
    FindFile,
    /// Look for this in all the files. Empty asks what.
    Grep(String),
    /// Go to the next or last thing that search found.
    StepHit { forward: bool },
    /// Show or hide the file pane.
    ToggleTree,
    /// Run this shell command in the terminal under the code.
    Run(String),
    GitStatus,
    /// List what the language server says is wrong.
    Problems,
    ClosePanel,
}

/// What to do once a write has worked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
    Nothing,
    CloseWindow,
    Quit,
}

/// One pane's view of a buffer.
#[derive(Clone, Debug)]
pub struct Window {
    pub buffer: usize,
    pub cursor: Pos,
    /// The screen column to keep to going up and down.
    curswant: usize,
    set_curswant: bool,
    /// The line at the top of the pane, and how many lines fit.
    pub top: usize,
    pub rows: usize,
    /// How many cells wide it is, which `gm` goes by.
    pub cols: usize,
    /// Where `` ` `` goes back to: the `'` mark.
    pub previous: Pos,
    /// What that was, until the command that changed it has finished.
    before_previous: Option<Pos>,
    jumps: Vec<(usize, Pos)>,
    jump_at: usize,
    /// Lines changed since the view last looked.
    pub changes: Vec<LineChange>,
    change_at: usize,
}

/// How a tab's panes are arranged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Layout {
    Pane(usize),
    /// One above the other, or side by side.
    Split { side_by_side: bool, first: alloc::boxed::Box<Layout>, second: alloc::boxed::Box<Layout> },
}
impl Layout {
    pub fn panes(&self, out: &mut Vec<usize>) {
        match self {
            Layout::Pane(window) => out.push(*window),
            Layout::Split { first, second, .. } => {
                first.panes(out);
                second.panes(out);
            }
        }
    }
    fn holds(&self, window: usize) -> bool {
        match self {
            Layout::Pane(here) => *here == window,
            Layout::Split { first, second, .. } => first.holds(window) || second.holds(window),
        }
    }
    /// The pane reached coming in from one end: the nearest along this way, and the first across it.
    fn edge(&self, across: bool, forward: bool) -> usize {
        match self {
            Layout::Pane(here) => *here,
            Layout::Split { side_by_side, first, second } => (if *side_by_side != across || forward { first } else { second }).edge(across, forward),
        }
    }
    /// The pane next to this one: across a split the right way round, going on or going back.
    pub(crate) fn beside(&self, window: usize, across: bool, forward: bool) -> Option<usize> {
        let Layout::Split { side_by_side, first, second } = self else { return None };
        let (near, far) = if first.holds(window) { (first, second) } else { (second, first) };
        if !near.holds(window) {
            return None;
        }
        near.beside(window, across, forward).or_else(|| {
            // Only out of the side that faces the way it's going.
            let leaving = forward == first.holds(window);
            (*side_by_side == across && leaving).then(|| far.edge(across, forward))
        })
    }
    fn split(&mut self, window: usize, new: usize, side_by_side: bool) -> bool {
        match self {
            Layout::Pane(here) if *here == window => {
                *self = Layout::Split {
                    side_by_side,
                    first: alloc::boxed::Box::new(Layout::Pane(new)),
                    second: alloc::boxed::Box::new(Layout::Pane(window)),
                };
                true
            }
            Layout::Pane(_) => false,
            Layout::Split { first, second, .. } => first.split(window, new, side_by_side) || second.split(window, new, side_by_side),
        }
    }
    /// Takes a pane out. False if that leaves nothing here.
    fn remove(&mut self, window: usize) -> bool {
        match self {
            Layout::Pane(here) => *here != window,
            Layout::Split { first, second, .. } => {
                if !first.remove(window) {
                    *self = (**second).clone();
                } else if !second.remove(window) {
                    *self = (**first).clone();
                }
                true
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Tab {
    /// Stays the same as tabs come and go around it.
    pub id: u64,
    pub layout: Layout,
    pub current: usize,
    /// The pane that was current before, for `Ctrl-W p`.
    pub previous: Option<usize>,
}

/// The part of a command worth doing again with `.`.
#[derive(Clone, Debug, Default)]
struct Redo {
    register: Option<char>,
    count: usize,
    keys: Vec<Key>,
    visual: Option<RedoVisual>,
}

/// How much text a Visual command that's repeated works on.
#[derive(Clone, Copy, Debug)]
struct RedoVisual {
    kind: VisualKind,
    lines: usize,
    vcol: usize,
}

/// How a keyboard search was typed, for `n` and the rest.
#[derive(Clone, Debug, Default)]
pub struct SearchState {
    pub text: String,
    pub backward: bool,
    pub offset: String,
    /// Whether matches are being shown, if the option says so.
    pub highlight: bool,
}

pub struct Vim {
    /// Where a search that's being typed started.
    preview_home: Option<(Pos, usize)>,
    /// Where the cursor was when the last operator began, where `gw` puts it back.
    op_cursor: Pos,
    buffers: Vec<Option<Buffer>>,
    windows: Vec<Option<Window>>,
    pub tabs: Vec<Tab>,
    next_tab: u64,
    pub tab: usize,
    pub options: Options,
    pub mode: Mode,
    regs: regs::Registers,
    global_marks: [Option<(usize, Pos)>; 26],
    /// Keys of the Normal command so far.
    command: Vec<Key>,
    /// Keys to run before the next typed one: from a macro, a dot or a count.
    queue: VecDeque<Key>,
    redo: Redo,
    /// Keys of the change under way, which become `redo` when it finishes.
    building: Option<Redo>,
    recording: Option<(char, Vec<Key>)>,
    last_macro: Option<char>,
    last_find: Option<(char, char)>,
    pub search: SearchState,
    last_substitute: Option<ex::Substitute>,
    visual_start: Pos,
    /// `$` in a block: to the end of every line.
    visual_to_end: bool,
    ins: insert::InsertState,
    pub cmdline: cmdline::CmdLine,
    pub effects: Vec<Effect>,
    /// What to say in the status row, until the next key.
    pub note: Option<Msg>,
    /// Whether the note says something went wrong.
    pub note_is_error: bool,
    /// Keys are waiting for the clipboard: what's asked, then these.
    waiting_clipboard: Vec<Key>,
    /// The clipboard as last heard.
    clipboard: String,
    running_keys: usize,
    /// How lines were reported to windows, to spread them.
    pub generation: u64,
    /// A key failed, so a macro or count running should stop.
    failed: bool,
    /// Running a command from an Ex line's `:normal`.
    in_ex_normal: bool,
    /// The Normal command `Ctrl-O` lets through from Insert mode.
    pending_insert_return: bool,
    /// The motion said an exclusive end in the first column stays there.
    no_adjust_end: bool,
    /// The clipboard's text as last heard has been used, so another use asks again.
    clipboard_used: bool,
    /// A buffer with no name asks for one rather than failing, in a program with a dialog for that.
    pub ask_for_names: bool,
    /// The buffer shown before this one: Ctrl-^.
    alternate: Option<usize>,
}

impl Default for Vim {
    fn default() -> Self {
        Self::new()
    }
}

impl Vim {
    pub fn new() -> Self {
        let window = Window::new(0);
        let mut vim = Self {
            buffers: vec![Some(Buffer::new())],
            windows: vec![Some(window)],
            tabs: vec![Tab { id: 0, layout: Layout::Pane(0), current: 0, previous: None }],
            next_tab: 1,
            tab: 0,
            options: Options::default(),
            mode: Mode::Normal,
            regs: regs::Registers::default(),
            global_marks: [None; 26],
            command: Vec::new(),
            queue: VecDeque::new(),
            redo: Redo::default(),
            building: None,
            recording: None,
            last_macro: None,
            last_find: None,
            search: SearchState::default(),
            last_substitute: None,
            visual_start: Pos::default(),
            visual_to_end: false,
            ins: insert::InsertState::default(),
            cmdline: cmdline::CmdLine::default(),
            effects: Vec::new(),
            preview_home: None,
            op_cursor: Pos::default(),
            note: None,
            note_is_error: false,
            waiting_clipboard: Vec::new(),
            clipboard: String::new(),
            running_keys: 0,
            generation: 0,
            failed: false,
            in_ex_normal: false,
            pending_insert_return: false,
            no_adjust_end: false,
            clipboard_used: true,
            ask_for_names: false,
            alternate: None,
        };
        vim.window_mut().rows = 24;
        vim
    }

    // What's current.

    pub fn window_id(&self) -> usize {
        self.tabs[self.tab].current
    }
    pub fn window(&self) -> &Window {
        self.windows[self.window_id()].as_ref().expect("the current window exists")
    }
    pub fn window_mut(&mut self) -> &mut Window {
        let id = self.window_id();
        self.windows[id].as_mut().expect("the current window exists")
    }
    pub fn window_at(&self, id: usize) -> Option<&Window> {
        self.windows.get(id)?.as_ref()
    }
    pub fn window_at_mut(&mut self, id: usize) -> Option<&mut Window> {
        self.windows.get_mut(id)?.as_mut()
    }
    pub fn buffer_id(&self) -> usize {
        self.window().buffer
    }
    pub fn buffer(&self) -> &Buffer {
        self.buffers[self.buffer_id()].as_ref().expect("the current buffer exists")
    }
    pub fn buffer_mut(&mut self) -> &mut Buffer {
        let id = self.buffer_id();
        self.buffers[id].as_mut().expect("the current buffer exists")
    }
    pub fn buffer_at(&self, id: usize) -> Option<&Buffer> {
        self.buffers.get(id)?.as_ref()
    }
    pub fn buffer_at_mut(&mut self, id: usize) -> Option<&mut Buffer> {
        self.buffers.get_mut(id)?.as_mut()
    }
    pub fn cursor(&self) -> Pos {
        self.window().cursor
    }
    pub fn set_cursor(&mut self, pos: Pos) {
        self.window_mut().cursor = pos;
    }
    fn line(&self, line: usize) -> Cow<'_, str> {
        self.buffer().line(line)
    }
    fn cursor_line(&self) -> Cow<'_, str> {
        self.buffer().line(self.cursor().line)
    }
    fn line_count(&self) -> usize {
        self.buffer().line_count()
    }

    /// A new buffer, empty until the program reads a file into it.
    pub fn new_buffer(&mut self, path: Option<&str>) -> usize {
        let mut buffer = Buffer::new();
        buffer.path = path.map(String::from);
        if let Some(path) = path {
            buffer.set_language(crate::lex::Language::of_path(path));
        }
        self.buffers.push(Some(buffer));
        self.buffers.len() - 1
    }

    /// The buffer of a file, if it's open.
    pub fn buffer_of(&self, path: &str) -> Option<usize> {
        self.buffers.iter().position(|b| b.as_ref().is_some_and(|b| b.path.as_deref() == Some(path)))
    }

    /// Whether any buffer has changes that would be lost.
    pub fn any_modified(&self) -> bool {
        self.buffers.iter().flatten().any(Buffer::modified)
    }

    /// Fills a buffer with what a file holds.
    pub fn file_arrived(&mut self, id: usize, read: Buffer) {
        let Some(buffer) = self.buffer_at_mut(id) else { return };
        let mut language = buffer.language;
        buffer.reload(read);
        if language == crate::lex::Language::Plain {
            language = crate::lex::Language::of_first_line(&buffer.line(0));
        }
        buffer.set_language(language);
        buffer.loaded = true;
        self.spread_changes();
        if self.buffer_id() == id {
            self.take_wanted_cursor();
        }
        self.finish_keys();
    }

    /// Sets the text from outside, for tests and new files.
    pub fn set_text(&mut self, text: &str) {
        let read = Buffer::from_text(text);
        let id = self.buffer_id();
        self.file_arrived(id, read);
        self.set_cursor(Pos::default());
    }

    // Keys.

    /// A key the user typed.
    pub fn feed(&mut self, key: Key) {
        let key = key.normal();
        self.note = None;
        self.note_is_error = false;
        self.running_keys = 0;
        // Each typed key outside Insert mode and the command line ends an undo step.
        if !matches!(self.mode, Mode::Insert | Mode::Replace | Mode::CmdLine) || core::mem::take(&mut self.ins.arrow_used) {
            self.buffer_mut().sync();
        }
        if let Some((_, keys)) = &mut self.recording {
            keys.push(key);
        }
        self.failed = false;
        self.run_key(key);
        self.run_queue();
        self.finish_keys();
    }

    /// Keys written as Vim's documentation does, for tests and such.
    pub fn feed_all(&mut self, keys: &str) {
        for key in keys::parse(keys) {
            self.feed(key);
        }
    }

    /// Typed text, as one key to each scalar.
    pub fn feed_text(&mut self, text: &str) {
        for c in text.chars() {
            self.feed(Key::Char(c));
        }
    }

    fn run_queue(&mut self) {
        while let Some(key) = self.queue.pop_front() {
            self.running_keys += 1;
            if self.running_keys > MAX_KEYS_RUN {
                self.queue.clear();
                self.fail_note(m::too_many_keys());
                break;
            }
            self.run_key(key);
        }
    }

    fn run_key(&mut self, key: Key) {
        match self.mode {
            Mode::Normal | Mode::Visual(_) => self.normal_key(key),
            Mode::Insert | Mode::Replace => self.insert_key(key),
            Mode::CmdLine => self.cmdline_key(key),
        }
    }

    /// Something went wrong: a macro or a repeat stops here.
    fn fail(&mut self) {
        self.failed = true;
        self.queue.clear();
    }

    fn fail_note(&mut self, note: Msg) {
        self.note = Some(note);
        self.note_is_error = true;
        self.fail();
    }

    fn say(&mut self, note: Msg) {
        self.note = Some(note);
        self.note_is_error = false;
    }

    /// All typed keys and what they led to have run: tidy the cursor and let the windows know.
    fn finish_keys(&mut self) {
        self.fix_cursor();
        self.spread_changes();
        self.scroll_to_cursor();
    }

    /// Gives every window what changed in its buffer, and keeps other windows' cursors with their text.
    fn spread_changes(&mut self) {
        let current = self.window_id();
        for buffer in 0..self.buffers.len() {
            let Some(found) = self.buffers[buffer].as_mut() else { continue };
            let changes = found.take_changes();
            if changes.is_empty() {
                continue;
            }
            self.generation += 1;
            for id in 0..self.windows.len() {
                let Some(window) = self.windows[id].as_mut() else { continue };
                if window.buffer != buffer {
                    continue;
                }
                for change in &changes {
                    window.previous = shifted(window.previous, change);
                    for (held, place) in &mut window.jumps {
                        if *held == buffer {
                            *place = shifted(*place, change);
                        }
                    }
                }
                if id != current {
                    for change in &changes {
                        window.cursor = shifted(window.cursor, change);
                        if change.added != usize::MAX && change.first < window.top {
                            let moved = shifted(Pos::new(window.top, 0), change).line;
                            window.top = moved;
                        }
                    }
                }
                window.changes.extend_from_slice(&changes);
            }
            let lines = self.buffers[buffer].as_ref().map_or(1, Buffer::line_count);
            for id in 0..self.windows.len() {
                let Some(window) = self.windows[id].as_mut() else { continue };
                if window.buffer == buffer && id != current {
                    window.cursor.line = window.cursor.line.min(lines - 1);
                }
            }
        }
    }

    /// Keeps the cursor on a real place: on a line, and in Normal mode on a character.
    fn fix_cursor(&mut self) {
        let lines = self.line_count();
        let mut cursor = self.cursor();
        cursor.line = cursor.line.min(lines - 1);
        let line = self.line(cursor.line);
        let past_end = !matches!(self.mode, Mode::Normal);
        let len = line.len();
        if cursor.col >= len {
            cursor.col = if past_end || len == 0 { len } else { prev_grapheme(&line, len) };
        } else if !line.is_char_boundary(cursor.col) {
            cursor.col = crate::chars::grapheme_start(&line, cursor.col);
        }
        drop(line);
        self.set_cursor(cursor);
    }

    /// Keeps the cursor in view, as Vim does: by as little as it takes, or centered if it's a long way off.
    fn scroll_to_cursor(&mut self) {
        let lines = self.line_count();
        let off = self.options.scrolloff;
        let window = self.window_mut();
        let rows = window.rows.max(1);
        let off = off.min((rows - 1) / 2);
        let line = window.cursor.line;
        window.top = window.top.min(lines - 1);
        if line < window.top + off {
            let wanted = line.saturating_sub(off);
            window.top = if window.top - wanted >= rows / 2 + 1 { line.saturating_sub(rows / 2) } else { wanted };
        } else if line + off >= window.top + rows {
            let wanted = (line + off + 1).saturating_sub(rows).min(lines.saturating_sub(1));
            window.top = if wanted - window.top >= rows / 2 + 1 { line.saturating_sub((rows - 1) / 2) } else { wanted };
        }
    }

    /// The screen column of the cursor as Vim counts it: the end of a tab in Normal mode.
    fn cursor_vcol(&self) -> usize {
        let cursor = self.cursor();
        let line = self.cursor_line();
        let tabstop = self.options.tabstop;
        let vcol = vcol_of(&line, cursor.col, tabstop);
        let on_tab = line.as_bytes().get(cursor.col) == Some(&b'\t');
        let normal = match self.mode {
            Mode::Normal => true,
            Mode::Visual(_) => cursor > self.visual_start,
            _ => false,
        };
        if on_tab && normal { vcol + tabstop - vcol % tabstop - 1 } else { vcol }
    }

    fn update_curswant(&mut self) {
        if self.window().set_curswant {
            let vcol = self.cursor_vcol();
            let window = self.window_mut();
            window.curswant = vcol;
            window.set_curswant = false;
        }
    }

    fn want_curswant(&mut self) {
        self.window_mut().set_curswant = true;
    }

    /// Puts the cursor at this screen column of its line, as near as there is: Vim's `coladvance`.
    fn col_advance(&mut self, want: usize) {
        let cursor = self.cursor();
        let line = self.line(cursor.line);
        let one_more = matches!(self.mode, Mode::Insert | Mode::Replace | Mode::Visual(_)) || self.ins.restart;
        let col = if want == usize::MAX {
            if one_more { line.len() } else { prev_grapheme(&line, line.len()) }
        } else {
            let col = col_at_vcol(&line, want, self.options.tabstop);
            if col >= line.len() && !one_more { prev_grapheme(&line, line.len()) } else { col }
        };
        drop(line);
        self.set_cursor(Pos::new(cursor.line, col));
    }

    /// Vim's `beginline`: the line's first non-blank if `white`, stopping on the last character unless `fix` is off.
    fn begin_line(&mut self, white: bool, fix: bool) {
        let cursor = self.cursor();
        let mut col = 0;
        if white {
            let line = self.line(cursor.line);
            let bytes = line.as_bytes();
            while col < bytes.len() && matches!(bytes[col], b' ' | b'\t') && !(fix && col + 1 == bytes.len()) {
                col += 1;
            }
        }
        self.set_cursor(Pos::new(cursor.line, col));
        self.want_curswant();
    }

    /// `beginline(BL_SOL | BL_FIX)`, which depends on an option.
    fn begin_line_sol(&mut self) {
        if self.options.startofline {
            self.begin_line(true, true);
        } else {
            let want = self.window().curswant;
            self.col_advance(want);
        }
    }

    fn line_indent(&self, line: usize) -> usize {
        let text = self.line(line);
        let mut vcol = 0;
        for b in text.bytes() {
            match b {
                b' ' => vcol += 1,
                b'\t' => vcol += self.options.tabstop - vcol % self.options.tabstop,
                _ => break,
            }
        }
        vcol
    }

    /// Edits the text with the cursor as an undo step would remember it, and notes the place as the last change.
    fn edit(&mut self, start: Pos, end: Pos, text: &str) {
        let cursor = self.cursor();
        // What `U` goes back to, if this is the first change to this line.
        let saved = self.buffer().saved_line.as_ref().map(|(line, _, _)| *line);
        if start.line != end.line || text.contains('\n') {
            // Lines coming or going move what `U` would go back to, so it goes back to nothing.
            if saved.is_some_and(|line| line >= start.line) {
                self.buffer_mut().saved_line = None;
            }
        } else if saved != Some(start.line) {
            let old = self.line(start.line).into_owned();
            let col = if cursor.line == start.line { cursor.col } else { 0 };
            self.buffer_mut().saved_line = Some((start.line, old, col));
        }
        self.buffer_mut().replace(start, end, text, cursor);
    }

    /// `U`: the line as it was, which itself can be undone, or undone with `U` again.
    fn undo_line(&mut self) {
        let Some((line, old, col)) = self.buffer_mut().saved_line.take() else {
            self.fail();
            return;
        };
        if line >= self.line_count() {
            self.fail();
            return;
        }
        let cursor = self.cursor();
        let now = self.line(line).into_owned();
        let saved_col = if cursor.line == line { cursor.col } else { col };
        self.buffer_mut().replace(Pos::new(line, 0), Pos::new(line, now.len()), &old, cursor);
        self.buffer_mut().saved_line = Some((line, now, saved_col));
        self.set_cursor(Pos::new(line, col));
        self.fix_cursor();
        self.want_curswant();
    }

    /// Notes where the last change was: the `.` mark and the change list.
    fn note_change(&mut self, pos: Pos) {
        let buffer = self.buffer_mut();
        buffer.last_change = Some(pos);
        if buffer.change_list.last().is_none_or(|last| last.line != pos.line) {
            buffer.change_list.push(pos);
            if buffer.change_list.len() > 100 {
                buffer.change_list.remove(0);
            }
        } else if let Some(last) = buffer.change_list.last_mut() {
            *last = pos;
        }
        let at = buffer.change_list.len();
        self.window_mut().change_at = at;
    }

    // What views need.

    /// The Visual selection, if there is one: where it started, and the cursor.
    pub fn selection(&self) -> Option<(VisualKind, Pos, Pos, bool)> {
        match self.mode {
            Mode::Visual(kind) => Some((kind, self.visual_start, self.cursor(), self.visual_to_end)),
            _ => None,
        }
    }

    /// The Normal command typed so far, for the status row.
    pub fn pending_keys(&self) -> String {
        keys::to_text(&self.command)
    }

    /// The register being recorded to.
    pub fn recording(&self) -> Option<char> {
        self.recording.as_ref().map(|(register, _)| *register)
    }

    /// The window's cursor as the screen column, counting from one.
    pub fn screen_column(&self) -> usize {
        let cursor = self.cursor();
        vcol_of(&self.cursor_line(), cursor.col, self.options.tabstop) + 1
    }

    /// What Super-C copies: the selection, or nothing.
    pub fn selection_text(&self) -> Option<String> {
        let (kind, start, end, _) = self.selection()?;
        let (start, end) = if start <= end { (start, end) } else { (end, start) };
        Some(match kind {
            VisualKind::Line => {
                let from = Pos::new(start.line, 0);
                let to = Pos::new(end.line + 1, 0);
                self.buffer().slice(from, to)
            }
            VisualKind::Char => {
                let line = self.line(end.line);
                let past = next_grapheme(&line, end.col);
                drop(line);
                self.buffer().slice(start, Pos::new(end.line, past))
            }
            VisualKind::Block => {
                let lines = self.block_lines(start, end);
                lines.join("\n")
            }
        })
    }

    /// The system clipboard's text arrived, as `Effect::Paste` asked. What was waiting goes on.
    pub fn clipboard_arrived(&mut self, text: &str) {
        self.clipboard = String::from(text);
        let keys = core::mem::take(&mut self.waiting_clipboard);
        for key in keys.into_iter().rev() {
            self.queue.push_front(key);
        }
        self.run_queue();
        self.finish_keys();
    }

    /// The registers, by name, for tests: lines joined as `getreg` gives them, and the type.
    pub fn register(&self, name: char) -> Option<&Register> {
        self.regs.get(name)
    }

    /// A register as `getreg` reads it, including those that aren't kept with the others.
    pub fn register_text(&self, name: char) -> Option<Register> {
        match name {
            '/' => Some(Register::char(&self.search.text)),
            _ => self.regs.get(name).cloned(),
        }
    }

    /// No more keys are coming, so a command left unfinished is dropped.
    pub fn feed_end(&mut self) {
        self.command.clear();
    }

    /// Tells the current window how many lines fit, once it's been laid out.
    pub fn set_rows(&mut self, window: usize, rows: usize) {
        if let Some(window) = self.window_at_mut(window) {
            window.rows = rows.max(1);
        }
    }

    pub fn set_cols(&mut self, window: usize, cols: usize) {
        if let Some(window) = self.window_at_mut(window) {
            window.cols = cols.max(1);
        }
    }

    /// Makes this pane the current one, when the pointer or the focus moves there.
    pub fn focus_window(&mut self, id: usize) {
        if self.window_at(id).is_some() && self.window_id() != id {
            self.leave_modes();
            self.tabs[self.tab].current = id;
            self.finish_keys();
        }
    }

    fn leave_modes(&mut self) {
        if matches!(self.mode, Mode::Insert | Mode::Replace) {
            self.run_key(Key::Esc);
        } else if matches!(self.mode, Mode::Visual(_)) {
            self.stop_visual();
        }
    }

    /// The tab shown now changes.
    pub fn go_to_tab(&mut self, index: usize) {
        if index < self.tabs.len() && index != self.tab {
            self.leave_modes();
            self.tab = index;
            self.effects.push(Effect::Layout);
            self.finish_keys();
        }
    }

    /// A pointer press at this place.
    pub fn click(&mut self, pos: Pos, clicks: u8) {
        self.note = None;
        self.buffer_mut().sync();
        if matches!(self.mode, Mode::Visual(_)) {
            self.stop_visual();
        }
        self.command.clear();
        let lines = self.line_count();
        let line = pos.line.min(lines - 1);
        let text = self.line(line);
        let snapped = crate::chars::grapheme_start(&text, pos.col);
        let len = text.len();
        drop(text);
        let keep_insert = matches!(self.mode, Mode::Insert | Mode::Replace);
        let pos = Pos::new(line, if keep_insert { snapped } else { snapped.min(len) });
        if keep_insert {
            self.leave_insert_for_pointer();
        }
        self.set_cursor(pos);
        self.want_curswant();
        if clicks == 2 {
            self.start_visual(VisualKind::Char);
            self.select_word();
        } else if clicks >= 3 {
            self.start_visual(VisualKind::Line);
        }
        self.finish_keys();
    }

    /// The pointer dragged to this place with the button down: Visual mode follows it.
    pub fn drag(&mut self, pos: Pos) {
        let lines = self.line_count();
        let line = pos.line.min(lines - 1);
        let text = self.line(line);
        let snapped = crate::chars::grapheme_start(&text, pos.col);
        drop(text);
        if !matches!(self.mode, Mode::Visual(_)) {
            if self.cursor() == Pos::new(line, snapped) {
                return;
            }
            self.start_visual(VisualKind::Char);
        }
        self.set_cursor(Pos::new(line, snapped));
        self.want_curswant();
        self.finish_keys();
    }

    /// Scrolls without moving the cursor unless it would leave the view.
    pub fn scroll_lines(&mut self, delta: i32) {
        let lines = self.line_count();
        let window = self.window_mut();
        let rows = window.rows.max(1);
        if delta >= 0 {
            window.top = (window.top + delta as usize).min(lines.saturating_sub(1));
        } else {
            window.top = window.top.saturating_sub(delta.unsigned_abs() as usize);
        }
        let top = window.top;
        let line = window.cursor.line.clamp(top, (top + rows - 1).min(lines - 1));
        if line != window.cursor.line {
            window.cursor.line = line;
            let want = {
                self.update_curswant();
                self.window().curswant
            };
            self.col_advance(want);
        }
        self.fix_cursor();
    }

    // What the desktop's keys do, whatever the mode.

    /// Runs a command as if typed after `:`, from any mode.
    pub fn run_ex(&mut self, command: &str) {
        self.note = None;
        self.note_is_error = false;
        self.buffer_mut().sync();
        self.leave_modes();
        self.command.clear();
        self.failed = false;
        self.ex_line(command);
        self.run_queue();
        self.finish_keys();
    }

    /// Super-Z: undoes in any mode, staying in Insert mode if that's where it is.
    pub fn desktop_undo(&mut self) {
        self.desktop_history(true);
    }

    /// Super-Shift-Z.
    pub fn desktop_redo(&mut self) {
        self.desktop_history(false);
    }

    fn desktop_history(&mut self, back: bool) {
        self.note = None;
        let inserting = matches!(self.mode, Mode::Insert | Mode::Replace);
        if inserting {
            self.ins.count = 1;
            self.leave_insert(false);
        } else if matches!(self.mode, Mode::Visual(_)) {
            self.stop_visual();
        }
        self.buffer_mut().sync();
        let _ = if back { self.undo(1) } else { self.redo(1) };
        self.finish_keys();
    }

    /// Super-C and Super-X. Returns what goes on the system clipboard. With nothing selected, that's the line.
    pub fn copy_for_desktop(&mut self, cut: bool) -> Option<String> {
        self.note = None;
        self.buffer_mut().sync();
        let keys = match self.mode {
            Mode::Visual(_) => {
                if cut {
                    "\"+d"
                } else {
                    "\"+y"
                }
            }
            Mode::Normal => {
                if cut {
                    "\"+dd"
                } else {
                    "\"+yy"
                }
            }
            _ => return None,
        };
        for key in keys::parse(keys) {
            self.run_key(key);
        }
        self.run_queue();
        self.finish_keys();
        let mut last = None;
        self.effects.retain(|effect| match effect {
            Effect::Copy(text) => {
                last = Some(text.clone());
                false
            }
            _ => true,
        });
        last
    }

    /// Super-V: what's pasted goes in at the cursor, and over what's selected. Line breaks in it are line feeds.
    pub fn paste(&mut self, text: &str) {
        self.note = None;
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        match self.mode {
            Mode::Insert | Mode::Replace => self.insert_multiline(&text),
            Mode::Visual(_) => {
                self.buffer_mut().sync();
                self.clipboard = text;
                self.clipboard_used = false;
                for key in keys::parse("\"+P") {
                    self.run_key(key);
                }
                self.run_queue();
            }
            _ => {
                self.buffer_mut().sync();
                self.clipboard = text;
                self.clipboard_used = false;
                for key in keys::parse("\"+gP") {
                    self.run_key(key);
                }
                self.run_queue();
            }
        }
        self.finish_keys();
    }

    /// A file in a new tab, or the tab it's in. An empty, unnamed tab is used if that's where we are.
    pub fn open_in_tab(&mut self, path: &str) {
        self.note = None;
        if let Some(id) = self.buffer_of(path) {
            for (at, tab) in self.tabs.iter().enumerate() {
                let mut panes = Vec::new();
                tab.layout.panes(&mut panes);
                if panes.iter().any(|window| self.window_at(*window).is_some_and(|w| w.buffer == id)) {
                    self.go_to_tab(at);
                    return;
                }
            }
        }
        let unused = self.buffer().path.is_none() && !self.buffer().modified() && self.buffer().no_lines;
        if unused {
            self.open_here(path);
        } else {
            self.tab_new(path);
        }
        self.finish_keys();
    }

    /// A file, in its tab or a new one, with the cursor at this place, as soon as it's read.
    pub fn open_at(&mut self, path: &str, line: usize, col: usize) {
        self.open_in_tab(path);
        self.set_previous_mark();
        if let Some(buffer) = self.buffer_of(path).and_then(|id| self.buffer_at_mut(id)) {
            buffer.wanted_cursor = Some(Pos::new(line, col));
        }
        self.take_wanted_cursor();
        self.finish_keys();
    }

    /// Goes where a search result said to, if the file's there to go to.
    fn take_wanted_cursor(&mut self) {
        let lines = self.line_count();
        let Some(wanted) = self.buffer().wanted_cursor else { return };
        if self.buffer().loaded {
            self.buffer_mut().wanted_cursor = None;
            self.set_cursor(Pos::new(wanted.line.min(lines - 1), wanted.col));
            self.want_curswant();
        }
    }

    /// A file in this window.
    pub fn open_here(&mut self, path: &str) {
        self.edit_file(path, false);
        self.finish_keys();
    }

    /// Writes a buffer to a file from outside a command.
    pub fn write_to(&mut self, buffer: usize, path: &str, after: After) {
        self.effects.push(Effect::Write { buffer, path: String::from(path), then_close: after, force: false });
    }

    /// A file that couldn't be read leaves its buffer with no name, so that a save doesn't take it for that file.
    pub fn forget_buffer_path(&mut self, id: usize) {
        if let Some(buffer) = self.buffer_at_mut(id) {
            buffer.path = None;
        }
    }

    /// The field's text, before going through history from it.
    pub fn cmdline_set_field(&mut self, text: &str) {
        self.cmdline.text = String::from(text);
        self.cmdline.cursor = text.len();
    }

    /// Tells each buffer which of its lines have something said about them.
    pub fn set_diagnostics(&mut self, by_path: &mut dyn FnMut(&str) -> Vec<(usize, u8)>) {
        for buffer in self.buffers.iter_mut().flatten() {
            let marks = buffer.path.as_deref().map_or(Vec::new(), &mut *by_path);
            if marks != buffer.marked_lines {
                buffer.marked_lines = marks;
                buffer.marks_changed = true;
            }
        }
    }

    /// The width in cells of one grapheme at this place, for a block cursor and tests.
    pub fn cells_at(&self, pos: Pos) -> usize {
        let line = self.line(pos.line);
        let end = next_grapheme(&line, pos.col);
        let vcol = vcol_of(&line, pos.col, self.options.tabstop);
        grapheme_cells(&line[pos.col.min(line.len())..end], vcol, self.options.tabstop).max(1)
    }
}

impl Window {
    fn new(buffer: usize) -> Self {
        Self {
            buffer,
            cursor: Pos::default(),
            curswant: 0,
            set_curswant: true,
            top: 0,
            rows: 24,
            cols: 80,
            previous: Pos::default(),
            before_previous: None,
            jumps: Vec::new(),
            jump_at: 0,
            changes: Vec::new(),
            change_at: 0,
        }
    }
    /// What changed since the view last asked.
    pub fn take_changes(&mut self) -> Vec<LineChange> {
        core::mem::take(&mut self.changes)
    }
}

// Where a place ends up after lines changed.
fn shifted(pos: Pos, change: &LineChange) -> Pos {
    if change.removed == usize::MAX {
        return Pos::new(pos.line.min(change.first), 0);
    }
    if pos.line >= change.first + change.removed {
        Pos::new(pos.line + change.added - change.removed, pos.col)
    } else if pos.line >= change.first + change.added {
        Pos::new((change.first + change.added).saturating_sub(1), pos.col)
    } else {
        pos
    }
}

/// Exposed for places that need one character's width. `cells` for its own sake is in `chars`.
pub fn char_cells(c: char) -> usize {
    cells(c)
}
