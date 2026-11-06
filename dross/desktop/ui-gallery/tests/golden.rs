//! Every scene must match its golden. The frames the backend received must match a full repaint,
//! so damage tracking can't leave stale pixels. To accept a change after looking at it:
//! `UPDATE_GOLDENS=1 cargo test -p oscar-ui-gallery --test golden`.
//! Each run writes what it drew to `target/ui-actual`, where a failure can be compared with `golden`.
//!
//! `CONTROLS` holds a scene for each control with its states side by side, which are then drawn in
//! each of `LOCALES` at each of `SCALES`. To add a control, write a function that builds its window,
//! add it to `CONTROLS` with a size, run the command above and look at the pictures: `en-XA` shows
//! what's hardcoded or cut off, and `ar-XB` what doesn't mirror. A scene's words must come from the
//! catalog (`s.say(m::...)` where a control takes plain text), or the pseudo-locales can't reach them.
//! Pictures of the first scale are kept in `golden/controls`; the manifest there covers both.
use oscar_intl::{Intl, Msg};
use oscar_text::{Align as TextAlign, Span, Truncate};
use oscar_ui::{
    AnyId, FileDialog, FileEntry, Headless, Id, Input, Key, Mods, TextSystem, Ui, UiOptions,
    widgets::{
        Align, Block, BlockRow, Button, Cell, Column, Document, Frame, Icon, Label, List, ListRow, Mark,
        MenuBar, MenuEntry, MenuItem, Place, RichBlock, RichEditor, RichLine, Row, Ruler, Scroll, Section,
        Select, Separator, Sheet, Split, TabBar, TextArea, ToolButton,
    },
};
use oscar_ui_gallery::{SCENES, m, manifest_line, play};
use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

const FONTS: &[&str] = &[
    "fonts/NotoSans-Regular.ttf",
    "fonts/NotoSansMono-Regular.ttf",
    "fonts/NotoSansArabic-Regular.ttf",
    "fonts/NotoSansHebrew-Regular.ttf",
    "fonts/NotoSansDevanagari-Regular.ttf",
    "fonts/NotoSansThai-Regular.ttf",
    "fonts/cjk/NotoSansCJKjp-Regular.otf",
];

fn desktop() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}
fn text() -> TextSystem {
    let mut system = TextSystem::new(4 << 20);
    for font in FONTS {
        let file = desktop().join(font);
        let bytes = fs::read(&file)
            .unwrap_or_else(|_| panic!("{} missing; run fonts/fetch.sh", file.display()));
        assert!(
            !system
                .register(Box::leak(bytes.into_boxed_slice()))
                .is_empty()
        );
    }
    system
}
fn write_png(path: &Path, width: u32, height: u32, pixels: &[u32]) {
    let file = fs::File::create(path).unwrap();
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().unwrap();
    let bytes: Vec<u8> = pixels
        .iter()
        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
        .collect();
    writer.write_image_data(&bytes).unwrap();
}

#[test]
fn scenes_match_goldens() {
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("golden");
    let update = env::var_os("UPDATE_GOLDENS").is_some();
    let actual = desktop().join("target/ui-actual");
    fs::create_dir_all(&actual).unwrap();
    let expected = fs::read_to_string(golden.join("manifest.txt")).unwrap_or_default();
    let mut manifest = String::new();
    let mut failures = Vec::new();
    for scene in SCENES {
        let (ui, _) = play(Headless::default(), text(), scene).unwrap();
        let canvas = ui.canvas();
        let (width, height) = (canvas.width(), canvas.height());
        // What reached the backend through damage is what a full paint would show.
        assert_eq!(
            ui.backend().pixels,
            canvas.pixels(),
            "{}: stale pixels",
            scene.name
        );
        let line = manifest_line(scene.name, width, height, canvas.pixels());
        write_png(
            &actual.join(format!("{}.png", scene.name)),
            width,
            height,
            canvas.pixels(),
        );
        if update {
            write_png(
                &golden.join(format!("{}.png", scene.name)),
                width,
                height,
                canvas.pixels(),
            );
        } else if !expected.lines().any(|l| l == line.trim_end()) {
            failures.push(scene.name);
        }
        manifest.push_str(&line);
    }
    if update {
        fs::write(golden.join("manifest.txt"), manifest).unwrap();
    }
    assert!(
        failures.is_empty(),
        "changed: {failures:?}; compare target/ui-actual with ui-gallery/golden"
    );
}

