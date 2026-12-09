//! What the formatting, clipboard and undo tests share: the window, driven as a user would.
#![allow(dead_code)]
use oscar_intl::Intl;
use oscar_scrawl::{HEIGHT, Request, Scrawl, WIDTH, spell::Dictionary};
use oscar_text::TextSystem;
use oscar_ui::{Event, FileEntry, Headless, Input, Key, Mods, Role, Scale, Ui, UiOptions};
use std::{collections::BTreeMap, fs, path::Path};

pub const FONTS: &[&str] = &[
    "NotoSans-Regular.ttf",
    "NotoSansMono-Regular.ttf",
    "texgyretermes-regular.otf",
    "texgyretermes-bold.otf",
    "texgyretermes-italic.otf",
    "texgyretermes-bolditalic.otf",
    "texgyreheros-regular.otf",
    "texgyreheros-bold.otf",
    "texgyreheros-italic.otf",
    "texgyreheros-bolditalic.otf",
    "IBMPlexMono-Regular.ttf",
    "IBMPlexMono-Bold.ttf",
    "IBMPlexMono-Italic.ttf",
    "IBMPlexMono-BoldItalic.ttf",
];

pub fn desktop() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()
}
pub fn leak(path: &Path) -> &'static [u8] {
    Box::leak(fs::read(path).unwrap().into_boxed_slice())
}

pub struct World {
    pub ui: Ui<Headless>,
    pub app: Scrawl,
    /// The Tools menu's window.
    pub tool: Option<Ui<Headless>>,
    pub disk: BTreeMap<String, Vec<u8>>,
}

pub fn text_system() -> TextSystem {
    let mut text = TextSystem::new(4 << 20);
    for font in FONTS {
        assert!(!text.register(leak(&desktop().join("fonts").join(font))).is_empty(), "{font}");
    }
    text
}

pub fn dictionary() -> Dictionary {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/en-words.txt");
    Dictionary::new(leak(&path))
}

pub fn press_named(window: &mut Ui<Headless>, name: &str) {
    let button = window.find(Role::Button, name).unwrap_or_else(|| panic!("no {name}"));
    let (x, y) = (button.rect.x + 4, button.rect.y + 4);
    window.input(Input::Pointer { x, y, down: true });
    window.input(Input::Pointer { x, y, down: false });
}

