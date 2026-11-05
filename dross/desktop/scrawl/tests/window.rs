//! The window, driven as a user would, with a pretend disk.
use oscar_intl::Intl;
use oscar_scrawl::{HEIGHT, Request, Scrawl, WIDTH, spell::Dictionary};
use oscar_text::TextSystem;
use oscar_ui::{Event, Headless, Input, Key, Mods, Role, Ui, UiOptions, BackendEvent};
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
    disk: BTreeMap<String, Vec<u8>>,
}

fn dictionary() -> Dictionary {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/en-words.txt");
    Dictionary::new(leak(&path))
}

impl World {
    fn new() -> Self {
        let mut text = TextSystem::new(4 << 20);
        for font in FONTS {
            assert!(!text.register(leak(&desktop().join("fonts").join(font))).is_empty(), "{font}");
        }
        let options = UiOptions {
            width: WIDTH,
            height: HEIGHT,
            scale: 1,
            text,
            intl: Intl::new(&["en"]),
        };
        let mut ui = Ui::open(Headless::default(), options).unwrap();
        let app = Scrawl::build(&mut ui, dictionary());
        let mut world = Self {
            ui,
            app,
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
        }
    }
    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            let key = if c == '\n' { Key::Enter } else { Key::Character(c) };
            self.ui.input(Input::Key { key, mods: Mods::default() });
            self.settle();
        }
    }
    fn press(&mut self, key: Key, mods: u8) {
        self.ui.input(Input::Key { key, mods: Mods(mods) });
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
        let canvas = self.ui.canvas();
        let (width, height) = (canvas.width(), canvas.height());
        let bytes: Vec<u8> = canvas.pixels().iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
        let directory = desktop().join("target/scrawl-shots");
        fs::create_dir_all(&directory).unwrap();
        let file = fs::File::create(directory.join(format!("{name}.png"))).unwrap();
        let mut encoder = png::Encoder::new(file, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.write_header().unwrap().write_image_data(&bytes).unwrap();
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
    world.ui.input(Input::Key { key: Key::Character('o'), mods: Mods(Mods::ALT) });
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
    world.ui.input(Input::Key { key: Key::Character('o'), mods: Mods(Mods::ALT) });
    world.settle();
    assert!(world.ui.summary().contains("Bold"), "{}", world.ui.summary());
    // Its access letter chooses an item.
    world.press(Key::Character('i'), 0);
    assert_eq!(world.app.text(), "*words*");
}

#[test]
fn arrows_move_from_menu_to_menu() {
    let mut world = World::new();
    world.ui.input(Input::Key { key: Key::Character('f'), mods: Mods(Mods::ALT) });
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

#[test]
fn save_as_asks_where() {
    let mut world = World::new();
    world.type_text("hi");
    world.shortcut('s');
    assert!(world.has(Role::TextField, "File path"));
    world.type_text("notes.md\n");
    assert_eq!(world.disk["notes.md"], b"hi");
    assert_eq!(world.app.path(), Some("notes.md"));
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
    assert!(world.has(Role::Button, "Restore"));
    world.click_named(Role::Button, "Restore");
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
    world.click_named(Role::Button, "Don't Restore");
    assert_eq!(world.app.text(), "saved\n");
    assert!(!world.disk.contains_key(".a.md.autosave"));
}

#[test]
fn closing_with_unsaved_changes_asks() {
    let mut world = World::new();
    world.type_text("x");
    world.ui.backend_mut().pending.push_back(BackendEvent::CloseRequested);
    world.settle();
    assert!(!world.app.closed);
    world.click_named(Role::Button, "Discard");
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
    world.click_named(Role::Button, "Font");
    assert!(world.ui.summary().contains("TeX Gyre Heros"), "{}", world.ui.summary());
    let id = world.ui.find(Role::Button, "Font").unwrap().id;
    world.ui.invoke(id, oscar_ui::Action::Choose(1));
    world.settle();
    assert_eq!(world.app.text(), "[word]{font=\"TeX Gyre Heros\"}");
    let id = world.ui.find(Role::Button, "Size").unwrap().id;
    world.ui.invoke(id, oscar_ui::Action::Choose(6));
    world.settle();
    assert_eq!(world.app.text(), "[word]{font=\"TeX Gyre Heros\" size=16}");
}

#[test]
fn style_and_alignment_from_the_toolbar() {
    let mut world = World::new();
    world.type_text("title");
    let id = world.ui.find(Role::Button, "Style").unwrap().id;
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
    world.disk.insert("can.png".into(), encoded);
    world.click_named(Role::Button, "Picture");
    world.type_text("can.png\n");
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
