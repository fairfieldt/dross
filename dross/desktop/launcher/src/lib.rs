//! The launcher's window: a box to type in and the programs that match. Enter starts the
//! highlighted one and Escape dismisses it. The program does the starting.
#![no_std]

extern crate alloc;

pub mod routing;

use alloc::{string::String, vec::Vec};
use oscar_text::TextLayout;
use oscar_ui::{
    Action, Backend, Cx, Event, Handled, Id, InputEvent, Intl, Key, PaintCx, Proposal, Rect, Role,
    Semantics, Size, Ui, Widget,
    widgets::{Column, TextArea},
};

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub const WIDTH: u32 = 420;
pub const HEIGHT: u32 = 190;

const ROW_PAD: u32 = 4;
/// What a row and the field are at least high for a finger, in the touch shell's unit (`oscar_desktop::server::TOUCH`).
pub const TOUCH_ROW: u32 = 44;

/// A program the launcher can start.
#[derive(Clone)]
pub struct Program {
    /// Also matches what's typed.
    pub command: String,
    pub name: String,
}

/// Something a program reaches through the service broker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Files,
    /// The directory code is in, by the name `files`: what a code editor reaches rather than people's documents.
    Source,
    /// Read-only application data, passed by the bootstrap name `files`.
    Assets,
    Network,
    Datagram,
    /// Microphone capture, passed as `microphone`. Nothing has it unless its line says so.
    Microphone,
    /// A fresh restricted renderer connection, passed as `gpu`.
    Gpu,
    /// It may start Linux programs of its own, through a helper the launcher gives it.
    Linux,
    /// Its own playback stream from the shared audio service, passed as `audio`.
    Audio,
    /// The location service's control, as `location`: start, stop and state of the receiver, never a position.
    Location,
    /// It may turn the camera on and see its frames, through a connection passed as `camera`.
    Camera,
    /// The Bluetooth service's control, as `bluetooth`: power, and a search whose devices it shows only on screen.
    Bluetooth,
}

/// A line of the list of programs on the disk: `COMMAND PROGRAM native|linux WIDTHxHEIGHT REACH NAME...`, where `REACH` is
/// `files`, `source`, `assets`, `network`, `datagram`, `gpu`, `linux`, `audio`, `microphone`, `location`, `camera`, `bluetooth`,
/// `folder:NAME`, any together, or `-` for nothing. `folder:NAME` is one folder at the root of the user's files, made if missing,
/// passed alone as `files`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppLine {
    pub command: String,
    pub program: String,
    pub native: bool,
    pub size: (u32, u32),
    pub reach: Vec<Reach>,
    /// `folder:NAME`'s NAME.
    pub folder: Option<String>,
    pub name: String,
}

/// A folder name `folder:` takes: one path component, of letters, digits, `.`, `_` and `-`.
pub fn folder_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name.len() <= 64
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// What a line says a program reaches, and its folder. A word that isn't known, or one said twice, makes it not a line;
/// so does a folder with `files`, which already holds it.
fn reach(word: &str) -> Option<(Vec<Reach>, Option<String>)> {
    if word == "-" {
        return Some((Vec::new(), None));
    }
    let mut reach = Vec::new();
    let mut folder = None;
    for name in word.split(',') {
        if let Some(named) = name.strip_prefix("folder:") {
            if folder.is_some() || !folder_name(named) {
                return None;
            }
            folder = Some(String::from(named));
            continue;
        }
        let one = match name {
            "files" => Reach::Files,
            "source" => Reach::Source,
            "assets" => Reach::Assets,
            "network" => Reach::Network,
            "datagram" => Reach::Datagram,
            "microphone" => Reach::Microphone,
            "gpu" => Reach::Gpu,
            "linux" => Reach::Linux,
            "audio" => Reach::Audio,
            "location" => Reach::Location,
            "camera" => Reach::Camera,
            "bluetooth" => Reach::Bluetooth,
            _ => return None,
        };
        if reach.contains(&one) {
            return None;
        }
        reach.push(one);
    }
    if folder.is_some() && reach.contains(&Reach::Files) {
        return None;
    }
    Some((reach, folder))
}

/// One reach word, as a program started from a shell names what it asks for.
pub fn reach_word(word: &str) -> Option<Reach> {
    reach(word).filter(|(reach, folder)| reach.len() == 1 && folder.is_none()).map(|(mut reach, _)| reach.remove(0))
}

