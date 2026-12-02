//! The Trash desktop client: a dock, a front panel, and a terminal running the Trash shell. The same window
//! is the desktop's terminal for a byte stream, whose peer is a program. The program supplies the window,
//! the filesystem and the stream's bytes.
#![no_std]

extern crate alloc;

pub mod local;
#[cfg(feature = "app")]
pub mod native;

use alloc::{format, string::String, vec::Vec};
use oscar_desktop::{
    protocol::MAX_TEXT,
    shell::{Environment, Shell},
    terminal::encode_key,
};
use oscar_term::TerminalView;
use oscar_ui::{
    Backend, Container, Cx, Dir, Event, Handled, Id, InputEvent, Key, Mods, Msg, PaintCx, Proposal,
    Rect, Role, Semantics, Size, Ui, Widget,
    widgets::{Align, Button, Column, Row},
};

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub const WIDTH: u32 = 760;
pub const HEIGHT: u32 = 500;
/// The smallest window with room for what's in it.
pub const MIN_WIDTH: u32 = 360;
pub const MIN_HEIGHT: u32 = 240;
const TILE: u32 = 48;
const PANEL_BUTTON: u32 = 80;
const QUIT_BUTTON: u32 = 64;
const WHEEL_LINES: i32 = 3;
const MIN_THUMB: u32 = 16;
// As far as the view can go.
const NEWEST: i32 = i32::MIN / 2;

/// Where the parts of the window go, for a window this big.
struct Parts {
    dock: Rect,
    tiles: Rect,
    panel: Rect,
    buttons: Rect,
    frame: Rect,
    screen: Rect,
    bar: Rect,
}
impl Parts {
    fn new(width: u32, height: u32, direction: Dir) -> Self {
        // The window mirrors as a whole.
        let place = |x: i32, y: i32, w: u32, h: u32| {
            let x = if direction == Dir::Rtl { width as i32 - x - w as i32 } else { x };
            Rect::new(x, y, w, h)
        };
        let (right, bottom) = (width as i32, height as i32);
        Self {
            dock: place(4, 4, 56, height.saturating_sub(8)),
            tiles: place(8, 9, TILE, height.saturating_sub(18)),
            panel: place(66, bottom - 44, width.saturating_sub(72), 38),
            buttons: place(72, bottom - 38, width.saturating_sub(84), 26),
            frame: place(66, 8, width.saturating_sub(94), height.saturating_sub(60)),
            screen: place(68, 10, width.saturating_sub(98), height.saturating_sub(64)),
            bar: place(right - 26, 8, 18, height.saturating_sub(60)),
        }
    }
}