/// One control and its states, in a window of this logical size.
struct Control {
    name: &'static str,
    width: u32,
    height: u32,
    build: fn(&mut Stage),
}

const LOCALES: &[&str] = &["en", "en-XA", "ar-XB"];
const SCALES: &[u32] = &[1, 2];
const CONTROLS: &[Control] = &[
    Control { name: "label", width: 300, height: 270, build: label },
    Control { name: "button", width: 420, height: 80, build: button },
    Control { name: "text-field", width: 300, height: 180, build: text_field },
    Control { name: "text-lines", width: 300, height: 200, build: text_lines },
    Control { name: "text-document", width: 300, height: 110, build: text_document },
    Control { name: "list", width: 400, height: 200, build: list },
    Control { name: "list-rows", width: 360, height: 310, build: list_rows },
    Control { name: "select", width: 300, height: 90, build: select },
    Control { name: "select-open", width: 200, height: 120, build: select_open },
    Control { name: "select-options", width: 300, height: 90, build: select_options },
    Control { name: "select-disabled", width: 200, height: 120, build: select_disabled },
    Control { name: "text-empty", width: 300, height: 150, build: text_empty },
    Control { name: "text-secret", width: 300, height: 130, build: text_secret },
    Control { name: "row-wrap", width: 240, height: 130, build: row_wrap },
    Control { name: "button-link", width: 300, height: 40, build: button_link },
    Control { name: "menu-bar", width: 300, height: 40, build: menu_bar },
    Control { name: "menu-open", width: 300, height: 190, build: menu_open },
    Control { name: "menu-keyboard", width: 300, height: 190, build: menu_keyboard },
    Control { name: "menu-tall", width: 200, height: 90, build: menu_tall },
    Control { name: "tab-bar", width: 400, height: 50, build: tab_bar },
    Control { name: "tool-button", width: 200, height: 40, build: tool_button },
    Control { name: "separator", width: 200, height: 40, build: separator },
    Control { name: "frame", width: 300, height: 130, build: frame },
    Control { name: "scroll", width: 400, height: 110, build: scroll },
    Control { name: "split", width: 400, height: 170, build: split },
    Control { name: "ruler", width: 460, height: 60, build: ruler },
    Control { name: "document", width: 420, height: 340, build: document },
    Control { name: "rich-editor", width: 420, height: 300, build: rich_editor },
    Control { name: "file-open", width: 460, height: 260, build: file_open },
    Control { name: "tooltip", width: 300, height: 70, build: tooltip },
];

/// A scene's window, and what a user can do to it.
struct Stage {
    ui: Ui<Headless>,
    scale: i32,
}
impl Stage {
    /// A control's text in this window's language, for those that take text rather than a message.
    fn say(&self, message: Msg) -> String {
        self.ui.intl().format(&message)
    }
    /// The middle of a control, in logical pixels.
    fn middle(&mut self, id: impl Into<AnyId>) -> (i32, i32) {
        let id = id.into();
        let info = self.ui.describe().into_iter().find(|i| i.id == id).expect("not in the window");
        (info.rect.x + info.rect.w as i32 / 2, info.rect.y + info.rect.h as i32 / 2)
    }
    fn pointer(&mut self, (x, y): (i32, i32), down: bool) {
        self.ui.input(Input::Pointer { x: x * self.scale, y: y * self.scale, down });
    }
    /// Presses on a control and holds it there.
    fn press(&mut self, id: impl Into<AnyId>) {
        let at = self.middle(id);
        self.pointer(at, false);
        self.pointer(at, true);
    }
    fn key(&mut self, key: Key, mods: u8) {
        match key {
            Key::Character(c) if mods == 0 => self.ui.type_text(c.encode_utf8(&mut [0; 4])),
            _ => self.ui.input(Input::press(key, Mods(mods))),
        }
    }
    /// Leaves the pointer on a control until its tooltip shows.
    fn rest_on(&mut self, id: impl Into<AnyId>) {
        let at = self.middle(id);
        self.pointer(at, false);
        self.ui.backend_mut().clock += 1_000_000_000;
        let now = self.ui.backend().clock;
        while self.ui.wait(now).unwrap() != oscar_ui::Event::Timeout {}
    }
    /// A column filling the window, to build in.
    fn body(&mut self) -> Id<Column> {
        let root = self.ui.root();
        let body = self.ui.add(root, Column::new().padding(8));
        self.ui.set_flex(body, 1);
        body
    }
}