/// What the user says to a program asking for a reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Deny,
    Once,
    Always,
}

pub const PERMISSION_WIDTH: u32 = 420;
pub const PERMISSION_HEIGHT: u32 = 120;

/// The question a program started from a shell puts to the user. No button is the default: Enter in a
/// window that just appeared must not grant anything. Escape and the close box refuse.
pub struct Permission {
    deny: oscar_ui::Id<oscar_ui::widgets::Button>,
    once: oscar_ui::Id<oscar_ui::widgets::Button>,
    always: oscar_ui::Id<oscar_ui::widgets::Button>,
}
impl Permission {
    /// `command` is what the program calls itself. None for a reach the user can't be asked about.
    pub fn build<B: Backend>(ui: &mut Ui<B>, reach: &Reach, command: &str) -> Option<Self> {
        use oscar_ui::widgets::{Button, Column, Label, Row};
        let message = match reach {
            Reach::Microphone => m::permission_microphone(command),
            Reach::Bluetooth => m::permission_bluetooth(command),
            _ => return None,
        };
        let root = ui.root();
        let page = ui.add(root, Column::new().padding(12).gap(12));
        ui.add(page, Label::new(message));
        let row = ui.add(page, Row::new().gap(8).at_end());
        let deny = ui.add(row, Button::new(m::dont_allow()).cancel());
        let once = ui.add(row, Button::new(m::allow_once()));
        let always = ui.add(row, Button::new(m::allow_always()));
        Some(Self { deny, once, always })
    }
    pub fn handle(&self, event: &Event) -> Option<Decision> {
        match *event {
            Event::Activated(id) if id == self.once => Some(Decision::Once),
            Event::Activated(id) if id == self.always => Some(Decision::Always),
            Event::Activated(id) if id == self.deny => Some(Decision::Deny),
            Event::CloseRequested => Some(Decision::Deny),
            _ => None,
        }
    }
}

/// One line of the list, or `None` if it isn't one. Blank lines and comments aren't.
pub fn app_line(line: &str) -> Option<AppLine> {
    let mut words = line.split_whitespace();
    let command = words.next().filter(|word| !word.starts_with('#'))?;
    let program = words.next().filter(|word| !word.contains('/'))?;
    let native = match words.next()? {
        "native" => true,
        "linux" => false,
        _ => return None,
    };
    let (width, height) = words.next()?.split_once('x')?;
    let size = (width.parse().ok()?, height.parse().ok()?);
    let (reach, folder) = reach(words.next()?)?;
    let name: Vec<&str> = words.collect();
    (!name.is_empty()).then(|| AppLine {
        command: String::from(command),
        program: String::from(program),
        native,
        size,
        reach,
        folder,
        name: name.join(" "),
    })
}

/// What's left to do after an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Stay,
    Dismiss,
    /// Start this program, by its position in the list given to `build`.
    Launch(usize),
}

/// The programs matching what's typed, in the user's language, best first: names starting with it, then containing
/// it. Nothing typed matches everything, in order.
pub fn matches(intl: &Intl, names: &[(String, &str)], query: &str) -> Vec<usize> {
    let fold = |text: &str| intl.lowercase(text);
    let query = fold(query.trim());
    let mut starts = Vec::new();
    let mut contains = Vec::new();
    for (index, (name, command)) in names.iter().enumerate() {
        let (name, command) = (fold(name), fold(command));
        if name.starts_with(&query) || command.starts_with(&query) {
            starts.push(index);
        } else if name.contains(&query) || command.contains(&query) {
            contains.push(index);
        }
    }
    starts.extend(contains);
    starts
}

struct Row {
    index: usize,
    layout: TextLayout,
}

