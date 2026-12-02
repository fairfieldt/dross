//! A window with a pretend disk, driven as a user would.
#![allow(dead_code)]
use oscar_intl::Intl;
use oscar_six::{Failure, HEIGHT, Request, Six, WIDTH};
use oscar_text::TextSystem;
use oscar_ui::{Event, FileEntry, Headless, Input, Key, KeyState, Mods, Relation, Role, Scale, Ui, UiOptions};
use std::{collections::BTreeMap, fs, path::Path};

const FONTS: &[&str] = &[
    "fonts/NotoSans-Regular.ttf",
    "fonts/NotoSansMono-Regular.ttf",
    "fonts/NotoSansArabic-Regular.ttf",
    "fonts/NotoSansHebrew-Regular.ttf",
    "fonts/NotoSansDevanagari-Regular.ttf",
    "fonts/NotoSansThai-Regular.ttf",
    "fonts/cjk/NotoSansCJKjp-Regular.otf",
];

fn desktop() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()
}

pub fn text_system() -> TextSystem {
    let mut text = TextSystem::new(4 << 20);
    for font in FONTS {
        let bytes = fs::read(desktop().join(font)).unwrap_or_else(|_| panic!("{font} is missing; run fonts/fetch.sh"));
        let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
        assert!(!text.register(leaked).is_empty(), "{font}");
    }
    text
}

pub struct World {
    pub ui: Ui<Headless>,
    pub app: Six,
    /// The file dialog's window.
    pub dialog: Option<Ui<Headless>>,
    pub disk: BTreeMap<String, Vec<u8>>,
    /// Paths that are directories.
    pub folders: Vec<String>,
    /// What's been asked of the helper that runs Linux programs.
    pub asked: Vec<six_run::Ask>,
}

impl World {
    pub fn new() -> Self {
        Self::sized(WIDTH, HEIGHT, "en")
    }

    pub fn sized(width: u32, height: u32, language: &str) -> Self {
        let options = UiOptions { width, height, scale: Scale::ONE, text: text_system(), intl: Intl::new(&[language]) };
        let mut ui = Ui::open(Headless::default(), options).unwrap();
        let app = Six::build(&mut ui, width, height);
        let mut world = Self { ui, app, dialog: None, disk: BTreeMap::new(), folders: Vec::new(), asked: Vec::new() };
        world.settle();
        world
    }

    /// Runs until nothing is left to do, serving what the app asks of the disk.
    pub fn settle(&mut self) {
        for _ in 0..64 {
            let mut busy = false;
            loop {
                let now = self.ui.backend().clock;
                let event = self.ui.wait(now).unwrap();
                if event == Event::Timeout {
                    break;
                }
                busy = true;
                self.app.handle(&mut self.ui, event);
            }
            if let Some(window) = &mut self.dialog {
                loop {
                    let now = window.backend().clock;
                    let event = window.wait(now).unwrap();
                    if event == Event::Timeout {
                        break;
                    }
                    busy = true;
                    self.app.dialog_event(window, event);
                }
            }
            busy |= self.serve();
            if !busy {
                break;
            }
        }
        self.ui.frame().unwrap();
    }

    fn serve(&mut self) -> bool {
        let requests = self.app.take_requests();
        let any = !requests.is_empty();
        for request in requests {
            match request {
                Request::Read { buffer, path } => {
                    // A file that isn't there is a new one.
                    let result = match self.disk.get(&path) {
                        Some(bytes) => Ok(bytes.clone()),
                        None => Ok(Vec::new()),
                    };
                    self.app.read_done(&mut self.ui, buffer, &path, result);
                }
                Request::Write { buffer, path, text, after } => {
                    if self.folders.contains(&path) {
                        self.app.write_done(&mut self.ui, buffer, &path, Err(Failure::Other(String::from("It's a folder."))), after);
                    } else {
                        self.disk.insert(path.clone(), text.to_vec());
                        self.app.write_done(&mut self.ui, buffer, &path, Ok(()), after);
                    }
                }
                Request::ShowFileWindow => {
                    self.dialog = self.app.open_file_window(&mut self.ui);
                }
                Request::CloseFileWindow => self.dialog = None,
                Request::Helper(ask) => self.asked.push(ask),
                Request::ListTree(folder) => {
                    let entries = self.listing(&folder);
                    self.app.tree_listed(&mut self.ui, &folder, entries);
                }
                Request::FindFiles => {
                    let paths: Vec<String> = self.disk.keys().cloned().collect();
                    self.app.files_found(&mut self.ui, paths);
                }
                Request::SearchFiles(query) => {
                    let pattern = oscar_six::vim::Pattern::new(&query, false, false, false).unwrap();
                    let mut hits = Vec::new();
                    for (path, bytes) in &self.disk {
                        hits.extend(oscar_six::project::search_bytes(&pattern, path, bytes, 100));
                    }
                    self.app.hits_found(&mut self.ui, hits);
                    self.app.search_done(&mut self.ui);
                }
                Request::List(folder) => {
                    let entries = self.listing(&folder);
                    if let Some(window) = &mut self.dialog {
                        self.app.dialog_listed(window, &folder, entries);
                    }
                }
            }
        }
        any
    }