fn label(s: &mut Stage) {
    let body = s.body();
    s.ui.add(body, Label::new(m::wrap_note()));
    s.ui.add(body, Label::new(m::cut_note()).truncate(Truncate::End));
    s.ui.add(body, Label::new(m::cut_note()).truncate(Truncate::Middle));
    s.ui.add(body, Label::new(m::large_text()).size(20));
    let quiet = s.ui.add(body, Label::new(m::disabled_label()));
    s.ui.set_enabled(quiet, false);
    s.ui.add(body, Label::new(m::centered()).center());
    s.ui.add(body, Label::new(m::at_the_end()).end());
    s.ui.add(body, Label::new(m::code_line()).mono());
    s.ui.add(body, Label::plain("مرحبا Oscar 123"));
}

fn button(s: &mut Stage) {
    let body = s.body();
    let top = s.ui.add(body, Row::new());
    s.ui.add(top, Button::new(m::save()).default());
    s.ui.add(top, Button::new(m::cancel()).cancel());
    let off = s.ui.add(top, Button::new(m::open()));
    s.ui.set_enabled(off, false);
    let focused = s.ui.add(top, Button::new(m::edit()));
    let pressed = s.ui.add(top, Button::new(m::undo()));
    s.ui.add(body, Button::new(m::long_action()));
    s.press(pressed);
    s.ui.focus(focused);
}

fn text_field(s: &mut Stage) {
    let body = s.body();
    let filled = s.ui.add(body, TextArea::field().label(m::name()));
    s.ui.update(filled, |f, cx| f.set_text(cx, "report.txt"));
    let other = s.ui.add(body, TextArea::field().label(m::name()));
    s.ui.update(other, |f, cx| f.set_text(cx, "مرحبا بالعالم"));
    let selected = s.ui.add(body, TextArea::field().label(m::name()));
    s.ui.update(selected, |f, cx| f.set_text(cx, "report مرحبا final"));
    let empty = s.ui.add(body, TextArea::field().label(m::name()));
    let off = s.ui.add(body, TextArea::field().label(m::name()));
    s.ui.update(off, |f, cx| f.set_text(cx, "report.txt"));
    s.ui.set_enabled(off, false);
    let row = s.ui.add(body, Row::new());
    s.ui.add(row, Label::new(m::name()));
    let long = s.ui.add(row, TextArea::field().label(m::name()));
    s.ui.set_flex(long, 1);
    let text = s.say(m::cut_note());
    s.ui.update(long, |f, cx| f.set_text(cx, &text));
    s.ui.focus(selected);
    s.ui.update(selected, |f, cx| f.select(cx, 7..17));
    s.ui.focus(empty);
}

fn text_lines(s: &mut Stage) {
    let body = s.body();
    let two = s.ui.add(body, TextArea::lines(2, 3).label(m::notes()));
    let text = s.say(m::paragraph());
    s.ui.update(two, |f, cx| f.set_text(cx, &text));
    let off = s.ui.add(body, TextArea::lines(2, 2).label(m::notes()));
    s.ui.update(off, |f, cx| f.set_text(cx, "first line\nשלום second"));
    s.ui.set_enabled(off, false);
    let empty = s.ui.add(body, TextArea::lines(2, 3).label(m::notes()));
    s.ui.focus(empty);
}

fn text_document(s: &mut Stage) {
    let root = s.ui.root();
    let doc = s.ui.add(root, TextArea::document().label(m::notes()));
    s.ui.set_flex(doc, 1);
    let line = s.say(m::paragraph());
    let text = vec![line; 6].join("\n");
    s.ui.update(doc, |f, cx| f.set_text(cx, &text));
    s.ui.focus(doc);
}

fn text_empty(s: &mut Stage) {
    let body = s.body();
    s.ui.add(body, TextArea::field().label(m::name()).placeholder(m::type_a_name()));
    let focused = s.ui.add(body, TextArea::field().label(m::name()).placeholder(m::type_a_name()));
    s.ui.add(body, TextArea::lines(2, 2).label(m::notes()).placeholder(m::add_notes()));
    s.ui.focus(focused);
}

fn text_secret(s: &mut Stage) {
    let body = s.body();
    let filled = s.ui.add(body, TextArea::secret().label(m::name()));
    s.ui.update(filled, |f, cx| f.set_text(cx, "e\u{301}xample"));
    let selected = s.ui.add(body, TextArea::secret().label(m::name()));
    s.ui.update(selected, |f, cx| {
        f.set_text(cx, "example");
        f.select(cx, 2..5);
    });
    s.ui.add(body, TextArea::secret().label(m::name()).placeholder(m::type_a_name()));
    s.ui.focus(selected);
}

