//! A terminal with tabs. `TerminalView` is the existing terminal model drawn through the toolkit;
//! `Tabs` is the window around it. The program supplies the shells and carries their bytes.
#![no_std]

extern crate alloc;

use alloc::{collections::BTreeMap, string::String, vec::Vec};
use oscar_desktop::{
    protocol::{Key, Mods},
    terminal::{Cell, Terminal, encode_key},
};
use oscar_text::{Family, Style, TextLayout};
use oscar_ui::{
    Backend, Cx, Event, Handled, Id, InputEvent, PaintCx, Proposal, Rect, Role, Scale, Semantics,
    Size, Ui, Widget,
    widgets::{Stack, TabBar},
};

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

/// The smallest size the user can make the window.
pub const MIN_WIDTH: u32 = 320;
pub const MIN_HEIGHT: u32 = 200;
const PAD: u32 = 2;
const SIZE: u32 = 13;
// One layout per different character seen, which is few. Past this, start over.
const MAX_GLYPHS: usize = 4096;
// Past this many separate runs of rows, redrawing all of it took less time than what `Ui` merges them into, which
// is nearly all of it anyway: results/term-damage.
const MAX_RUNS: usize = 8;
const CURSOR: u32 = 0xf3c54d;
const CURSOR_INK: u32 = 0x101010;
const SCROLL_LINES: i32 = 10;
const WHEEL_LINES: i32 = 3;

/// What `paint` draws, as of the last `show_changes`.
#[derive(Default)]
struct Shown {
    cells: Vec<Cell>,
    cols: usize,
    cursor: Option<(usize, usize)>,
}

/// How far past their cells the glyphs shaped so far draw, in physical pixels.
#[derive(Clone, Copy, Default)]
struct Reach {
    left: i32,
    right: i32,
    up: i32,
    down: i32,
}

