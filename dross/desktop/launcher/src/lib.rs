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

pub use dross_rt::shell_grant::{Origin, OriginKind};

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

/// An entry in the open launcher. Keep this list for the lifetime of its window so a
/// displayed row always dispatches the same action, including when the catalog has hidden test apps.
#[derive(Debug, PartialEq)]
pub enum MenuAction<T> {
    App(T),
    Restart,
    ShutDown,
}

pub fn menu_actions<T>(visible_apps: impl Iterator<Item = T>, power: bool) -> Vec<MenuAction<T>> {
    let mut entries: Vec<_> = visible_apps.map(MenuAction::App).collect();
    if power {
        entries.extend([MenuAction::Restart, MenuAction::ShutDown]);
    }
    entries
}

/// Something a program reaches through the service broker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Files,
    /// The directory code is in, by the name `files`: what a code editor reaches rather than people's documents.
    Source,
    Network,
    /// Microphone capture, passed as `microphone`. Nothing has it unless its line says so.
    Microphone,
    /// A fresh restricted renderer connection, passed as `gpu`.
    Gpu,
    /// It may start Linux programs of its own, through a helper the launcher gives it.
    Linux,
    /// Its own view of the playback service, as `audio-view`: the broker's, so it outlives the launcher and the
    /// service's restarts; the program opens its streams through it (audiod::playback).
    Audio,
    /// The location service's control, as `location`: start, stop and state of the receiver, never a position.
    Location,
    /// It may turn the camera on and see its frames, through a connection passed as `camera`.
    Camera,
    /// The Bluetooth service's control, as `bluetooth`: power, and a search whose devices it shows only on screen.
    Bluetooth,
    /// The Wi-Fi service's control, as `wifi`: the radio, the networks in range and saved, joining one.
    Wifi,
    /// The desktop's settings (settingsd), as `settings`: read and change them, and the permission lines.
    Settings,
    /// The shared read-only files (oscar-resourced), as `resources`: the fonts, the CA roots, Scrawl's word list.
    Resources,
    /// It may ask the user for one file to open or save, as `picker` (oscar_file_chooser): the launcher shows the
    /// user's files and gives it only the file chosen.
    Picker,
    /// A test program (the catalog's [tests], tools/ship.py --test): `open` starts it, and it isn't in the list the
    /// user sees.
    Test,
}

/// A line of the list of programs on the disk: `COMMAND PROGRAM native|linux WIDTHxHEIGHT REACH NAME...`, where `REACH` is
/// `files`, `source`, `assets`, `network`, `datagram`, `gpu`, `linux`, `audio`, `microphone`, `location`, `camera`, `bluetooth`,
/// `wifi`, `settings`, `resources`, `picker`, `test`, `folder:NAME`, any together, or `-` for nothing. `folder:NAME` is one folder at the root of the user's files, made if missing,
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
            "network" => Reach::Network,
            "microphone" => Reach::Microphone,
            "gpu" => Reach::Gpu,
            "linux" => Reach::Linux,
            "audio" => Reach::Audio,
            "location" => Reach::Location,
            "camera" => Reach::Camera,
            "bluetooth" => Reach::Bluetooth,
            "wifi" => Reach::Wifi,
            "settings" => Reach::Settings,
            "resources" => Reach::Resources,
            "picker" => Reach::Picker,
            "test" => Reach::Test,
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
pub const PERMISSION_HEIGHT: u32 = 200;