fn row_wrap(s: &mut Stage) {
    let body = s.body();
    let row = s.ui.add(body, Row::new().wrap().gap(4));
    for message in [m::save(), m::cancel(), m::open(), m::edit(), m::undo()] {
        s.ui.add(row, Button::new(message));
    }
    s.ui.add(row, Label::new(m::size()));
    let end = s.ui.add(body, Row::new().wrap().gap(4).at_end());
    s.ui.add(end, Button::new(m::long_action()));
    s.ui.add(end, Button::new(m::save()));
}

fn button_link(s: &mut Stage) {
    let body = s.body();
    let row = s.ui.add(body, Row::new());
    s.ui.add(row, Button::new(m::open_it()).link());
    let focused = s.ui.add(row, Button::new(m::open_it()).link());
    let off = s.ui.add(row, Button::new(m::open_it()).link());
    s.ui.set_enabled(off, false);
    s.ui.focus(focused);
}

fn list(s: &mut Stage) {
    let root = s.ui.root();
    let row = s.ui.add(root, Row::new().padding(8).align(Align::Stretch));
    s.ui.set_flex(row, 1);
    let mut lists = Vec::new();
    for _ in 0..2 {
        let frame = s.ui.add(row, Frame::sunken().padding(1));
        s.ui.set_flex(frame, 1);
        let view = s.ui.add(frame, Scroll::new());
        let list = s.ui.add(view, List::new());
        let rows = vec![
            ListRow::heading("heading", s.say(m::heading())),
            ListRow::item("title", s.say(m::row_title())).detail(s.say(m::row_detail())),
            ListRow::item("note", s.say(m::wrap_note())),
            ListRow::item("arabic", "مرحبا بالعالم.txt"),
            ListRow::item("report", "report.txt"),
        ];
        s.ui.update(list, |l, cx| {
            l.set_rows(cx, rows);
            l.select_key("title");
        });
        lists.push((frame, list));
    }
    s.ui.focus(lists[0].1);
    s.ui.set_enabled(lists[1].0, false);
}

fn list_rows(s: &mut Stage) {
    let root = s.ui.root();
    let view = s.ui.add(root, Scroll::new());
    s.ui.set_flex(view, 1);
    let list = s.ui.add(view, List::new());
    let (title, item, age) = (s.say(m::row_title()), s.say(m::list_item()), s.say(m::row_age()));
    let colored = RichLine::new().push(&s.say(m::folder()), Some(0x1f6f43)).push(" · ", None).push(&s.say(m::row_detail()), None);
    let rows = vec![
        ListRow::heading("heading", s.say(m::heading())).trailing("3"),
        ListRow::item("selected", title.clone()).mark(Mark::Dot(0x2255aa)).trailing(age.clone()).detail(colored.clone()),
        ListRow::item("badged", title.clone()).badge(12).trailing(age).detail(colored),
        ListRow::disclosure("open", title.clone(), true),
        ListRow::item("child", item.clone()).depth(1).mark(Mark::Icon(ARROW, 0x8a3324)),
        ListRow::item("deeper", item).depth(2).mark(Mark::Dot(0x2255aa)),
        ListRow::disclosure("closed", title, false).chevron_only(),
        ListRow::item("wrapped", s.say(m::wrap_note())).title_lines(2),
        ListRow::action("more", s.say(m::show_more())),
        ListRow::message("none", s.say(m::no_items())),
    ];
    s.ui.update(list, |l, cx| {
        l.set_rows(cx, rows);
        l.select_key("selected");
    });
}

fn sizes(s: &Stage) -> Vec<String> {
    vec![s.say(m::small()), s.say(m::medium()), s.say(m::large())]
}

fn select(s: &mut Stage) {
    let body = s.body();
    let top = s.ui.add(body, Row::new());
    let chosen = s.ui.add(top, Select::new(m::size(), sizes(s)));
    s.ui.update(chosen, |c, _| c.set_chosen(Some(1)));
    let off = s.ui.add(top, Select::new(m::size(), sizes(s)));
    s.ui.update(off, |c, _| c.set_chosen(Some(0)));
    s.ui.set_enabled(off, false);
    let bottom = s.ui.add(body, Row::new());
    s.ui.add(bottom, Label::new(m::size()));
    let focused = s.ui.add(bottom, Select::new(m::size(), sizes(s)));
    s.ui.add(bottom, Select::new(m::size(), sizes(s)));
    s.ui.focus(focused);
}