/// A terminal screen. Bytes from the shell go in with `feed`, followed by `show_changes`; what the
/// keyboard produced comes out of `take_output`.
pub struct TerminalView {
    model: Option<Terminal>,
    cell: (u32, u32),
    glyphs: BTreeMap<char, TextLayout>,
    reach: Reach,
    shown: Shown,
    output: Vec<u8>,
    pending: Vec<u8>,
    /// The grid changed since `take_resized`.
    resized: bool,
}
impl TerminalView {
    pub fn new() -> Self {
        Self {
            model: None,
            cell: (8, 16),
            glyphs: BTreeMap::new(),
            reach: Reach::default(),
            shown: Shown::default(),
            output: Vec::new(),
            pending: Vec::new(),
            resized: false,
        }
    }
    /// Columns and rows, once laid out.
    pub fn grid(&self) -> Option<(usize, usize)> {
        self.model.as_ref().map(|m| (m.cols(), m.rows()))
    }
    /// The terminal itself, once laid out, for a window that does more with it than carry bytes.
    pub fn model(&self) -> Option<&Terminal> {
        self.model.as_ref()
    }
    /// The same, to change. Call through `Ui::update_in_place`, then `show_changes`.
    pub fn model_mut(&mut self) -> Option<&mut Terminal> {
        self.model.as_mut()
    }
    /// Sends what's copied to the shell. Call through `Ui::update`.
    pub fn paste(&mut self, cx: &mut Cx) {
        if let Some(text) = cx.request_paste() {
            self.send(cx, text.as_bytes());
        }
    }
    /// The new grid, once, after a resize. The shell should hear about it.
    pub fn take_resized(&mut self) -> Option<(usize, usize)> {
        if core::mem::take(&mut self.resized) {
            self.grid()
        } else {
            None
        }
    }
    /// Bytes from the shell. Call through `Ui::update_in_place`, then `show_changes`.
    pub fn feed(&mut self, bytes: &[u8]) {
        match &mut self.model {
            Some(model) => model.feed(bytes),
            // Before the first layout there's no grid yet.
            None => self.pending.extend_from_slice(bytes),
        }
    }
    /// Bytes for the shell.
    pub fn take_output(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.output)
    }
    /// One row's text, for tests.
    pub fn line(&self, row: usize) -> String {
        self.model.as_ref().map(|m| m.line(row)).unwrap_or_default()
    }
    fn style(&self, cx: &Cx) -> Style<'static> {
        Style {
            size: cx.to_physical(SIZE),
            family: Family::Mono,
            direction: oscar_text::Direction::Ltr,
            ..Style::default()
        }
    }
    fn send(&mut self, cx: &mut Cx, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.output.extend_from_slice(bytes);
        let id = cx.id();
        cx.emit(Event::Changed(id));
        if let Some(model) = &mut self.model
            && model.view_offset() != 0
        {
            model.scroll_view(i32::MIN / 2);
            self.show_changes(cx);
        }
    }
    /// Moves the view through the history, older if `lines` is positive.
    pub fn scroll(&mut self, cx: &mut Cx, lines: i32) -> Handled {
        if let Some(model) = &mut self.model {
            model.scroll_view(lines);
        }
        self.show_changes(cx);
        Handled::Yes
    }
    /// Call after the model changes. Redraws the cells that differ from what's painted, and where the cursor was and
    /// is, in a rectangle for each run of rows that changed. Comparing costs far less than painting, needs nothing from
    /// the model, and leaves a program rewriting a screen with the same text nothing to redraw.
    pub fn show_changes(&mut self, cx: &mut Cx) {
        let Some(model) = &self.model else {
            return;
        };
        let cols = model.cols();
        let cells = model.visible();
        let cursor = (model.view_offset() == 0 && model.cursor_visible()).then(|| model.cursor());
        if self.glyphs.len() > MAX_GLYPHS {
            self.glyphs.clear();
            for cell in &cells {
                self.shape(cx, cell.ch);
            }
        }
        let shown = core::mem::take(&mut self.shown);
        if cols != shown.cols || cells.len() != shown.cells.len() {
            for cell in &cells {
                self.shape(cx, cell.ch);
            }
            cx.repaint();
        } else {
            let moved = cursor != shown.cursor;
            let mut runs: Vec<((usize, usize), (usize, usize))> = Vec::new();
            let mut run: Option<((usize, usize), usize)> = None;
            for (row, (old, new)) in shown.cells.chunks(cols).zip(cells.chunks(cols)).enumerate() {
                let mut changed: Option<(usize, usize)> = None;
                let mut include = |column| {
                    changed = Some(changed.map_or((column, column), |(a, b)| (a.min(column), b.max(column))));
                };
                for column in 0..cols {
                    if old[column] != new[column] {
                        self.shape(cx, new[column].ch);
                        include(column);
                    }
                }
                if moved {
                    for (column, _) in [shown.cursor, cursor].into_iter().flatten().filter(|at| at.1 == row) {
                        include(column);
                    }
                }
                run = match (run, changed) {
                    (Some(((a, b), top)), Some((c, d))) => Some(((a.min(c), b.max(d)), top)),
                    (None, Some(columns)) => Some((columns, row)),
                    (Some((columns, top)), None) => {
                        runs.push((columns, (top, row - 1)));
                        None
                    }
                    (None, None) => None,
                };
            }
            if let Some((columns, top)) = run {
                runs.push((columns, (top, cells.len() / cols - 1)));
            }
            if runs.len() > MAX_RUNS {
                cx.repaint();
            } else {
                for (columns, rows) in runs {
                    self.repaint_cells(cx, columns, rows);
                }
            }
        }
        self.shown = Shown { cells, cols, cursor };
    }
    /// Shapes a character the first time it's seen, so that a repaint is only glyph copies, and notes how far it draws.
    fn shape(&mut self, cx: &mut Cx, ch: char) {
        if ch == ' ' || self.glyphs.contains_key(&ch) {
            return;
        }
        let style = self.style(cx);
        let layout = cx.text_system().layout(ch.encode_utf8(&mut [0; 4]), &style, None);
        let (cell_w, cell_h) = (self.cell.0 as i32, self.cell.1 as i32);
        let reach = &mut self.reach;
        cx.text_system().paint(&layout, 0, 0, |mask| {
            reach.left = reach.left.max(-mask.x);
            reach.up = reach.up.max(-mask.y);
            reach.right = reach.right.max(mask.x + mask.width as i32 - cell_w);
            reach.down = reach.down.max(mask.y + mask.height as i32 - cell_h);
        });
        self.glyphs.insert(ch, layout);
    }
    /// The logical rectangle these cells can draw on, with what their glyphs reach. Both pairs are first and last.
    fn area(&self, scale: Scale, columns: (usize, usize), rows: (usize, usize)) -> Rect {
        let (cell_w, cell_h) = (self.cell.0 as i32, self.cell.1 as i32);
        let (reach, pad) = (self.reach, PAD as i32);
        let left = scale.logical_floor(columns.0 as i32 * cell_w - reach.left);
        let top = scale.logical_floor(rows.0 as i32 * cell_h - reach.up);
        let right = scale.logical_ceil((columns.1 as i32 + 1) * cell_w + reach.right);
        let bottom = scale.logical_ceil((rows.1 as i32 + 1) * cell_h + reach.down);
        Rect::new(pad + left, pad + top, (right - left) as u32, (bottom - top) as u32)
    }
    fn repaint_cells(&self, cx: &mut Cx, columns: (usize, usize), rows: (usize, usize)) {
        let size = cx.size();
        cx.repaint_rect(self.area(cx.scale(), columns, rows).intersect(Rect::new(0, 0, size.width, size.height)));
    }
}
impl Default for TerminalView {
    fn default() -> Self {
        Self::new()
    }
}
impl Widget for TerminalView {
    fn rescale(&mut self, cx: &mut Cx) {
        // Every glyph is shaped again at the new size, and everything shown repaints.
        self.glyphs.clear();
        self.reach = Reach::default();
        let shown: Vec<char> = self.shown.cells.iter().map(|cell| cell.ch).collect();
        for ch in shown {
            self.shape(cx, ch);
        }
        cx.repaint();
    }
    fn edit_text_input(
        &mut self,
        cx: &mut Cx,
        command: &oscar_desktop::input::EditCommand,
    ) -> Handled {
        self.event(cx, &InputEvent::TextEdit(command))
    }
    fn text_snapshot(&self) -> Option<oscar_desktop::input::TextState> {
        use oscar_desktop::input::*;
        Some(TextState {
            widget: 0,
            revision: 0,
            options: InputOptions {
                purpose: Purpose::Terminal,
                action: EnterAction::Newline,
                literal: true,
                multiline: true,
                ..Default::default()
            },
            context: String::new(),
            anchor: 0,
            focus: 0,
            caret: Rect::new(4, 4, 1, 16),
            complete: false,
        })
    }
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        let style = self.style(cx);
        let probe = cx.text_system().layout("M", &style, None);
        self.cell = (probe.width().max(1), probe.height().max(1));
        Size {
            width: proposal
                .width
                .unwrap_or(cx.to_logical(self.cell.0 * 80) + PAD * 2),
            height: proposal
                .height
                .unwrap_or(cx.to_logical(self.cell.1 * 24) + PAD * 2),
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        // A hidden tab has no size, and keeps its grid until it shows again.
        if size.width == 0 || size.height == 0 {
            return;
        }
        let (width, height) = (
            cx.to_physical(size.width.saturating_sub(PAD * 2)),
            cx.to_physical(size.height.saturating_sub(PAD * 2)),
        );
        let cols = (width / self.cell.0).clamp(1, 256) as usize;
        let rows = (height / self.cell.1).clamp(1, 128) as usize;
        match &mut self.model {
            Some(model) => {
                if (model.cols(), model.rows()) != (cols, rows) && model.resize(cols, rows).is_ok() {
                    self.resized = true;
                    let id = cx.id();
                    cx.emit(Event::Changed(id));
                }
            }
            None => {
                if let Ok(mut model) = Terminal::new(cols, rows) {
                    model.feed(&core::mem::take(&mut self.pending));
                    self.model = Some(model);
                }
            }
        }
        self.show_changes(cx);
    }
    fn paint(&self, cx: &mut PaintCx) {
        let Shown { cells, cols, cursor } = &self.shown;
        let cols = *cols;
        if cols == 0 {
            return;
        }
        let (w, h) = (cx.width(), cx.height());
        let background = Cell::default().bg;
        cx.fill(Rect::new(0, 0, w, h), background);
        let scale = cx.scale();
        let (cell_w, cell_h) = self.cell;
        let (left, top) = (PAD as i32, PAD as i32);
        // Only the cells that can draw on what's being drawn.
        let reach = self.reach;
        let cells_at = |shown: core::ops::Range<i32>, start: i32, size: u32, before: i32, after: i32| {
            let (from, to) = (scale.physical_signed(shown.start - start), scale.physical_signed(shown.end - start));
            let first = (from - after).div_euclid(size as i32).max(0) as usize;
            (first, ((to + before - 1).div_euclid(size as i32) + 1).max(0) as usize)
        };
        let (first_row, end_row) = cells_at(cx.visible_heights(), top, cell_h, reach.up, reach.down);
        let (first_column, end_column) = cells_at(cx.visible_widths(), left, cell_w, reach.left, reach.right);
        for (row, line) in cells.chunks(cols).enumerate().take(end_row).skip(first_row) {
            let y = row as u32 * cell_h;
            let mut column = 0;
            // Runs of one background fill together.
            while column < line.len() {
                let bg = line[column].bg;
                let start = column;
                while column < line.len() && line[column].bg == bg {
                    column += 1;
                }
                if bg != background {
                    let rect = oscar_text::Bounds {
                        x: start as i32 * cell_w as i32,
                        y: y as i32,
                        width: (column - start) as u32 * cell_w,
                        height: cell_h,
                    };
                    cx.fill_physical(left, top, rect, bg);
                }
            }
            for (column, cell) in line.iter().enumerate().take(end_column).skip(first_column) {
                if cell.ch != ' '
                    && let Some(layout) = self.glyphs.get(&cell.ch)
                {
                    let x = left + scale.logical_down(column as u32 * cell_w) as i32;
                    cx.text(layout, x, top + scale.logical_down(y) as i32, cell.fg);
                }
            }
        }
        if let Some((column, row)) = *cursor {
            let bounds = oscar_text::Bounds {
                x: column as i32 * cell_w as i32,
                y: row as i32 * cell_h as i32,
                width: cell_w,
                height: cell_h,
            };
            if cx.focused() {
                cx.fill_physical(left, top, bounds, CURSOR);
                let at = row * cols + column;
                if let Some(layout) = cells.get(at).and_then(|c| self.glyphs.get(&c.ch)) {
                    let x = left + scale.logical_down(column as u32 * cell_w) as i32;
                    cx.text(
                        layout,
                        x,
                        top + scale.logical_down(row as u32 * cell_h) as i32,
                        CURSOR_INK,
                    );
                }
            } else {
                // An outline when another window or tab bar has the keyboard.
                let edges = [
                    oscar_text::Bounds {
                        height: 1,
                        ..bounds
                    },
                    oscar_text::Bounds {
                        y: bounds.y + cell_h as i32 - 1,
                        height: 1,
                        ..bounds
                    },
                    oscar_text::Bounds { width: 1, ..bounds },
                    oscar_text::Bounds {
                        x: bounds.x + cell_w as i32 - 1,
                        width: 1,
                        ..bounds
                    },
                ];
                for edge in edges {
                    cx.fill_physical(left, top, edge, CURSOR);
                }
            }
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        match *event {
            InputEvent::TextEdit(command) => {
                use oscar_desktop::input::EditCommand;
                match command {
                    EditCommand::Commit(text) => self.send(cx, text.as_bytes()),
                    EditCommand::Action => self.send(cx, &encode_key(Key::Enter, Mods::default())),
                    EditCommand::Finish | EditCommand::Cancel => {}
                    _ => return Handled::No,
                }
                Handled::Yes
            }
            InputEvent::Text(text) => {
                self.send(cx, text.as_bytes());
                Handled::Yes
            }
            InputEvent::Key {
                key: Key::PageUp,
                mods,
            } if mods.has(Mods::SHIFT) => self.scroll(cx, SCROLL_LINES),
            InputEvent::Key {
                key: Key::PageDown,
                mods,
            } if mods.has(Mods::SHIFT) => self.scroll(cx, -SCROLL_LINES),
            // Super and Ctrl+Shift belong to the window, for its tabs.
            InputEvent::Key {
                key: Key::Character(_),
                mods,
            } if mods.has(Mods::SUPER) || (mods.has(Mods::CTRL) && mods.has(Mods::SHIFT)) => {
                Handled::No
            }
            // Ctrl+Page Up and Down move between tabs.
            InputEvent::Key {
                key: Key::PageUp | Key::PageDown,
                mods,
            } if mods.has(Mods::CTRL) => Handled::No,
            // A key that means nothing to a terminal goes on to the program.
            InputEvent::Key { key, mods } => {
                let bytes = encode_key(key, mods);
                if bytes.is_empty() {
                    return Handled::No;
                }
                self.send(cx, &bytes);
                Handled::Yes
            }
            InputEvent::Paste(text) => {
                self.send(cx, text.as_bytes());
                Handled::Yes
            }
            InputEvent::Wheel { delta } => self.scroll(cx, delta.saturating_mul(WHEEL_LINES)),
            InputEvent::PointerDown { .. } => Handled::Yes,
            // Only the cursor looks different.
            InputEvent::FocusIn | InputEvent::FocusOut => {
                if let Some((column, row)) = self.shown.cursor {
                    self.repaint_cells(cx, (column, column), (row, row));
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn wants_tab(&self) -> bool {
        true
    }
    fn semantics(&self) -> Semantics {
        let mut value = String::new();
        if let Some(model) = &self.model {
            for row in model.visible().chunks(model.cols()) {
                let line: String = row.iter().map(|cell| cell.ch).collect();
                value.push_str(line.trim_end());
                value.push('\n');
            }
        }
        Semantics {
            role: Role::Terminal,
            name: String::new(),
            value: String::from(value.trim_end()),
            ..Semantics::default()
        }
    }
}

/// What the window wants from its driver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Start a shell for this tab number.
    Spawn(u32),
    /// End this tab's shell.
    Kill(u32),
    /// Bytes for this tab's shell.
    Write(u32, Vec<u8>),
    /// This tab's screen has a new number of columns and rows.
    Resize(u32, usize, usize),
}

struct Page {
    id: u32,
    view: Id<TerminalView>,
}

/// The window: a tab bar and a stack of terminals.
pub struct Tabs {
    bar: Id<TabBar>,
    stack: Id<Stack>,
    pages: Vec<Page>,
    next: u32,
    requests: Vec<Request>,
    pub closed: bool,
}
impl Tabs {
    pub fn build<B: Backend>(ui: &mut Ui<B>) -> Self {
        let root = ui.root();
        let bar = ui.add(root, TabBar::new().with_new_button(m::new_tab()));
        let stack = ui.add(root, Stack::new());
        ui.set_flex(stack, 1);
        let mut tabs = Self {
            bar,
            stack,
            pages: Vec::new(),
            next: 1,
            requests: Vec::new(),
            closed: false,
        };
        tabs.add_tab(ui);
        tabs
    }
    pub fn take_requests(&mut self) -> Vec<Request> {
        core::mem::take(&mut self.requests)
    }
    pub fn tab_count(&self) -> usize {
        self.pages.len()
    }
    pub fn add_tab<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let id = self.next;
        self.next += 1;
        let view = ui.add(self.stack, TerminalView::new());
        let label = ui.intl().format(&m::shell(id as i64));
        let label: String = label
            .chars()
            .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
            .collect();
        let index = ui.update(self.bar, |bar, _| bar.push(&label)).unwrap_or(0);
        self.pages.push(Page { id, view });
        self.requests.push(Request::Spawn(id));
        self.show(ui, index);
    }
    fn show<B: Backend>(&mut self, ui: &mut Ui<B>, index: usize) {
        ui.update(self.bar, |bar, _| bar.select(index));
        ui.update(self.stack, |stack, _| stack.show(index));
        if let Some(page) = self.pages.get(index) {
            let view = page.view;
            ui.focus(view);
        }
    }
    fn close_tab<B: Backend>(&mut self, ui: &mut Ui<B>, index: usize) {
        if index >= self.pages.len() {
            return;
        }
        let page = self.pages.remove(index);
        self.requests.push(Request::Kill(page.id));
        ui.remove(page.view);
        ui.update(self.bar, |bar, _| bar.remove(index));
        if self.pages.is_empty() {
            self.closed = true;
            return;
        }
        let showing = ui.get(self.bar).map_or(0, |bar| bar.selected());
        self.show(ui, showing);
    }
    fn showing<B: Backend>(&self, ui: &Ui<B>) -> usize {
        ui.get(self.bar).map_or(0, |bar| bar.selected())
    }
    /// Responds to one event from `Ui::wait`.
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) {
        match event {
            Event::TabAdded(id) if id == self.bar => self.add_tab(ui),
            Event::TabClosed(id, index) if id == self.bar => self.close_tab(ui, index),
            Event::TabSelected(id, index) if id == self.bar => self.show(ui, index),
            Event::Changed(id) => {
                let page = self
                    .pages
                    .iter()
                    .find(|p| id == p.view)
                    .map(|p| (p.id, p.view));
                if let Some((number, view)) = page {
                    if let Some(Some((cols, rows))) = ui.update_in_place(view, |v, _| v.take_resized()) {
                        self.requests.push(Request::Resize(number, cols, rows));
                    }
                    let bytes = ui.update_in_place(view, |v, _| v.take_output()).unwrap_or_default();
                    if !bytes.is_empty() {
                        self.requests.push(Request::Write(number, bytes));
                    }
                }
            }
            Event::UnhandledKey {
                key: Key::Character(c),
                mods,
            } if mods.has(Mods::SUPER) || (mods.has(Mods::CTRL) && mods.has(Mods::SHIFT)) => {
                match c.to_ascii_lowercase() {
                    't' => self.add_tab(ui),
                    'v' => {
                        let at = self.showing(ui);
                        if let Some(view) = self.pages.get(at).map(|p| p.view) {
                            ui.update(view, |view, cx| view.paste(cx));
                        }
                    }
                    'w' => {
                        let index = self.showing(ui);
                        self.close_tab(ui, index);
                    }
                    _ => {}
                }
            }
            Event::UnhandledKey {
                key: key @ (Key::PageUp | Key::PageDown),
                mods,
            } if mods.has(Mods::CTRL) => {
                let count = self.pages.len();
                if count > 1 {
                    let at = self.showing(ui);
                    let next = if key == Key::PageDown {
                        (at + 1) % count
                    } else {
                        (at + count - 1) % count
                    };
                    self.show(ui, next);
                }
            }
            // Typing on the tab bar goes to the shell.
            Event::UnhandledKey {
                key: Key::Character(_),
                ..
            } => {
                let at = self.showing(ui);
                if let Some(view) = self.pages.get(at).map(|p| p.view) {
                    ui.retype_in(view);
                }
            }
            Event::CloseRequested => self.closed = true,
            _ => {}
        }
    }
    /// Bytes from a tab's shell.
    pub fn output<B: Backend>(&mut self, ui: &mut Ui<B>, number: u32, bytes: &[u8]) {
        if let Some(view) = self.pages.iter().find(|p| p.id == number).map(|p| p.view) {
            ui.update_in_place(view, |v, cx| {
                v.feed(bytes);
                v.show_changes(cx);
            });
        }
    }
    /// A tab's shell exited: its tab goes.
    pub fn shell_ended<B: Backend>(&mut self, ui: &mut Ui<B>, number: u32) {
        if let Some(index) = self.pages.iter().position(|p| p.id == number) {
            self.close_tab(ui, index);
            // It's already gone; nothing to kill.
            self.requests.retain(|r| *r != Request::Kill(number));
        }
    }
    /// The grid of the tab showing, for the shell's window size.
    pub fn grid_of<B: Backend>(&self, ui: &Ui<B>, number: u32) -> Option<(usize, usize)> {
        let view = self.pages.iter().find(|p| p.id == number)?.view;
        ui.get(view)?.grid()
    }
    pub fn view_of(&self, number: u32) -> Option<Id<TerminalView>> {
        self.pages.iter().find(|p| p.id == number).map(|p| p.view)
    }
    /// The terminal size a window this big gets, for starting shells before the first layout.
    pub fn estimate_grid(width: u32, height: u32) -> (usize, usize) {
        (
            (width.saturating_sub(4) / 8) as usize,
            (height.saturating_sub(28) / 18) as usize,
        )
    }
}