/// The question a program started from a shell puts to the user: what it may do, where it came from, and Allow Once,
/// the default, first. Always Allow is a button of its own; Escape and the close box refuse.
pub struct Permission {
    deny: oscar_ui::Id<oscar_ui::widgets::Button>,
    once: oscar_ui::Id<oscar_ui::widgets::Button>,
    always: oscar_ui::Id<oscar_ui::widgets::Button>,
}
impl Permission {
    /// `command` is what the program calls itself, and `origin` where unixd says it came from (`shell_grant::Origin`).
    /// None for a reach the user can't be asked about.
    pub fn build<B: Backend>(ui: &mut Ui<B>, reach: &Reach, command: &str, origin: Option<&Origin>) -> Option<Self> {
        use oscar_ui::widgets::{Button, Column, Label, Row};
        let message = match reach {
            Reach::Microphone => m::permission_microphone(command),
            Reach::Bluetooth => m::permission_bluetooth(command),
            Reach::Settings => m::permission_settings(command),
            Reach::Wifi => m::permission_wifi(command),
            _ => return None,
        };
        let root = ui.root();
        let page = ui.add(root, Column::new().padding(12).gap(12));
        ui.add(page, Label::new(message));
        if let Some(origin) = origin {
            ui.add(page, Label::new(started(origin)));
        }
        ui.add(page, Label::new(m::always_until_removed()));
        let row = ui.add(page, Row::new().gap(8).at_end());
        let once = ui.add(row, Button::new(m::allow_once()).default());
        let always = ui.add(row, Button::new(m::allow_always()));
        let deny = ui.add(row, Button::new(m::dont_allow()).cancel());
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

/// What the power dialog offers, in its order: Shut Down first, the default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerChoice {
    ShutDown,
    Restart,
    Cancel,
}
impl PowerChoice {
    pub const ALL: [Self; 3] = [Self::ShutDown, Self::Restart, Self::Cancel];
    /// What the launcher sends powerd on `power-menu` for it: the menu's own `poff` and `rest`, or `cncl`
    /// (powerd::platform::CANCELLED).
    pub const fn request(self) -> &'static [u8; 4] {
        match self {
            Self::ShutDown => b"poff",
            Self::Restart => b"rest",
            Self::Cancel => b"cncl",
        }
    }
}

/// The button after (or before) `at` of `count`, going round at either end: the dialog's arrow keys.
pub const fn power_step(at: usize, count: usize, forward: bool) -> usize {
    if count == 0 {
        0
    } else if forward {
        (at + 1) % count
    } else {
        (at + count - 1) % count
    }
}

pub const POWER_WIDTH: u32 = 420;
pub const POWER_HEIGHT: u32 = 172;
/// With buttons a finger can take (`PowerDialog::finger_sized`), and room for the question on two lines.
pub const POWER_TOUCH_HEIGHT: u32 = 208;
/// The power symbol's side, in logical pixels.
const POWER_ICON: u32 = 40;

/// The power symbol, in the title's charcoal on an amber disc: the system's own mark, which no program's window has.
struct PowerIcon;
impl PowerIcon {
    /// Coverage of one physical pixel of a `side`-pixel icon, 0 to 16, from a 4 by 4 grid of samples.
    fn coverage(side: i64, x: i64, y: i64) -> (u8, u8) {
        // In quarter pixels from the middle.
        let (mut disc, mut mark) = (0u8, 0u8);
        let half = side * 2;
        let r = |f: i64| side * 4 * f / 100;
        let (disc_r, ring_out, ring_in, bar) = (half, r(33), r(23), r(5));
        for sy in 0..4 {
            for sx in 0..4 {
                let dx = (x * 4 + sx) * 2 + 1 - half * 2;
                let dy = (y * 4 + sy) * 2 + 1 - half * 2;
                let (dx, dy) = (dx / 2, dy / 2);
                let d2 = dx * dx + dy * dy;
                if d2 <= disc_r * disc_r {
                    disc += 1;
                }
                // The ring, open at the top where the bar stands, and the bar from above the middle to past the ring.
                let ring = d2 <= ring_out * ring_out && d2 >= ring_in * ring_in && !(dy < 0 && dx.abs() < bar * 2 + bar / 2);
                let stem = dx.abs() <= bar && dy <= 0 && dy >= -r(38);
                if ring || stem {
                    mark += 1;
                }
            }
        }
        (disc, mark)
    }
}
impl Widget for PowerIcon {
    fn measure(&mut self, _cx: &mut Cx, _proposal: Proposal) -> Size {
        Size { width: POWER_ICON, height: POWER_ICON }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let side = (POWER_ICON * cx.scale()) as usize;
        let mut disc = Vec::with_capacity(side * side);
        let mut mark = Vec::with_capacity(side * side);
        for y in 0..side {
            for x in 0..side {
                let (d, m) = Self::coverage(side as i64, x as i64, y as i64);
                disc.push((d as u32 * 255 / 16) as u8);
                mark.push((m as u32 * 255 / 16) as u8);
            }
        }
        let (accent, title) = (cx.theme().accent, cx.theme().title);
        cx.mask(0, 0, side as u32, side as u32, &disc, accent);
        cx.mask(0, 0, side as u32, side as u32, &mark, title);
    }
    fn semantics(&self) -> Semantics {
        Semantics { role: Role::Image, ..Semantics::default() }
    }
}