impl World {
    pub fn new() -> Self {
        Self::at(Scale::ONE)
    }
    /// With a system clipboard, as on Windows or a desktop with other programs.
    pub fn with_clipboard() -> Self {
        let options = UiOptions { width: WIDTH, height: HEIGHT, scale: Scale::ONE, text: text_system(), intl: Intl::new(&["en"]) };
        let mut backend = Headless::default();
        backend.system_clipboard = Some(String::new());
        let mut ui = Ui::open(backend, options).unwrap();
        let app = Scrawl::build(&mut ui, dictionary());
        let mut world = Self { ui, app, tool: None, disk: BTreeMap::new() };
        world.settle();
        world
    }
    /// What another program copied.
    pub fn copied_elsewhere(&mut self, text: &str) {
        self.ui.backend_mut().system_clipboard = Some(text.into());
    }
    pub fn clipboard(&mut self) -> String {
        self.ui.backend().system_clipboard.clone().unwrap_or_default()
    }
    /// The window at this scale, its logical size the same as at any other.
    pub fn at(scale: Scale) -> Self {
        let options = UiOptions {
            width: scale.size(WIDTH),
            height: scale.size(HEIGHT),
            scale,
            text: text_system(),
            intl: Intl::new(&["en"]),
        };
        let mut ui = Ui::open(Headless::default(), options).unwrap();
        let app = Scrawl::build(&mut ui, dictionary());
        let mut world = Self {
            ui,
            app,
            tool: None,
            disk: BTreeMap::new(),
        };
        world.settle();
        world
    }
    /// Runs until nothing is left to do, serving what the app asks of the disk.
    pub fn settle(&mut self) {
        loop {
            let now = self.ui.backend().clock;
            let mut any = false;
            loop {
                match self.ui.wait(now).unwrap() {
                    Event::Timeout => break,
                    event => {
                        any = true;
                        self.app.handle(&mut self.ui, event);
                    }
                }
            }
            if let Some(window) = &mut self.tool {
                window.backend_mut().clock = now;
                self.app.sync_tool(&self.ui, window);
                loop {
                    let event = window.wait(now).unwrap();
                    any |= event != Event::Timeout;
                    self.app.handle_tool(&mut self.ui, window, event);
                    if event == Event::Timeout || !self.app.tool_open() {
                        break;
                    }
                }
            }
            if !self.app.tool_open() {
                self.tool = None;
            }
            let requests = self.app.take_requests();
            any |= !requests.is_empty();
            for request in requests {
                self.serve(request);
            }
            if !any {
                return;
            }
        }
    }
    pub fn serve(&mut self, request: Request) {
        match request {
            Request::OpenTool(tool) => {
                self.tool = self.app.open_tool(&mut self.ui, tool);
            }
            Request::ListFiles(folder) => {
                let prefix = if folder.is_empty() { String::new() } else { format!("{folder}/") };
                let mut found = BTreeMap::new();
                for path in self.disk.keys() {
                    if let Some(below) = path.strip_prefix(&prefix) {
                        match below.split_once('/') {
                            Some((directory, _)) => found.insert(directory.to_string(), true),
                            None => found.insert(below.to_string(), false),
                        };
                    }
                }
                let entries = found.into_iter().map(|(name, is_directory)| FileEntry { name, is_directory }).collect();
                let window = self.tool.as_mut().unwrap();
                self.app.files_listed(window, &folder, entries);
            }
            Request::Open(path) => match self.disk.get(&path).cloned() {
                Some(bytes) => {
                    let text = String::from_utf8(bytes).unwrap();
                    let autosave = self
                        .disk
                        .get(&oscar_scrawl::autosave_path(Some(&path)))
                        .map(|b| String::from_utf8(b.clone()).unwrap());
                    self.app.opened(&mut self.ui, &path, &text, autosave);
                }
                None => self.app.open_failed(&mut self.ui, &path, &oscar_scrawl::Failure::Other("no".into())),
            },
            Request::Save { path, text, backup } => {
                if let Some((backup, previous)) = backup {
                    self.disk.insert(backup, previous.into_bytes());
                }
                self.disk.insert(path.clone(), text.clone().into_bytes());
                self.app.saved(&mut self.ui, &path, &text);
            }
            Request::Autosave { path, text } => {
                self.disk.insert(path, text.into_bytes());
            }
            Request::DropAutosave(path) => {
                self.disk.remove(&path);
            }
            Request::ReadPicture(path) => {
                let bytes = self.disk.get(&path).cloned();
                self.app.picture_read(&mut self.ui, &path, bytes.as_deref());
            }
            Request::CopyPicture { from, to } => match self.disk.get(&from).cloned() {
                Some(bytes) => {
                    self.disk.insert(to.clone(), bytes);
                    self.app.picture_copied(&mut self.ui, Some(&to), &from);
                }
                None => self.app.picture_copied(&mut self.ui, None, &from),
            },
            Request::SaveWords(text) => {
                self.disk.insert(oscar_scrawl::WORDS_FILE.into(), text.into_bytes());
            }
            Request::ReadNotes(path) => {
                let text = self.disk.get(&path).cloned().map(|bytes| String::from_utf8(bytes).unwrap());
                self.app.notes_read(&mut self.ui, &path, text);
            }
            Request::ResearchContext { .. } => {},
            Request::SaveNotes { path, text } => {
                self.disk.insert(path, text.into_bytes());
            }
        }
    }
    pub fn type_text(&mut self, text: &str) {
        for line in text.split_inclusive('\n') {
            for c in line.trim_end_matches('\n').chars() {
                self.ui.type_text(c.encode_utf8(&mut [0; 4]));
                self.settle();
            }
            if line.ends_with('\n') {
                self.ui.input(Input::press(Key::Enter, Mods::default()));
                self.settle();
            }
        }
    }
    pub fn press(&mut self, key: Key, mods: u8) {
        self.ui.input(Input::press(key, Mods(mods)));
        self.settle();
    }
    pub fn shortcut(&mut self, c: char) {
        self.press(Key::Character(c), Mods::SUPER);
    }
    pub fn click(&mut self, x: i32, y: i32) {
        self.ui.input(Input::Pointer { x, y, down: true });
        self.ui.input(Input::Pointer { x, y, down: false });
        self.settle();
    }
    pub fn click_named(&mut self, role: Role, name: &str) {
        let info = self
            .ui
            .describe()
            .into_iter()
            .find(|i| i.role == role && i.name == name && i.rect.w != 0)
            .unwrap_or_else(|| panic!("no {name}"));
        self.click(info.rect.x + info.rect.w as i32 / 2, info.rect.y + info.rect.h as i32 / 2);
    }
    /// Clicks a button of the alert open over the page.
    pub fn answer(&mut self, name: &str) {
        let alert = self.ui.dialog_window().expect("an alert");
        press_named(alert, name);
        self.settle();
    }
    /// Clicks a button of the alert open over the tool's window.
    pub fn answer_in_tool(&mut self, name: &str) {
        let alert = self.tool().dialog_window().expect("an alert");
        press_named(alert, name);
        self.settle();
    }
    pub fn has(&mut self, role: Role, name: &str) -> bool {
        self.ui.find(role, name).is_some_and(|i| i.rect.w != 0)
    }
    pub fn status(&mut self) -> String {
        self.ui.summary()
    }
    pub fn after(&mut self, nanos: u64) {
        self.ui.backend_mut().clock += nanos;
        let deadline = self.app.deadline();
        if deadline != u64::MAX && self.ui.backend().clock >= deadline {
            self.app.handle(&mut self.ui, Event::Timeout);
        }
        self.settle();
    }
    pub fn screenshot(&mut self, name: &str) {
        self.ui.frame().unwrap();
        let _ = name;
    }
    /// Takes up the Tools menu by its access letter, and then the item by its own.
    pub fn tool_menu(&mut self, letter: char) {
        self.ui.input(Input::press(Key::Character('t'), Mods(Mods::ALT)));
        self.settle();
        self.press(Key::Character(letter), 0);
    }
    pub fn tool(&mut self) -> &mut Ui<Headless> {
        self.tool.as_mut().expect("a tool window")
    }
    /// Clicks a button in the tool's window.
    pub fn press_in_tool(&mut self, name: &str) {
        let tool = self.tool();
        let button = tool.find(Role::Button, name).unwrap();
        let (x, y) = (button.rect.x + 4, button.rect.y + 4);
        tool.input(Input::Pointer { x, y, down: true });
        tool.input(Input::Pointer { x, y, down: false });
        self.settle();
    }
    pub fn type_in_tool(&mut self, text: &str) {
        for line in text.split_inclusive('\n') {
            for c in line.trim_end_matches('\n').chars() {
                self.tool().type_text(c.encode_utf8(&mut [0; 4]));
                self.settle();
            }
            if line.ends_with('\n') {
                self.tool().input(Input::press(Key::Enter, Mods::default()));
                self.settle();
            }
        }
    }
    pub fn tool_file_name(&mut self) -> String {
        self.tool().find(Role::TextField, "File name:").unwrap().value
    }
    pub fn tool_field(&mut self) -> String {
        self.tool().find(Role::TextField, "Replace with:").unwrap().value
    }
    pub fn open(&mut self, path: &str, text: &str) {
        self.disk.insert(path.into(), text.as_bytes().to_vec());
        self.serve(Request::Open(path.into()));
        self.settle();
    }
}