fn select_open(s: &mut Stage) {
    let body = s.body();
    let open = s.ui.add(body, Row::new());
    let choice = s.ui.add(open, Select::new(m::size(), sizes(s)));
    s.ui.update(choice, |c, _| c.set_chosen(Some(1)));
    s.press(choice);
}

fn select_options(s: &mut Stage) {
    let body = s.body();
    let top = s.ui.add(body, Row::new());
    s.ui.add(top, Select::new(m::size(), sizes(s)).placeholder(m::choose_one()));
    let narrow = s.ui.add(top, Select::new(m::size(), vec![s.say(m::long_action())]).width_between(60, 120));
    s.ui.update(narrow, |c, _| c.set_chosen(Some(0)));
    let bottom = s.ui.add(body, Row::new());
    s.ui.add(bottom, Select::new(m::size(), sizes(s)).placeholder(m::long_action()).width_between(60, 120));
    let wide = s.ui.add(bottom, Select::new(m::size(), sizes(s)).width_between(140, 140));
    s.ui.update(wide, |c, _| c.set_chosen(Some(0)));
}

fn select_disabled(s: &mut Stage) {
    let body = s.body();
    let open = s.ui.add(body, Row::new());
    let choice = s.ui.add(open, Select::new(m::size(), sizes(s)));
    s.ui.update(choice, |c, _| {
        c.set_chosen(Some(0));
        c.set_option_enabled(1, false);
    });
    s.press(choice);
}

fn file_menu() -> Vec<MenuEntry> {
    let item = |label: oscar_ui::Msg, shortcut: &str, command| {
        let line = MenuItem::new(label, command);
        MenuEntry::Item(if shortcut.is_empty() { line } else { line.shortcut(shortcut) })
    };
    vec![
        item(m::item_new(), "Ctrl+N", 1),
        item(m::item_open(), "Ctrl+O", 2),
        MenuEntry::Separator,
        item(m::item_save(), "Ctrl+S", 3),
        item(m::item_save_as(), "", 4),
        MenuEntry::Separator,
        item(m::item_quit(), "Ctrl+Q", 5),
    ]
}
fn menus(s: &mut Stage) -> Id<MenuBar> {
    let root = s.ui.root();
    let bar = MenuBar::new()
        .menu(m::menu_file(), file_menu())
        .menu(m::menu_edit(), vec![])
        .menu(m::menu_view(), vec![]);
    s.ui.add(root, bar)
}

fn menu_bar(s: &mut Stage) {
    menus(s);
}

fn menu_open(s: &mut Stage) {
    let bar = menus(s);
    // Opened with the pointer, which then rests on a line.
    let (_, y) = s.middle(bar);
    let x = if s.ui.intl().direction() == oscar_ui::Dir::Rtl { 280 } else { 20 };
    s.pointer((x, y), true);
    s.pointer((x, y), false);
    s.ui.frame().unwrap();
    s.pointer((x, y + 40), false);
}

fn menu_keyboard(s: &mut Stage) {
    menus(s);
    s.ui.frame().unwrap();
    s.key(Key::Character('f'), Mods::ALT);
}

fn menu_tall(s: &mut Stage) {
    let root = s.ui.root();
    let bar = MenuBar::new().menu(m::menu_file(), file_menu()).menu(m::menu_edit(), vec![]);
    s.ui.add(root, bar);
    s.ui.frame().unwrap();
    s.key(Key::Character('f'), Mods::ALT);
    s.ui.frame().unwrap();
    s.key(Key::Up, 0);
}

fn tab_bar(s: &mut Stage) {
    let root = s.ui.root();
    let bar = s.ui.add(root, TabBar::new().with_new_button(m::new_tab()));
    let names = [s.say(m::tab_general()), s.say(m::tab_settings()), s.say(m::tab_notes())];
    s.ui.update(bar, |b, _| {
        for name in &names {
            b.push(name);
        }
        b.select(1);
    });
    s.ui.focus(bar);
}

const ARROW: Icon = Icon([
    0x0000, 0x0000, 0x0100, 0x0300, 0x0700, 0x0F00, 0x1FFC, 0x3FFC, 0x1FFC, 0x0F00, 0x0700, 0x0300, 0x0100,
    0x0000, 0x0000, 0x0000,
]);

