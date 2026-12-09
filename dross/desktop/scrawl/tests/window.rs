//! The window, driven as a user would, with a pretend disk.
use oscar_intl::Intl;
use oscar_scrawl::{HEIGHT, Request, Scrawl, WIDTH, doc::{Kind, parse}, research, spell::Dictionary};
use oscar_text::TextSystem;
use oscar_ui::{Event, FileEntry, Headless, Input, Key, Mods, Relation, Role, Scale, Ui, UiOptions, BackendEvent};
use std::{collections::BTreeMap, fs, path::Path};

const FONTS: &[&str] = &[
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

fn desktop() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()
}
fn leak(path: &Path) -> &'static [u8] {
    Box::leak(fs::read(path).unwrap().into_boxed_slice())
}

struct World {
    ui: Ui<Headless>,
    app: Scrawl,
    /// The Tools menu's window.
    tool: Option<Ui<Headless>>,
    disk: BTreeMap<String, Vec<u8>>,
}

fn text_system() -> TextSystem {
    let mut text = TextSystem::new(4 << 20);
    for font in FONTS {
        assert!(!text.register(leak(&desktop().join("fonts").join(font))).is_empty(), "{font}");
    }
    text
}

fn dictionary() -> Dictionary {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/en-words.txt");
    Dictionary::new(leak(&path))
}

fn press_named(window: &mut Ui<Headless>, name: &str) {
    let button = window.find(Role::Button, name).unwrap_or_else(|| panic!("no {name}"));
    let (x, y) = (button.rect.x + 4, button.rect.y + 4);
    window.input(Input::Pointer { x, y, down: true });
    window.input(Input::Pointer { x, y, down: false });
}