/// Holds the dock's tiles, the panel's buttons, the scrollbar and the terminal, in that order, which is also
/// the order Tab goes in. It draws what they sit in.
struct Chrome {
    direction: Dir,
}
impl Widget for Chrome {
    fn measure(&mut self, _cx: &mut Cx, proposal: Proposal) -> Size {
        Size {
            width: proposal.width.unwrap_or(WIDTH),
            height: proposal.height.unwrap_or(HEIGHT),
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        self.direction = cx.direction();
        let parts = Parts::new(size.width, size.height, self.direction);
        let children = cx.children().to_vec();
        for (child, rect) in children.into_iter().zip([parts.tiles, parts.buttons, parts.bar, parts.screen]) {
            cx.measure_child(child, Proposal { width: Some(rect.w), height: Some(rect.h) });
            cx.place_child(child, rect);
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let parts = Parts::new(cx.width(), cx.height(), self.direction);
        let (shadow, panel, terminal) = (cx.theme().shadow, cx.theme().panel, cx.theme().terminal);
        cx.bevel(parts.dock, shadow, true);
        cx.bevel(parts.frame, terminal, true);
        cx.bevel(parts.panel, panel, false);
    }
}
impl Container for Chrome {}

/// The terminal as this window uses it. Keys wait here for `Trash::handle`, which has what they need: the
/// shell and its filesystem, or the stream.
struct Screen {
    view: TerminalView,
    keys: Vec<(Key, Mods)>,
}
impl Screen {
    fn half_page(&self) -> i32 {
        self.view.model().map_or(0, |model| model.rows() as i32 / 2)
    }
}
fn changed(cx: &mut Cx) {
    let id = cx.id();
    cx.emit(Event::Changed(id));
}
impl Widget for Screen {
    fn rescale(&mut self, cx: &mut Cx) {
        self.view.rescale(cx);
    }
    fn text_snapshot(&self) -> Option<oscar_desktop::input::TextState> {
        self.view.text_snapshot()
    }

    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        self.view.measure(cx, proposal)
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        self.view.arrange(cx, size);
    }
    fn paint(&self, cx: &mut PaintCx) {
        self.view.paint(cx);
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        match *event {
            InputEvent::Text(text) => {
                self.keys.extend(text.chars().map(|c| (Key::Character(c), Mods::default())));
                changed(cx);
                Handled::Yes
            }
            // These are for the window: moving between the terminal and the controls, and shortcuts.
            InputEvent::Key { key: Key::Tab, mods } if mods.has(Mods::CTRL) => Handled::No,
            InputEvent::Key { key: Key::Character(_), mods } if mods.has(Mods::SUPER) => Handled::No,
            InputEvent::Key { key: Key::PageUp, .. } => {
                let lines = self.half_page();
                self.view.scroll(cx, lines);
                changed(cx);
                Handled::Yes
            }
            InputEvent::Key { key: Key::PageDown, .. } => {
                let lines = self.half_page();
                self.view.scroll(cx, -lines);
                changed(cx);
                Handled::Yes
            }
            // A key that means nothing to a terminal, such as a modifier on its own, goes on to the program, and
            // a letter that isn't Latin comes back as its Latin one.
            InputEvent::Key { key, mods } if encode_key(key, mods).is_empty() => Handled::No,
            InputEvent::Key { key, mods } => {
                self.keys.push((key, mods));
                changed(cx);
                Handled::Yes
            }
            InputEvent::Wheel { .. } => {
                let handled = self.view.event(cx, event);
                changed(cx);
                handled
            }
            InputEvent::TextEdit(_) => Handled::No,
            _ => self.view.event(cx, event),
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn wants_tab(&self) -> bool {
        true
    }
    fn semantics(&self) -> Semantics {
        self.view.semantics()
    }
}

/// How far back the terminal is showing, the oldest at the top. The value grows downwards. The window keeps
/// it in step with the terminal, and hears `Event::Changed` when the user moves it.
struct HistoryBar {
    max: usize,
    value: usize,
    page: usize,
}
impl HistoryBar {
    fn go_to(&mut self, cx: &mut Cx, value: usize) {
        let value = value.min(self.max);
        if value != self.value {
            self.value = value;
            cx.repaint();
            changed(cx);
        }
    }
    /// Pointer heights map onto the whole range, wherever the thumb is.
    fn point(&mut self, cx: &mut Cx, y: i32) {
        let height = cx.size().height;
        if height > 1 {
            let at = y.clamp(0, height as i32 - 1) as u64;
            self.go_to(cx, (at * self.max as u64 / (height - 1) as u64) as usize);
        }
    }
    fn thumb(&self, height: u32) -> (i32, u32) {
        if self.max == 0 {
            return (0, height);
        }
        let share = height as u64 * self.page as u64 / self.max.saturating_add(self.page).max(1) as u64;
        let size = (share as u32).max(MIN_THUMB).min(height);
        (((self.value as u64 * (height - size) as u64) / self.max as u64) as i32, size)
    }
}
impl Widget for HistoryBar {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        Size { width: cx.theme().scrollbar, height: proposal.height.unwrap_or(0) }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        let (face, shadow) = (cx.theme().face, cx.theme().shadow);
        cx.bevel(Rect::new(0, 0, w, h), shadow, true);
        let (y, size) = self.thumb(h);
        cx.bevel(Rect::new(2, y, w.saturating_sub(4), size), face, false);
        if cx.focused() {
            cx.focus_ring(Rect::new(0, 0, w, h));
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        match *event {
            InputEvent::PointerDown { y, .. } => {
                cx.capture_pointer();
                self.point(cx, y);
                Handled::Yes
            }
            InputEvent::PointerMove { y, .. } if cx.has_capture() => {
                self.point(cx, y);
                Handled::Yes
            }
            InputEvent::PointerUp { .. } => {
                cx.release_pointer();
                Handled::Yes
            }
            InputEvent::Key { key, .. } => {
                let value = match key {
                    Key::Up => self.value.saturating_sub(1),
                    Key::Down => self.value.saturating_add(1),
                    Key::PageUp => self.value.saturating_sub(self.page),
                    Key::PageDown => self.value.saturating_add(self.page),
                    Key::Home => 0,
                    Key::End => self.max,
                    _ => return Handled::No,
                };
                self.go_to(cx, value);
                Handled::Yes
            }
            InputEvent::Wheel { delta } => {
                let moved = self.value as i64 - delta as i64 * WHEEL_LINES as i64;
                self.go_to(cx, moved.max(0) as usize);
                Handled::Yes
            }
            InputEvent::FocusIn | InputEvent::FocusOut => {
                cx.repaint();
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::ScrollArea,
            name: String::new(),
            value: format!("{}/{}", self.value, self.max),
            ..Semantics::default()
        }
    }
}

/// The window.
pub struct Trash {
    screen: Id<Screen>,
    bar: Id<HistoryBar>,
    prompt: Id<Button>,
    files: Option<Id<Button>>,
    help: Option<Id<Button>>,
    clear: Id<Button>,
    older: Id<Button>,
    newer: Id<Button>,
    quit: Id<Button>,
    /// Nothing when a program at the other end of a byte stream takes the keys instead.
    shell: Option<Shell>,
    input: Vec<u8>,
    pub closed: bool,
}
impl Trash {
    /// The Trash shell, with its prompt showing.
    pub fn shell<B: Backend>(ui: &mut Ui<B>) -> Self {
        let mut trash = Self::build(ui, Some(Shell::default()));
        trash.start_shell(ui);
        trash
    }
    /// A terminal for a byte stream: `feed` what the peer sends, and send it `take_input`.
    pub fn terminal<B: Backend>(ui: &mut Ui<B>) -> Self {
        Self::build(ui, None)
    }
    /// The window's title, for a window of this kind.
    pub fn title(terminal: bool) -> Msg {
        if terminal { m::terminal() } else { m::title() }
    }
    fn build<B: Backend>(ui: &mut Ui<B>, shell: Option<Shell>) -> Self {
        let root = ui.root();
        let chrome = ui.add(root, Chrome { direction: Dir::Ltr });
        ui.set_flex(chrome, 1);
        let dock = ui.add(chrome, Column::new().gap(4));
        let tile = |ui: &mut Ui<B>, message| {
            let tile = ui.add(dock, Button::new(message));
            ui.set_min_size(tile, TILE, TILE);
            tile
        };
        let prompt = tile(ui, m::prompt());
        // A byte stream's peer has its own commands.
        let (files, help) = if shell.is_some() {
            (Some(tile(ui, m::files())), Some(tile(ui, m::help())))
        } else {
            (None, None)
        };
        let row = ui.add(chrome, Row::new().gap(6).align(Align::Stretch));
        let button = |ui: &mut Ui<B>, message, width| {
            let button = ui.add(row, Button::new(message));
            ui.set_min_size(button, width, 0);
            button
        };
        let clear = button(ui, m::clear(), PANEL_BUTTON);
        let older = button(ui, m::older(), PANEL_BUTTON);
        let newer = button(ui, m::newer(), PANEL_BUTTON);
        let quit = button(ui, m::quit(), QUIT_BUTTON);
        let bar = ui.add(chrome, HistoryBar { max: 0, value: 0, page: 0 });
        let screen = ui.add(chrome, Screen { view: TerminalView::new(), keys: Vec::new() });
        // This lays out too, which gives the terminal its grid.
        ui.focus(screen);
        Self {
            screen,
            bar,
            prompt,
            files,
            help,
            clear,
            older,
            newer,
            quit,
            shell,
            input: Vec::new(),
            closed: false,
        }
    }
    fn start_shell<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let shell = &self.shell;
        ui.update_in_place(self.screen, |screen, cx| {
            if let (Some(shell), Some(model)) = (shell, screen.view.model_mut()) {
                shell.start(model);
            }
            screen.view.show_changes(cx);
        });
    }
    /// Bytes from the stream's peer.
    pub fn feed<B: Backend>(&mut self, ui: &mut Ui<B>, bytes: &[u8]) {
        ui.update_in_place(self.screen, |screen, cx| {
            screen.view.feed(bytes);
            screen.view.show_changes(cx);
        });
        self.keep_bar_in_step(ui);
    }
    /// What the keyboard produced for the stream's peer.
    pub fn take_input(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.input)
    }
    /// Runs a command as if typed.
    pub fn command<B: Backend>(&mut self, ui: &mut Ui<B>, line: &str, env: &mut impl Environment) {
        let Some(shell) = &mut self.shell else {
            return;
        };
        ui.update_in_place(self.screen, |screen, cx| {
            if let Some(model) = screen.view.model_mut() {
                shell.command(line, model, env);
            }
            screen.view.show_changes(cx);
        });
        self.closed |= shell.exited;
        self.keep_bar_in_step(ui);
    }
    /// The terminal's columns and rows. Its peer has to know them, as they don't change.
    pub fn grid<B: Backend>(&self, ui: &Ui<B>) -> Option<(usize, usize)> {
        ui.get(self.screen)?.view.grid()
    }
    /// One row's text.
    pub fn line<B: Backend>(&self, ui: &Ui<B>, row: usize) -> String {
        ui.get(self.screen).map(|screen| screen.view.line(row)).unwrap_or_default()
    }
    /// Responds to one event from `Ui::wait`.
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event, env: &mut impl Environment) {
        match event {
            Event::Activated(id) if id == self.prompt => ui.focus(self.screen),
            Event::Activated(id) if self.files.is_some_and(|files| id == files) => {
                self.command(ui, "ls", env);
                ui.focus(self.screen);
            }
            Event::Activated(id) if self.help.is_some_and(|help| id == help) => {
                self.command(ui, "help", env);
                ui.focus(self.screen);
            }
            Event::Activated(id) if id == self.clear => {
                self.clear(ui);
                ui.focus(self.screen);
            }
            Event::Activated(id) if id == self.older => self.page(ui, 1),
            Event::Activated(id) if id == self.newer => self.page(ui, -1),
            Event::Activated(id) if id == self.quit => self.closed = true,
            Event::Changed(id) if id == self.screen => self.take_keys(ui, env),
            Event::Changed(id) if id == self.bar => self.follow_bar(ui),
            Event::UnhandledKey { key: Key::Tab, mods } if mods.has(Mods::CTRL) => {
                if ui.describe().iter().any(|info| info.focused && info.id == self.screen) {
                    ui.focus(self.prompt);
                } else {
                    ui.focus(self.screen);
                }
            }
            Event::UnhandledKey { key: Key::PageUp, .. } => self.page(ui, 1),
            Event::UnhandledKey { key: Key::PageDown, .. } => self.page(ui, -1),
            Event::CloseRequested => self.closed = true,
            _ => {}
        }
        self.keep_bar_in_step(ui);
    }
    fn clear<B: Backend>(&mut self, ui: &mut Ui<B>) {
        ui.update_in_place(self.screen, |screen, cx| {
            if let Some(model) = screen.view.model_mut() {
                model.clear();
            }
            screen.view.show_changes(cx);
        });
        if self.shell.is_some() {
            self.shell = Some(Shell::default());
            self.start_shell(ui);
        }
    }
    /// Half a page older if `pages` is positive, or newer.
    fn page<B: Backend>(&mut self, ui: &mut Ui<B>, pages: i32) {
        ui.update_in_place(self.screen, |screen, cx| {
            let lines = screen.half_page() * pages;
            screen.view.scroll(cx, lines);
        });
    }
    fn take_keys<B: Backend>(&mut self, ui: &mut Ui<B>, env: &mut impl Environment) {
        let (shell, input) = (&mut self.shell, &mut self.input);
        ui.update_in_place(self.screen, |screen, cx| {
            let keys = core::mem::take(&mut screen.keys);
            if let Some(model) = screen.view.model_mut() {
                for (key, mods) in keys {
                    if let Some(shell) = shell.as_mut() {
                        shell.key(key, mods, model, env);
                    } else {
                        // A peer that has stopped reading loses keys, rather than this holding them without limit.
                        let bytes = encode_key(key, mods);
                        if input.len() + bytes.len() <= MAX_TEXT {
                            input.extend(bytes);
                        }
                        model.scroll_view(NEWEST);
                    }
                }
            }
            screen.view.show_changes(cx);
        });
        self.closed |= self.shell.as_ref().is_some_and(|shell| shell.exited);
    }
    fn follow_bar<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some(bar) = ui.get(self.bar) else {
            return;
        };
        let (max, value) = (bar.max, bar.value);
        ui.update_in_place(self.screen, |screen, cx| {
            if let Some(model) = screen.view.model() {
                let lines = max.saturating_sub(value) as i32 - model.view_offset() as i32;
                screen.view.scroll(cx, lines);
            }
        });
    }
    fn keep_bar_in_step<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some(model) = ui.get(self.screen).and_then(|screen| screen.view.model()) else {
            return;
        };
        let max = model.history_len();
        let (value, page) = (max.saturating_sub(model.view_offset()), model.rows());
        let Some(bar) = ui.get(self.bar) else {
            return;
        };
        if (bar.max, bar.value, bar.page) != (max, value, page) {
            ui.update_in_place(self.bar, |bar, cx| {
                (bar.max, bar.value, bar.page) = (max, value, page);
                cx.repaint();
            });
        }
    }
}