const CORNER: Icon = Icon([
    0x0000, 0x7F00, 0x7F00, 0x7F00, 0x7F00, 0x7F00, 0x7F00, 0x7F00, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000,
]);

fn tool_button(s: &mut Stage) {
    let root = s.ui.root();
    let row = s.ui.add(root, Row::new().padding(4).gap(2).rule_bottom());
    s.ui.add(row, ToolButton::new(ARROW, m::undo()).mirrors());
    let on = s.ui.add(row, ToolButton::new(ARROW, m::undo()).mirrors());
    s.ui.update(on, |t, _| t.set_on(true));
    s.ui.add(row, Separator::new());
    let off = s.ui.add(row, ToolButton::new(ARROW, m::undo()).mirrors());
    s.ui.set_enabled(off, false);
    let pressed = s.ui.add(row, ToolButton::new(ARROW, m::undo()).mirrors());
    // This picture doesn't point anywhere, so it stays the same way round.
    s.ui.add(row, ToolButton::new(CORNER, m::save()));
    s.press(pressed);
}

fn separator(s: &mut Stage) {
    let body = s.body();
    let row = s.ui.add(body, Row::new());
    s.ui.add(row, Label::new(m::small()));
    s.ui.add(row, Separator::new());
    s.ui.add(row, Label::new(m::large()));
}

fn frame(s: &mut Stage) {
    let body = s.body();
    let sunken = s.ui.add(body, Frame::sunken());
    s.ui.add(sunken, Label::new(m::large_text()));
    let wide = s.ui.add(body, Frame::sunken().padding(8).color(s.ui.theme().panel));
    s.ui.add(wide, Label::new(m::large_text()));
    let off = s.ui.add(body, Frame::sunken());
    s.ui.add(off, Label::new(m::disabled_label()));
    s.ui.set_enabled(off, false);
}

fn scroll(s: &mut Stage) {
    let root = s.ui.root();
    let row = s.ui.add(root, Row::new().padding(8).align(Align::Stretch));
    s.ui.set_flex(row, 1);
    let lines = [m::row_title(), m::row_detail(), m::heading(), m::list_item(), m::quotation(), m::details(), m::link_text(), m::cell_name()];
    let mut views = Vec::new();
    for count in [8, 8, 2] {
        let frame = s.ui.add(row, Frame::sunken());
        s.ui.set_flex(frame, 1);
        let view = s.ui.add(frame, Scroll::new());
        let column = s.ui.add(view, Column::new().padding(4).gap(2).align(Align::Start));
        for line in lines.iter().take(count) {
            s.ui.add(column, Label::new(line.clone()));
        }
        views.push((frame, view));
    }
    s.ui.frame().unwrap();
    s.ui.focus(views[0].1);
    s.ui.update(views[0].1, |v, cx| v.scroll_to(cx, 24));
    s.ui.set_enabled(views[1].0, false);
}

fn split(s: &mut Stage) {
    let root = s.ui.root();
    let row = s.ui.add(root, Row::new().padding(8).align(Align::Stretch));
    s.ui.set_flex(row, 1);
    for shown in [true, false] {
        let split = s.ui.add(row, Split::new(60));
        s.ui.set_flex(split, 1);
        for line in [m::row_title(), m::row_detail()] {
            let frame = s.ui.add(split, Frame::sunken());
            s.ui.add(frame, Label::new(line));
        }
        s.ui.update(split, |v, _| v.show_lower(shown));
    }
}

fn ruler(s: &mut Stage) {
    let root = s.ui.root();
    let plain = s.ui.add(root, Ruler::new(m::ruler(), 48));
    s.ui.update(plain, |r, _| r.set_page(14, 408, 48, 48));
    let narrow = s.ui.add(root, Ruler::new(m::ruler(), 48));
    s.ui.update(narrow, |r, _| r.set_page(14, 408, 96, 24));
}