/// A band of the theme's accent colour under the banner.
struct Rule;
impl Widget for Rule {
    fn measure(&mut self, _cx: &mut Cx, proposal: Proposal) -> Size {
        Size { width: proposal.width.unwrap_or(0), height: 3 }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (width, height, accent) = (cx.width(), cx.height(), cx.theme().accent);
        cx.fill(Rect::new(0, 0, width, height), accent);
    }
}

/// The power button's dialog: the system asking, in a window of its own over everything (the window server's system
/// connection), what the computer should do. A charcoal banner with the system's name and an amber rule, the power
/// symbol and the question, then Shut Down (the default, with focus), Restart and Cancel. Arrow keys and Tab move
/// between them, Enter chooses, Escape and the close box cancel.
pub struct PowerDialog {
    buttons: [Id<oscar_ui::widgets::Button>; 3],
}
impl PowerDialog {
    pub fn build<B: Backend>(ui: &mut Ui<B>) -> Self {
        use oscar_ui::widgets::{Align, Button, Label, Row};
        let theme = *ui.theme();
        let root = ui.root();
        let page = ui.add(root, Column::new().gap(0));
        ui.set_flex(page, 1);
        let banner = ui.add(page, Row::new().padding(12).background(theme.title));
        ui.add(banner, Label::new(m::power_banner()).size(22).color(theme.paper));
        ui.add(page, Rule);
        let body = ui.add(page, Column::new().padding(16).gap(16));
        ui.set_flex(body, 1);
        let ask = ui.add(body, Row::new().gap(14).align(Align::Center));
        ui.add(ask, PowerIcon);
        // It takes what's left beside the symbol and wraps there, as on a phone's narrow window.
        let question = ui.add(ask, Label::new(m::power_question()));
        ui.set_flex(question, 1);
        let row = ui.add(body, Row::new().gap(8).at_end());
        let shut_down = ui.add(row, Button::new(m::shut_down()).default());
        let restart = ui.add(row, Button::new(m::restart()));
        let cancel = ui.add(row, Button::new(m::power_cancel()).cancel());
        ui.focus(shut_down);
        Self { buttons: [shut_down, restart, cancel] }
    }
    /// Makes the buttons tall enough for a finger, for a session with touch and no pointer.
    pub fn finger_sized<B: Backend>(&self, ui: &mut Ui<B>) {
        for button in self.buttons {
            ui.set_min_size(button, 0, TOUCH_ROW);
        }
    }
    /// The button with focus, by its place.
    pub fn focused<B: Backend>(&self, ui: &Ui<B>) -> Option<PowerChoice> {
        self.buttons.iter().position(|&b| ui.focus_within(b)).map(|at| PowerChoice::ALL[at])
    }
    /// Responds to one event from `Ui::wait`: the choice, once one is made.
    pub fn handle<B: Backend>(&self, ui: &mut Ui<B>, event: &Event) -> Option<PowerChoice> {
        match *event {
            Event::Activated(id) => self.buttons.iter().position(|&b| id == b).map(|at| PowerChoice::ALL[at]),
            Event::CloseRequested => Some(PowerChoice::Cancel),
            Event::UnhandledKey { key: key @ (Key::Left | Key::Right | Key::Up | Key::Down), .. } => {
                let at = self.buttons.iter().position(|&b| ui.focus_within(b)).unwrap_or(0);
                // Left and Right go with reading direction.
                let rtl = ui.intl().direction() == oscar_intl::Dir::Rtl;
                let forward = match key {
                    Key::Down => true,
                    Key::Up => false,
                    Key::Right => !rtl,
                    _ => rtl,
                };
                ui.focus(self.buttons[power_step(at, self.buttons.len(), forward)]);
                None
            }
            _ => None,
        }
    }
}