/// The matching programs, one highlighted.
pub struct Results {
    rows: Vec<Row>,
    names: Vec<String>,
    highlighted: usize,
    row_height: u32,
    /// The least a row is high.
    min_row: u32,
    /// What's above the text in a row.
    pad: u32,
}
impl Results {
    fn new() -> Self {
        Self {
            rows: Vec::new(),
            names: Vec::new(),
            highlighted: 0,
            row_height: 20,
            min_row: 0,
            pad: ROW_PAD,
        }
    }
    fn show(&mut self, cx: &mut Cx, names: &[String], matching: &[usize]) {
        let size = cx.theme().text_size;
        self.rows.clear();
        self.names = names.into();
        for &index in matching {
            let (text, style) = cx.interface_text(size);
            let layout = text.layout(&names[index], &style, None);
            let text = cx.to_logical(layout.height());
            self.row_height = (text + ROW_PAD * 2).max(self.min_row);
            self.pad = (self.row_height - text) / 2;
            self.rows.push(Row { index, layout });
        }
        self.highlighted = 0;
    }
    fn step(&mut self, down: bool) {
        let count = self.rows.len();
        if count > 0 {
            self.highlighted = if down {
                (self.highlighted + 1) % count
            } else {
                (self.highlighted + count - 1) % count
            };
        }
    }
    fn chosen(&self) -> Option<usize> {
        self.rows.get(self.highlighted).map(|row| row.index)
    }
}
impl Widget for Results {
    fn measure(&mut self, _cx: &mut Cx, proposal: Proposal) -> Size {
        Size {
            width: proposal.width.unwrap_or(0),
            height: self.rows.len() as u32 * self.row_height,
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let width = cx.width();
        let (selection, selected_ink, ink) =
            (cx.theme().selection, cx.theme().selection_ink, cx.ink());
        for (at, row) in self.rows.iter().enumerate() {
            let y = at as i32 * self.row_height as i32;
            let lit = at == self.highlighted;
            if lit {
                cx.fill(Rect::new(0, y, width, self.row_height), selection);
            }
            cx.text(
                &row.layout,
                ROW_PAD as i32 * 2,
                y + self.pad as i32,
                if lit { selected_ink } else { ink },
            );
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        match *event {
            InputEvent::PointerMove { y, .. } => {
                let at = (y.max(0) as u32 / self.row_height.max(1)) as usize;
                if at < self.rows.len() && at != self.highlighted {
                    self.highlighted = at;
                    cx.repaint();
                }
                Handled::Yes
            }
            InputEvent::PointerUp { y, .. } => {
                let at = (y.max(0) as u32 / self.row_height.max(1)) as usize;
                if at < self.rows.len() {
                    self.highlighted = at;
                    let id = cx.id();
                    cx.emit(Event::Activated(id));
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn semantics(&self) -> Semantics {
        let mut name = String::new();
        for row in &self.rows {
            name.push_str(&self.names[row.index]);
            name.push(' ');
        }
        Semantics {
            role: Role::Menu,
            name: String::from(name.trim_end()),
            value: self
                .chosen()
                .map(|i| alloc::format!("{i}"))
                .unwrap_or_default(),
            ..Semantics::default()
        }
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        if *action == Action::Activate {
            let id = cx.id();
            cx.emit(Event::Activated(id));
        }
    }
}

/// The launcher's window.
pub struct Launcher {
    field: Id<TextArea>,
    results: Id<Results>,
    names: Vec<String>,
    commands: Vec<String>,
}
impl Launcher {
    pub fn build<B: Backend>(ui: &mut Ui<B>, programs: &[Program]) -> Self {
        let names: Vec<String> = programs.iter().map(|p| p.name.clone()).collect();
        let commands = programs.iter().map(|p| p.command.clone()).collect();
        let root = ui.root();
        let body = ui.add(root, Column::new().padding(8).gap(6));
        ui.set_flex(body, 1);
        let field = ui.add(
            body,
            TextArea::field()
                .input_options(oscar_ui::input::InputOptions {
                    action: oscar_ui::input::EnterAction::Search,
                    literal: true,
                    ..Default::default()
                })
                .label(m::search())
                .submit_on_enter()
                .max_bytes(128),
        );
        let results = ui.add(body, Results::new());
        ui.focus(field);
        let launcher = Self {
            field,
            results,
            names,
            commands,
        };
        launcher.refresh(ui);
        launcher
    }

    fn refresh<B: Backend>(&self, ui: &mut Ui<B>) {
        let query = ui.get(self.field).map(|f| f.text()).unwrap_or_default();
        let pairs: Vec<(String, &str)> = self
            .names
            .iter()
            .cloned()
            .zip(self.commands.iter().map(String::as_str))
            .collect();
        let matching = matches(ui.intl(), &pairs, &query);
        let names = &self.names;
        ui.update(self.results, |results, cx| {
            results.show(cx, names, &matching)
        });
    }

    fn chosen<B: Backend>(&self, ui: &Ui<B>) -> Outcome {
        match ui.get(self.results).and_then(|r| r.chosen()) {
            Some(index) => Outcome::Launch(index),
            None => Outcome::Stay,
        }
    }

    /// Makes the field and each row tall enough for a finger. For a session with no pointer but touch.
    pub fn finger_sized<B: Backend>(&self, ui: &mut Ui<B>) {
        ui.set_min_size(self.field, 0, TOUCH_ROW);
        ui.update(self.results, |results, _| results.min_row = TOUCH_ROW);
        self.refresh(ui);
    }

    /// Responds to one event from `Ui::wait`.
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> Outcome {
        match event {
            Event::Changed(id) if id == self.field => {
                self.refresh(ui);
                Outcome::Stay
            }
            Event::Submitted(id) if id == self.field => self.chosen(ui),
            Event::Activated(id) if id == self.results => self.chosen(ui),
            Event::UnhandledKey { key: Key::Down, .. } => {
                ui.update(self.results, |r, _| r.step(true));
                Outcome::Stay
            }
            Event::UnhandledKey { key: Key::Up, .. } => {
                ui.update(self.results, |r, _| r.step(false));
                Outcome::Stay
            }
            Event::UnhandledKey {
                key: Key::Escape, ..
            } => Outcome::Dismiss,
            // Clicking on another window, or closing this one, is the same as Escape.
            Event::WindowFocus(false) | Event::CloseRequested => Outcome::Dismiss,
            _ => Outcome::Stay,
        }
    }
}

/// What a launcher pack holds (desktop/tools/desktop_graph.py `pack`): many files as one boot module, so the launcher's
/// bootstrap message carries one handle for all of the image's programs, or all of its fonts. `DROSSPK1`, a u32 count,
/// then for each file a u32 name length, the name, and its u64 offset and size in the pack; little-endian. None if
/// the bytes are not a whole, well-formed pack.
pub fn unpack(bytes: &[u8]) -> Option<Vec<(&str, &[u8])>> {
    let u32_at = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    let u64_at = |at: usize| bytes.get(at..at + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()) as usize);
    if bytes.get(..8)? != b"DROSSPK1" {
        return None;
    }
    let count = u32_at(8)?;
    let mut at = 12;
    let mut files = Vec::new();
    for _ in 0..count.min(4096) {
        let length = u32_at(at)?;
        let name = core::str::from_utf8(bytes.get(at + 4..at + 4 + length)?).ok()?;
        let (offset, size) = (u64_at(at + 4 + length)?, u64_at(at + 12 + length)?);
        files.push((name, bytes.get(offset..offset.checked_add(size)?)?));
        at += 20 + length;
    }
    (files.len() == count).then_some(files)
}

#[cfg(test)]
mod pack_tests {
    use super::unpack;
    use alloc::vec::Vec;

    fn pack(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut header = Vec::from(&b"DROSSPK1"[..]);
        header.extend_from_slice(&(files.len() as u32).to_le_bytes());
        let table: usize = files.iter().map(|(name, _)| 20 + name.len()).sum();
        let mut offset = 12 + table;
        let mut data = Vec::new();
        for (name, bytes) in files {
            header.extend_from_slice(&(name.len() as u32).to_le_bytes());
            header.extend_from_slice(name.as_bytes());
            header.extend_from_slice(&(offset as u64).to_le_bytes());
            header.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
            offset += bytes.len();
            data.extend_from_slice(bytes);
        }
        header.extend_from_slice(&data);
        header
    }

    #[test]
    fn files_come_back_by_name_and_bad_packs_are_refused() {
        let bytes = pack(&[("oscar-notepad", b"\x7fELF one"), ("NotoSans-Regular.ttf", b"font")]);
        assert_eq!(unpack(&bytes), Some(alloc::vec![("oscar-notepad", &b"\x7fELF one"[..]), ("NotoSans-Regular.ttf", &b"font"[..])]));
        assert_eq!(unpack(&bytes[..bytes.len() - 1]), None);
        assert_eq!(unpack(b"DROSSPK0\0\0\0\0"), None);
        assert_eq!(unpack(&pack(&[])), Some(Vec::new()));
    }
}