pub const LETTER: &str = "---\nfont: TeX Gyre Termes 12\n---\n\n# Spring plans\n\nDear Jean,\n\nI hope this note finds you well. I am writing to share our **spring plans** and to see if you can recieve the materials next week. We will be planting the *new* varieties in early April, and I would like your [input]{.underline} on the schedule.\n\n[The garden is ready at last.]{font=\"TeX Gyre Heros\" size=14}\n\nHere are the next steps:\n\n- Review the seed order and confirm quantities.\n- Arrange for delivery by March 28.\n- Let me know if we should add compost.\n\nI look forward to your thoughts. We can meet in person[^1] if that is easier.\n\n::: {align=right}\nBest regards,\\\nOscar\n:::\n\n[^1]: At the campus office.\n";
pub fn selection(world: &World) -> (oscar_ui::widgets::Place, oscar_ui::widgets::Place) {
    world.app.page_selection_for_tests(&world.ui)
}
pub fn place(block: usize, byte: usize) -> oscar_ui::widgets::Place {
    oscar_ui::widgets::Place { block, byte }
}

use oscar_scrawl::doc::parse;

/// What the page shows, run by run, with the style that matters here.
pub fn runs(world: &World) -> String {
    let doc = parse(world.app.text());
    let mut out = Vec::new();
    for b in &doc.blocks {
        let mut parts = Vec::new();
        for r in &b.runs {
            let s = &r.style;
            let mut tags = String::new();
            if s.bold { tags.push('B') }
            if s.italic { tags.push('I') }
            if s.underline { tags.push('U') }
            if s.strike { tags.push('S') }
            if s.code { tags.push('C') }
            if let Some(f) = &s.font { tags.push_str(&format!("f={f}")) }
            if let Some(z) = s.size { tags.push_str(&format!("z={z}")) }
            parts.push(format!("{:?}{}", r.text, if tags.is_empty() { String::new() } else { format!("[{tags}]") }));
        }
        out.push(format!("{:?}:{}", b.kind, parts.join("+")));
    }
    out.join(" | ")
}
pub fn on(world: &mut World, name: &str) -> bool {
    world.ui.find(Role::Button, name).unwrap().value == "on"
}
pub fn chosen(world: &mut World, name: &str) -> String {
    world.ui.find(Role::Select, name).unwrap().value
}
pub fn page(world: &mut World) -> String {
    world.ui.find(Role::TextField, "Page").unwrap().value
}
pub fn choose(world: &mut World, name: &str, index: usize) {
    let id = world.ui.find(Role::Select, name).unwrap().id;
    world.ui.invoke(id, oscar_ui::Action::Choose(index));
    world.settle();
}
pub fn dump(world: &mut World, what: &str) {
    let sel = selection(world);
    let (b, i, u) = (on(world, "Bold"), on(world, "Italic"), on(world, "Underline"));
    let (font, size) = (chosen(world, "Font"), chosen(world, "Size"));
    println!("{what}\n   src={:?}\n   runs={}\n   sel={:?} B={b} I={i} U={u} font={font} size={size}", world.app.text(), runs(world), sel);
}


pub fn menu(world: &mut World, menu: char, item: char) {
    world.ui.input(Input::press(Key::Character(menu), Mods(Mods::ALT)));
    world.settle();
    world.press(Key::Character(item), 0);
}