/// Where a program came from, as the prompt says it: its name and its parents' (`wifi ← sh ← dropbear`) and how it
/// was started.
pub fn started(origin: &Origin) -> oscar_intl::Msg {
    let chain = origin.chain.join(" \u{2190} ");
    match (origin.kind, origin.address.as_deref()) {
        (OriginKind::Ssh, Some(address)) => m::started_ssh(address, &chain),
        (OriginKind::Terminal, _) => m::started_terminal(&chain),
        _ => m::started_other(&chain),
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
    Pin(usize),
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
    pin_limit:usize,
    pin:Option<usize>,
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
            pin_limit:0,
            pin:None,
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
            InputEvent::SecondaryPress { x,y } => {
                let index=(y.max(0) as u32/self.row_height.max(1)) as usize;
                if let Some(row)=self.rows.get(index).filter(|r|r.index<self.pin_limit){
                    self.pin=Some(row.index);
                    self.highlighted=index;
                    cx.repaint();
                    use oscar_ui::widgets::{MenuEntry,MenuItem,open_context_menu};
                    open_context_menu(cx,alloc::vec![MenuEntry::Item(MenuItem::new(m::add_desktop(),1))],x,y,false);
                }
                Handled::Yes
            }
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
    query_only: core::ops::Range<usize>,
    power: Option<(Id<oscar_ui::widgets::Row>, [(Id<oscar_ui::widgets::Button>, usize); 2])>,
}
impl Launcher {
    pub fn build<B: Backend>(ui: &mut Ui<B>, programs: &[Program]) -> Self {
        Self::build_menu(ui, programs, None)
    }
    /// Power choices stay visible on opening the launcher and remain available by name in search.
    pub fn build_menu<B: Backend>(ui: &mut Ui<B>, programs: &[Program], power_indices: Option<[usize; 2]>) -> Self {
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
        let power = power_indices.map(|[restart, off]| {
            use oscar_ui::widgets::{Button, Row};
            let row = ui.add(body, Row::new().gap(8));
            let buttons = [(ui.add(row, Button::new(m::restart())), restart), (ui.add(row, Button::new(m::shut_down())), off)];
            (row, buttons)
        });
        let results = ui.add(body, Results::new());
        ui.focus(field);
        let launcher = Self {
            field,
            results,
            names,
            commands,
            query_only: 0..0,
            power,
        };
        launcher.refresh(ui);
        launcher
    }

    pub fn search_options<B: Backend>(&mut self, ui: &mut Ui<B>, query_only: core::ops::Range<usize>, pin_limit: usize) {
        self.query_only = query_only;
        ui.update(self.results, |r, _| r.pin_limit = pin_limit);
        self.refresh(ui);
    }
    fn refresh<B: Backend>(&self, ui: &mut Ui<B>) {
        let query = ui.get(self.field).map(|f| f.text()).unwrap_or_default();
        let pairs: Vec<(String, &str)> = self
            .names
            .iter()
            .cloned()
            .zip(self.commands.iter().map(String::as_str))
            .collect();
        let mut matching = matches(ui.intl(), &pairs, &query);
        if let Some((row, buttons)) = &self.power {
            let browsing = query.trim().is_empty();
            ui.set_visible(*row, browsing);
            if browsing { matching.retain(|index| !buttons.iter().any(|(_, i)| i == index)); }
        }
        if query.trim().is_empty() { matching.retain(|index| !self.query_only.contains(index)); }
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
        if let Some((_, buttons)) = &self.power {
            for (button, _) in buttons { ui.set_min_size(*button, 0, TOUCH_ROW); }
        }
        ui.update(self.results, |results, _| results.min_row = TOUCH_ROW);
        self.refresh(ui);
    }

    /// Responds to one event from `Ui::wait`.
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> Outcome {
        match event {
            Event::Command(1) => ui.update(self.results, |r, _| r.pin.take()).flatten().map_or(Outcome::Stay, Outcome::Pin),
            Event::Changed(id) if id == self.field => {
                self.refresh(ui);
                Outcome::Stay
            }
            Event::Submitted(id) if id == self.field => self.chosen(ui),
            Event::Activated(id) if id == self.results => self.chosen(ui),
            Event::Activated(id) => self.power.as_ref()
                .and_then(|(_, buttons)| buttons.iter().find(|(button, _)| id == *button))
                .map_or(Outcome::Stay, |(_, index)| Outcome::Launch(*index)),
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