    fn listing(&self, folder: &str) -> Vec<FileEntry> {
        let prefix = if folder.is_empty() { String::new() } else { format!("{folder}/") };
        let mut entries: Vec<FileEntry> = Vec::new();
        for path in self.disk.keys() {
            let Some(rest) = path.strip_prefix(&prefix) else { continue };
            match rest.split_once('/') {
                None => entries.push(FileEntry { name: rest.to_string(), is_directory: false }),
                Some((above, _)) => {
                    if !entries.iter().any(|entry| entry.name == above) {
                        entries.push(FileEntry { name: above.to_string(), is_directory: true });
                    }
                }
            }
        }
        entries
    }

    /// Types keys as Vim's documentation writes them, a frame after each as there would be.
    pub fn keys(&mut self, keys: &str) {
        for key in oscar_six::vim::keys::parse(keys) {
            self.press(key);
        }
    }

    /// One key, through the window as a keyboard would send it.
    pub fn press(&mut self, key: oscar_six::vim::Key) {
        use oscar_six::vim::Key as K;
        let (logical, mods) = match key {
            K::Char(c) => {
                self.ui.type_text(&c.to_string());
                self.settle();
                return;
            }
            K::Ctrl(c) => (Key::Character(c), Mods::CTRL),
            K::Esc => (Key::Escape, 0),
            K::Enter => (Key::Enter, 0),
            K::Tab => (Key::Tab, 0),
            K::Backspace => (Key::Backspace, 0),
            K::Delete => (Key::Delete, 0),
            K::Insert => (Key::Insert, 0),
            K::Left => (Key::Left, 0),
            K::Right => (Key::Right, 0),
            K::Up => (Key::Up, 0),
            K::Down => (Key::Down, 0),
            K::Home => (Key::Home, 0),
            K::End => (Key::End, 0),
            K::PageUp => (Key::PageUp, 0),
            K::PageDown => (Key::PageDown, 0),
            K::WordLeft => (Key::Left, Mods::CTRL),
            K::WordRight => (Key::Right, Mods::CTRL),
            K::FileStart => (Key::Home, Mods::CTRL),
            K::FileEnd => (Key::End, Mods::CTRL),
        };
        self.ui.input(Input::press(logical, Mods(mods)));
        self.ui.input(Input::Key { usage: 0, logical, state: KeyState::Release, mods: Mods(mods) });
        self.settle();
    }

    /// A key on a layout: what it types, what's on its Latin layer through its physical key.
    pub fn press_on_layout(&mut self, usage: u8, typed: char) {
        let logical = Key::Character(typed);
        self.ui.input(Input::Key { usage, logical, state: KeyState::Press, mods: Mods::default() });
        self.ui.text(&typed.to_string());
        self.ui.input(Input::Key { usage, logical, state: KeyState::Release, mods: Mods::default() });
        self.settle();
    }

    /// Super and a letter, or Super, Shift and a letter.
    pub fn shortcut(&mut self, letter: char, shift: bool) {
        let mods = if shift { Mods(Mods::SUPER | Mods::SHIFT) } else { Mods(Mods::SUPER) };
        let logical = Key::Character(letter);
        self.ui.input(Input::press(logical, mods));
        self.ui.input(Input::Key { usage: 0, logical, state: KeyState::Release, mods });
        self.settle();
    }

    pub fn open(&mut self, path: &str, text: &str) {
        self.disk.insert(path.to_string(), text.as_bytes().to_vec());
        self.keys(&format!(":e {path}<CR>"));
    }

    pub fn text(&self) -> String {
        self.app.text()
    }

    /// The text without the rope's last line feed, for what's short enough to read in a test.
    pub fn lines(&self) -> Vec<String> {
        let buffer = self.app.vim.buffer();
        (0..buffer.line_count()).map(|n| buffer.line(n).into_owned()).collect()
    }

    pub fn cursor(&self) -> (usize, usize) {
        let cursor = self.app.vim.cursor();
        (cursor.line, cursor.col)
    }

    /// What the status row's message says.
    pub fn status_says(&mut self, wanted: &str) -> bool {
        // What's interpolated into a message has marks around it to keep its direction.
        let plain = |text: &str| text.replace(['\u{2068}', '\u{2069}'], "");
        self.ui.describe().iter().any(|info| info.role == Role::Label && plain(&info.name).contains(wanted))
    }

    /// What's in the code view, by what it reports.
    pub fn view_text(&mut self) -> String {
        self.ui.find(Role::TextField, "Code").map(|info| info.value).unwrap_or_default()
    }

    pub fn relation_check(&self) -> Relation {
        Relation::Modal
    }
}