/// Styled blocks, some with what only `Document` has, in the program's words and someone else's.
fn document(s: &mut Stage) {
    let root = s.ui.root();
    let view = s.ui.add(root, Scroll::new());
    s.ui.set_flex(view, 1);
    let doc = s.ui.add(view, Document::new());
    let head = Block { size: Some(18), ..Block::plain(s.say(m::heading())) };
    let paragraph = s.say(m::paragraph());
    let bold = paragraph.find(' ').unwrap_or(0);
    let body = Block {
        above: 6,
        spans: vec![Span { range: 0..bold, bold: true, ..Span::default() }],
        ..Block::plain(paragraph)
    };
    let link_text = s.say(m::link_text());
    let link = Block { above: 6, links: vec![(0..link_text.len(), "link".into())], ..Block::plain(link_text) };
    let items = (0..2).map(|_| Block { above: 2, indent: 1, marker: "•".into(), ..Block::plain(s.say(m::list_item())) });
    let quote = Block { above: 6, quote: 1, ..Block::plain(s.say(m::quotation())) };
    let code = Block {
        above: 6,
        mono: true,
        background: Some(s.ui.theme().panel),
        copy: Some("let total = 1;".into()),
        ..Block::plain(s.say(m::code_line()))
    };
    let row = Block {
        above: 6,
        row: Some(BlockRow { key: "details".into(), open: Some(false) }),
        ..Block::plain(s.say(m::details()))
    };
    let opened = Block {
        above: 2,
        row: Some(BlockRow { key: "more".into(), open: Some(true) }),
        ..Block::plain(s.say(m::details()))
    };
    let cell = |column, text| Block { above: 6, cell: Some(Cell { column, columns: 2 }), ..Block::plain(text) };
    let other = Block { above: 6, ..Block::plain("مرحبا بالعالم, Oscar 123") };
    let rule = Block { above: 6, rule: true, ..Block::default() };
    let mut blocks = vec![head, body, link];
    blocks.extend(items);
    blocks.extend([quote, code, row, opened]);
    blocks.extend([cell(0, s.say(m::cell_name())), cell(1, s.say(m::cell_kind()))]);
    blocks.extend([rule, other]);
    s.ui.update(doc, |d, _| d.set_sections(vec![Section { key: "one".into(), blocks }]));
    // A selection across blocks, and the pointer left over a section, which shows its Copy buttons.
    s.ui.frame().unwrap();
    s.pointer((60, 18), true);
    s.pointer((200, 66), true);
    s.pointer((200, 66), false);
    s.pointer((200, 70), false);
}

fn rich_editor(s: &mut Stage) {
    let root = s.ui.root();
    let view = s.ui.add(root, Scroll::new().background(s.ui.theme().shadow));
    s.ui.set_flex(view, 1);
    let sheet = Sheet { width: 360, height: 400, left: 30, right: 30, top: 24, bottom: 24 };
    let editor = s.ui.add(view, RichEditor::new(m::page()).sheet(sheet));
    let heading = RichBlock { below: 8, ..RichBlock::text(s.say(m::heading()), 20) };
    let mut paragraph = RichBlock::text(s.say(m::paragraph()), 13);
    paragraph.below = 8;
    paragraph.squiggles = vec![2..6, 12..16];
    let item = |text: String| RichBlock { indent: 18, marker: Some("•".into()), below: 2, ..RichBlock::text(text, 13) };
    let quote = RichBlock { bar: true, indent: 12, above: 6, below: 6, ..RichBlock::text(s.say(m::quotation()), 13) };
    let centered = RichBlock { align: TextAlign::Center, ..RichBlock::text(s.say(m::centered()), 13) };
    let rule = RichBlock { rule_above: true, above: 8, ..RichBlock::text(s.say(m::at_the_end()), 11) };
    let blocks = vec![heading, paragraph, item(s.say(m::list_item())), item(s.say(m::list_item())), quote, centered, rule];
    s.ui.update(editor, |e, _| e.set_blocks(blocks));
    s.ui.focus(editor);
    s.ui.update(editor, |e, _| e.set_selection(Place { block: 1, byte: 2 }, Place { block: 1, byte: 8 }));
}

fn files() -> Vec<FileEntry> {
    let file = |name: &str| FileEntry { name: name.into(), is_directory: false };
    vec![
        FileEntry { name: "Pictures".into(), is_directory: true },
        file("report.txt"),
        file("مرحبا بالعالم.txt"),
        file("a very long file name that does not fit in the list at all, however wide it is.txt"),
        file("notes.md"),
    ]
}

fn file_open(s: &mut Stage) {
    let mut dialog = FileDialog::open(&mut s.ui);
    dialog.show(&mut s.ui, "home/oscar", files());
}

fn tooltip(s: &mut Stage) {
    let root = s.ui.root();
    let row = s.ui.add(root, Row::new().padding(4).gap(40));
    s.ui.add(row, ToolButton::new(ARROW, m::undo()).shortcut("Cmd+Z"));
    let rested = s.ui.add(row, ToolButton::new(ARROW, m::undo()).shortcut("Cmd+Z"));
    s.ui.add(row, ToolButton::new(ARROW, m::undo()).shortcut("Cmd+Z"));
    s.rest_on(rested);
}