impl World {
    fn new() -> Self {
        Self::at(Scale::ONE)
    }
    /// The window at this scale, its logical size the same as at any other.
    fn at(scale: Scale) -> Self {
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
    fn settle(&mut self) {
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
    fn serve(&mut self, request: Request) {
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
    fn type_text(&mut self, text: &str) {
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
    fn press(&mut self, key: Key, mods: u8) {
        self.ui.input(Input::press(key, Mods(mods)));
        self.settle();
    }
    fn shortcut(&mut self, c: char) {
        self.press(Key::Character(c), Mods::SUPER);
    }
    fn click(&mut self, x: i32, y: i32) {
        self.ui.input(Input::Pointer { x, y, down: true });
        self.ui.input(Input::Pointer { x, y, down: false });
        self.settle();
    }
    fn click_named(&mut self, role: Role, name: &str) {
        let info = self
            .ui
            .describe()
            .into_iter()
            .find(|i| i.role == role && i.name == name && i.rect.w != 0)
            .unwrap_or_else(|| panic!("no {name}"));
        self.click(info.rect.x + info.rect.w as i32 / 2, info.rect.y + info.rect.h as i32 / 2);
    }
    /// Clicks a button of the alert open over the page.
    fn answer(&mut self, name: &str) {
        let alert = self.ui.dialog_window().expect("an alert");
        press_named(alert, name);
        self.settle();
    }
    /// Clicks a button of the alert open over the tool's window.
    fn answer_in_tool(&mut self, name: &str) {
        let alert = self.tool().dialog_window().expect("an alert");
        press_named(alert, name);
        self.settle();
    }
    fn has(&mut self, role: Role, name: &str) -> bool {
        self.ui.find(role, name).is_some_and(|i| i.rect.w != 0)
    }
    fn status(&mut self) -> String {
        self.ui.summary()
    }
    fn after(&mut self, nanos: u64) {
        self.ui.backend_mut().clock += nanos;
        let deadline = self.app.deadline();
        if deadline != u64::MAX && self.ui.backend().clock >= deadline {
            self.app.handle(&mut self.ui, Event::Timeout);
        }
        self.settle();
    }
    fn screenshot(&mut self, name: &str) {
        self.ui.frame().unwrap();
        write_png(&self.ui, name);
    }
    /// Takes up the Tools menu by its access letter, and then the item by its own.
    fn tool_menu(&mut self, letter: char) {
        self.ui.input(Input::press(Key::Character('t'), Mods(Mods::ALT)));
        self.settle();
        self.press(Key::Character(letter), 0);
    }
    fn tool(&mut self) -> &mut Ui<Headless> {
        self.tool.as_mut().expect("a tool window")
    }
    /// Clicks a button in the tool's window.
    fn press_in_tool(&mut self, name: &str) {
        let tool = self.tool();
        let button = tool.find(Role::Button, name).unwrap();
        let (x, y) = (button.rect.x + 4, button.rect.y + 4);
        tool.input(Input::Pointer { x, y, down: true });
        tool.input(Input::Pointer { x, y, down: false });
        self.settle();
    }
    fn type_in_tool(&mut self, text: &str) {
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
    fn tool_file_name(&mut self) -> String {
        self.tool().find(Role::TextField, "File name:").unwrap().value
    }
    fn tool_field(&mut self) -> String {
        self.tool().find(Role::TextField, "Replace with:").unwrap().value
    }
    fn open(&mut self, path: &str, text: &str) {
        self.disk.insert(path.into(), text.as_bytes().to_vec());
        self.serve(Request::Open(path.into()));
        self.settle();
    }
}

const LETTER: &str = "---\nfont: TeX Gyre Termes 12\n---\n\n# Spring plans\n\nDear Jean,\n\nI hope this note finds you well. I am writing to share our **spring plans** and to see if you can recieve the materials next week. We will be planting the *new* varieties in early April, and I would like your [input]{.underline} on the schedule.\n\n[The garden is ready at last.]{font=\"TeX Gyre Heros\" size=14}\n\nHere are the next steps:\n\n- Review the seed order and confirm quantities.\n- Arrange for delivery by March 28.\n- Let me know if we should add compost.\n\nI look forward to your thoughts. We can meet in person[^1] if that is easier.\n\n::: {align=right}\nBest regards,\\\nOscar\n:::\n\n[^1]: At the campus office.\n";

#[test]
fn typing_makes_a_document() {
    let mut world = World::new();
    world.type_text("Hello there");
    assert_eq!(world.app.text(), "Hello there");
    assert_eq!(world.app.word_count(), 2);
    assert!(world.app.is_changed());
    world.press(Key::Enter, 0);
    world.type_text("second");
    assert_eq!(world.app.text(), "Hello there\n\nsecond");
    assert_eq!(world.app.word_count(), 3);
}

#[test]
fn the_shot_of_a_real_letter() {
    let mut world = World::new();
    world.open("letter.md", LETTER);
    let text = world.status();
    assert!(text.contains("Page 1 of 1"), "{text}");
    world.screenshot("01-main");
    world.shortcut('m');
    assert!(world.app.pane_shown());
    world.screenshot("02-markdown");
    world.shortcut('m');
    world.ui.input(Input::press(Key::Character('o'), Mods(Mods::ALT)));
    world.settle();
    world.screenshot("03-format-menu");
    world.press(Key::Escape, 0);
    world.shortcut(';');
    assert!(world.status().contains("receive"), "{}", world.status());
    world.screenshot("04-spelling");
}

#[test]
fn shortcuts_format_and_toolbar_shows_it() {
    let mut world = World::new();
    world.type_text("one two");
    world.shortcut('a');
    world.shortcut('b');
    assert_eq!(world.app.text(), "**one two**");
    assert!(world.ui.find(Role::Button, "Bold").unwrap().value == "on");
    world.shortcut('z');
    assert_eq!(world.app.text(), "one two");
}

#[test]
fn bold_with_no_selection_applies_to_what_is_typed_next() {
    let mut world = World::new();
    world.type_text("a ");
    world.shortcut('b');
    assert!(world.ui.find(Role::Button, "Bold").unwrap().value == "on");
    world.type_text("bee");
    world.shortcut('b');
    world.type_text(" c");
    assert_eq!(world.app.text(), "a **bee** c");
}

#[test]
fn alt_opens_a_menu_and_the_keyboard_works_it() {
    let mut world = World::new();
    world.type_text("words");
    world.shortcut('a');
    world.ui.input(Input::press(Key::Character('o'), Mods(Mods::ALT)));
    world.settle();
    assert!(world.ui.summary().contains("Bold"), "{}", world.ui.summary());
    // Its access letter chooses an item, and what the key types goes nowhere.
    world.press(Key::Character('i'), 0);
    world.ui.text("i");
    world.settle();
    assert_eq!(world.app.text(), "*words*");
}

#[test]
fn arrows_move_from_menu_to_menu() {
    let mut world = World::new();
    world.ui.input(Input::press(Key::Character('f'), Mods(Mods::ALT)));
    world.settle();
    assert!(world.ui.summary().contains("Save As"), "{}", world.ui.summary());
    world.press(Key::Right, 0);
    assert!(world.ui.summary().contains("Select All"), "{}", world.ui.summary());
    world.press(Key::Left, 0);
    world.press(Key::Left, 0);
    assert!(world.ui.summary().contains("Next Misspelling"), "{}", world.ui.summary());
    world.press(Key::Escape, 0);
    assert!(!world.ui.summary().contains("Next Misspelling"));
}

#[test]
fn saving_writes_the_file_and_keeps_the_last_version() {
    let mut world = World::new();
    world.open("a.md", "first\n");
    world.press(Key::Home, Mods::CTRL);
    world.type_text("new ");
    world.shortcut('s');
    assert_eq!(world.disk["a.md"], b"new first\n");
    assert_eq!(world.disk[".a.md.bak"], b"first\n");
    assert!(!world.app.is_changed());
}

/// Windows' 125%, 150% and 175%: the letter, the Markdown beside it and a menu, drawn crisply, and a press on a
/// toolbar button where it's drawn works it.
#[test]
fn the_letter_at_fractional_scales() {
    for (n, name) in [(150, "125"), (180, "150"), (210, "175")] {
        let scale = Scale::from_120ths(n);
        let mut world = World::at(scale);
        world.open("letter.md", LETTER);
        assert!(world.status().contains("Page 1 of 1"), "at {name}%: {}", world.status());
        world.screenshot(&format!("{name}pc-01-main"));
        assert_eq!(world.ui.backend().pixels, world.ui.canvas().pixels(), "at {name}%: stale pixels");
        // Select everything and press Bold where it's drawn: its physical middle.
        world.shortcut('a');
        let bold = world.ui.find(Role::Button, "Bold").unwrap();
        let drawn = scale.rect(bold.rect);
        let (x, y) = (drawn.x + drawn.w as i32 / 2, drawn.y + drawn.h as i32 / 2);
        world.click(x, y);
        assert_eq!(world.ui.find(Role::Button, "Bold").unwrap().value, "on", "at {name}%");
        world.shortcut('z');
        world.shortcut('m');
        assert!(world.app.pane_shown());
        world.screenshot(&format!("{name}pc-02-markdown"));
        world.shortcut('m');
        world.ui.input(Input::press(Key::Character('o'), Mods(Mods::ALT)));
        world.settle();
        world.screenshot(&format!("{name}pc-03-format-menu"));
        assert_eq!(world.ui.backend().pixels, world.ui.canvas().pixels(), "at {name}%: stale pixels");
        world.press(Key::Escape, 0);
    }
}

/// A window that changes scale, as one moved to another screen does, looks as one opened at that scale would, with the
/// same document, selection and Markdown pane, and as it did when it changes back.
#[test]
fn a_change_of_scale_looks_like_a_window_opened_at_it() {
    let make = |scale: Scale| {
        let mut world = World::at(scale);
        world.open("letter.md", LETTER);
        world.shortcut('m');
        world.press(Key::Down, 0);
        world.press(Key::Down, 0);
        for _ in 0..12 {
            world.press(Key::Right, Mods::SHIFT);
        }
        world.ui.frame().unwrap();
        world
    };
    let pixels = |world: &mut World| {
        world.settle();
        world.ui.frame().unwrap();
        assert_eq!(world.ui.backend().pixels, world.ui.canvas().pixels(), "stale pixels");
        world.ui.canvas().pixels().to_vec()
    };
    let mut world = make(Scale::ONE);
    for (n, name) in [(180, "150"), (120, "100")] {
        let scale = Scale::from_120ths(n);
        world.ui.set_scale(scale, scale.size(WIDTH), scale.size(HEIGHT)).unwrap();
        let changed = pixels(&mut world);
        world.screenshot(&format!("rescaled-{name}pc"));
        let mut fresh = make(scale);
        fresh.screenshot(&format!("fresh-{name}pc"));
        assert!(changed == pixels(&mut fresh), "at {name}%: compare rescaled-{name}pc.png with fresh-{name}pc.png");
    }
}

fn write_png(ui: &Ui<Headless>, name: &str) {
    let canvas = ui.canvas();
    let (width, height) = (canvas.width(), canvas.height());
    let bytes: Vec<u8> = canvas.pixels().iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    let directory = desktop().join("target/scrawl-shots");
    fs::create_dir_all(&directory).unwrap();
    let file = fs::File::create(directory.join(format!("{name}.png"))).unwrap();
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().unwrap().write_image_data(&bytes).unwrap();
}

#[test]
fn the_word_count_window_follows_the_document() {
    let mut world = World::new();
    world.type_text("one two three\nfour");
    world.tool_menu('w');
    let tool = world.tool();
    tool.frame().unwrap();
    let summary = tool.summary();
    assert!(summary.contains("Label \"4\""), "{summary}");
    write_png(world.tool(), "09-word-count");
    world.type_text(" five");
    let summary = world.tool().summary();
    assert!(summary.contains("Label \"5\""), "{summary}");
    assert!(summary.contains("Label \"2\""), "two paragraphs: {summary}");
    world.press_in_tool("Close");
    assert!(world.tool.is_none());
    assert_eq!(world.app.text(), "one two three\n\nfour five");
}

#[test]
fn escape_closes_a_tool_window() {
    let mut world = World::new();
    world.tool_menu('w');
    world.tool().input(Input::press(Key::Escape, Mods(0)));
    world.settle();
    assert!(world.tool.is_none());
}

#[test]
fn another_tool_replaces_the_one_open() {
    let mut world = World::new();
    world.tool_menu('w');
    assert!(world.tool().find(Role::Button, "Skip Once").is_none());
    world.tool_menu('s');
    assert!(world.tool().find(Role::Button, "Skip Once").is_some());
}

#[test]
fn the_spelling_window_goes_through_the_document() {
    let mut world = World::new();
    world.type_text("teh cat recieve dogg zzzqqq teh");
    world.press(Key::Home, Mods::CTRL);
    world.tool_menu('s');
    let tool = world.tool();
    tool.frame().unwrap();
    let summary = tool.summary();
    assert!(summary.contains("teh"), "{summary}");
    assert_eq!(world.tool_field(), "the");
    write_png(world.tool(), "10-spelling");
    world.screenshot("11-spelling-page");
    // Enter takes what's in the field.
    world.tool().input(Input::press(Key::Enter, Mods(0)));
    world.settle();
    assert_eq!(world.app.text(), "the cat recieve dogg zzzqqq teh");
    assert!(world.tool().summary().contains("recieve"));
    // Typing there replaces the suggestion.
    world.type_in_tool("received");
    world.press_in_tool("Replace");
    assert_eq!(world.app.text(), "the cat received dogg zzzqqq teh");
    world.press_in_tool("Skip Once");
    assert!(world.tool().summary().contains("zzzqqq"));
    world.press_in_tool("Add");
    assert!(world.disk[oscar_scrawl::WORDS_FILE].starts_with(b"zzzqqq"));
    assert!(world.tool().summary().contains("teh"));
    // It doesn't go round again.
    world.press_in_tool("Skip Always");
    let summary = world.tool().summary();
    assert!(summary.contains("No more misspelled words"), "{summary}");
    write_png(world.tool(), "12-spelling-done");
    // And with nothing to ask, Replace does nothing.
    world.press_in_tool("Replace");
    assert_eq!(world.app.text(), "the cat received dogg zzzqqq teh");
    world.press_in_tool("Close");
    assert!(world.tool.is_none());
}

#[test]
fn choosing_a_suggestion_fills_in_the_replacement() {
    let mut world = World::new();
    world.type_text("recieve");
    world.tool_menu('s');
    let tool = world.tool();
    tool.frame().unwrap();
    let heading = tool.find(Role::Label, "Suggestions:").unwrap().rect;
    let first = tool.find(Role::TextField, "Replace with:").unwrap().value;
    // The second row down.
    let (x, y) = (heading.x + 8, heading.y + heading.h as i32 + 34);
    tool.input(Input::Pointer { x, y, down: true });
    tool.input(Input::Pointer { x, y, down: false });
    world.settle();
    let chosen = world.tool_field();
    assert!(!chosen.is_empty() && chosen != first, "{chosen}");
}

#[test]
fn the_spelling_window_keeps_up_with_edits_on_the_page() {
    let mut world = World::new();
    world.type_text("teh cat recieve");
    world.tool_menu('s');
    assert!(world.tool().summary().contains("teh"));
    // The user fixes it on the page. The window won't take the caret from them, and moves on when asked.
    world.press(Key::Home, Mods::CTRL);
    world.type_text("xx ");
    world.press_in_tool("Replace");
    assert_eq!(world.app.text(), "xx teh cat recieve");
    assert!(world.tool().summary().contains("Not found"));
}

#[test]
fn a_shortcut_in_a_tool_window_reaches_the_document() {
    let mut world = World::new();
    world.open("a.md", "first\n");
    world.press(Key::End, 0);
    world.type_text("x");
    world.tool_menu('w');
    world.tool().input(Input::press(Key::Character('s'), Mods(Mods::SUPER)));
    world.settle();
    assert_eq!(world.disk["a.md"], b"firstx\n");
    assert!(world.tool.is_some());
}

#[test]
fn no_room_for_a_tool_says_so() {
    let mut world = World::new();
    world.ui.backend_mut().refuse_windows = true;
    world.tool_menu('s');
    assert!(world.tool.is_none());
    assert!(world.status().contains("No room for another window"));
}

#[test]
fn each_tool_is_related_to_the_page_as_it_works_with_it() {
    let mut world = with_files();
    world.open("a.md", "hello\n");
    let relation = |world: &mut World| world.tool().backend().related.clone().unwrap().0;
    world.shortcut('o');
    assert_eq!(relation(&mut world), Relation::Modal);
    world.press(Key::Character('s'), Mods::SUPER | Mods::SHIFT);
    assert_eq!(relation(&mut world), Relation::Modal);
    world.ui.input(Input::press(Key::Character('i'), Mods(Mods::ALT)));
    world.settle();
    world.press(Key::Character('p'), 0);
    assert_eq!(relation(&mut world), Relation::Modal);
    world.tool_menu('w');
    assert_eq!(relation(&mut world), Relation::Child);
    world.tool_menu('s');
    assert_eq!(relation(&mut world), Relation::Beside);
    assert_eq!(world.tool().backend().related.clone().unwrap().1, "Spelling");
}

#[test]
fn a_shortcut_in_a_file_window_stays_there() {
    let mut world = with_files();
    world.type_text("kept");
    world.shortcut('o');
    world.tool().input(Input::press(Key::Character('n'), Mods(Mods::SUPER)));
    world.settle();
    assert!(world.ui.dialog_window().is_none());
    assert!(world.tool.is_some());
    assert_eq!(world.app.text(), "kept");
}

/// Where a row of the Open window's list is, in that window.
fn file_row(world: &mut World, row: i32) -> (i32, i32) {
    let tool = world.tool();
    tool.frame().unwrap();
    let list = tool.describe().into_iter().find(|i| i.role == Role::List).unwrap();
    let rect = list.items[row as usize].rect;
    (rect.x + 8, rect.y + rect.h as i32 / 2)
}

fn click_file(world: &mut World, row: i32, times: u32) {
    let (x, y) = file_row(world, row);
    for _ in 0..times {
        let tool = world.tool();
        tool.input(Input::Pointer { x, y, down: true });
        tool.input(Input::Pointer { x, y, down: false });
        world.settle();
    }
    // The next press isn't part of a double click.
    world.after(1_000_000_000);
}

fn files_shown(world: &mut World) -> String {
    let list = world.tool().describe().into_iter().find(|i| i.role == Role::List).unwrap();
    list.items.iter().map(|row| row.name.as_str()).collect::<Vec<_>>().join("\n")
}

fn with_files() -> World {
    let mut world = World::new();
    for path in ["b.md", "A.md", ".b.md.autosave", ".scrawl-words", "drafts/c.md", "drafts/old/d.md"] {
        world.disk.insert(path.into(), format!("text of {path}\n").into_bytes());
    }
    world
}

#[test]
fn open_lists_the_folder() {
    let mut world = with_files();
    world.shortcut('o');
    // Folders first, in order regardless of case, and nothing hidden.
    assert_eq!(files_shown(&mut world), "drafts/\nA.md\nb.md");
    write_png(world.tool(), "13-open");
    assert!(world.tool().find(Role::Label, "/").is_some());
}

#[test]
fn a_click_and_open_opens_the_file() {
    let mut world = with_files();
    world.shortcut('o');
    click_file(&mut world, 2, 1);
    assert_eq!(world.tool().find(Role::TextField, "File name:").unwrap().value, "b.md");
    world.press_in_tool("Open");
    assert!(world.tool.is_none());
    assert_eq!(world.app.path(), Some("b.md"));
    assert_eq!(world.app.text(), "text of b.md\n");
}

#[test]
fn double_clicks_go_into_folders_and_open_files() {
    let mut world = with_files();
    world.shortcut('o');
    click_file(&mut world, 0, 2);
    assert_eq!(files_shown(&mut world), "../\nold/\nc.md");
    assert!(world.tool().find(Role::Label, "/drafts").is_some());
    write_png(world.tool(), "14-open-folder");
    // Further down, and back up.
    click_file(&mut world, 1, 2);
    assert_eq!(files_shown(&mut world), "../\nd.md");
    click_file(&mut world, 0, 2);
    assert_eq!(files_shown(&mut world), "../\nold/\nc.md");
    click_file(&mut world, 2, 2);
    assert_eq!(world.app.path(), Some("drafts/c.md"));
    assert!(world.tool.is_none());
}

#[test]
fn open_starts_where_the_document_is() {
    let mut world = with_files();
    world.open("drafts/c.md", "text\n");
    world.shortcut('o');
    assert_eq!(files_shown(&mut world), "../\nold/\nc.md");
    click_file(&mut world, 0, 2);
    assert_eq!(files_shown(&mut world), "drafts/\nA.md\nb.md");
}

#[test]
fn typing_a_name_in_open_works_from_the_folder_shown() {
    let mut world = with_files();
    world.shortcut('o');
    click_file(&mut world, 0, 2);
    world.type_in_tool("c.md\n");
    assert_eq!(world.app.path(), Some("drafts/c.md"));
}

#[test]
fn enter_on_a_selected_folder_goes_in() {
    let mut world = with_files();
    world.shortcut('o');
    click_file(&mut world, 0, 1);
    world.tool().input(Input::press(Key::Enter, Mods::default()));
    world.settle();
    assert_eq!(files_shown(&mut world), "../\nold/\nc.md");
}

#[test]
fn cancelling_open_changes_nothing() {
    let mut world = with_files();
    world.type_text("kept");
    world.shortcut('o');
    world.tool().input(Input::press(Key::Escape, Mods::default()));
    world.settle();
    assert!(world.tool.is_none());
    assert_eq!(world.app.text(), "kept");
    assert_eq!(world.app.path(), None);
}

#[test]
fn opening_a_file_over_unsaved_changes_asks_first() {
    let mut world = with_files();
    world.type_text("unsaved");
    world.shortcut('o');
    click_file(&mut world, 2, 2);
    assert!(world.tool.is_none());
    assert_eq!(world.app.text(), "unsaved");
    write_png(world.ui.dialog_window().unwrap(), "17-unsaved");
    world.answer("Cancel");
    assert_eq!(world.app.text(), "unsaved");
    assert_eq!(world.app.path(), None);
    world.shortcut('o');
    click_file(&mut world, 2, 2);
    world.answer("Discard");
    assert_eq!(world.app.path(), Some("b.md"));
    assert_eq!(world.app.text(), "text of b.md\n");
}

#[test]
fn save_as_goes_to_the_folder_shown_keeping_the_name() {
    let mut world = with_files();
    world.type_text("new");
    world.shortcut('s');
    assert_eq!(files_shown(&mut world), "drafts/\nA.md\nb.md");
    click_file(&mut world, 0, 2);
    assert_eq!(world.tool_file_name(), "untitled.md");
    // Typing still replaces only the name.
    world.type_in_tool("letter\n");
    assert_eq!(world.disk["drafts/letter.md"], b"new");
    assert_eq!(world.app.path(), Some("drafts/letter.md"));
}

#[test]
fn enter_on_a_folder_in_save_as_goes_in_and_keeps_the_name() {
    let mut world = with_files();
    world.type_text("new");
    world.shortcut('s');
    click_file(&mut world, 0, 1);
    assert_eq!(world.tool_file_name(), "untitled.md");
    world.type_in_tool("\n");
    assert_eq!(files_shown(&mut world), "../\nold/\nc.md");
    assert!(world.tool.is_some());
    world.type_in_tool("\n");
    assert_eq!(world.disk["drafts/untitled.md"], b"new");
}

#[test]
fn save_as_over_another_file_asks_first() {
    let mut world = with_files();
    world.type_text("new");
    world.shortcut('s');
    click_file(&mut world, 2, 1);
    assert_eq!(world.tool_file_name(), "b.md");
    world.press_in_tool("Save");
    // Nothing's written yet, and an alert over the window says what would go.
    assert_eq!(world.disk["b.md"], b"text of b.md\n");
    let alert = world.tool().dialog_window().expect("an alert");
    assert!(alert.find(Role::Label, "Replace b.md?").is_some(), "{}", alert.summary());
    assert_eq!(alert.backend().related.clone().unwrap(), (Relation::Modal, "Replace File".into()));
    write_png(alert, "15-replace");
    // Not replacing goes back to the window, with the name still there to change.
    world.answer_in_tool("Cancel");
    assert!(world.tool.is_some());
    assert_eq!(world.disk["b.md"], b"text of b.md\n");
    assert_eq!(world.tool_file_name(), "b.md");
    world.press_in_tool("Save");
    // Enter means Cancel, so that a stray press replaces nothing.
    let alert = world.tool().dialog_window().unwrap();
    alert.input(Input::press(Key::Enter, Mods::default()));
    world.settle();
    assert_eq!(world.disk["b.md"], b"text of b.md\n");
    assert!(world.tool().dialog_window().is_none());
    // Replace does.
    world.press_in_tool("Save");
    world.answer_in_tool("Replace");
    assert_eq!(world.disk["b.md"], b"new");
    assert!(world.tool.is_none());
    assert_eq!(world.app.path(), Some("b.md"));
}

#[test]
fn a_second_enter_doesnt_ask_about_replacing_twice() {
    let mut world = with_files();
    world.type_text("new");
    world.shortcut('s');
    world.type_in_tool("b.md\n");
    world.type_in_tool("\n");
    world.answer_in_tool("Replace");
    assert_eq!(world.disk["b.md"], b"new");
    assert!(world.tool.is_none());
}

#[test]
fn with_no_room_to_ask_nothing_is_replaced() {
    let mut world = with_files();
    world.type_text("new");
    world.shortcut('s');
    world.tool().backend_mut().refuse_windows = true;
    world.type_in_tool("b.md\n");
    assert_eq!(world.disk["b.md"], b"text of b.md\n");
    assert!(world.tool().find(Role::Label, "No room for another window.").is_some());
    assert!(world.tool.is_some());
}

#[test]
fn typing_the_extension_too_still_asks_before_replacing() {
    let mut world = with_files();
    world.type_text("new");
    world.shortcut('s');
    world.type_in_tool("b.md\n");
    assert_eq!(world.disk["b.md"], b"text of b.md\n");
    assert!(world.tool().dialog_window().unwrap().find(Role::Button, "Replace").is_some());
}

#[test]
fn saving_as_the_documents_own_name_doesnt_ask() {
    let mut world = with_files();
    world.open("A.md", "text\n");
    world.press(Key::End, 0);
    world.type_text("x");
    world.press(Key::Character('s'), Mods::SUPER | Mods::SHIFT);
    world.type_in_tool("\n");
    assert_eq!(world.disk["A.md"], b"textx\n");
    assert!(world.tool.is_none());
}

#[test]
fn insert_picture_lists_pictures_and_folders() {
    let mut world = with_files();
    world.open("a.md", "text\n");
    for path in ["can.png", "BIG.JPG", "notes.txt"] {
        world.disk.insert(path.into(), b"picture".to_vec());
    }
    world.ui.input(Input::press(Key::Character('i'), Mods(Mods::ALT)));
    world.settle();
    world.press(Key::Character('p'), 0);
    assert_eq!(files_shown(&mut world), "drafts/\nBIG.JPG\ncan.png");
    assert!(world.tool().find(Role::Button, "Insert").is_some());
    write_png(world.tool(), "16-insert-picture");
    click_file(&mut world, 2, 2);
    assert!(world.tool.is_none());
    assert!(world.app.text().contains("a.assets/can.png"), "{}", world.app.text());
    assert!(world.disk.contains_key("a.assets/can.png"));
}

#[test]
fn insert_picture_still_asks_for_a_saved_document_first() {
    let mut world = with_files();
    world.ui.input(Input::press(Key::Character('i'), Mods(Mods::ALT)));
    world.settle();
    world.press(Key::Character('p'), 0);
    assert!(world.tool.is_none());
    assert!(world.status().contains("Save the document"), "{}", world.status());
}

#[test]
fn with_no_room_for_the_window_save_as_and_picture_ask_for_a_path() {
    let mut world = World::new();
    world.type_text("hi");
    world.ui.backend_mut().refuse_windows = true;
    world.press(Key::Character('s'), Mods::SUPER | Mods::SHIFT);
    let field = world.ui.find(Role::TextField, "File path").unwrap();
    assert_eq!(field.value, "untitled.md");
    world.type_text("notes.md\n");
    assert_eq!(world.disk["notes.md"], b"hi");
    world.ui.input(Input::press(Key::Character('i'), Mods(Mods::ALT)));
    world.settle();
    world.press(Key::Character('p'), 0);
    assert!(world.has(Role::TextField, "File path"));
}

#[test]
fn with_no_room_for_the_window_open_asks_for_a_path() {
    let mut world = with_files();
    world.ui.backend_mut().refuse_windows = true;
    world.shortcut('o');
    world.type_text("b.md\n");
    assert_eq!(world.app.path(), Some("b.md"));
}

#[test]
fn save_as_asks_where() {
    let mut world = World::new();
    world.type_text("hi");
    world.shortcut('s');
    assert_eq!(world.tool_file_name(), "untitled.md");
    // Only the name is selected, so that typing a new one keeps the extension.
    write_png(world.tool(), "06-save-as");
    world.type_in_tool("notes\n");
    assert!(world.tool.is_none());
    assert_eq!(world.disk["notes.md"], b"hi");
    assert_eq!(world.app.path(), Some("notes.md"));
}

#[test]
fn saving_again_elsewhere_starts_from_the_current_name() {
    let mut world = World::new();
    world.open("dir/first.md", "hi");
    world.press(Key::Character('s'), Mods::SUPER | Mods::SHIFT);
    assert_eq!(world.tool_file_name(), "first.md");
    assert!(world.tool().find(Role::Label, "/dir").is_some());
    world.type_in_tool("second\n");
    assert_eq!(world.disk["dir/second.md"], b"hi");
}

#[test]
fn typing_the_extension_too_doesnt_double_it() {
    let mut world = World::new();
    world.type_text("hi");
    world.shortcut('s');
    world.type_in_tool("notes.md\n");
    assert_eq!(world.disk["notes.md"], b"hi");
}

#[test]
fn the_saved_message_goes_when_the_text_changes() {
    let mut world = World::new();
    world.open("a.md", "first\n");
    world.press(Key::End, 0);
    world.type_text("x");
    world.shortcut('s');
    assert!(world.status().contains("Saved") && world.status().contains("a.md"), "{}", world.status());
    world.screenshot("07-saved");
    // At the far end of the status bar, stopping where the page's scrollbar starts.
    let canvas = world.ui.canvas();
    let (width, height) = (canvas.width() as usize, canvas.height() as usize);
    let edge = width - world.ui.theme().scrollbar as usize;
    let dark = |x: usize, y: usize| canvas.pixels()[y * width + x] & 0xff < 0x40;
    assert!((height - 20..height - 4).any(|y| (edge - 8..edge).any(|x| dark(x, y))));
    assert!(!(height - 20..height - 4).any(|y| (edge..width - 2).any(|x| dark(x, y))));
    assert!(!(height - 20..height - 4).any(|y| (width / 2..edge - 90).any(|x| dark(x, y))));
    world.type_text("y");
    assert!(!world.status().contains("Saved"), "{}", world.status());
}

#[test]
fn a_tool_says_what_it_is_when_the_pointer_rests_on_it() {
    let mut world = World::new();
    let bold = world.ui.find(Role::Button, "Bold").unwrap();
    let (x, y) = (bold.rect.x + 4, bold.rect.y + 4);
    world.ui.input(Input::Pointer { x, y, down: false });
    world.settle();
    assert_eq!(world.ui.tooltip(), None);
    world.ui.backend_mut().clock += 700_000_000;
    world.settle();
    assert_eq!(world.ui.tooltip(), Some("Bold  Cmd+B"));
    world.screenshot("08-tooltip");
    assert_eq!(world.ui.backend().pixels, world.ui.canvas().pixels());
    // Moving within the control leaves it up, and off the control takes it away.
    world.ui.input(Input::Pointer { x: x + 1, y, down: false });
    world.settle();
    assert_eq!(world.ui.tooltip(), Some("Bold  Cmd+B"));
    world.ui.input(Input::Pointer { x: 400, y: 300, down: false });
    world.settle();
    assert_eq!(world.ui.tooltip(), None);
    world.ui.frame().unwrap();
    assert_eq!(world.ui.backend().pixels, world.ui.canvas().pixels());
}

#[test]
fn a_tooltip_goes_away_for_anything_the_user_does() {
    let mut world = World::new();
    let bold = world.ui.find(Role::Button, "Bold").unwrap();
    let (x, y) = (bold.rect.x + 4, bold.rect.y + 4);
    let rest = |world: &mut World| {
        world.ui.input(Input::Pointer { x: 400, y: 300, down: false });
        world.ui.input(Input::Pointer { x, y, down: false });
        world.settle();
        world.ui.backend_mut().clock += 700_000_000;
        world.settle();
        assert!(world.ui.tooltip().is_some());
    };
    rest(&mut world);
    world.type_text("a");
    assert_eq!(world.ui.tooltip(), None);
    assert_eq!(world.app.text(), "a");
    // Pressing it doesn't bring the tooltip back while the pointer stays there.
    rest(&mut world);
    world.click(x, y);
    assert_eq!(world.ui.tooltip(), None);
    world.ui.backend_mut().clock += 700_000_000;
    world.settle();
    assert_eq!(world.ui.tooltip(), None);
    // And it doesn't stay for good if the pointer has left the window.
    rest(&mut world);
    world.ui.backend_mut().clock += 7_000_000_000;
    world.settle();
    assert_eq!(world.ui.tooltip(), None);
}

#[test]
fn a_tooltip_stays_on_the_window() {
    let mut world = World::new();
    let last = world.ui.find(Role::Button, "Align Right").unwrap();
    world.ui.input(Input::Pointer { x: last.rect.x + 4, y: last.rect.y + 4, down: false });
    world.settle();
    world.ui.backend_mut().clock += 700_000_000;
    world.settle();
    assert_eq!(world.ui.tooltip(), Some("Align Right"));
}

#[test]
fn a_tooltip_doesnt_cover_an_open_menu() {
    let mut world = World::new();
    let bold = world.ui.find(Role::Button, "Bold").unwrap();
    world.ui.input(Input::Pointer { x: bold.rect.x + 4, y: bold.rect.y + 4, down: false });
    world.ui.input(Input::press(Key::Character('f'), Mods(Mods::ALT)));
    world.settle();
    world.ui.backend_mut().clock += 700_000_000;
    world.settle();
    assert_eq!(world.ui.tooltip(), None);
}

#[test]
fn autosave_goes_beside_the_file_after_a_pause_and_a_save_removes_it() {
    let mut world = World::new();
    world.open("a.md", "first\n");
    world.press(Key::Home, Mods::CTRL);
    world.type_text("x");
    assert!(!world.disk.contains_key(".a.md.autosave"));
    world.after(oscar_scrawl::AUTOSAVE_AFTER + 1);
    assert_eq!(world.disk[".a.md.autosave"], b"xfirst\n");
    assert_eq!(world.disk["a.md"], b"first\n");
    world.shortcut('s');
    assert!(!world.disk.contains_key(".a.md.autosave"));
}

#[test]
fn undoing_back_to_what_is_saved_removes_the_autosave() {
    let mut world = World::new();
    world.open("a.md", "first\n");
    world.press(Key::Home, Mods::CTRL);
    world.type_text("x");
    world.after(oscar_scrawl::AUTOSAVE_AFTER + 1);
    assert!(world.disk.contains_key(".a.md.autosave"));
    world.shortcut('z');
    assert!(!world.app.is_changed());
    assert!(!world.disk.contains_key(".a.md.autosave"));
}

#[test]
fn the_status_bar_and_ruler_are_right_before_anything_is_typed() {
    let mut world = World::new();
    assert!(world.status().contains("Page 1 of 1"), "{}", world.status());
    assert!(world.status().contains("Words 0"), "{}", world.status());
    world.screenshot("00-new");
}

#[test]
fn an_autosave_newer_than_the_file_is_offered_back() {
    let mut world = World::new();
    world.disk.insert(".a.md.autosave".into(), b"unsaved work\n".to_vec());
    world.open("a.md", "saved\n");
    assert_eq!(world.app.text(), "saved\n");
    let alert = world.ui.dialog_window().expect("an alert");
    write_png(alert, "18-restore");
    world.answer("Restore");
    assert_eq!(world.app.text(), "unsaved work\n");
    assert!(world.app.is_changed());
    // And undo goes back to what the file said.
    world.shortcut('z');
    assert_eq!(world.app.text(), "saved\n");
}

#[test]
fn an_autosave_can_be_discarded() {
    let mut world = World::new();
    world.disk.insert(".a.md.autosave".into(), b"unsaved work\n".to_vec());
    world.open("a.md", "saved\n");
    world.answer("Don't Restore");
    assert_eq!(world.app.text(), "saved\n");
    assert!(!world.disk.contains_key(".a.md.autosave"));
}

#[test]
fn escaping_the_restore_question_loses_nothing() {
    let mut world = World::new();
    world.disk.insert(".a.md.autosave".into(), b"unsaved work\n".to_vec());
    world.open("a.md", "saved\n");
    let alert = world.ui.dialog_window().unwrap();
    alert.input(Input::press(Key::Escape, Mods::default()));
    world.settle();
    assert!(world.ui.dialog_window().is_none());
    assert_eq!(world.app.text(), "saved\n");
    assert!(world.disk.contains_key(".a.md.autosave"));
    // So it's asked again next time.
    world.open("a.md", "saved\n");
    assert!(world.ui.dialog_window().is_some());
}

#[test]
fn with_no_room_to_ask_about_an_autosave_it_stays() {
    let mut world = World::new();
    world.disk.insert(".a.md.autosave".into(), b"unsaved work\n".to_vec());
    world.ui.backend_mut().refuse_windows = true;
    world.open("a.md", "saved\n");
    assert_eq!(world.app.text(), "saved\n");
    assert!(world.disk.contains_key(".a.md.autosave"));
    assert!(world.status().contains("No room"), "{}", world.status());
}

#[test]
fn with_no_room_to_ask_about_unsaved_changes_nothing_is_lost() {
    let mut world = World::new();
    world.type_text("x");
    world.ui.backend_mut().refuse_windows = true;
    world.ui.backend_mut().pending.push_back(BackendEvent::CloseRequested);
    world.settle();
    assert!(!world.app.closed);
    assert!(world.status().contains("No room"), "{}", world.status());
    world.shortcut('n');
    assert_eq!(world.app.text(), "x");
}

#[test]
fn closing_with_unsaved_changes_asks() {
    let mut world = World::new();
    world.type_text("x");
    world.ui.backend_mut().pending.push_back(BackendEvent::CloseRequested);
    world.settle();
    assert!(!world.app.closed);
    // A second close box doesn't ask twice, and the alert's own close box keeps the document.
    world.ui.backend_mut().pending.push_back(BackendEvent::CloseRequested);
    world.settle();
    world.ui.dialog_window().unwrap().backend_mut().pending.push_back(BackendEvent::CloseRequested);
    world.settle();
    assert!(!world.app.closed);
    assert!(world.ui.dialog_window().is_none());
    world.ui.backend_mut().pending.push_back(BackendEvent::CloseRequested);
    world.settle();
    world.answer("Discard");
    assert!(world.app.closed);
}

#[test]
fn the_markdown_pane_shows_the_file_and_edits_it() {
    let mut world = World::new();
    world.open("a.md", "one **two**\n");
    world.shortcut('m');
    let pane = world.ui.find(Role::TextField, "Markdown Source").unwrap();
    assert_eq!(pane.value, "one **two**\n");
    world.click(pane.rect.x + 60, pane.rect.y + 12);
    world.press(Key::End, 0);
    world.type_text(" three");
    assert_eq!(world.app.text(), "one **two** three\n");
    let page = world.ui.find(Role::TextField, "Page").unwrap();
    assert_eq!(page.value, "one two three");
    // What the page does shows there too.
    let page_rect = page.rect;
    world.click(page_rect.x + page_rect.w as i32 / 2, page_rect.y + 90);
    world.type_text("!");
    let pane = world.ui.find(Role::TextField, "Markdown Source").unwrap();
    assert!(pane.value.contains('!'), "{}", pane.value);
    // Typing markup in the pane is markup.
    world.click(pane.rect.x + 60, pane.rect.y + 12);
    world.press(Key::Home, 0);
    world.type_text("# ");
    assert!(world.app.text().starts_with("# "));
}

#[test]
fn misspelled_words_are_marked_and_fixed_from_the_menu() {
    let mut world = World::new();
    world.type_text("I recieve teh mail");
    let wrong = world.app.misspelled();
    assert!(wrong.contains("recieve") && wrong.contains("teh"), "{wrong:?}");
    assert_eq!(wrong.len(), 2);
    world.press(Key::Home, Mods::CTRL);
    world.shortcut(';');
    assert!(world.ui.summary().contains("receive"), "{}", world.ui.summary());
    world.press(Key::Enter, 0);
    // Nothing's highlighted yet by the keyboard's arrow? The first choice is, as it opened by key.
    assert_eq!(world.app.text(), "I receive teh mail");
}

#[test]
fn a_word_can_be_added_and_is_remembered() {
    let mut world = World::new();
    world.type_text("Scrawlish thing");
    assert!(world.app.misspelled().contains("Scrawlish"));
    world.press(Key::Home, Mods::CTRL);
    world.shortcut(';');
    world.press(Key::Character('a'), 0);
    assert!(world.app.misspelled().is_empty());
    assert_eq!(world.disk[oscar_scrawl::WORDS_FILE], b"scrawlish\n");
    assert_eq!(world.app.text(), "Scrawlish thing");
}

#[test]
fn the_other_button_offers_spellings_over_the_word() {
    let mut world = World::new();
    world.type_text("recieve");
    let page = world.ui.find(Role::TextField, "Page").unwrap();
    // The first line of text, a little in from the margin.
    let (x, y) = (page.rect.x + 84 + 10 + 22, page.rect.y + 84 + 6);
    world.ui.input(Input::SecondaryPress { x, y });
    world.settle();
    assert!(world.ui.summary().contains("receive"), "{}", world.ui.summary());
}

#[test]
fn page_keys_and_lines_count() {
    let mut world = World::new();
    let long: String = (0..200).map(|n| format!("Paragraph {n}\n\n")).collect();
    world.open("long.md", &long);
    let text = world.status();
    assert!(text.contains("Page 1 of"), "{text}");
    assert!(!text.contains("Page 1 of 1\u{20}"), "{text}");
    world.press(Key::PageDown, 0);
    let page = world.ui.find(Role::ScrollArea, "").unwrap();
    assert!(!page.value.starts_with("0/"), "{}", page.value);
    world.press(Key::End, Mods::CTRL);
    assert!(world.status().contains("Line "), "{}", world.status());
    world.screenshot("05-long");
}

#[test]
fn a_toolbar_button_works_and_leaves_the_keyboard_alone() {
    let mut world = World::new();
    world.type_text("word");
    world.shortcut('a');
    world.click_named(Role::Button, "Italic");
    assert_eq!(world.app.text(), "*word*");
    world.press(Key::End, Mods::CTRL);
    world.type_text("!");
    // Typing at the end of italic text carries on in italic, and the keyboard never left the page.
    assert_eq!(world.app.text(), "*word!*");
}

#[test]
fn choosing_a_font_and_size_from_the_toolbar() {
    let mut world = World::new();
    world.type_text("word");
    world.shortcut('a');
    world.click_named(Role::Select, "Font");
    assert!(world.ui.summary().contains("TeX Gyre Heros"), "{}", world.ui.summary());
    let id = world.ui.find(Role::Select, "Font").unwrap().id;
    world.ui.invoke(id, oscar_ui::Action::Choose(1));
    world.settle();
    assert_eq!(world.app.text(), "[word]{font=\"TeX Gyre Heros\"}");
    let id = world.ui.find(Role::Select, "Size").unwrap().id;
    world.ui.invoke(id, oscar_ui::Action::Choose(6));
    world.settle();
    assert_eq!(world.app.text(), "[word]{font=\"TeX Gyre Heros\" size=16}");
}

#[test]
fn style_and_alignment_from_the_toolbar() {
    let mut world = World::new();
    world.type_text("title");
    let id = world.ui.find(Role::Select, "Style").unwrap().id;
    world.ui.invoke(id, oscar_ui::Action::Choose(1));
    world.settle();
    assert_eq!(world.app.text(), "# title");
    world.click_named(Role::Button, "Center");
    assert_eq!(world.app.text(), "::: {align=center}\n# title\n:::");
    assert_eq!(world.ui.find(Role::Button, "Center").unwrap().value, "on");
}

#[test]
fn a_footnote_from_the_toolbar_goes_to_the_end_to_be_typed() {
    let mut world = World::new();
    world.type_text("words");
    world.click_named(Role::Button, "Footnote");
    world.type_text("the note");
    assert_eq!(world.app.text(), "words[^1]\n\n[^1]: the note");
}

#[test]
fn undo_and_cut_and_paste_keep_formatting() {
    let mut world = World::new();
    world.type_text("one **two** three");
    // What was typed stays literal.
    assert_eq!(world.ui.find(Role::TextField, "Page").unwrap().value, "one **two** three");
    world.shortcut('a');
    world.press(Key::Backspace, 0);
    assert_eq!(world.app.text(), "");
    world.shortcut('z');
    assert_eq!(world.ui.find(Role::TextField, "Page").unwrap().value, "one **two** three");
}

#[test]
fn copied_text_pastes_with_its_formatting() {
    let mut world = World::new();
    world.open("a.md", "one **two** three\n\nnext\n");
    let page = world.ui.find(Role::TextField, "Page").unwrap();
    assert_eq!(page.value, "one two three\nnext");
    world.shortcut('a');
    world.shortcut('c');
    world.press(Key::End, Mods::CTRL);
    world.shortcut('v');
    assert!(world.app.text().matches("**two**").count() == 2, "{}", world.app.text());
}

#[test]
fn a_picture_is_copied_beside_the_document() {
    let mut world = World::new();
    world.open("dir/a.md", "text\n");
    let mut encoded = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut encoded, 2, 2);
        encoder.set_color(png::ColorType::Rgb);
        encoder.write_header().unwrap().write_image_data(&[255; 12]).unwrap();
    }
    world.disk.insert("dir/can.png".into(), encoded);
    world.click_named(Role::Button, "Picture");
    world.type_in_tool("can.png\n");
    assert!(world.disk.contains_key("dir/a.assets/can.png"), "{:?}", world.disk.keys());
    assert_eq!(world.app.text(), "text\n\n![can](a.assets/can.png)\n");
}

#[test]
fn the_ruler_sets_the_margins() {
    let mut world = World::new();
    world.type_text("text");
    let ruler = world.ui.find(Role::Group, "Ruler").unwrap();
    let x = ruler.rect.x + (ruler.rect.w as i32 - 18 - 714) / 2 + 84;
    let y = ruler.rect.y + 10;
    world.ui.input(Input::Pointer { x, y, down: true });
    world.ui.input(Input::Pointer { x: x + 21, y, down: true });
    world.ui.input(Input::Pointer { x: x + 21, y, down: false });
    world.settle();
    assert!(world.app.text().contains("left: 1.25in"), "{}", world.app.text());
    assert!(world.ui.find(Role::TextField, "Page").unwrap().value.ends_with("text"));
}

fn selection(world: &World) -> (oscar_ui::widgets::Place, oscar_ui::widgets::Place) {
    world.app.page_selection_for_tests(&world.ui)
}
fn place(block: usize, byte: usize) -> oscar_ui::widgets::Place {
    oscar_ui::widgets::Place { block, byte }
}

#[test]
fn arrows_cross_paragraphs() {
    let mut world = World::new();
    world.open("a.md", "one\n\ntwo\n");
    world.press(Key::Right, 0);
    world.press(Key::Right, 0);
    world.press(Key::Right, 0);
    assert_eq!(selection(&world).1, place(0, 3));
    world.press(Key::Right, 0);
    assert_eq!(selection(&world).1, place(1, 0));
    world.press(Key::Left, 0);
    assert_eq!(selection(&world).1, place(0, 3));
    world.press(Key::Down, 0);
    assert_eq!(selection(&world).1.block, 1);
    world.press(Key::Up, 0);
    assert_eq!(selection(&world).1.block, 0);
}

#[test]
fn shift_extends_and_typing_replaces_across_paragraphs() {
    let mut world = World::new();
    world.open("a.md", "one\n\ntwo\n");
    world.press(Key::Right, 0);
    world.press(Key::Down, Mods::SHIFT);
    assert_eq!(selection(&world), (place(0, 1), place(1, 1)));
    world.type_text("X");
    assert_eq!(world.ui.find(Role::TextField, "Page").unwrap().value, "oXwo");
    assert_eq!(world.app.text(), "oXwo\n");
}

#[test]
fn backspace_and_delete_join_paragraphs_at_their_edges() {
    let mut world = World::new();
    world.open("a.md", "one\n\ntwo\n");
    world.press(Key::Down, 0);
    world.press(Key::Home, 0);
    world.press(Key::Backspace, 0);
    assert_eq!(world.app.text(), "onetwo\n");
    assert_eq!(selection(&world).1, place(0, 3));
    world.press(Key::Enter, 0);
    assert_eq!(world.app.text(), "one\n\ntwo\n");
    world.press(Key::Left, 0);
    world.press(Key::Delete, 0);
    assert_eq!(world.app.text(), "onetwo\n");
}

#[test]
fn a_click_puts_the_caret_and_a_double_click_takes_the_word() {
    let mut world = World::new();
    world.open("a.md", "hello world\n");
    let page = world.ui.find(Role::TextField, "Page").unwrap();
    let (x, y) = (page.rect.x + 34 + 84 + 70, page.rect.y + 84 + 6);
    world.click(x, y);
    let (from, to) = selection(&world);
    assert_eq!(from, to);
    assert!(to.byte > 5, "{to:?}");
    world.click(x, y);
    let (from, to) = selection(&world);
    assert_eq!((from, to), (place(0, 6), place(0, 11)));
    world.type_text("there");
    assert_eq!(world.app.text(), "hello there\n");
}

#[test]
fn dragging_selects() {
    let mut world = World::new();
    world.open("a.md", "hello world\n");
    let page = world.ui.find(Role::TextField, "Page").unwrap();
    let (x, y) = (page.rect.x + 34 + 84, page.rect.y + 84 + 6);
    world.ui.input(Input::Pointer { x, y, down: true });
    world.ui.input(Input::Pointer { x: x + 200, y, down: true });
    world.ui.input(Input::Pointer { x: x + 200, y, down: false });
    world.settle();
    assert_eq!(selection(&world), (place(0, 0), place(0, 11)));
}

#[test]
fn the_status_bar_counts_a_selection() {
    let mut world = World::new();
    world.open("a.md", "one two three\n");
    assert!(world.status().contains("Words 3"), "{}", world.status());
    world.press(Key::End, Mods::SHIFT);
    assert!(world.status().contains("Words 3 of 3"), "{}", world.status());
}

#[test]
fn damage_never_leaves_stale_pixels() {
    let mut world = World::new();
    world.open("a.md", LETTER);
    world.press(Key::End, Mods::CTRL);
    world.type_text("and more");
    world.shortcut('m');
    world.press(Key::PageUp, 0);
    world.type_text("x");
    world.shortcut('m');
    world.ui.frame().unwrap();
    assert_eq!(world.ui.backend().pixels, world.ui.canvas().pixels());
}

#[test]
fn random_keys_cant_break_it() {
    let mut world = World::new();
    world.open("a.md", LETTER);
    world.shortcut('m');
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move |limit: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % limit
    };
    let keys = [
        Key::Left,
        Key::Right,
        Key::Up,
        Key::Down,
        Key::Home,
        Key::End,
        Key::Backspace,
        Key::Delete,
        Key::Enter,
        Key::PageUp,
        Key::PageDown,
        Key::Tab,
    ];
    let characters = "aZ *_`[]#-1.>\\é".chars().collect::<Vec<_>>();
    for _ in 0..1500 {
        match next(12) {
            0..=4 => {
                let c = characters[next(characters.len() as u64) as usize];
                world.press(Key::Character(c), 0);
            }
            5..=8 => {
                let key = keys[next(keys.len() as u64) as usize];
                let mods = [0, Mods::SHIFT, Mods::CTRL, Mods::SHIFT | Mods::CTRL][next(4) as usize];
                world.press(key, mods);
            }
            9 => {
                let c = ['z', 'y', 'b', 'i', 'u', 'x', 'c', 'v', 'a', 'm'][next(10) as usize];
                world.shortcut(c);
            }
            10 => {
                let (x, y) = (next(800) as i32, next(600) as i32);
                world.click(x, y);
                // A click can land on a menu or a prompt: leave it, and any prompt, behind.
                world.press(Key::Escape, 0);
            }
            _ => world.press(Key::Escape, 0),
        }
    }
    world.ui.frame().unwrap();
    assert_eq!(world.ui.backend().pixels, world.ui.canvas().pixels());
}

#[test]
fn composing_in_the_document_leaves_it_alone_until_the_commit() {
    use oscar_ui::{Preedit, PreeditSegment};
    let preedit = |text: &str| Preedit {
        utf8: text.into(),
        cursor: Some(text.len() as u32),
        segments: vec![PreeditSegment { len: text.len() as u32, emphasis: false }],
    };
    let mut world = World::new();
    world.type_text("ab");
    world.ui.preedit(&preedit("か"));
    world.settle();
    assert_eq!(world.app.text(), "ab", "nothing's typed yet");
    world.ui.preedit(&preedit("かな"));
    world.settle();
    world.ui.preedit(&Preedit::default());
    world.settle();
    assert_eq!(world.app.text(), "ab", "cancelled");
    world.ui.preedit(&preedit("か"));
    world.settle();
    world.ui.text("かな");
    world.settle();
    assert_eq!(world.app.text(), "abかな");
    // The caret ended up after it.
    world.type_text("c");
    assert_eq!(world.app.text(), "abかなc");
}

/// A line of a menu on the menu bar, read by opening that menu with its access letter.
fn menu_line(world: &mut World, access: char, name: &str) -> oscar_ui::Item {
    world.ui.input(Input::press(Key::Character(access), Mods(Mods::ALT)));
    world.settle();
    let menu = world.ui.describe().into_iter().find(|i| i.role == Role::Menu).expect("an open menu");
    world.press(Key::Escape, 0);
    let wanted = menu.items.iter().find(|i| i.name == name);
    wanted.cloned().unwrap_or_else(|| panic!("no {name} in {:?}", menu.items))
}

#[test]
fn the_edit_menu_says_what_can_be_done() {
    let mut world = World::new();
    assert!(!menu_line(&mut world, 'e', "Undo").enabled, "nothing to undo yet");
    assert!(!menu_line(&mut world, 'e', "Redo").enabled);
    assert!(!menu_line(&mut world, 'e', "Cut").enabled, "nothing selected");
    assert!(!menu_line(&mut world, 'e', "Copy").enabled);
    assert!(menu_line(&mut world, 'e', "Paste").enabled);
    assert!(!world.ui.find(Role::Button, "Undo").unwrap().enabled, "nor does the toolbar offer it");

    world.type_text("word");
    assert!(menu_line(&mut world, 'e', "Undo").enabled);
    assert!(world.ui.find(Role::Button, "Undo").unwrap().enabled);
    world.shortcut('a');
    assert!(menu_line(&mut world, 'e', "Cut").enabled);
    assert!(menu_line(&mut world, 'e', "Copy").enabled);

    world.shortcut('z');
    assert!(menu_line(&mut world, 'e', "Redo").enabled);
    assert_eq!(world.app.text(), "");
    assert!(!menu_line(&mut world, 'e', "Undo").enabled, "all undone");
}

#[test]
fn a_disabled_menu_item_cant_be_reached_or_chosen() {
    let mut world = World::new();
    world.ui.input(Input::press(Key::Character('e'), Mods(Mods::ALT)));
    world.settle();
    let menu = world.ui.describe().into_iter().find(|i| i.role == Role::Menu).unwrap();
    assert_eq!(menu.value, "Paste", "the keyboard starts past what's disabled");
    // Its access letter does nothing, and neither does a click on it.
    world.press(Key::Character('u'), 0);
    assert!(world.ui.describe().iter().any(|i| i.role == Role::Menu), "still open");
    let undo = menu.items.iter().find(|i| i.name == "Undo").unwrap();
    let (x, y) = (undo.rect.x + 20, undo.rect.y + 4);
    world.click(x, y);
    assert!(world.ui.describe().iter().any(|i| i.role == Role::Menu), "still open");
    world.press(Key::Escape, 0);
}

#[test]
fn the_format_menu_shows_whats_on_where_the_caret_is() {
    let mut world = World::new();
    world.open("a.md", "**bold** plain\n");
    assert!(menu_line(&mut world, 'o', "Bold").state.checked, "the caret's at the start");
    assert!(!menu_line(&mut world, 'o', "Italic").state.checked);
    assert!(menu_line(&mut world, 'o', "Align Left").state.checked);
    assert!(!menu_line(&mut world, 'o', "Center").state.checked);
    world.press(Key::End, 0);
    assert!(!menu_line(&mut world, 'o', "Bold").state.checked);
    world.shortcut('m');
    assert!(menu_line(&mut world, 'v', "Markdown").state.checked);
}

#[test]
fn everything_on_the_toolbars_is_in_a_menu() {
    let mut world = World::new();
    // A toolbar isn't in tab order, so the menus are how the keyboard reaches what's on it.
    for (access, name) in [
        ('f', "New"),
        ('f', "Open..."),
        ('f', "Save"),
        ('e', "Undo"),
        ('e', "Redo"),
        ('e', "Cut"),
        ('e', "Copy"),
        ('e', "Paste"),
        ('o', "Bullets"),
        ('o', "Numbers"),
        ('i', "Picture..."),
        ('i', "Footnote"),
        ('v', "Markdown"),
        ('o', "Style"),
        ('o', "Font"),
        ('o', "Size"),
        ('o', "Bold"),
        ('o', "Italic"),
        ('o', "Underline"),
        ('o', "Align Left"),
        ('o', "Center"),
        ('o', "Align Right"),
    ] {
        menu_line(&mut world, access, name);
    }
}

#[test]
fn the_format_menu_chooses_a_style_font_and_size_by_keyboard() {
    let mut world = World::new();
    world.type_text("word");
    world.shortcut('a');
    // Format, then down its Font submenu with the keyboard alone.
    world.ui.input(Input::press(Key::Character('o'), Mods(Mods::ALT)));
    world.settle();
    world.press(Key::Character('o'), 0);
    let menu = world.ui.describe().into_iter().find(|i| i.role == Role::Menu).unwrap();
    assert!(menu.items.iter().any(|i| i.name == "Font" && i.state.expanded), "{:?}", menu.items);
    assert!(menu.items.iter().any(|i| i.name == "TeX Gyre Heros"), "{:?}", menu.items);
    world.press(Key::Down, 0);
    world.press(Key::Enter, 0);
    assert_eq!(world.app.text(), "[word]{font=\"TeX Gyre Heros\"}");
    assert!(menu_line_in_submenu(&mut world, 'o', 'o', "TeX Gyre Heros").state.checked);
    assert!(!menu_line_in_submenu(&mut world, 'o', 'o', "TeX Gyre Termes").state.checked);
    // A style, from its submenu.
    world.ui.input(Input::press(Key::Character('o'), Mods(Mods::ALT)));
    world.settle();
    world.press(Key::Character('y'), 0);
    world.press(Key::Down, 0);
    world.press(Key::Enter, 0);
    assert!(world.app.text().starts_with("# "), "{}", world.app.text());
}

fn menu_line_in_submenu(world: &mut World, access: char, inner: char, name: &str) -> oscar_ui::Item {
    world.ui.input(Input::press(Key::Character(access), Mods(Mods::ALT)));
    world.settle();
    world.press(Key::Character(inner), 0);
    let menu = world.ui.describe().into_iter().find(|i| i.role == Role::Menu).unwrap();
    world.press(Key::Escape, 0);
    world.press(Key::Escape, 0);
    menu.items.iter().find(|i| i.name == name).cloned().unwrap_or_else(|| panic!("no {name}"))
}

#[test]
fn a_word_with_no_suggestions_says_so_on_a_line_that_cant_be_chosen() {
    let mut world = World::new();
    world.type_text("zzqxjvk");
    let page = world.ui.find(Role::TextField, "Page").unwrap();
    let (x, y) = (page.rect.x + 84 + 10 + 22, page.rect.y + 84 + 6);
    world.ui.input(Input::SecondaryPress { x, y });
    world.settle();
    let menu = world.ui.describe().into_iter().find(|i| i.role == Role::Menu).expect("a menu");
    let line = menu.items.iter().find(|i| i.name == "No Suggestions");
    assert!(line.is_some_and(|l| !l.enabled), "{:?}", menu.items);
}

#[test]
fn the_keyboard_reaches_the_ruler_and_moves_the_margins_with_ctrl_tab() {
    let mut world = World::new();
    world.type_text("text");
    let ruler = |world: &mut World| world.ui.find(Role::Group, "Ruler").unwrap();
    assert!(!ruler(&mut world).focused);
    for _ in 0..4 {
        if ruler(&mut world).focused {
            break;
        }
        world.press(Key::Tab, Mods::CTRL);
    }
    assert!(ruler(&mut world).focused);
    for _ in 0..2 {
        world.press(Key::Right, 0);
    }
    assert!(world.app.text().contains("left: 1.25in"), "{}", world.app.text());
    assert!(ruler(&mut world).focused, "it keeps the keyboard");
    assert_eq!(world.app.text().matches("text").count(), 1);
}

#[test]
fn menu_letters_work_by_where_their_latin_letter_is_on_arabic() {
    let arabic = |usage, letter, mods| Input::Key {
        usage,
        logical: Key::Character(letter),
        state: oscar_ui::KeyState::Press,
        mods: Mods(mods),
    };
    let mut world = World::new();
    world.type_text("word");
    world.shortcut('a');
    // Alt-O for Format, then O for its Font submenu, on the key with kha.
    world.ui.input(arabic(0x12, 'خ', Mods::ALT));
    world.settle();
    world.ui.input(arabic(0x12, 'خ', 0));
    world.ui.text("خ");
    world.settle();
    let menu = world.ui.describe().into_iter().find(|i| i.role == Role::Menu).expect("open");
    assert!(menu.items.iter().any(|i| i.name == "Font" && i.state.expanded), "{:?}", menu.items);
    world.press(Key::Escape, 0);
    world.press(Key::Escape, 0);
    assert_eq!(world.app.text(), "word", "and none of that typed anything");
    // A key that's no letter there stays with the menu, and goes nowhere.
    world.ui.input(arabic(0x12, 'خ', Mods::ALT));
    world.settle();
    world.ui.input(arabic(0x1d, 'ئ', 0));
    world.ui.text("ئ");
    world.settle();
    assert!(world.ui.describe().iter().any(|i| i.role == Role::Menu), "still open");
    world.press(Key::Escape, 0);
    assert_eq!(world.app.text(), "word");
}

// Block-level editing as a user does it: choosing a style, a list or an alignment, then typing.

fn choose_style(world: &mut World, index: usize) {
    let id = world.ui.find(Role::Select, "Style").unwrap().id;
    world.ui.invoke(id, oscar_ui::Action::Choose(index));
    world.settle();
}
fn kinds(world: &World) -> Vec<(Kind, String)> {
    parse(world.app.text()).blocks.iter().map(|b| (b.kind.clone(), b.text())).collect()
}

#[test]
fn a_heading_chosen_on_an_empty_line_takes_what_is_typed() {
    for (index, marks) in [(1, "#"), (2, "##"), (3, "###")] {
        let mut world = World::new();
        choose_style(&mut world, index);
        world.type_text("Title");
        assert_eq!(world.app.text(), format!("{marks} Title"));
        assert_eq!(kinds(&world), [(Kind::Heading(index as u8), "Title".into())]);
        assert_eq!(world.ui.find(Role::Select, "Style").unwrap().value, format!("Heading {index}"));
        world.press(Key::Enter, 0);
        world.type_text("body");
        assert_eq!(world.app.text(), format!("{marks} Title\n\nbody"));
        assert_eq!(world.ui.find(Role::Select, "Style").unwrap().value, "Body");
    }
    // After a paragraph, and with its space gone from the file.
    let mut world = World::new();
    world.type_text("first\n");
    choose_style(&mut world, 1);
    world.type_text("Head");
    assert_eq!(world.app.text(), "first\n\n# Head");
    let mut world = World::new();
    world.open("h.md", "#\n");
    world.type_text("Head");
    assert_eq!(world.app.text(), "# Head\n");
}
#[test]
fn an_alignment_chosen_on_an_empty_line_takes_what_is_typed() {
    let mut world = World::new();
    world.click_named(Role::Button, "Center");
    world.type_text("mid");
    assert_eq!(world.app.text(), "::: {align=center}\nmid\n:::");
    assert_eq!(world.ui.find(Role::Button, "Center").unwrap().value, "on");
    world.type_text("\nnext");
    assert_eq!(world.app.text(), "::: {align=center}\nmid\n\nnext\n:::");
    assert_eq!(kinds(&world), [(Kind::Paragraph, "mid".into()), (Kind::Paragraph, "next".into())]);
    world.click_named(Role::Button, "Align Left");
    assert_eq!(world.app.text(), "::: {align=center}\nmid\n:::\n\nnext");
    // On the empty line after a paragraph, what's typed goes there, not into the paragraph.
    let mut world = World::new();
    world.type_text("first\n");
    world.click_named(Role::Button, "Align Right");
    world.type_text("r");
    assert_eq!(world.app.text(), "first\n\n::: {align=right}\nr\n:::");
    assert_eq!(world.ui.find(Role::Button, "Align Right").unwrap().value, "on");
}
#[test]
fn enter_in_a_quote_continues_it_and_twice_ends_it() {
    let quoted = |world: &World| -> Vec<(u32, String)> { parse(world.app.text()).blocks.iter().map(|b| (b.quote, b.text())).collect() };
    let mut world = World::new();
    world.open("q.md", "> quoted\n\nafter\n");
    world.press(Key::End, 0);
    world.type_text("\nmore");
    assert_eq!(world.app.text(), "> quoted\n>\n> more\n\nafter\n");
    assert_eq!(quoted(&world), [(1, "quoted".into()), (1, "more".into()), (0, "after".into())]);
    world.type_text("\n\nout");
    assert_eq!(quoted(&world), [(1, "quoted".into()), (1, "more".into()), (0, "out".into()), (0, "after".into())]);
    // At the end of the file too.
    let mut world = World::new();
    world.open("q.md", "> quoted\n");
    world.press(Key::End, 0);
    world.type_text("\n\nout");
    assert_eq!(quoted(&world), [(1, "quoted".into()), (0, "out".into())]);
}
#[test]
fn backspace_at_the_start_of_a_list_item_makes_it_a_paragraph_of_its_own() {
    for (marker, next) in [("-", "-"), ("1.", "2.")] {
        let mut world = World::new();
        world.open("l.md", &format!("{marker} a\n{next} b\n\nafter\n"));
        world.press(Key::Down, 0);
        world.press(Key::Home, 0);
        world.press(Key::Backspace, 0);
        assert_eq!(world.app.text(), format!("{marker} a\n\nb\n\nafter\n"));
        assert_eq!(kinds(&world).len(), 3);
        assert_eq!(selection(&world), (place(1, 0), place(1, 0)));
        world.type_text("x");
        assert_eq!(parse(world.app.text()).blocks[1].text(), "xb");
    }
}
#[test]
fn taking_a_list_away_leaves_each_item_a_paragraph() {
    // All of a list made with Enter, which writes its items on lines next to each other.
    let mut world = World::new();
    world.click_named(Role::Button, "Bullets");
    world.type_text("a\nb\nc");
    world.shortcut('a');
    world.click_named(Role::Button, "Bullets");
    assert_eq!(world.app.text(), "a\n\nb\n\nc");
    assert_eq!(kinds(&world).len(), 3);
    // One item out of the middle.
    for (first, second, third) in [("-", "-", "-"), ("1.", "2.", "3.")] {
        let mut world = World::new();
        world.open("l.md", &format!("{first} a\n{second} b\n{third} c\n"));
        world.press(Key::Down, 0);
        let button = if first == "-" { "Bullets" } else { "Numbers" };
        world.click_named(Role::Button, button);
        let blocks = parse(world.app.text()).blocks;
        let shown: Vec<_> = blocks.iter().map(|b| (b.marker.is_some(), b.text())).collect();
        assert_eq!(shown, [(true, "a".into()), (false, "b".into()), (true, "c".into())], "{:?}", world.app.text());
    }
}

#[test]
fn enter_at_the_start_of_a_heading_opens_a_line_above_it() {
    let mut world = World::new();
    world.open("h.md", "# Title\n");
    world.press(Key::Enter, 0);
    assert_eq!(kinds(&world), [(Kind::Paragraph, "".into()), (Kind::Heading(1), "Title".into())]);
    assert_eq!(selection(&world), (place(1, 0), place(1, 0)));
    world.press(Key::Up, 0);
    world.type_text("above");
    assert_eq!(kinds(&world), [(Kind::Paragraph, "above".into()), (Kind::Heading(1), "Title".into())]);
}

#[test]
fn backspace_just_after_a_line_goes_to_the_end_of_the_paragraph_above() {
    let mut world = World::new();
    world.open("r.md", "above\n\n---\n\nbelow\n");
    world.press(Key::Down, 0);
    world.press(Key::Home, 0);
    world.press(Key::Backspace, 0);
    assert_eq!(world.app.text(), "above\n\n---\n\nbelow\n");
    assert_eq!(selection(&world), (place(0, 5), place(0, 5)));
}
#[test]
fn a_list_item_or_a_quote_can_be_a_heading() {
    for (source, heading, body) in [("- item\n", "- # item\n", "- item\n"), ("> quoted\n", "> ## quoted\n", "> quoted\n")] {
        let mut world = World::new();
        world.open("x.md", source);
        let level = if source.starts_with('-') { 1 } else { 2 };
        choose_style(&mut world, level);
        assert_eq!(world.app.text(), heading);
        assert_eq!(world.ui.find(Role::Select, "Style").unwrap().value, format!("Heading {level}"));
        choose_style(&mut world, 0);
        assert_eq!(world.app.text(), body);
    }
    // An empty item, then typing.
    let mut world = World::new();
    world.click_named(Role::Button, "Bullets");
    choose_style(&mut world, 2);
    world.type_text("Point");
    assert_eq!(world.app.text(), "- ## Point");
    assert_eq!(kinds(&world), [(Kind::Heading(2), "Point".into())]);
}

#[test]
fn enter_at_the_end_of_a_footnote_starts_another_paragraph_of_it() {
    let mut world = World::new();
    world.open("f.md", "one[^1]\n\n[^1]: note\n");
    world.ui.input(Input::press(Key::End, Mods(Mods::CTRL)));
    world.settle();
    world.type_text("\nmore");
    assert_eq!(world.app.text(), "one[^1]\n\n[^1]: note\n\n    more\n");
    let blocks = parse(world.app.text()).blocks;
    assert_eq!(blocks.iter().map(|b| (b.footnote, b.text())).collect::<Vec<_>>(), [(None, "one\u{b9}".into()), (Some(1), "note".into()), (Some(0), "more".into())]);
}
#[test]
fn enter_on_an_empty_item_inside_a_list_leaves_an_empty_line_there() {
    let mut world = World::new();
    world.open("l.md", "- a\n- b\n");
    world.press(Key::End, 0);
    world.type_text("\n\nbetween");
    let shown: Vec<_> = parse(world.app.text()).blocks.iter().map(|b| (b.marker.is_some(), b.text())).collect();
    assert_eq!(shown, [(true, "a".into()), (false, "between".into()), (true, "b".into())], "{:?}", world.app.text());
}

#[test]
fn a_line_break_at_the_end_of_a_paragraph_is_a_new_line_to_type_on() {
    let mut world = World::new();
    world.type_text("abc");
    world.press(Key::Enter, Mods::SHIFT);
    assert_eq!(world.ui.find(Role::TextField, "Page").unwrap().value, "abc\n");
    world.type_text("d");
    assert_eq!(world.app.text(), "abc\\\nd");
    assert_eq!(kinds(&world), [(Kind::Paragraph, "abc\nd".into())]);
}

#[test]
fn enter_on_the_empty_last_line_of_code_leaves_it() {
    for source in ["```\ncode\n```\n", "```\ncode\n```\n\nnext\n"] {
        let mut world = World::new();
        world.open("c.md", source);
        world.press(Key::End, 0);
        world.type_text("\n\nout");
        let blocks = kinds(&world);
        assert_eq!(blocks[0], (Kind::Code, "code".into()), "{:?}", world.app.text());
        assert_eq!(blocks[1], (Kind::Paragraph, "out".into()), "{:?}", world.app.text());
    }
}

// Helpers for driving the page by where things are drawn.
fn caret_rect(world: &World) -> oscar_ui::Rect {
    world.ui.backend().text_input.as_ref().map(|t| t.caret).unwrap_or_default()
}
fn page_value(world: &mut World) -> String {
    world.ui.find(Role::TextField, "Page").unwrap().value
}
const NAV: &str = "# Heading one\n\nFirst paragraph is here and it is long enough to wrap onto a second line when the page is narrow enough to need it, which it should be by now surely.\n\n\n\n- item one\n- item two\n\nlast[^1] line\n\n[^1]: A note.\n";
fn caret_at(w: &mut World, block: usize, byte: usize) -> (i32, i32) {
    // Put the caret there by keys from the top, and read where it's drawn.
    w.press(Key::Home, Mods::CTRL);
    for _ in 0..block { w.press(Key::Down, 0); w.press(Key::Home, 0); }
    while selection(w).1.block < block { w.press(Key::Down, 0); }
    w.press(Key::Home, 0);
    for _ in 0..200 { if selection(w).1.byte >= byte || selection(w).1.block != block { break; } w.press(Key::Right, 0); }
    let r = caret_rect(w);
    (r.x, r.y + r.h as i32 / 2)
}
fn pointer(w: &mut World, x: i32, y: i32, down: bool) { w.ui.input(Input::Pointer { x, y, down }); }
fn open_menu(w: &mut World, menu: &str) {
    let r = w.ui.describe().into_iter().find(|i| i.role == Role::MenuBar).unwrap().items.into_iter().find(|i| i.name == menu).unwrap().rect;
    w.click(r.x + r.w as i32 / 2, r.y + r.h as i32 / 2);
}
fn menu_items(w: &mut World, menu: &str) -> Vec<String> {
    open_menu(w, menu);
    let mut out = Vec::new();
    for i in w.ui.describe() {
        if i.role == Role::Menu {
            for it in i.items { out.push(format!("{}{}{}", it.name, if it.state.checked {" [x]"} else {""}, if it.enabled {""} else {" (off)"})); }
        }
    }
    w.press(Key::Escape, 0);
    out
}

#[test]
fn select_all_and_typing_replaces_everything() {
    let mut world = World::new();
    world.open("a.md", NAV);
    world.shortcut('a');
    world.type_text("X");
    assert_eq!(world.app.text(), "X\n");
    assert_eq!(page_value(&mut world), "X");
    assert_eq!(selection(&world), (place(0, 1), place(0, 1)));
    world.shortcut('z');
    assert_eq!(world.app.text(), NAV);
}

#[test]
fn select_all_and_delete_leaves_an_empty_document_to_type_in() {
    let mut world = World::new();
    world.open("a.md", "---\nfont: TeX Gyre Heros 12\n---\n\n# Title\n\n- one\n- two\n\n```\ncode\n```\n\nend[^1]\n\n[^1]: Note.\n");
    world.shortcut('a');
    world.press(Key::Backspace, 0);
    // The page setup stays: it isn't text that was selected.
    assert_eq!(world.app.text(), "---\nfont: TeX Gyre Heros 12\n---\n\n");
    assert_eq!(page_value(&mut world), "");
    world.type_text("new");
    assert_eq!(world.app.text(), "---\nfont: TeX Gyre Heros 12\n---\n\nnew");
    assert_eq!(page_value(&mut world), "new");
}

#[test]
fn deleting_into_the_footnotes_takes_the_notes_selected() {
    let mut world = World::new();
    world.open("a.md", "keep\n\ngo[^1] away\n\n[^1]: The note.\n");
    world.press(Key::Down, 0);
    world.press(Key::End, Mods::CTRL | Mods::SHIFT);
    assert_eq!(selection(&world), (place(1, 0), place(2, 9)));
    world.press(Key::Delete, 0);
    assert_eq!(page_value(&mut world), "keep\n");
    // An empty paragraph where the caret is, as after deleting any paragraph's text.
    assert_eq!(world.app.text(), "keep\n\n\n");
}

#[test]
fn deleting_from_code_through_a_list_takes_the_items_away() {
    let mut world = World::new();
    world.open("a.md", "```\ncode\n```\n\n- a\n- b\n\nend\n");
    world.press(Key::Right, 0);
    world.press(Key::Right, 0);
    world.press(Key::Down, Mods::SHIFT);
    world.press(Key::Down, Mods::SHIFT);
    world.press(Key::Down, Mods::SHIFT);
    assert_eq!(selection(&world).1.block, 3);
    world.press(Key::Delete, 0);
    let shown = page_value(&mut world);
    assert!(!shown.contains('a') && !shown.contains('b'), "{shown:?} / {:?}", world.app.text());
    assert!(!world.app.text().contains("- "), "{:?}", world.app.text());
}

#[test]
fn after_undo_in_the_markdown_pane_the_keyboard_stays_with_it() {
    let mut world = World::new();
    world.open("a.md", "# Title\n\nSome text.\n");
    world.shortcut('m');
    let pane = world.ui.find(Role::TextField, "Markdown Source").unwrap().rect;
    world.click(pane.x + 30, pane.y + 8);
    world.type_text("Z");
    assert_eq!(world.app.text(), "# TZitle\n\nSome text.\n");
    world.shortcut('z');
    assert_eq!(world.app.text(), "# Title\n\nSome text.\n");
    // Hiding the pane gives the page the keyboard, at the same place.
    world.shortcut('m');
    assert!(!world.app.pane_shown());
    world.type_text("Q");
    assert_eq!(world.app.text(), "# TQitle\n\nSome text.\n");
}
#[test]
fn page_keys_keep_the_column() {
    // A long line, then short ones a page goes through, as Up and Down go through them.
    let mut world = World::new();
    let text: String = core::iter::once(String::from("WWWWWWWWWWWW\n\n")).chain((0..60).map(|_| String::from("ab\n\n"))).collect();
    world.open("a.md", &text);
    for _ in 0..10 {
        world.press(Key::Right, 0);
    }
    world.press(Key::PageDown, 0);
    assert_eq!(selection(&world).1.byte, 2);
    world.press(Key::PageUp, 0);
    assert_eq!(selection(&world), (place(0, 10), place(0, 10)));
    world.press(Key::PageDown, 0);
    world.press(Key::Down, 0);
    world.press(Key::Home, Mods::CTRL);
    world.press(Key::End, 0);
    world.press(Key::Left, 0);
    world.press(Key::Left, 0);
    world.press(Key::PageDown, 0);
    world.press(Key::Up, 0);
    world.press(Key::PageUp, 0);
    assert_eq!(selection(&world), (place(0, 10), place(0, 10)));
}
fn shift(world: &mut World, state: oscar_ui::KeyState) {
    let mods = Mods(if state == oscar_ui::KeyState::Release { 0 } else { Mods::SHIFT });
    world.ui.input(Input::Key { usage: 0xe1, logical: Key::Shift, state, mods });
    world.settle();
}

#[test]
fn shift_and_a_click_extend_the_selection() {
    let mut world = World::new();
    world.open("a.md", NAV);
    let (ax, ay) = caret_at(&mut world, 0, 2);
    let (bx, by) = caret_at(&mut world, 3, 4);
    world.press(Key::Home, Mods::CTRL);
    world.click(ax, ay);
    world.after(1_000_000_000);
    shift(&mut world, oscar_ui::KeyState::Press);
    world.click(bx, by);
    shift(&mut world, oscar_ui::KeyState::Release);
    assert_eq!(selection(&world), (place(0, 2), place(3, 4)));
    // Back up the page, the same anchor.
    world.after(1_000_000_000);
    let (cx, cy) = caret_at(&mut world, 1, 5);
    world.press(Key::Home, Mods::CTRL);
    world.click(ax, ay);
    world.after(1_000_000_000);
    shift(&mut world, oscar_ui::KeyState::Press);
    world.click(cx, cy);
    world.after(1_000_000_000);
    world.click(bx, by);
    assert_eq!(world.app.page_selection_for_tests(&world.ui), (place(0, 2), place(3, 4)));
    shift(&mut world, oscar_ui::KeyState::Release);
    // Without Shift a click just puts the caret there.
    world.after(1_000_000_000);
    world.click(cx, cy);
    assert_eq!(selection(&world), (place(1, 5), place(1, 5)));
}
/// Lets time pass in steps of 50 ms, as it does for a held mouse button.
fn hold(world: &mut World, steps: u32) {
    for _ in 0..steps {
        world.after(50_000_000);
    }
}

#[test]
fn a_selection_dragged_past_the_page_keeps_scrolling() {
    let mut world = World::new();
    let text: String = (0..60).map(|i| format!("line {i} with some words\n\n")).collect();
    world.open("a.md", &text);
    let (x, y) = caret_at(&mut world, 0, 2);
    world.press(Key::Home, Mods::CTRL);
    pointer(&mut world, x, y, true);
    pointer(&mut world, x, 640, true);
    world.settle();
    let first = selection(&world).1.block;
    hold(&mut world, 10);
    let later = selection(&world).1.block;
    assert!(later > first + 5, "{first} then {later}");
    assert_eq!(selection(&world).0, place(0, 2));
    let page = world.ui.find(Role::TextField, "Page").unwrap().rect;
    assert!(page.y < 0, "scrolled: {page:?}");
    // Back inside, it stops; so does letting go.
    pointer(&mut world, x, 300, true);
    world.settle();
    let inside = selection(&world).1.block;
    hold(&mut world, 10);
    assert_eq!(selection(&world).1.block, inside);
    // Above the page, it goes back up.
    pointer(&mut world, x, 40, true);
    world.settle();
    hold(&mut world, 6);
    assert!(selection(&world).1.block < inside);
    pointer(&mut world, x, 40, false);
    world.settle();
    let done = selection(&world);
    hold(&mut world, 10);
    assert_eq!(selection(&world), done);
}
fn click_menu_item(w: &mut World, name: &str) {
    let item = w.ui.describe().into_iter().filter(|i| i.role == Role::Menu).flat_map(|i| i.items).find(|it| it.name == name).unwrap_or_else(|| panic!("no item {name}"));
    let r = item.rect;
    w.click(r.x + r.w as i32 / 2, r.y + r.h as i32 / 2);
}

fn submenu_items(w: &mut World, menu: &str, item: &str) -> Vec<String> {
    open_menu(w, menu);
    click_menu_item(w, item);
    let mut out = Vec::new();
    for i in w.ui.describe() {
        if i.role == Role::Menu {
            for it in i.items { if it.state.checked { out.push(format!("{} [x]", it.name)); } }
        }
    }
    w.press(Key::Escape, 0); w.press(Key::Escape, 0);
    out
}

#[test]
fn the_menus_say_what_can_be_done_and_what_is_on() {
    let mut world = World::new();
    assert_eq!(menu_items(&mut world, "Edit"), ["Undo (off)", "Redo (off)", "Cut (off)", "Copy (off)", "Paste", "Select All"]);
    world.open("a.md", "## Sub **bold** head\n\n- *item* one\n\n::: {align=right}\nright [big]{size=18 font=\"TeX Gyre Heros\"}\n:::\n");
    caret_at(&mut world, 0, 5);
    let on = |items: Vec<String>| items.into_iter().filter(|i| i.ends_with("[x]")).collect::<Vec<_>>();
    assert_eq!(on(menu_items(&mut world, "Format")), ["Bold [x]", "Align Left [x]"]);
    assert!(submenu_items(&mut world, "Format", "Style").contains(&"Heading 2 [x]".to_string()));
    caret_at(&mut world, 1, 2);
    assert_eq!(on(menu_items(&mut world, "Format")), ["Italic [x]", "Bullets [x]", "Align Left [x]"]);
    caret_at(&mut world, 2, 8);
    assert_eq!(on(menu_items(&mut world, "Format")), ["Align Right [x]"]);
    assert!(submenu_items(&mut world, "Format", "Font").contains(&"TeX Gyre Heros [x]".to_string()));
    assert!(submenu_items(&mut world, "Format", "Size").contains(&"18 [x]".to_string()));
    world.press(Key::Left, Mods::SHIFT);
    world.type_text("x");
    world.press(Key::Left, Mods::SHIFT);
    assert_eq!(menu_items(&mut world, "Edit"), ["Undo", "Redo (off)", "Cut", "Copy", "Paste", "Select All"]);
    world.shortcut('z');
    assert_eq!(menu_items(&mut world, "Edit")[1], "Redo");
}

// What the audit left open.

#[test]
fn delete_at_a_paragraphs_end_joins_the_heading_or_item_after_it() {
    for (source, joined) in [("para\n\n# Head\n", "paraHead\n"), ("para\n\n- item\n", "paraitem\n"), ("para\n\n> quoted\n", "paraquoted\n")] {
        let mut world = World::new();
        world.open("j.md", source);
        world.press(Key::End, 0);
        world.press(Key::Delete, 0);
        assert_eq!(world.app.text(), joined, "{source:?}");
        assert_eq!(selection(&world), (place(0, 4), place(0, 4)), "{source:?}");
    }
    // Backspace at the heading's start still takes its mark away first.
    let mut world = World::new();
    world.open("j.md", "para\n\n# Head\n");
    world.press(Key::Down, 0);
    world.press(Key::Home, 0);
    world.press(Key::Backspace, 0);
    assert_eq!(world.app.text(), "para\n\nHead\n");
}
#[test]
fn splitting_a_numbered_item_renumbers_the_ones_after_it() {
    let mut world = World::new();
    world.open("n.md", "1. one\n2. twotwo\n3. three\n");
    world.press(Key::Down, 0);
    world.press(Key::Home, 0);
    for _ in 0..3 {
        world.press(Key::Right, 0);
    }
    world.press(Key::Enter, 0);
    assert_eq!(world.app.text(), "1. one\n2. two\n3. two\n4. three\n");
}

#[test]
fn typing_after_deleting_a_bold_word_stays_bold() {
    // The selection deleted with Backspace, and with Delete.
    for key in [Key::Backspace, Key::Delete] {
        let mut world = World::new();
        world.open("b.md", "a **bold** c\n");
        world.press(Key::Home, 0);
        world.press(Key::Right, 0);
        world.press(Key::Right, 0);
        for _ in 0..4 {
            world.press(Key::Right, Mods::SHIFT);
        }
        world.press(key, 0);
        world.type_text("new");
        assert_eq!(world.app.text(), "a **new** c\n", "{key:?}");
    }
    // Backspacing a bold word to nothing, one letter at a time.
    let mut world = World::new();
    world.open("b.md", "a **bo**\n");
    world.press(Key::End, 0);
    world.press(Key::Backspace, 0);
    world.press(Key::Backspace, 0);
    world.type_text("it");
    assert_eq!(world.app.text(), "a **it**\n");
    // Moving the caret first forgets it.
    let mut world = World::new();
    world.open("b.md", "a **bold** c\n");
    world.press(Key::Home, 0);
    world.press(Key::Right, 0);
    world.press(Key::Right, 0);
    for _ in 0..4 {
        world.press(Key::Right, Mods::SHIFT);
    }
    world.press(Key::Delete, 0);
    world.press(Key::Right, 0);
    world.press(Key::Left, 0);
    world.type_text("x");
    assert_eq!(world.app.text(), "a x c\n");
}

#[test]
fn down_at_the_end_of_code_that_ends_the_file_leaves_it() {
    let mut world = World::new();
    world.open("c.md", "```\ncode\n```\n");
    world.press(Key::End, 0);
    world.press(Key::Down, 0);
    world.type_text("after");
    assert_eq!(world.app.text(), "```\ncode\n```\n\nafter\n");
    assert_eq!(kinds(&world).last().unwrap(), &(Kind::Paragraph, "after".into()));
    // From the middle of its last line too, and a second Down stays there.
    let mut world = World::new();
    world.open("c.md", "```\ncode\n```\n");
    world.press(Key::Right, 0);
    world.press(Key::Down, 0);
    world.press(Key::Down, 0);
    world.type_text("x");
    assert_eq!(world.app.text(), "```\ncode\n```\n\nx\n");
    // Undo takes the paragraph away again.
    world.press(Key::Character('z'), Mods::CTRL);
    world.press(Key::Character('z'), Mods::CTRL);
    assert_eq!(world.app.text(), "```\ncode\n```\n");
}


#[test]
fn the_paragraph_after_closing_code_is_only_written_when_typed_in() {
    // Ctrl+End reaches it too, and nothing is written by going there.
    let mut world = World::new();
    world.open("c.md", "text\n\n```\ncode\n```\n");
    world.press(Key::End, Mods::CTRL);
    assert_eq!(world.app.text(), "text\n\n```\ncode\n```\n");
    world.type_text("end");
    assert_eq!(world.app.text(), "text\n\n```\ncode\n```\n\nend\n");
    // Backspace there changes nothing in the file.
    let mut world = World::new();
    world.open("c.md", "```\ncode\n```\n");
    world.press(Key::End, Mods::CTRL);
    world.press(Key::Backspace, 0);
    assert_eq!(world.app.text(), "```\ncode\n```\n");
    // Select All runs into it, and what's typed replaces the file's text.
    let mut world = World::new();
    world.open("c.md", "a\n\n```\ncode\n```\n");
    world.press(Key::Character('a'), Mods::CTRL);
    world.type_text("new");
    assert_eq!(kinds(&world), [(Kind::Paragraph, "new".into())], "{:?}", world.app.text());
    // After a line and a picture at the end too.
    for source in ["text\n\n---\n", "![a](b.png)\n"] {
        let mut world = World::new();
        world.open("p.md", source);
        world.press(Key::End, Mods::CTRL);
        world.type_text("after");
        assert_eq!(kinds(&world).last().unwrap(), &(Kind::Paragraph, "after".into()), "{source:?}: {:?}", world.app.text());
    }
}

/// A configured backend, as a driver would pass one: everything the panel needs to know and nothing secret.
fn research_config() -> research::Config {
    research::Config {
        endpoint: String::from("https://webb3.tdf.sh"),
        label: String::new(),
        machine: String::from("pinkerton"),
        project: String::from("/Users/me/dev/dross"),
        brief: String::from("A post about the trashcan repo"),
        harness: String::from("stint"),
        model: String::from("gpt"),
        effort: String::from("high"),
    }
}

fn show_notes(world: &mut World) {
    world
        .ui
        .input(Input::press(Key::Character('v'), Mods(Mods::ALT)));
    world.settle();
    world.press(Key::Character('r'), 0);
    assert!(world.app.research_open(), "the notes panel opened");
}

/// Clicks Research and gives back what the driver was asked.
fn ask_research(world: &mut World) -> research::Ask {
    world.click_named(Role::Button, "Research");
    world.settle();
    world
        .app
        .take_research()
        .expect("the driver was asked to research")
}

fn note(
    id: &str,
    kind: research::Kind,
    title: &str,
    detail: &str,
    quote: &str,
    suggestion: &str,
) -> research::Note {
    research::Note {
        id: String::from(id),
        kind,
        title: String::from(title),
        detail: String::from(detail),
        uncertain: false,
        anchor: Some(research::Anchor {
            quote: String::from(quote),
            before: String::new(),
            after: String::new(),
        }),
        suggestion: Some(String::from(suggestion)),
        sources: vec![research::Source {
            title: String::from("The trashcan repo"),
            url: String::from("https://example.com/trashcan"),
        }],
    }
}

fn reply(ask: &research::Ask, notes: Vec<research::Note>) -> research::Reply {
    research::Reply {
        digest: ask.digest,
        notes,
        task: Some(String::from("test-task")),
        link: Some(String::from("https://webb3.test/t/1")),
    }
}

fn note_list(world: &mut World) -> oscar_ui::Rect {
    world.ui.frame().unwrap();
    world
        .ui
        .describe()
        .into_iter()
        .find(|info| info.role == Role::List && info.name == "Notes")
        .expect("the notes list")
        .items
        .first()
        .map(|item| item.rect)
        .unwrap_or_default()
}

fn click_note(world: &mut World, row: usize) {
    world.ui.frame().unwrap();
    let list = world
        .ui
        .describe()
        .into_iter()
        .find(|info| info.role == Role::List && info.name == "Notes")
        .expect("the notes list");
    let rect = list.items[row].rect;
    world.click(rect.x + 8, rect.y + rect.h as i32 / 2);
}

#[test]
fn research_notes_open_beside_the_page_and_leave_it_editable() {
    let mut world = World::new();
    let text = "# The trashcan repo\n\nThe trashcan repo is a project.\n";
    world.open("post.md", text);
    world
        .app
        .set_research_config(&mut world.ui, Some(research_config()));
    world.settle();
    show_notes(&mut world);
    let width = world.app.research_split_for_tests(&world.ui);
    assert!(
        width > 0 && width < WIDTH,
        "the page keeps some room: {width}"
    );
    assert!(world.ui.find(Role::List, "Notes").is_some());
    // The page still takes typing, and the notes don't change the file.
    world.click(100, 300);
    world.press(Key::End, Mods::CTRL);
    world.type_text(" More.");
    assert!(
        world.app.text().ends_with("More.\n"),
        "{:?}",
        world.app.text()
    );
    // And closing the panel gives the page all the room back.
    world
        .ui
        .input(Input::press(Key::Character('v'), Mods(Mods::ALT)));
    world.settle();
    world.press(Key::Character('r'), 0);
    assert!(!world.app.research_open());
}

#[test]
fn research_shows_notes_without_changing_the_prose_and_applies_only_the_chosen_one() {
    let mut world = World::new();
    let text =
        "# The trashcan repo\n\nThe trashcan repo is a project.\n\nI recieve mail about it.\n";
    world.open("post.md", text);
    world
        .app
        .set_research_config(&mut world.ui, Some(research_config()));
    world.settle();
    show_notes(&mut world);
    let ask = ask_research(&mut world);
    assert_eq!(ask.document, text);
    assert_eq!(ask.digest, research::digest(text));
    assert_eq!(ask.brief, "A post about the trashcan repo");
    let notes = vec![
        note(
            "g1",
            research::Kind::Grammar,
            "A misspelling",
            "It should be receive.",
            "recieve",
            "receive",
        ),
        note(
            "f1",
            research::Kind::Fact,
            "What it is",
            "A source says so.",
            "The trashcan repo is a project.",
            "The trashcan repo is an idea.",
        ),
    ];
    world.app.research_ready(&mut world.ui, reply(&ask, notes));
    world.settle();
    // Nothing was rewritten just because notes arrived.
    assert_eq!(world.app.text(), text);
    assert_eq!(world.app.notes_for_tests().len(), 2);
    assert!(
        world.ui.summary().contains("dross · pinkerton"),
        "{}",
        world.ui.summary()
    );
    // Sources and the actual task link can be copied without modifying the draft.
    world.click_named(Role::Button, "Copy sources");
    assert_eq!(world.ui.clipboard(), "https://webb3.test/t/1\nhttps://example.com/trashcan");
    assert_eq!(world.app.text(), text);
    // Choosing the grammar note and applying it changes exactly its anchor.
    click_note(&mut world, 0);
    world.click_named(Role::Button, "Apply");
    assert_eq!(world.app.text(), text.replace("recieve", "receive"));
    assert_eq!(world.app.notes_for_tests().len(), 1);
    assert_eq!(world.app.notes_for_tests()[0].id, "f1");
    // The other note is still there, and still applies to its own anchor.
    click_note(&mut world, 0);
    world.click_named(Role::Button, "Apply");
    assert_eq!(
        world.app.text(),
        text.replace("recieve", "receive").replace(
            "The trashcan repo is a project.",
            "The trashcan repo is an idea."
        )
    );
    assert!(world.app.notes_for_tests().is_empty());
    // The prose the notes never touched is byte for byte what the user wrote.
    assert!(world.app.text().ends_with("I receive mail about it.\n"));
}

#[test]
fn a_reply_for_another_snapshot_is_refused_as_stale() {
    let mut world = World::new();
    let text = "# Draft\n\nI recieve mail.\n";
    world.open("post.md", text);
    world
        .app
        .set_research_config(&mut world.ui, Some(research_config()));
    world.settle();
    show_notes(&mut world);
    let ask = ask_research(&mut world);
    let mut stale = reply(
        &ask,
        vec![note(
            "g1",
            research::Kind::Grammar,
            "A misspelling",
            "",
            "recieve",
            "receive",
        )],
    );
    stale.digest = ask.digest.wrapping_add(1);
    world.app.research_ready(&mut world.ui, stale);
    world.settle();
    assert!(
        world.app.notes_for_tests().is_empty(),
        "a reply for another document is not shown"
    );
    assert!(world.app.text() == text);
    assert!(
        world.ui.summary().contains("The document changed"),
        "{}",
        world.ui.summary()
    );
}

#[test]
fn an_anchor_that_is_gone_or_no_longer_unique_is_not_applied() {
    let mut world = World::new();
    let text = "# Draft\n\nI recieve mail.\n";
    world.open("post.md", text);
    world
        .app
        .set_research_config(&mut world.ui, Some(research_config()));
    world.settle();
    show_notes(&mut world);
    let ask = ask_research(&mut world);
    let notes = vec![note(
        "g1",
        research::Kind::Grammar,
        "A misspelling",
        "",
        "recieve",
        "receive",
    )];
    world.app.research_ready(&mut world.ui, reply(&ask, notes));
    world.settle();
    // The user edits the prose so that the same text is there twice.
    world.click(100, 300);
    world.press(Key::End, Mods::CTRL);
    world.type_text(" I recieve more.");
    let edited = String::from(world.app.text());
    click_note(&mut world, 0);
    world.click_named(Role::Button, "Apply");
    assert_eq!(
        world.app.text(),
        edited,
        "an ambiguous anchor applies nowhere"
    );
    assert_eq!(world.app.notes_for_tests().len(), 1);
    assert!(
        world.ui.summary().contains("The document changed"),
        "{}",
        world.ui.summary()
    );
    // Once the anchor is gone, it still changes nothing.
    world.shortcut('a');
    world.type_text("Nothing else.");
    let replaced = String::from(world.app.text());
    click_note(&mut world, 0);
    world.click_named(Role::Button, "Apply");
    assert_eq!(world.app.text(), replaced);
}

#[test]
fn notes_scroll_and_the_divider_moves() {
    let mut world = World::new();
    let text = "# Draft\n\nA line.\n";
    world.open("post.md", text);
    world
        .app
        .set_research_config(&mut world.ui, Some(research_config()));
    world.settle();
    show_notes(&mut world);
    let ask = ask_research(&mut world);
    let mut notes = Vec::new();
    for at in 0..24 {
        notes.push(note(
            &format!("n{at}"),
            research::Kind::Clarity,
            &format!("Clarity {at}"),
            "A long explanation that wraps in the panel, over a few lines, to give the list something to scroll.",
            "A line.",
            "A better line.",
        ));
    }
    world.app.research_ready(&mut world.ui, reply(&ask, notes));
    world.settle();
    let (offset, view) = world.app.notes_scroll_for_tests(&world.ui);
    assert_eq!(offset, 0);
    assert!(view > 0, "the notes have room: {view}");
    let rect = note_list(&mut world);
    world.ui.input(Input::Wheel {
        x: rect.x + 8,
        y: rect.y + 8,
        delta: -4,
    });
    world.settle();
    let (scrolled, _) = world.app.notes_scroll_for_tests(&world.ui);
    assert!(scrolled > 0, "the wheel scrolls the notes: {scrolled}");
    // The bar between the page and the notes moves, and the panel takes the room.
    let bar = world
        .ui
        .find(Role::Splitter, "Notes")
        .expect("the splitter")
        .rect;
    let before = world.app.research_split_for_tests(&world.ui);
    let (x, y) = (bar.x + before as i32 + 3, bar.y + 40);
    world.ui.input(Input::Pointer { x, y, down: true });
    world.ui.input(Input::Pointer {
        x: x - 60,
        y,
        down: true,
    });
    world.ui.input(Input::Pointer {
        x: x - 60,
        y,
        down: false,
    });
    world.settle();
    let after = world.app.research_split_for_tests(&world.ui);
    assert_eq!(
        after as i32,
        before as i32 - 60,
        "the divider moved the notes wider"
    );
    assert!(world.ui.find(Role::List, "Notes").is_some());
}

#[test]
fn notes_are_kept_beside_the_document_but_not_the_document_or_any_key() {
    let mut world = World::new();
    let text = "# Draft\n\nI recieve mail.\n";
    world.open("post.md", text);
    world
        .app
        .set_research_config(&mut world.ui, Some(research_config()));
    world.settle();
    show_notes(&mut world);
    let ask = ask_research(&mut world);
    let notes = vec![note(
        "g1",
        research::Kind::Grammar,
        "A misspelling",
        "Use receive.",
        "recieve",
        "receive",
    )];
    world.app.research_ready(&mut world.ui, reply(&ask, notes));
    world.settle();
    let sidecar = String::from_utf8(world.disk[".post.md.scrawl-notes"].clone()).unwrap();
    assert!(
        sidecar.contains("A post about the trashcan repo"),
        "the brief is kept"
    );
    assert!(
        !sidecar.contains("I recieve mail."),
        "the document itself isn't copied into the notes"
    );
    assert!(!sidecar.contains("device_key"), "no credentials");
    // Opening the document again brings the notes back.
    world.open("post.md", text);
    assert_eq!(world.app.notes_for_tests().len(), 1);
    assert_eq!(world.app.notes_for_tests()[0].id, "g1");
    assert_eq!(
        world.app.notes_digest_for_tests(),
        Some(research::digest(text))
    );
}

#[test]
fn without_configuration_the_panel_says_where_it_goes() {
    let mut world = World::new();
    world.open("post.md", "# Draft\n");
    show_notes(&mut world);
    let summary = world.ui.summary();
    assert!(summary.contains("Research isn't set up"), "{summary}");
    assert!(!summary.contains("webb3.json"), "{summary}");
    // Research asks the driver for nothing when there is no backend.
    world.click_named(Role::Button, "Research");
    world.settle();
    assert!(world.app.take_research().is_none());
}

#[test]
fn review_cards_follow_wrapped_passages_and_do_not_overlap() {
    let mut world = World::new();
    let text = format!("# Draft\n\n{}\n\nThe second passage is here.\n\n{}\n\nThe last passage is here.\n", "A long first paragraph to make the line wrap. ".repeat(8), "An intervening paragraph. ".repeat(28));
    world.open("review.md", &text);
    world.app.set_research_config(&mut world.ui, Some(research_config()));
    world.settle();
    show_notes(&mut world);
    let ask = ask_research(&mut world);
    world.app.research_ready(&mut world.ui, reply(&ask, vec![
        note("last", research::Kind::Fact, "Last", "Check the source.", "The last passage", "The final passage"),
        note("first", research::Kind::Clarity, "First", "A longer explanation of the passage that has to wrap in the margin.", "The second passage is here.", "The second passage is clear."),
        note("overlap", research::Kind::Grammar, "Overlap", "Another comment on overlapping text.", "second passage", "next passage"),
    ]));
    world.settle();
    let positions = world.app.annotation_positions_for_tests(&world.ui, false);
    assert_eq!(positions.iter().map(|p| p.0).collect::<Vec<_>>(), vec![1, 2, 0]);
    assert_eq!(positions[0].1, positions[0].2);
    assert!(positions[1].2 > positions[0].2);
    assert!(positions[2].1 > positions[1].1);
    click_note(&mut world, 1);
    world.screenshot("review-aligned");
    assert_eq!(world.app.note_selected_for_tests(), Some("first"));
    assert_eq!(world.app.text(), text);
    world.click_named(Role::Button, "Apply");
    assert_eq!(world.app.text(), text.replace("The second passage is here.", "The second passage is clear."));
    world.shortcut('z');
    assert_eq!(world.app.text(), text);
}

#[test]
fn managed_research_asks_for_sign_in_and_never_sends_before_project_choice() {
    let mut world = World::new();
    world.app.manage_research_context();
    world.open("draft.md", "# Draft\n\nA passage.");
    show_notes(&mut world);
    assert!(world.app.research_context_waiting());
    world.app.research_context_ready(&mut world.ui, Some("draft.md".into()), research::Context::SignIn);
    world.settle();
    assert!(world.ui.find(Role::Button, "Sign in").is_some());
    assert!(!world.ui.summary().contains("webb3.json"));
    world.click_named(Role::Button, "Sign in");
    assert!(world.app.research_context_waiting());
    let mut target = research_config();
    target.label = "Trashcan · Pinkerton".into();
    target.machine = "01a14193-61a9-7244-b962-3d433cb8e81c".into();
    world.app.research_context_ready(&mut world.ui, Some("draft.md".into()), research::Context::Targets { choices: vec![target.clone()], automatic: false });
    world.settle();
    assert!(world.ui.find(Role::Select, "Choose project").is_some());
    assert!(world.app.take_research().is_none());
    world.app.research_context_ready(&mut world.ui, Some("other.md".into()), research::Context::Targets { choices: vec![target.clone()], automatic: true });
    assert!(world.app.take_research().is_none());
    assert!(!world.ui.summary().contains(&target.machine));
    assert!(!world.ui.summary().contains(&target.project));
    world.screenshot("research-choose-project");
}