/// Without the CJK fonts, which nothing here needs, so that these work before `fonts/fetch.sh` has run.
const CONTROL_FONTS: &[&str] = &[
    "fonts/NotoSans-Regular.ttf",
    "fonts/NotoSans-Bold.ttf",
    "fonts/NotoSans-Italic.ttf",
    "fonts/NotoSans-BoldItalic.ttf",
    "fonts/NotoSansMono-Regular.ttf",
    "fonts/NotoSansArabic-Regular.ttf",
    "fonts/NotoSansHebrew-Regular.ttf",
];

fn control_text() -> TextSystem {
    static LOADED: OnceLock<Vec<&'static [u8]>> = OnceLock::new();
    let fonts = LOADED.get_or_init(|| {
        let read = |font: &&str| -> &'static [u8] { fs::read(desktop().join(font)).unwrap().leak() };
        CONTROL_FONTS.iter().map(read).collect()
    });
    let mut system = TextSystem::new(4 << 20);
    for font in fonts {
        assert!(!system.register(font).is_empty());
    }
    system
}

/// What a scene drew.
#[derive(Clone)]
struct Drawn {
    name: String,
    line: String,
    width: u32,
    height: u32,
    pixels: Vec<u32>,
}

fn draw(control: &Control, locale: &str, scale: u32, actual: &Path) -> Drawn {
    let name = format!("{}-{locale}-{scale}x", control.name);
    let options = UiOptions {
        width: control.width * scale,
        height: control.height * scale,
        scale,
        text: control_text(),
        intl: Intl::new(&[locale]),
    };
    let mut stage = Stage { ui: Ui::open(Headless::default(), options).unwrap(), scale: scale as i32 };
    stage.ui.frame().unwrap();
    (control.build)(&mut stage);
    stage.ui.frame().unwrap();
    let canvas = stage.ui.canvas();
    let (width, height) = (canvas.width(), canvas.height());
    assert_eq!(stage.ui.backend().pixels, canvas.pixels(), "{name}: stale pixels");
    let line = manifest_line(&name, width, height, canvas.pixels());
    write_png(&actual.join(format!("{name}.png")), width, height, canvas.pixels());
    Drawn { name, line, width, height, pixels: canvas.pixels().to_vec() }
}

#[test]
fn controls_match_goldens() {
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("golden/controls");
    let update = env::var_os("UPDATE_GOLDENS").is_some();
    let actual = desktop().join("target/ui-actual/controls");
    fs::create_dir_all(&actual).unwrap();
    let expected = fs::read_to_string(golden.join("manifest.txt")).unwrap_or_default();
    let scenes: Vec<(&Control, &str, u32)> = CONTROLS
        .iter()
        .flat_map(|c| LOCALES.iter().flat_map(move |l| SCALES.iter().map(move |s| (c, *l, *s))))
        .collect();
    // Shaping in a debug build is slow, and there are many of these.
    let next = AtomicUsize::new(0);
    let drawn = Mutex::new(vec![None; scenes.len()]);
    thread::scope(|scope| {
        for _ in 0..thread::available_parallelism().map_or(4, |n| n.get()) {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some((control, locale, scale)) = scenes.get(at) else {
                        return;
                    };
                    let scene = draw(control, locale, *scale, &actual);
                    drawn.lock().unwrap()[at] = Some(scene);
                }
            });
        }
    });
    let mut manifest = String::new();
    let mut failures = Vec::new();
    if update {
        fs::create_dir_all(&golden).unwrap();
    }
    for scene in drawn.into_inner().unwrap().into_iter().flatten() {
        // Twice the size for little more to see, so what's kept to look at is the first scale.
        if update && scene.name.ends_with("-1x") {
            write_png(&golden.join(format!("{}.png", scene.name)), scene.width, scene.height, &scene.pixels);
        } else if !update && !expected.lines().any(|l| l == scene.line.trim_end()) {
            failures.push(scene.name);
        }
        manifest.push_str(&scene.line);
    }
    if update {
        fs::write(golden.join("manifest.txt"), manifest).unwrap();
    }
    assert!(
        failures.is_empty(),
        "changed: {failures:?}; compare target/ui-actual/controls with ui-gallery/golden/controls"
    );
}
