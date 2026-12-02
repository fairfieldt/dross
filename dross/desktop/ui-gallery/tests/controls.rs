//! The newer controls, driven as a user would, through semantics rather than pixels.
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{
    Action, AnyId, Event, Headless, Info, Input, Key, Mods, Rect, Role, Scale, ShortcutKey, Ui, UiOptions,
    widgets::{
        Button, Checkbox, Column, Grid, Icon, IconView, Image, Label, MenuBar, MenuButton, MenuEntry, MenuItem, NumberField, Picture, Row,
        ProgressBar, RadioGroup, Ruler, Scroll, Select, Slider, Split, Stack, TextArea, ToolButton, primary_shift_shortcut, primary_shortcut,
    },
};
use oscar_ui_gallery::{HEIGHT, WIDTH, m};
use std::{
    fs,
    path::Path,
    sync::{Arc, OnceLock},
};

fn font(name: &str) -> &'static [u8] {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    Box::leak(fs::read(dir.join(name)).unwrap().into_boxed_slice())
}
fn text() -> TextSystem {
    static FONTS: OnceLock<Vec<&'static [u8]>> = OnceLock::new();
    let fonts = FONTS.get_or_init(|| {
        [
            "fonts/NotoSans-Regular.ttf",
            "fonts/NotoSansArabic-Regular.ttf",
            "fonts/NotoSansHebrew-Regular.ttf",
        ]
        .into_iter()
        .map(font)
        .collect()
    });
    let mut system = TextSystem::new(1 << 20);
    for bytes in fonts {
        system.register(bytes);
    }
    system
}
fn open(locale: &str) -> Ui<Headless> {
    let options = UiOptions {
        width: WIDTH,
        height: HEIGHT,
        scale: Scale::ONE,
        text: text(),
        intl: Intl::new(&[locale]),
    };
    Ui::open(Headless::default(), options).unwrap()
}
fn key(ui: &mut Ui<Headless>, key: Key) {
    match key {
        Key::Character(c) => ui.type_text(c.encode_utf8(&mut [0; 4])),
        _ => ui.input(Input::press(key, Mods::default())),
    }
}
fn drain(ui: &mut Ui<Headless>) -> Vec<Event> {
    let mut out = Vec::new();
    let now = ui.backend().clock;
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => return out,
            event => out.push(event),
        }
    }
}
fn press(ui: &mut Ui<Headless>, x: i32, y: i32) {
    ui.input(Input::Pointer { x, y, down: true });
}
fn release(ui: &mut Ui<Headless>, x: i32, y: i32) {
    ui.input(Input::Pointer { x, y, down: false });
}
fn click(ui: &mut Ui<Headless>, x: i32, y: i32) {
    release(ui, x, y);
    press(ui, x, y);
    release(ui, x, y);
}
fn center(rect: Rect) -> (i32, i32) {
    (rect.x + rect.w as i32 / 2, rect.y + rect.h as i32 / 2)
}
fn click_center(ui: &mut Ui<Headless>, rect: Rect) {
    let (x, y) = center(rect);
    click(ui, x, y);
}
fn by_role(ui: &mut Ui<Headless>, role: Role) -> Info {
    ui.describe().into_iter().find(|i| i.role == role).unwrap_or_else(|| panic!("no {role:?}"))
}
fn pixel(ui: &Ui<Headless>, x: i32, y: i32) -> u32 {
    let width = ui.canvas().width() as usize;
    ui.canvas().pixels()[y as usize * width + x as usize] & 0xffffff
}
/// Whether anything other than `ground` shows in this part of the window.
fn inked(ui: &Ui<Headless>, rect: Rect, ground: u32) -> bool {
    (rect.y..rect.y + rect.h as i32)
        .any(|y| (rect.x..rect.x + rect.w as i32).any(|x| pixel(ui, x, y) != ground))
}

#[test]
fn space_and_a_click_toggle_a_checkbox_and_say_so() {
    let mut ui = open("en");
    let root = ui.root();
    let id = ui.add(root, Checkbox::new(m::save()));
    ui.frame().unwrap();
    let info = ui.find(Role::Checkbox, "Save").unwrap();
    assert_eq!(info.value, "off");
    assert!(!info.state.checked);

    key(&mut ui, Key::Tab);
    assert!(ui.find(Role::Checkbox, "Save").unwrap().focused);
    key(&mut ui, Key::Character(' '));
    assert_eq!(drain(&mut ui), [Event::Changed(id.into())]);
    let info = ui.find(Role::Checkbox, "Save").unwrap();
    assert_eq!(info.value, "on");
    assert!(info.state.checked);
    assert!(ui.get(id).unwrap().is_checked());

    click_center(&mut ui, info.rect);
    assert_eq!(drain(&mut ui), [Event::Changed(id.into())]);
    assert!(!ui.find(Role::Checkbox, "Save").unwrap().state.checked);

    ui.invoke(id.into(), Action::Activate);
    assert_eq!(drain(&mut ui), [Event::Changed(id.into())]);
    assert!(ui.find(Role::Checkbox, "Save").unwrap().state.checked);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels(), "every change reached the screen");
}

#[test]
fn a_checkbox_detail_reads_as_usable_until_the_control_is_disabled() {
    let mut ui = open("en");
    let root = ui.root();
    let id = ui.add(root, Checkbox::new(m::save()).detail(m::save()));
    ui.frame().unwrap();
    let rect = ui.find(Role::Checkbox, "Save").unwrap().rect;
    // The darkest pixel of the detail's line, the lower half of the control.
    let darkest = |ui: &Ui<Headless>| {
        let (width, pixels) = (ui.canvas().width() as i32, ui.canvas().pixels());
        let lines = rect.y + rect.h as i32 / 2 + 1..rect.y + rect.h as i32;
        lines.flat_map(|y| (rect.x..rect.x + rect.w as i32).map(move |x| (y * width + x) as usize)).map(|at| pixels[at] & 0xff).min().unwrap()
    };
    let usable = darkest(&ui);
    ui.set_enabled(id, false);
    ui.frame().unwrap();
    assert!(usable < darkest(&ui), "{usable:x} against {:x}", darkest(&ui));
}

#[test]
fn a_checkbox_set_by_the_program_raises_no_event() {
    let mut ui = open("en");
    let root = ui.root();
    let id = ui.add(root, Checkbox::new(m::save()).checked(true));
    ui.frame().unwrap();
    assert!(ui.find(Role::Checkbox, "Save").unwrap().state.checked);
    ui.update(id, |c, _| c.set_checked(false));
    assert_eq!(drain(&mut ui), []);
    assert!(!ui.find(Role::Checkbox, "Save").unwrap().state.checked);
}

#[test]
fn releasing_off_a_checkbox_leaves_it_alone() {
    let mut ui = open("en");
    let root = ui.root();
    ui.add(root, Checkbox::new(m::save()));
    ui.frame().unwrap();
    let (x, y) = center(ui.find(Role::Checkbox, "Save").unwrap().rect);
    press(&mut ui, x, y);
    ui.input(Input::Pointer { x, y: HEIGHT as i32 - 2, down: true });
    release(&mut ui, x, HEIGHT as i32 - 2);
    assert_eq!(drain(&mut ui), []);
    assert!(!ui.find(Role::Checkbox, "Save").unwrap().state.checked);
}

#[test]
fn a_disabled_checkbox_takes_nothing_and_looks_it() {
    let mut ui = open("en");
    let root = ui.root();
    let id = ui.add(root, Checkbox::new(m::save()));
    ui.frame().unwrap();
    let rect = ui.find(Role::Checkbox, "Save").unwrap().rect;
    let before = ui.canvas().pixels().to_vec();
    ui.set_enabled(id, false);
    ui.frame().unwrap();
    assert_ne!(before, ui.canvas().pixels(), "it draws differently");
    let info = ui.find(Role::Checkbox, "Save").unwrap();
    assert!(!info.enabled);

    click_center(&mut ui, rect);
    key(&mut ui, Key::Tab);
    assert!(!ui.find(Role::Checkbox, "Save").unwrap().focused);
    key(&mut ui, Key::Character(' '));
    ui.invoke(id.into(), Action::Activate);
    assert!(drain(&mut ui).iter().all(|e| !matches!(e, Event::Changed(_))));
    assert!(!ui.find(Role::Checkbox, "Save").unwrap().state.checked);
}

#[test]
fn a_checkboxs_detail_is_part_of_it() {
    let mut ui = open("en");
    let root = ui.root();
    let plain = ui.add(root, Checkbox::new(m::save()));
    let id = ui.add(root, Checkbox::new(m::notes()).detail(m::intro()));
    ui.frame().unwrap();
    let info = ui.find(Role::Checkbox, "Notes").unwrap();
    assert_eq!(info.items[0].name, "Enter a file name and choose a folder.");
    let single = ui.find(Role::Checkbox, "Save").unwrap().rect;
    assert!(info.rect.h > single.h, "{:?} {single:?}", info.rect);
    // A click on the lower line, under the label, counts.
    let (x, y) = (info.rect.x + 40, info.rect.y + info.rect.h as i32 - 4);
    click(&mut ui, x, y);
    assert_eq!(drain(&mut ui), [Event::Changed(id.into())]);
    assert!(ui.get(id).unwrap().is_checked());
    assert!(!ui.get(plain).unwrap().is_checked());
}

#[test]
fn a_mixed_checkbox_reports_it_and_a_click_checks_it() {
    let mut ui = open("en");
    let root = ui.root();
    let id = ui.add(root, Checkbox::new(m::save()));
    ui.update(id, |c, _| c.set_mixed());
    ui.frame().unwrap();
    let info = ui.find(Role::Checkbox, "Save").unwrap();
    assert_eq!(info.value, "mixed");
    assert!(info.state.mixed && !info.state.checked);
    click_center(&mut ui, info.rect);
    let info = ui.find(Role::Checkbox, "Save").unwrap();
    assert!(info.state.checked && !info.state.mixed);
    assert_eq!(drain(&mut ui), [Event::Changed(id.into())]);
}

#[test]
fn a_checkboxs_box_goes_on_the_side_it_reads_from() {
    for (locale, name) in [("en", "Save"), ("ar", "حفظ")] {
        let mut ui = open(locale);
        let root = ui.root();
        ui.add(root, Checkbox::new(m::save()));
        ui.frame().unwrap();
        let rect = ui.find(Role::Checkbox, name).unwrap().rect;
        assert_eq!(rect.w, WIDTH, "a column gives it the width");
        let paper = ui.theme().paper;
        let y = rect.y + rect.h as i32 / 2;
        let (near, far) = (rect.x + 6, rect.x + rect.w as i32 - 7);
        let (mark, other) = if locale == "ar" { (far, near) } else { (near, far) };
        assert_eq!(pixel(&ui, mark, y), paper, "{locale}: the box");
        assert_ne!(pixel(&ui, other, y), paper, "{locale}: the far side");
        // The words sit right beside it.
        let beside = if locale == "ar" { rect.x + rect.w as i32 - 60 } else { rect.x + 19 };
        let face = ui.theme().face;
        assert!(inked(&ui, Rect::new(beside, rect.y, 41, rect.h), face), "{locale}: the words");
    }
}

#[test]
fn words_that_read_the_other_way_keep_to_the_box() {
    let mut ui = open("en");
    let root = ui.root();
    ui.add(root, Checkbox::new("שלום"));
    ui.frame().unwrap();
    let rect = ui.find(Role::Checkbox, "שלום").unwrap().rect;
    let face = ui.theme().face;
    assert!(inked(&ui, Rect::new(rect.x + 19, rect.y, 40, rect.h), face), "beside the box");
    let far = Rect::new(rect.x + 100, rect.y, rect.w - 100, rect.h);
    assert!(!inked(&ui, far, face), "not at the far end");
}

#[test]
fn a_long_checkbox_label_wraps_to_the_room_it_has() {
    let mut ui = open("en");
    let root = ui.root();
    let holder = ui.add(root, Column::new());
    ui.set_min_size(holder, 0, 0);
    ui.add(holder, Checkbox::new(m::long_action()));
    ui.add(holder, Checkbox::new(m::save()));
    ui.backend_mut().pending.push_back(oscar_ui::BackendEvent::Resize { width: 120, height: 200 });
    drain(&mut ui);
    let long = ui.find(Role::Checkbox, "Save a Copy to Another Folder").unwrap().rect;
    let short = ui.find(Role::Checkbox, "Save").unwrap().rect;
    assert!(long.w <= 120, "{long:?}");
    assert!(long.h > short.h, "{long:?} {short:?}");
}

#[test]
fn a_focused_checkbox_shows_it() {
    let mut ui = open("en");
    let root = ui.root();
    let id = ui.add(root, Checkbox::new(m::save()));
    ui.frame().unwrap();
    let before = ui.canvas().pixels().to_vec();
    ui.focus(id);
    ui.frame().unwrap();
    assert_ne!(before, ui.canvas().pixels());
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn focus_leaves_a_checkbox_on_a_hidden_page() {
    let mut ui = open("en");
    let root = ui.root();
    let stack = ui.add(root, Stack::new());
    let page = ui.add(stack, Column::new());
    let id = ui.add(page, Checkbox::new(m::save()));
    let other = ui.add(stack, Checkbox::new(m::notes()));
    ui.focus(id);
    assert!(ui.find(Role::Checkbox, "Save").unwrap().focused);
    ui.update(stack, |s, _| s.show(1));
    ui.frame().unwrap();
    assert!(ui.find(Role::Checkbox, "Save").is_none());
    key(&mut ui, Key::Tab);
    assert!(ui.find(Role::Checkbox, "Notes").unwrap().focused);
    assert!(ui.get(other).is_some());
}

fn line(label: oscar_ui::Msg, command: u32) -> MenuItem {
    MenuItem::new(label, command)
}
/// Open, a separator, Save disabled, Undo checked, and Edit, which opens Notes and File name.
fn entries() -> Vec<MenuEntry> {
    vec![
        MenuEntry::Item(line(m::open(), 1)),
        MenuEntry::Separator,
        MenuEntry::Item(line(m::save(), 2).enabled(false)),
        MenuEntry::Item(line(m::undo(), 3).checked(true)),
        MenuEntry::Item(line(m::edit(), 4).submenu(vec![
            MenuEntry::Item(line(m::notes(), 5)),
            MenuEntry::Item(line(m::name(), 6).enabled(false)),
            MenuEntry::Plain("recent.txt".into(), 7),
        ])),
    ]
}
fn with_bar(locale: &str) -> (Ui<Headless>, oscar_ui::Id<MenuBar>) {
    let mut ui = open(locale);
    let root = ui.root();
    let bar = ui.add(root, MenuBar::new().menu(m::file(), entries()).menu(m::edit(), vec![MenuEntry::Item(line(m::cancel(), 9))]));
    ui.frame().unwrap();
    (ui, bar)
}
fn open_title(ui: &mut Ui<Headless>, title: usize) {
    let rect = by_role(ui, Role::MenuBar).items[title].rect;
    click_center(ui, rect);
    ui.frame().unwrap();
}
fn menu(ui: &mut Ui<Headless>) -> Info {
    by_role(ui, Role::Menu)
}
fn is_open(ui: &mut Ui<Headless>) -> bool {
    ui.describe().iter().any(|i| i.role == Role::Menu)
}
fn item<'a>(info: &'a Info, name: &str) -> &'a oscar_ui::Item {
    info.items.iter().find(|i| i.name == name).unwrap_or_else(|| panic!("no {name} in {:?}", info.items))
}

#[test]
fn a_menu_reports_each_lines_state() {
    let (mut ui, _) = with_bar("en");
    let bar = by_role(&mut ui, Role::MenuBar);
    assert_eq!(bar.items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["File", "Edit"]);
    open_title(&mut ui, 0);
    let info = menu(&mut ui);
    assert!(item(&info, "Open").enabled);
    assert!(!item(&info, "Save").enabled);
    assert!(item(&info, "Undo").state.checked);
    assert!(!item(&info, "Open").state.checked);
    assert_eq!(item(&info, "Open").role, Role::MenuItem);
    assert!(!item(&info, "Edit").state.expanded);
}

#[test]
fn the_keyboard_skips_a_disabled_line_and_it_cant_be_chosen() {
    let (mut ui, _) = with_bar("en");
    open_title(&mut ui, 0);
    key(&mut ui, Key::Down);
    assert_eq!(menu(&mut ui).value, "Open");
    key(&mut ui, Key::Down);
    assert_eq!(menu(&mut ui).value, "Undo", "past the separator and Save");
    key(&mut ui, Key::Up);
    assert_eq!(menu(&mut ui).value, "Open");
    key(&mut ui, Key::End);
    assert_eq!(menu(&mut ui).value, "Edit");
    key(&mut ui, Key::Home);
    assert_eq!(menu(&mut ui).value, "Open");

    let info = menu(&mut ui);
    let save = item(&info, "Save").rect;
    release(&mut ui, save.x + 20, save.y + 4);
    assert_eq!(menu(&mut ui).value, "", "the pointer doesn't highlight it");
    click(&mut ui, save.x + 20, save.y + 4);
    assert!(is_open(&mut ui));
    ui.invoke(info.id, Action::Choose(1));
    assert_eq!(drain(&mut ui), []);
    assert!(is_open(&mut ui));
}

#[test]
fn a_menu_opened_by_keyboard_starts_on_a_line_it_can_use() {
    let mut ui = open("en");
    let root = ui.root();
    let first_off = vec![MenuEntry::Item(line(m::save(), 2).enabled(false)), MenuEntry::Item(line(m::undo(), 3))];
    let id = ui.add(root, MenuButton::new(m::file(), first_off));
    ui.focus(id);
    key(&mut ui, Key::Enter);
    assert_eq!(menu(&mut ui).value, "Undo");
}

#[test]
fn a_menu_bar_changes_by_command() {
    let (mut ui, bar) = with_bar("en");
    assert!(!ui.get(bar).unwrap().item(2).unwrap().enabled);
    ui.update(bar, |b, cx| {
        b.set_enabled(cx, 2, true);
        b.set_checked(cx, 3, false);
        b.set_enabled(cx, 5, false);
    });
    assert!(ui.get(bar).unwrap().item(2).unwrap().enabled);
    assert!(!ui.get(bar).unwrap().item(5).unwrap().enabled, "items in submenus count");
    assert!(ui.get(bar).unwrap().item(99).is_none());
    open_title(&mut ui, 0);
    let info = menu(&mut ui);
    assert!(item(&info, "Save").enabled);
    assert!(!item(&info, "Undo").state.checked);
    // Save can be chosen now.
    let save = item(&info, "Save").rect;
    click(&mut ui, save.x + 20, save.y + 4);
    assert_eq!(drain(&mut ui), [Event::Command(2)]);
}

#[test]
fn a_change_reaches_a_menu_thats_open() {
    let (mut ui, bar) = with_bar("en");
    open_title(&mut ui, 0);
    key(&mut ui, Key::Down);
    assert_eq!(menu(&mut ui).value, "Open");
    ui.update(bar, |b, cx| {
        b.set_enabled(cx, 1, false);
        b.set_checked(cx, 3, false);
    });
    ui.frame().unwrap();
    let info = menu(&mut ui);
    assert!(!item(&info, "Open").enabled);
    assert!(!item(&info, "Undo").state.checked);
    assert_eq!(info.value, "", "nothing is highlighted to be chosen");
    key(&mut ui, Key::Enter);
    assert_eq!(drain(&mut ui), [], "so Enter chooses nothing");
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
    // The next menu along hears too, since the arrow keys carry its entries.
    ui.update(bar, |b, cx| b.set_enabled(cx, 9, false));
    key(&mut ui, Key::Right);
    ui.frame().unwrap();
    assert!(!item(&menu(&mut ui), "Cancel").enabled);
}

#[test]
fn replacing_a_menu_shows_next_time_and_closes_what_was_open() {
    let (mut ui, bar) = with_bar("en");
    let recent = |names: &[&str]| -> Vec<MenuEntry> {
        names.iter().enumerate().map(|(at, name)| MenuEntry::Plain((*name).into(), 20 + at as u32)).collect()
    };
    ui.update(bar, |b, cx| b.set_entries(cx, 1, recent(&["a.txt", "b.txt"])));
    open_title(&mut ui, 1);
    let info = menu(&mut ui);
    assert_eq!(info.items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["a.txt", "b.txt"]);
    // What's open can't choose what's gone, even before the next frame.
    let gone = item(&info, "a.txt").rect;
    ui.update(bar, |b, cx| b.set_entries(cx, 1, recent(&["c.txt"])));
    click(&mut ui, gone.x + 20, gone.y + 4);
    assert_eq!(drain(&mut ui), []);
    ui.frame().unwrap();
    assert!(!is_open(&mut ui));
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
    open_title(&mut ui, 1);
    assert_eq!(menu(&mut ui).items[0].name, "c.txt");
    key(&mut ui, Key::Escape);
    ui.update(bar, |b, cx| b.set_submenu(cx, 4, vec![MenuEntry::Plain("d.txt".into(), 30)]));
    open_title(&mut ui, 0);
    let info = menu(&mut ui);
    click_center(&mut ui, item(&info, "Edit").rect);
    item(&menu(&mut ui), "d.txt");
}

#[test]
fn shortcuts_can_come_from_anywhere() {
    let mut ui = open("en");
    let root = ui.root();
    let wrote = format!("Ctrl+{}", 5);
    let shortcuts = vec![
        MenuEntry::Item(line(m::open(), 1).shortcut(wrote)),
        MenuEntry::Item(line(m::save(), 2).shortcut(primary_shortcut("S"))),
        MenuEntry::Item(line(m::notes(), 3).shortcut(primary_shift_shortcut("S"))),
    ];
    ui.add(root, MenuBar::new().menu(m::file(), shortcuts));
    ui.frame().unwrap();
    open_title(&mut ui, 0);
    let info = menu(&mut ui);
    assert_eq!(item(&info, "Open").value, "Ctrl+5");
    assert_eq!(item(&info, "Save").value, "Cmd+S");
    assert_eq!(item(&info, "Notes").value, "Cmd+Shift+S");
}

#[test]
fn shortcuts_name_the_key_the_window_system_says() {
    let options = UiOptions { width: WIDTH, height: HEIGHT, scale: Scale::ONE, text: text(), intl: Intl::new(&["en"]) };
    let mut backend = Headless::default();
    backend.shortcut_key = ShortcutKey::Control;
    let mut ui = Ui::open(backend, options).unwrap();
    let root = ui.root();
    let shortcuts = vec![
        MenuEntry::Item(line(m::open(), 1).shortcut(format!("Alt+{}", 5))),
        MenuEntry::Item(line(m::save(), 2).shortcut(primary_shortcut("S"))),
        MenuEntry::Item(line(m::notes(), 3).shortcut(primary_shift_shortcut("S"))),
    ];
    ui.add(root, MenuBar::new().menu(m::file(), shortcuts));
    let tool = ui.add(root, ToolButton::new(CORNER, m::save()).shortcut(primary_shortcut("S")));
    ui.frame().unwrap();
    open_title(&mut ui, 0);
    let info = menu(&mut ui);
    // What a program wrote itself stays as it wrote it.
    assert_eq!(item(&info, "Open").value, "Alt+5");
    assert_eq!(item(&info, "Save").value, "Ctrl+S");
    assert_eq!(item(&info, "Notes").value, "Ctrl+Shift+S");
    assert_eq!(oscar_ui::Widget::tooltip(ui.get(tool).unwrap()), Some("Save  Ctrl+S"));
}

#[test]
fn a_submenu_works_from_the_keyboard() {
    let (mut ui, _) = with_bar("en");
    open_title(&mut ui, 0);
    key(&mut ui, Key::End);
    key(&mut ui, Key::Right);
    let info = menu(&mut ui);
    assert!(item(&info, "Edit").state.expanded);
    assert!(item(&info, "Notes").state.selected, "the first line that can be used");
    assert_eq!(info.value, "Notes");
    assert!(item(&info, "Notes").rect.x > item(&info, "Edit").rect.x, "to the side");
    // File name is disabled, so Down goes past it.
    key(&mut ui, Key::Down);
    assert_eq!(menu(&mut ui).value, "recent.txt");
    // Left comes back, and Escape only closes one level.
    key(&mut ui, Key::Left);
    let info = menu(&mut ui);
    assert_eq!(info.value, "Edit");
    assert!(info.items.iter().all(|i| i.name != "Notes"));
    key(&mut ui, Key::Enter);
    assert_eq!(menu(&mut ui).value, "Notes", "Enter goes in as well");
    key(&mut ui, Key::Escape);
    assert_eq!(menu(&mut ui).value, "Edit");
    key(&mut ui, Key::Right);
    key(&mut ui, Key::Enter);
    assert_eq!(drain(&mut ui), [Event::Command(5)]);
    assert!(!is_open(&mut ui));
    ui.frame().unwrap();
    assert_eq!(ui.backend().pixels, ui.canvas().pixels(), "nothing left behind");
}

#[test]
fn a_submenu_works_from_the_pointer() {
    let (mut ui, _) = with_bar("en");
    let clean = ui.canvas().pixels().to_vec();
    open_title(&mut ui, 0);
    let info = menu(&mut ui);
    let edit = item(&info, "Edit").rect;
    let open_line = item(&info, "Open").rect;
    // Resting on the line opens it.
    release(&mut ui, edit.x + 20, edit.y + 4);
    ui.frame().unwrap();
    let info = menu(&mut ui);
    assert!(item(&info, "Edit").state.expanded);
    let notes = item(&info, "Notes").rect;
    assert!(notes.x >= edit.x + edit.w as i32 - 2, "{notes:?} beside {edit:?}");
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
    // Over to a line in it, which highlights without closing anything.
    release(&mut ui, notes.x + 20, notes.y + 4);
    let info = menu(&mut ui);
    assert!(item(&info, "Notes").state.selected);
    assert!(item(&info, "Edit").state.expanded);
    // The disabled line doesn't highlight.
    let name = item(&info, "File name").rect;
    release(&mut ui, name.x + 20, name.y + 4);
    assert!(!item(&menu(&mut ui), "File name").state.selected);
    // Back up the first menu, straight up: the submenu closes.
    release(&mut ui, open_line.x + 20, edit.y + 4);
    release(&mut ui, open_line.x + 20, open_line.y + 4);
    ui.frame().unwrap();
    let info = menu(&mut ui);
    assert!(info.items.iter().all(|i| i.name != "Notes"), "{:?}", info.items);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
    // And a click on a line of the submenu chooses it.
    release(&mut ui, edit.x + 20, edit.y + 4);
    ui.frame().unwrap();
    let recent = item(&menu(&mut ui), "recent.txt").rect;
    click(&mut ui, recent.x + 20, recent.y + 4);
    assert_eq!(drain(&mut ui), [Event::Command(7)]);
    ui.frame().unwrap();
    assert_eq!(ui.canvas().pixels(), clean, "nothing left behind");
}

#[test]
fn moving_toward_a_submenu_across_other_lines_keeps_it_open() {
    let (mut ui, _) = with_bar("en");
    open_title(&mut ui, 0);
    let info = menu(&mut ui);
    let (edit, undo) = (item(&info, "Edit").rect, item(&info, "Undo").rect);
    release(&mut ui, edit.x + 20, edit.y + 4);
    // Up and to the right, over Undo, toward the submenu.
    release(&mut ui, edit.x + 60, undo.y + 12);
    assert!(item(&menu(&mut ui), "Edit").state.expanded);
}

#[test]
fn a_submenu_mirrors_in_right_to_left() {
    let (mut ui, _) = with_bar("ar");
    let bar = by_role(&mut ui, Role::MenuBar);
    assert!(bar.items[0].rect.x > bar.items[1].rect.x, "the first title is on the right");
    open_title(&mut ui, 0);
    let info = menu(&mut ui);
    assert_eq!(info.rect.x + info.rect.w as i32, bar.items[0].rect.x + bar.items[0].rect.w as i32);
    // Left goes in, since that's the way it reads.
    let names: Vec<String> = info.items.iter().map(|i| i.name.clone()).collect();
    key(&mut ui, Key::End);
    key(&mut ui, Key::Left);
    let open = menu(&mut ui);
    assert!(open.items.len() > names.len(), "{:?}", open.items);
    let parent = open.items[names.len() - 1].rect;
    let child = open.items[names.len()].rect;
    assert!(child.x < parent.x, "{child:?} opens left of {parent:?}");
    assert!(open.items[names.len() - 1].state.expanded);
    // Right comes back.
    key(&mut ui, Key::Right);
    assert_eq!(menu(&mut ui).items.len(), names.len());
    // And past the first menu, Left is the next title along.
    key(&mut ui, Key::Home);
    key(&mut ui, Key::Left);
    ui.frame().unwrap();
    assert_eq!(menu(&mut ui).items.len(), 1, "the second title's");
}

#[test]
fn menu_words_go_on_the_side_they_read_from() {
    let mut ui = open("ar");
    let root = ui.root();
    let shortcuts = vec![MenuEntry::Item(line(m::save(), 1).shortcut("Ctrl+S").checked(true))];
    ui.add(root, MenuBar::new().menu(m::file(), shortcuts));
    ui.frame().unwrap();
    open_title(&mut ui, 0);
    let info = menu(&mut ui);
    let rect = info.items[0].rect;
    let face = ui.theme().face;
    let half = rect.w / 2;
    let mark = Rect::new(rect.x + rect.w as i32 - 12, rect.y, 8, rect.h);
    assert!(inked(&ui, mark, face), "the check mark's on the right");
    let start = Rect::new(rect.x + 2, rect.y, 6, rect.h);
    assert!(!inked(&ui, start, face), "with room at the end");
    assert!(inked(&ui, Rect::new(rect.x, rect.y, half, rect.h), face), "the shortcut's on the left");
}

#[test]
fn a_submenu_goes_the_other_way_when_theres_no_room() {
    let mut ui = open("en");
    let root = ui.root();
    let holder = ui.add(root, Row::new().at_end());
    ui.set_flex(holder, 0);
    let id = ui.add(holder, MenuButton::new(m::file(), entries()));
    ui.frame().unwrap();
    let rect = ui.find(Role::Button, "File").unwrap().rect;
    assert_eq!(rect.x + rect.w as i32, WIDTH as i32, "at the window's end");
    ui.focus(id);
    key(&mut ui, Key::Enter);
    key(&mut ui, Key::End);
    key(&mut ui, Key::Right);
    let info = menu(&mut ui);
    let (edit, notes) = (item(&info, "Edit").rect, item(&info, "Notes").rect);
    assert!(notes.x < edit.x, "{notes:?} {edit:?}");
    assert_eq!(info.rect.x + info.rect.w as i32, WIDTH as i32, "the first menu stayed where it was");
}

#[test]
fn a_press_between_a_menu_and_its_submenu_closes_them_and_goes_no_further() {
    let mut ui = open("en");
    let root = ui.root();
    let long: Vec<MenuEntry> = (0..8).map(|at| MenuEntry::Plain(format!("Line {at}"), 40 + at)).collect();
    let menus = vec![
        MenuEntry::Item(line(m::open(), 1)),
        MenuEntry::Item(line(m::edit(), 4).submenu(long)),
    ];
    ui.add(root, MenuBar::new().menu(m::file(), menus));
    let spacer = ui.add(root, Column::new());
    ui.set_flex(spacer, 1);
    let under = ui.add(spacer, Button::new(m::long_action()));
    ui.set_min_size(under, WIDTH, 200);
    ui.frame().unwrap();
    open_title(&mut ui, 0);
    key(&mut ui, Key::End);
    key(&mut ui, Key::Right);
    ui.frame().unwrap();
    let info = menu(&mut ui);
    let edit = item(&info, "Edit").rect;
    let last = item(&info, "Line 7").rect;
    // Under the first menu, and beside the second: in neither.
    let (x, y) = (edit.x + 10, last.y + 4);
    assert!(info.rect.contains(x, y) && y > edit.y + edit.h as i32 + 4);
    // What's under shows there.
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
    assert_ne!(pixel(&ui, x, y), ui.theme().selection);
    press(&mut ui, x, y);
    release(&mut ui, x, y);
    ui.frame().unwrap();
    assert!(!is_open(&mut ui));
    assert_eq!(drain(&mut ui), []);
    click(&mut ui, x, y);
    assert_eq!(drain(&mut ui), [Event::Activated(under.into())], "input works again");
}

#[test]
fn a_menu_button_opens_under_itself_and_reports_commands() {
    let mut ui = open("en");
    let root = ui.root();
    let id = ui.add(root, MenuButton::new(m::file(), entries()));
    ui.frame().unwrap();
    let info = ui.find(Role::Button, "File").unwrap();
    click_center(&mut ui, info.rect);
    ui.frame().unwrap();
    let open_menu = menu(&mut ui);
    assert_eq!(open_menu.rect.y, info.rect.y + info.rect.h as i32, "under it");
    assert_eq!(open_menu.value, "", "the mouse highlights as it goes");
    let line = item(&open_menu, "Undo").rect;
    click(&mut ui, line.x + 20, line.y + 4);
    assert_eq!(drain(&mut ui), [Event::Command(3)]);
    ui.frame().unwrap();
    assert!(!is_open(&mut ui));

    // From the keyboard, the first line is ready for Enter.
    ui.focus(id);
    assert!(ui.find(Role::Button, "File").unwrap().focused);
    for open_it in [Key::Enter, Key::Character(' '), Key::Down] {
        key(&mut ui, open_it);
        assert_eq!(menu(&mut ui).value, "Open", "{open_it:?}");
        key(&mut ui, Key::Escape);
        assert!(!is_open(&mut ui));
    }
    key(&mut ui, Key::Enter);
    key(&mut ui, Key::Enter);
    assert_eq!(drain(&mut ui), [Event::Command(1)]);
    assert!(ui.find(Role::Button, "File").unwrap().focused, "focus stays on it");

    ui.invoke(id.into(), Action::Activate);
    assert!(is_open(&mut ui));
    key(&mut ui, Key::Escape);
    ui.update(id, |b, cx| {
        b.set_enabled(cx, 1, false);
        b.set_checked(cx, 3, false);
    });
    assert!(!ui.get(id).unwrap().item(1).unwrap().enabled);
    ui.invoke(id.into(), Action::Activate);
    let info = menu(&mut ui);
    assert!(!item(&info, "Open").enabled);
    assert!(!item(&info, "Undo").state.checked);
    key(&mut ui, Key::Escape);
    ui.update(id, |b, cx| b.set_entries(cx, vec![MenuEntry::Plain("Only".into(), 50)]));
    ui.invoke(id.into(), Action::Activate);
    assert_eq!(menu(&mut ui).items.len(), 1);
    key(&mut ui, Key::Escape);

    ui.set_enabled(id, false);
    ui.frame().unwrap();
    let rect = ui.find(Role::Button, "File").unwrap().rect;
    click_center(&mut ui, rect);
    ui.frame().unwrap();
    assert!(!is_open(&mut ui), "disabled");
}

#[test]
fn a_menu_buttons_menu_hangs_from_its_far_edge_in_right_to_left() {
    let mut ui = open("ar");
    let root = ui.root();
    let holder = ui.add(root, Row::new());
    ui.add(holder, MenuButton::new(m::file(), entries()));
    ui.frame().unwrap();
    let info = by_role(&mut ui, Role::Button);
    assert_eq!(info.rect.x + info.rect.w as i32, WIDTH as i32, "at the start of the line, on the right");
    click_center(&mut ui, info.rect);
    ui.frame().unwrap();
    let opened = menu(&mut ui);
    assert_eq!(opened.rect.x + opened.rect.w as i32, WIDTH as i32);
}

fn choosing(ui: &mut Ui<Headless>) -> Vec<usize> {
    drain(ui)
        .into_iter()
        .filter_map(|event| match event {
            Event::RowChosen(_, row) => Some(row),
            _ => None,
        })
        .collect()
}
fn typed(ui: &mut Ui<Headless>, text: &str) {
    for c in text.chars() {
        key(ui, Key::Character(c));
    }
}
fn pause(ui: &mut Ui<Headless>) {
    ui.backend_mut().clock += 2_000_000_000;
    drain(ui);
}

#[test]
fn typing_at_a_closed_select_goes_to_what_starts_that_way() {
    let mut ui = open("en");
    let root = ui.root();
    let options: Vec<String> = ["Apple", "apricot", "Banana", "Éclair", "e\u{301}tude", "Cherry"].map(String::from).to_vec();
    let id = ui.add(root, Select::new(m::name(), options));
    ui.frame().unwrap();
    assert_eq!(ui.find(Role::Select, "File name").unwrap().role, Role::Select);
    ui.focus(id);
    let chosen = |ui: &mut Ui<Headless>, text: &str| {
        typed(ui, text);
        let rows = choosing(ui);
        let last = rows.last().copied();
        ui.update(id, |s, _| s.set_chosen(last));
        rows
    };
    // Whatever the case, a letter finds the first with it.
    assert_eq!(chosen(&mut ui, "b"), [2]);
    pause(&mut ui);
    assert_eq!(chosen(&mut ui, "C"), [5]);
    pause(&mut ui);
    // More letters narrow it.
    assert_eq!(chosen(&mut ui, "ap"), [0, 0]);
    assert_eq!(chosen(&mut ui, "r"), [1]);
    pause(&mut ui);
    // The same letter again moves along, and comes around.
    assert_eq!(chosen(&mut ui, "a"), [0]);
    assert_eq!(chosen(&mut ui, "a"), [1]);
    assert_eq!(chosen(&mut ui, "a"), [0]);
    pause(&mut ui);
    // Part of what the user sees as one letter doesn't match: this is e-acute, in two scalars.
    assert_eq!(chosen(&mut ui, "e"), [], "not e");
    pause(&mut ui);
    assert_eq!(chosen(&mut ui, "\u{e9}"), [3], "precomposed, as the row is");
    pause(&mut ui);
    assert_eq!(chosen(&mut ui, "z"), [], "nothing starts so");
    pause(&mut ui);
    // A space only counts within a search; on its own it's left for others.
    let row = drain(&mut ui);
    assert_eq!(row, []);
    key(&mut ui, Key::Character(' '));
    assert_eq!(choosing(&mut ui), []);
}

#[test]
fn typing_in_an_open_popup_moves_the_highlight() {
    let mut ui = open("en");
    let root = ui.root();
    let options: Vec<String> = ["Apple", "Banana", "Cherry"].map(String::from).to_vec();
    let id = ui.add(root, Select::new(m::name(), options));
    ui.frame().unwrap();
    ui.focus(id);
    key(&mut ui, Key::Enter);
    typed(&mut ui, "c");
    assert_eq!(menu(&mut ui).value, "Cherry");
    assert_eq!(choosing(&mut ui), [], "nothing's chosen until Enter");
    key(&mut ui, Key::Enter);
    assert_eq!(choosing(&mut ui), [2]);
}

const RED: u32 = 0xff0000;
fn solid(width: u32, height: u32) -> Arc<Picture> {
    Arc::new(Picture::new(width, height, vec![RED; (width * height) as usize]).unwrap())
}

#[test]
fn an_image_scales_down_to_fit_keeping_its_shape() {
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, Row::new());
    ui.add(row, Image::new(m::notes()).picture(solid(200, 100)).max_size(100, 100));
    ui.add(row, Image::new(m::name()).picture(solid(10, 20)).max_size(100, 100));
    ui.add(row, Image::new(m::save()).picture(solid(30, 30)));
    ui.frame().unwrap();
    let info = ui.find(Role::Image, "Notes").unwrap();
    assert_eq!((info.rect.w, info.rect.h), (100, 50), "shape kept");
    assert_eq!(pixel(&ui, info.rect.x + 50, info.rect.y + 25), RED);
    let info = ui.find(Role::Image, "File name").unwrap();
    assert_eq!((info.rect.w, info.rect.h), (10, 20), "never enlarged");
    assert_eq!(ui.find(Role::Image, "Save").unwrap().rect.w, 30);
    // It isn't a control, so the keyboard passes over it and a click does nothing.
    key(&mut ui, Key::Tab);
    assert!(ui.describe().iter().all(|i| !i.focused));
    let rect = ui.find(Role::Image, "Notes").unwrap().rect;
    click_center(&mut ui, rect);
    assert_eq!(drain(&mut ui), []);
}

#[test]
fn an_image_in_a_narrow_place_gets_narrower() {
    let mut ui = open("en");
    let root = ui.root();
    ui.add(root, Image::new(m::notes()).picture(solid(2000, 1000)));
    ui.frame().unwrap();
    let rect = ui.find(Role::Image, "Notes").unwrap().rect;
    assert_eq!(rect.w, WIDTH);
    assert_eq!(pixel(&ui, rect.x + 10, rect.y + (WIDTH as i32 / 2) - 2), RED);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn a_fixed_size_image_keeps_its_room_with_the_picture_in_the_middle() {
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, Row::new());
    let id = ui.add(row, Image::new(m::notes()).picture(solid(20, 20)).fixed_size(60, 40));
    ui.frame().unwrap();
    let rect = ui.find(Role::Image, "Notes").unwrap().rect;
    assert_eq!((rect.w, rect.h), (60, 40));
    assert_eq!(pixel(&ui, rect.x + 30, rect.y + 20), RED);
    assert_ne!(pixel(&ui, rect.x + 5, rect.y + 5), RED);
    ui.update(id, |i, _| i.set_picture(None));
    ui.frame().unwrap();
    assert_eq!(ui.find(Role::Image, "Notes").unwrap().rect.w, 60);
    assert_ne!(pixel(&ui, rect.x + 30, rect.y + 20), RED, "the picture went");
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn an_image_with_no_picture_shows_its_words() {
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, Row::new());
    let id = ui.add(row, Image::new("photo.gif"));
    ui.frame().unwrap();
    let info = ui.find(Role::Image, "photo.gif").unwrap();
    assert!(info.rect.w > 20 && info.rect.h > 8, "{:?}", info.rect);
    assert!(inked(&ui, info.rect, ui.theme().face));
    // A picture arrives.
    ui.update(id, |i, _| i.set_picture(Some(solid(20, 20))));
    ui.frame().unwrap();
    let info = ui.find(Role::Image, "photo.gif").unwrap();
    assert_eq!((info.rect.w, info.rect.h), (20, 20));
    assert_eq!(pixel(&ui, info.rect.x, info.rect.y), RED);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn a_clickable_image_is_a_control() {
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, Row::new());
    let id = ui.add(row, Image::new(m::notes()).picture(solid(40, 40)).clickable());
    ui.frame().unwrap();
    let rect = ui.find(Role::Image, "Notes").unwrap().rect;
    click_center(&mut ui, rect);
    assert_eq!(drain(&mut ui), [Event::Activated(id.into())]);
    assert!(ui.find(Role::Image, "Notes").unwrap().focused, "a click focuses it");
    let before = ui.canvas().pixels().to_vec();
    key(&mut ui, Key::Enter);
    key(&mut ui, Key::Character(' '));
    assert_eq!(drain(&mut ui), [Event::Activated(id.into()), Event::Activated(id.into())]);
    assert_eq!(before, ui.canvas().pixels());
    ui.invoke(id.into(), Action::Activate);
    assert_eq!(drain(&mut ui), [Event::Activated(id.into())]);
    // Off it, nothing happens.
    let (x, y) = center(rect);
    press(&mut ui, x, y);
    ui.input(Input::Pointer { x: x + 200, y, down: true });
    release(&mut ui, x + 200, y);
    assert_eq!(drain(&mut ui), []);

    ui.set_enabled(id, false);
    ui.frame().unwrap();
    assert_ne!(before, ui.canvas().pixels(), "it looks disabled");
    assert!(!ui.find(Role::Image, "Notes").unwrap().focused);
    click_center(&mut ui, rect);
    assert_eq!(drain(&mut ui), []);
}

#[test]
fn an_image_scales_with_the_window() {
    let options = UiOptions { width: WIDTH * 2, height: HEIGHT * 2, scale: Scale::whole(2), text: text(), intl: Intl::new(&["en"]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let root = ui.root();
    let row = ui.add(root, Row::new());
    ui.add(row, Image::new(m::notes()).picture(solid(40, 40)));
    ui.frame().unwrap();
    let rect = ui.find(Role::Image, "Notes").unwrap().rect;
    assert_eq!(rect.w, 40, "logical");
    assert_eq!(pixel(&ui, 79, 79), RED);
    assert_ne!(pixel(&ui, 81, 81), RED);
}

/// One pixel at the top left: which way round it's drawn shows at a glance.
const CORNER: Icon = Icon([0x8000, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);

#[test]
fn an_icon_draws_in_its_color_and_mirrors_only_if_flagged() {
    const GREEN: u32 = 0x00ff00;
    for (locale, flipped) in [("en", false), ("ar", true)] {
        let mut ui = open(locale);
        let root = ui.root();
        let row = ui.add(root, Row::new());
        let id = ui.add(row, IconView::new(CORNER).color(GREEN).label(m::notes()).mirrors());
        let fixed = ui.add(row, IconView::new(CORNER).color(GREEN));
        ui.frame().unwrap();
        let info = ui.describe().into_iter().find(|i| i.id == id).unwrap();
        assert_eq!((info.rect.w, info.rect.h), (16, 16));
        assert_eq!(info.role, Role::Image);
        let (left, right) = (info.rect.x, info.rect.x + 15);
        let (lit, dark) = if flipped { (right, left) } else { (left, right) };
        assert_eq!(pixel(&ui, lit, info.rect.y), GREEN, "{locale}");
        assert_ne!(pixel(&ui, dark, info.rect.y), GREEN, "{locale}");
        // One that isn't directional stays as it is.
        let info = ui.describe().into_iter().find(|i| i.id == fixed).unwrap();
        assert_eq!(pixel(&ui, info.rect.x, info.rect.y), GREEN, "{locale}");

        ui.set_enabled(id, false);
        ui.frame().unwrap();
        let info = ui.describe().into_iter().find(|i| i.id == id).unwrap();
        assert_eq!(pixel(&ui, lit, info.rect.y), ui.theme().disabled_ink, "disabled");
    }
}

#[test]
fn a_tool_buttons_picture_mirrors_only_if_flagged() {
    let mut ui = open("ar");
    let root = ui.root();
    let row = ui.add(root, Row::new());
    let id = ui.add(row, ToolButton::new(CORNER, m::notes()).mirrors());
    let fixed = ui.add(row, ToolButton::new(CORNER, m::name()));
    ui.frame().unwrap();
    let ink = ui.theme().ink;
    let info = ui.describe().into_iter().find(|i| i.id == id).unwrap();
    assert_eq!(pixel(&ui, info.rect.x + 18, info.rect.y + 3), ink);
    let info = ui.describe().into_iter().find(|i| i.id == fixed).unwrap();
    assert_eq!(pixel(&ui, info.rect.x + 3, info.rect.y + 3), ink);
}

/// A split filling a window: Save on one side and File name's field on the other.
fn sidebar(locale: &str, split: Split) -> (Ui<Headless>, oscar_ui::Id<Split>, oscar_ui::Id<Button>, oscar_ui::Id<TextArea>) {
    let mut ui = open(locale);
    let root = ui.root();
    let id = ui.add(root, split.label(m::notes()));
    ui.set_flex(id, 1);
    let first = ui.add(id, Button::new(m::save()));
    let second = ui.add(id, TextArea::document().label(m::name()));
    ui.frame().unwrap();
    (ui, id, first, second)
}
fn rect_of(ui: &mut Ui<Headless>, id: impl Into<oscar_ui::AnyId>) -> Rect {
    let id = id.into();
    ui.describe().into_iter().find(|i| i.id == id).unwrap().rect
}
fn drag(ui: &mut Ui<Headless>, from: (i32, i32), to: (i32, i32)) {
    ui.frame().unwrap();
    release(ui, from.0, from.1);
    press(ui, from.0, from.1);
    ui.input(Input::Pointer { x: to.0, y: to.1, down: true });
    release(ui, to.0, to.1);
}

#[test]
fn a_side_by_side_split_starts_where_its_told() {
    let (mut ui, id, first, second) = sidebar("en", Split::side_by_side(150));
    let (a, b) = (rect_of(&mut ui, first), rect_of(&mut ui, second));
    assert_eq!((a.x, a.w, a.h), (0, 150, HEIGHT));
    assert_eq!(b.x, 156, "past the bar");
    assert_eq!(b.w, WIDTH - 156);
    assert_eq!(b.h, HEIGHT);
    assert_eq!(ui.get(id).unwrap().position(), 150);
    let info = ui.find(Role::Splitter, "Notes").unwrap();
    assert_eq!(info.value, "150");
}

#[test]
fn a_side_by_side_split_mirrors() {
    let (mut ui, id, first, second) = sidebar("ar", Split::side_by_side(150));
    let (a, b) = (rect_of(&mut ui, first), rect_of(&mut ui, second));
    assert_eq!(a.x as u32 + a.w, WIDTH, "the first child is on the right");
    assert_eq!(a.w, 150);
    assert_eq!(b.x, 0);
    assert_eq!(b.w, WIDTH - 156);
    // Dragging left widens it.
    let bar = (WIDTH as i32 - 153, 100);
    drag(&mut ui, bar, (bar.0 - 30, 100));
    assert_eq!(ui.get(id).unwrap().position(), 180);
    // So does the Left key.
    ui.focus(id);
    key(&mut ui, Key::Left);
    assert_eq!(ui.get(id).unwrap().position(), 196);
    key(&mut ui, Key::Right);
    assert_eq!(ui.get(id).unwrap().position(), 180);
    ui.frame().unwrap();
    assert_eq!(rect_of(&mut ui, first).w, 180);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn dragging_a_splits_bar_moves_it_within_its_limits_and_says_so() {
    let (mut ui, id, first, second) = sidebar("en", Split::side_by_side(150).limits(100, 250));
    drag(&mut ui, (153, 100), (203, 100));
    assert_eq!(ui.get(id).unwrap().position(), 200);
    assert!(drain(&mut ui).contains(&Event::Changed(id.into())));
    assert_eq!(ui.find(Role::Splitter, "Notes").unwrap().value, "200");
    assert_eq!((rect_of(&mut ui, first).w, rect_of(&mut ui, second).x), (200, 206));
    drag(&mut ui, (203, 100), (400, 100));
    assert_eq!(ui.get(id).unwrap().position(), 250, "no more than the most");
    drag(&mut ui, (253, 100), (10, 100));
    assert_eq!(ui.get(id).unwrap().position(), 100, "no less than the least");
    drain(&mut ui);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn either_child_of_a_split_can_be_hidden_and_the_other_has_all_the_room() {
    let (mut ui, id, first, second) = sidebar("en", Split::side_by_side(150));
    ui.set_visible(first, false);
    let b = rect_of(&mut ui, second);
    assert_eq!((b.x, b.w, b.h), (0, WIDTH, HEIGHT));
    assert!(ui.find(Role::Splitter, "Notes").is_some());
    ui.focus(id);
    assert!(!ui.find(Role::Splitter, "Notes").unwrap().focused, "there's no bar to move");
    ui.set_visible(first, true);
    ui.set_visible(second, false);
    let a = rect_of(&mut ui, first);
    assert_eq!((a.x, a.w, a.h), (0, WIDTH, HEIGHT));
    ui.set_visible(second, true);
    assert_eq!(rect_of(&mut ui, first).w, 150, "and it's back where it was");
    assert_eq!(rect_of(&mut ui, second).x, 156);
    ui.frame().unwrap();
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn a_hidden_child_of_a_stacked_split_leaves_the_other_all_the_room() {
    let (mut ui, _, first, second) = sidebar("en", Split::new(100));
    ui.set_visible(first, false);
    let b = rect_of(&mut ui, second);
    assert_eq!((b.y, b.h), (0, HEIGHT));
}

#[test]
fn a_splits_bar_takes_only_its_own_keys() {
    let (mut ui, id, first, _) = sidebar("en", Split::side_by_side(150));
    ui.focus(first);
    ui.frame().unwrap();
    key(&mut ui, Key::Left);
    key(&mut ui, Key::Right);
    key(&mut ui, Key::Right);
    assert_eq!(ui.get(id).unwrap().position(), 150, "keys on their way up from a child aren't for it");
    ui.focus(id);
    ui.input(Input::press(Key::Right, Mods(Mods::ALT)));
    assert_eq!(ui.get(id).unwrap().position(), 150, "nor those with a modifier, which mean something else");
    key(&mut ui, Key::Right);
    assert_eq!(ui.get(id).unwrap().position(), 166);
}

#[test]
fn a_split_keeps_room_for_its_other_side_when_the_window_narrows() {
    let (mut ui, id, _, second) = sidebar("en", Split::side_by_side(300));
    ui.backend_mut().pending.push_back(oscar_ui::BackendEvent::Resize { width: 200, height: 200 });
    drain(&mut ui);
    let position = ui.get(id).unwrap().position();
    assert_eq!(position, 200 - 6 - 48, "what's shown is what it says");
    assert_eq!(rect_of(&mut ui, second).w, 48);
    // It goes back where the user put it when the room does.
    ui.backend_mut().pending.push_back(oscar_ui::BackendEvent::Resize { width: 480, height: 200 });
    drain(&mut ui);
    assert_eq!(ui.get(id).unwrap().position(), 300);
}

#[test]
fn a_program_can_set_a_splits_position_and_hears_nothing() {
    let (mut ui, id, first, _) = sidebar("en", Split::side_by_side(150).limits(100, 250));
    ui.update(id, |s, _| s.set_position(220));
    ui.frame().unwrap();
    assert_eq!(rect_of(&mut ui, first).w, 220);
    assert_eq!(drain(&mut ui), []);
    ui.update(id, |s, _| s.set_position(900));
    assert_eq!(ui.get(id).unwrap().position(), 250);
    ui.invoke(id.into(), Action::SetValue("120".into()));
    assert_eq!(drain(&mut ui), [Event::Changed(id.into())]);
    assert_eq!(ui.get(id).unwrap().position(), 120);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn tab_reaches_a_splits_bar_and_the_arrow_keys_move_it() {
    let (mut ui, id, first, _) = sidebar("en", Split::side_by_side(150));
    let before = ui.canvas().pixels().to_vec();
    key(&mut ui, Key::Tab);
    assert!(ui.find(Role::Splitter, "Notes").unwrap().focused);
    ui.frame().unwrap();
    assert_ne!(before, ui.canvas().pixels(), "it shows it has focus");
    key(&mut ui, Key::Right);
    assert_eq!(ui.get(id).unwrap().position(), 166);
    assert_eq!(drain(&mut ui), [Event::Changed(id.into())]);
    assert_eq!(rect_of(&mut ui, first).w, 166);
    key(&mut ui, Key::Left);
    key(&mut ui, Key::Left);
    assert_eq!(ui.get(id).unwrap().position(), 134);
    // The other way along isn't its business.
    key(&mut ui, Key::Up);
    assert_eq!(ui.get(id).unwrap().position(), 134);
    assert!(drain(&mut ui).contains(&Event::UnhandledKey { key: Key::Up, mods: Mods::default() }));
}

#[test]
fn a_stacked_split_moves_with_up_and_down() {
    let (mut ui, id, first, second) = sidebar("en", Split::new(100));
    assert_eq!(rect_of(&mut ui, second).h, 100);
    ui.focus(id);
    key(&mut ui, Key::Up);
    assert_eq!(ui.get(id).unwrap().position(), 116, "the lower one grows");
    key(&mut ui, Key::Down);
    key(&mut ui, Key::Down);
    assert_eq!(ui.get(id).unwrap().position(), 84);
    assert_eq!(rect_of(&mut ui, second).h, 84);
    assert_eq!(rect_of(&mut ui, first).h, HEIGHT - 84 - 6);
    key(&mut ui, Key::Left);
    assert_eq!(ui.get(id).unwrap().position(), 84);
    // With the lower one hidden, there's no bar to reach.
    ui.update(id, |s, _| s.show_lower(false));
    ui.frame().unwrap();
    assert!(!ui.describe().into_iter().find(|i| i.id == id).unwrap().focused);
}

#[test]
fn pressing_a_splits_bar_or_what_is_in_it_leaves_the_keyboard_where_it_was() {
    let mut ui = open("en");
    let root = ui.root();
    let id = ui.add(root, Split::side_by_side(150));
    ui.set_flex(id, 1);
    let side = ui.add(id, Label::new(m::notes()));
    let field = ui.add(id, TextArea::document().label(m::name()));
    ui.focus(field);
    ui.frame().unwrap();
    let focused = |ui: &mut Ui<Headless>| ui.find(Role::TextField, "File name").unwrap().focused;
    drag(&mut ui, (153, 100), (170, 100));
    assert_eq!(ui.get(id).unwrap().position(), 167);
    assert!(focused(&mut ui), "after dragging the bar");
    let rect = rect_of(&mut ui, side);
    click_center(&mut ui, rect);
    assert!(focused(&mut ui), "after a click on a label inside");
    key(&mut ui, Key::Character('x'));
    assert_eq!(ui.get(field).unwrap().text(), "x");
}

#[test]
fn focus_doesnt_land_on_a_splits_bar_when_what_had_it_goes() {
    let mut ui = open("en");
    let root = ui.root();
    let id = ui.add(root, Split::side_by_side(150));
    ui.set_flex(id, 1);
    let left = ui.add(id, Stack::new());
    let doomed = ui.add(left, Button::new(m::save()));
    ui.add(left, Column::new());
    let right = ui.add(id, Button::new(m::cancel()));
    ui.focus(doomed);
    ui.update(left, |s, _| s.show(1));
    ui.frame().unwrap();
    let info = ui.describe().into_iter().find(|i| i.focused).expect("something has focus");
    assert_eq!(info.id, right);
}

#[test]
fn control_tab_leaves_what_takes_tab_for_itself() {
    #[derive(Default)]
    struct TakesTab;
    impl oscar_ui::Widget for TakesTab {
        fn measure(&mut self, _cx: &mut oscar_ui::Cx, _proposal: oscar_ui::Proposal) -> oscar_ui::Size {
            oscar_ui::Size { width: 20, height: 20 }
        }
        fn focusable(&self) -> bool {
            true
        }
        fn wants_tab(&self) -> bool {
            true
        }
    }
    let mut ui = open("en");
    let root = ui.root();
    let takes = ui.add(root, TakesTab);
    let next = ui.add(root, Button::new(m::save()));
    ui.focus(takes);
    key(&mut ui, Key::Tab);
    assert_eq!(ui.describe().into_iter().find(|i| i.focused).unwrap().id, takes, "Tab stays");
    ui.input(Input::press(Key::Tab, Mods(Mods::CTRL)));
    assert_eq!(ui.describe().into_iter().find(|i| i.focused).unwrap().id, next, "Ctrl-Tab goes");
}

/// A ruler eight inches of 80 pixels across, with an inch of margin each side.
fn ruler() -> (Ui<Headless>, oscar_ui::Id<Ruler>) {
    let mut ui = open("en");
    let root = ui.root();
    let id = ui.add(root, Ruler::new(m::notes(), 80));
    ui.update(id, |r, _| r.set_page(0, 480, 80, 80));
    ui.frame().unwrap();
    (ui, id)
}

#[test]
fn a_rulers_markers_move_from_the_keyboard() {
    let (mut ui, id) = ruler();
    let names = |ui: &mut Ui<Headless>| ui.find(Role::Group, "Notes").unwrap().items;
    assert_eq!(names(&mut ui)[0].name, "Left margin");
    assert_eq!(names(&mut ui)[1].name, "Right margin");
    assert_eq!(names(&mut ui)[0].role, Role::Slider);
    assert_eq!(names(&mut ui)[0].value, "80");
    key(&mut ui, Key::Tab);
    assert!(ui.find(Role::Group, "Notes").unwrap().focused);
    let before = ui.canvas().pixels().to_vec();
    ui.frame().unwrap();
    assert_ne!(before, ui.canvas().pixels());

    // A tick is an eighth of an inch. The left marker moving right makes its margin bigger.
    assert!(names(&mut ui)[0].state.selected);
    key(&mut ui, Key::Right);
    assert_eq!(ui.get(id).unwrap().margins(), (90, 80));
    assert_eq!(drain(&mut ui), [Event::Changed(id.into())]);
    key(&mut ui, Key::Left);
    key(&mut ui, Key::Left);
    assert_eq!(ui.get(id).unwrap().margins(), (70, 80));

    // Down goes to the other marker, whose margin grows moving left.
    key(&mut ui, Key::Down);
    assert!(names(&mut ui)[1].state.selected);
    key(&mut ui, Key::Left);
    assert_eq!(ui.get(id).unwrap().margins(), (70, 90));
    assert_eq!(names(&mut ui)[1].value, "90");
    key(&mut ui, Key::Right);
    assert_eq!(ui.get(id).unwrap().margins(), (70, 80));
    key(&mut ui, Key::Up);
    assert!(names(&mut ui)[0].state.selected);

    // It leaves at least an inch of text, and no margin goes below nothing.
    for _ in 0..100 {
        key(&mut ui, Key::Right);
    }
    assert_eq!(ui.get(id).unwrap().margins(), (480 - 80 - 80, 80));
    for _ in 0..100 {
        key(&mut ui, Key::Left);
    }
    assert_eq!(ui.get(id).unwrap().margins(), (0, 80));
    drain(&mut ui);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn pressing_a_ruler_leaves_the_keyboard_where_it_was() {
    let (mut ui, id) = ruler();
    let root = ui.root();
    let field = ui.add(root, TextArea::field().label(m::name()));
    ui.focus(field);
    ui.frame().unwrap();
    drag(&mut ui, (80, 10), (120, 10));
    assert_eq!(ui.get(id).unwrap().margins().0, 120);
    assert!(ui.find(Role::TextField, "File name").unwrap().focused);
}

#[test]
fn a_progress_bar_fills_the_way_the_window_reads() {
    for (locale, from_right) in [("en", false), ("ar", true)] {
        let mut ui = open(locale);
        let root = ui.root();
        let id = ui.add(root, ProgressBar::new(m::notes()));
        ui.update(id, |p, _| p.set_progress(1, 4));
        ui.frame().unwrap();
        let info = by_role(&mut ui, Role::ProgressBar);
        assert_eq!(info.value, "1/4");
        assert_eq!(info.rect.w, WIDTH);
        let fill = ui.theme().selection;
        let y = info.rect.y + info.rect.h as i32 / 2;
        let (filled, empty) = (20, info.rect.w as i32 / 2);
        let (filled, empty) = if from_right {
            (info.rect.w as i32 - filled, info.rect.w as i32 - empty)
        } else {
            (filled, empty)
        };
        assert_eq!(pixel(&ui, filled, y), fill, "{locale}");
        assert_ne!(pixel(&ui, empty, y), fill, "{locale}");
        // It says what's known, and no more than all of it.
        ui.update(id, |p, _| p.set_progress(9, 4));
        assert_eq!(by_role(&mut ui, Role::ProgressBar).value, "4/4");
        ui.update(id, |p, _| p.set_progress(0, 0));
        ui.frame().unwrap();
        assert_ne!(pixel(&ui, filled, y), fill, "{locale}: nothing of nothing");
        assert_eq!(ui.backend().pixels, ui.canvas().pixels());
        assert_eq!(ui.next_timer(), None, "nothing to do until it's told");
    }
}

#[test]
fn an_indeterminate_progress_bar_moves_while_its_drawn() {
    let mut ui = open("en");
    let root = ui.root();
    let id = ui.add(root, ProgressBar::new(m::notes()).indeterminate());
    drain(&mut ui);
    assert_eq!(by_role(&mut ui, Role::ProgressBar).value, "");
    let frames = ui.backend().frames;
    let first = ui.canvas().pixels().to_vec();
    let next = ui.next_timer().expect("it wants to move");
    ui.backend_mut().clock = next;
    drain(&mut ui);
    assert!(ui.backend().frames > frames);
    assert_ne!(first, ui.canvas().pixels(), "it moved");
    assert!(ui.next_timer().is_some());
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
    assert_eq!(ui.backend().last_damage.len(), 1);
    let bar = by_role(&mut ui, Role::ProgressBar).rect;
    assert_eq!(ui.backend().last_damage[0], Rect::new(bar.x, bar.y, bar.w, bar.h), "only it");

    // Knowing how far along it is ends the moving.
    ui.update(id, |p, _| p.set_progress(1, 2));
    drain(&mut ui);
    let next = ui.next_timer().unwrap_or(0);
    ui.backend_mut().clock = next;
    drain(&mut ui);
    assert_eq!(ui.next_timer(), None);
}

/// Runs the timers it has, as time goes by, and says how many there were.
fn run_out_timers(ui: &mut Ui<Headless>) -> usize {
    let mut runs = 0;
    drain(ui);
    while let Some(next) = ui.next_timer() {
        ui.backend_mut().clock = next;
        drain(ui);
        runs += 1;
        if runs > 20 {
            break;
        }
    }
    runs
}

#[test]
fn an_indeterminate_progress_bar_stops_while_its_hidden() {
    let mut ui = open("en");
    let root = ui.root();
    let stack = ui.add(root, Stack::new());
    ui.set_flex(stack, 1);
    let page = ui.add(stack, Column::new());
    ui.add(page, ProgressBar::new(m::notes()).indeterminate());
    ui.add(stack, Column::new());
    drain(&mut ui);
    assert!(ui.next_timer().is_some());
    ui.update(stack, |s, _| s.show(1));
    drain(&mut ui);
    assert!(run_out_timers(&mut ui) <= 1, "one that was on its way");
    assert_eq!(ui.next_timer(), None, "an idle window does no work");
    let frames = ui.backend().frames;
    ui.backend_mut().clock += 10_000_000_000;
    drain(&mut ui);
    assert_eq!(ui.backend().frames, frames);
    // Showing it starts it again.
    ui.update(stack, |s, _| s.show(0));
    drain(&mut ui);
    assert!(ui.next_timer().is_some());
}

#[test]
fn an_indeterminate_progress_bar_stops_while_its_scrolled_away() {
    let mut ui = open("en");
    let root = ui.root();
    let scroll = ui.add(root, Scroll::new());
    ui.set_flex(scroll, 1);
    let column = ui.add(scroll, Column::new());
    ui.add(column, ProgressBar::new(m::notes()).indeterminate());
    let filler = ui.add(column, Column::new());
    ui.set_min_size(filler, 10, HEIGHT * 3);
    drain(&mut ui);
    assert!(ui.next_timer().is_some());
    ui.update(scroll, |s, cx| s.scroll_to(cx, HEIGHT));
    drain(&mut ui);
    assert!(run_out_timers(&mut ui) <= 1);
    assert_eq!(ui.next_timer(), None);
    ui.update(scroll, |s, cx| s.scroll_to(cx, 0));
    drain(&mut ui);
    assert!(ui.next_timer().is_some(), "back in view");
}

#[test]
fn a_disabled_progress_bar_stands_still() {
    let mut ui = open("en");
    let root = ui.root();
    let id = ui.add(root, ProgressBar::new(m::notes()).indeterminate());
    ui.set_enabled(id, false);
    drain(&mut ui);
    assert!(run_out_timers(&mut ui) <= 1);
    assert_eq!(ui.next_timer(), None);
}

fn radios(locale: &str) -> (Ui<Headless>, oscar_ui::Id<RadioGroup>) {
    let mut ui = open(locale);
    let root = ui.root();
    let row = ui.add(root, Row::new());
    let id = ui.add(row, RadioGroup::new(m::notes(), [m::open(), m::save(), m::cancel()]));
    ui.frame().unwrap();
    (ui, id)
}
fn group(ui: &mut Ui<Headless>) -> Info {
    by_role(ui, Role::RadioGroup)
}
fn checked(info: &Info) -> Vec<bool> {
    info.items.iter().map(|i| i.state.checked).collect()
}

#[test]
fn a_radio_group_reports_its_buttons() {
    let (mut ui, id) = radios("en");
    let info = group(&mut ui);
    assert_eq!(info.name, "Notes");
    assert_eq!(info.value, "");
    assert_eq!(info.items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["Open", "Save", "Cancel"]);
    assert!(info.items.iter().all(|i| i.role == Role::Radio && i.enabled));
    assert_eq!(checked(&info), [false, false, false]);
    assert!(info.items[1].rect.y > info.items[0].rect.y);
    assert!(info.items[1].rect.h > 0);
    ui.update(id, |g, _| g.set_chosen(Some(1)));
    assert_eq!(drain(&mut ui), [], "the program's own change isn't an event");
    let info = group(&mut ui);
    assert_eq!(info.value, "Save");
    assert_eq!(checked(&info), [false, true, false]);
    assert_eq!(ui.get(id).unwrap().chosen(), Some(1));
    ui.update(id, |g, _| g.set_chosen(Some(9)));
    assert_eq!(ui.get(id).unwrap().chosen(), None, "there's no such option");
}

#[test]
fn a_button_with_too_little_room_is_cut_at_its_end_and_keeps_its_name() {
    let long = "A label far too long for the room it is going to be offered in this window. ".repeat(4);
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, Row::new().wrap());
    let button = ui.add(row, Button::plain(long.clone()));
    let link = ui.add(row, Button::plain(long.clone()).link());
    let short = ui.add(row, Button::plain("A label far too"));
    ui.frame().unwrap();
    let width = ui.canvas().width();
    let info = |ui: &mut Ui<Headless>, id: oscar_ui::AnyId| ui.describe().into_iter().find(|i| i.id == id).unwrap();
    for id in [button.into(), link.into()] {
        let shown = info(&mut ui, id);
        assert_eq!(shown.name, long, "what it does is still all there");
        assert!(shown.rect.w <= width, "{} in {width}", shown.rect.w);
    }
    // What it starts with shows, and not a piece from the middle.
    let start = |ui: &Ui<Headless>, rect: oscar_ui::Rect| -> Vec<u32> {
        let pixels = ui.canvas().pixels();
        (rect.y + 4..rect.y + rect.h as i32 - 4).flat_map(|y| (rect.x + 10..rect.x + 60).map(move |x| pixels[(y as u32 * width + x as u32) as usize])).collect()
    };
    let (cut, whole) = (info(&mut ui, button.into()).rect, info(&mut ui, short.into()).rect);
    assert_eq!(start(&ui, cut), start(&ui, whole));
}

#[test]
fn a_radio_buttons_detail_is_quieter_and_part_of_it() {
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, Row::new());
    let details = [Some("Saves it first"), None, Some("Leaves it as it was")];
    let plain = ui.add(row, RadioGroup::new(m::notes(), [m::open(), m::save(), m::cancel()]));
    let id = ui.add(row, RadioGroup::new(m::notes(), [m::open(), m::save(), m::cancel()]).details(details));
    ui.frame().unwrap();
    let info = ui.describe().into_iter().find(|i| i.id == id).unwrap();
    assert_eq!(info.items.iter().map(|i| i.value.as_str()).collect::<Vec<_>>(), ["Saves it first", "", "Leaves it as it was"]);
    let simple = ui.describe().into_iter().find(|i| i.id == plain).unwrap();
    assert!(info.items[0].rect.h > simple.items[0].rect.h, "two lines are taller than one");
    assert_eq!(info.items[1].rect.h, simple.items[1].rect.h, "an option with none is as it was");
    // A click on its detail chooses it. Its lower half is the detail.
    let rect = info.items[0].rect;
    let (x, y) = (rect.x + 30, rect.y + rect.h as i32 - 4);
    ui.input(oscar_ui::Input::Pointer { x, y, down: true });
    ui.input(oscar_ui::Input::Pointer { x, y, down: false });
    assert_eq!(drain(&mut ui), [Event::Changed(id.into())]);
    assert_eq!(ui.get(id).unwrap().chosen(), Some(0));
}

#[test]
fn a_click_chooses_a_radio_button() {
    let (mut ui, id) = radios("en");
    let info = group(&mut ui);
    click_center(&mut ui, info.items[2].rect);
    assert_eq!(drain(&mut ui), [Event::Changed(id.into())]);
    assert_eq!(checked(&group(&mut ui)), [false, false, true]);
    assert!(group(&mut ui).focused, "a click brings focus");
    // Choosing it again changes nothing.
    click_center(&mut ui, info.items[2].rect);
    assert_eq!(drain(&mut ui), []);
    // Letting go on another one chooses neither.
    let (x, y) = center(info.items[0].rect);
    let (_, other) = center(info.items[1].rect);
    press(&mut ui, x, y);
    ui.input(Input::Pointer { x, y: other, down: true });
    release(&mut ui, x, other);
    assert_eq!(drain(&mut ui), []);
    assert_eq!(checked(&group(&mut ui)), [false, false, true]);
    ui.invoke(id.into(), Action::Choose(0));
    assert_eq!(drain(&mut ui), [Event::Changed(id.into())]);
    assert_eq!(checked(&group(&mut ui)), [true, false, false]);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn the_arrow_keys_move_within_a_radio_group() {
    let (mut ui, id) = radios("en");
    let before = ui.canvas().pixels().to_vec();
    key(&mut ui, Key::Tab);
    assert!(group(&mut ui).focused);
    ui.frame().unwrap();
    assert_ne!(before, ui.canvas().pixels(), "it shows it has focus");
    // Space takes the first if there's nothing chosen, and then does nothing.
    key(&mut ui, Key::Character(' '));
    assert_eq!(checked(&group(&mut ui)), [true, false, false]);
    assert_eq!(drain(&mut ui), [Event::Changed(id.into())]);
    key(&mut ui, Key::Character(' '));
    assert_eq!(drain(&mut ui), []);
    key(&mut ui, Key::Down);
    assert_eq!(checked(&group(&mut ui)), [false, true, false]);
    assert_eq!(drain(&mut ui), [Event::Changed(id.into())]);
    key(&mut ui, Key::Right);
    assert_eq!(checked(&group(&mut ui)), [false, false, true]);
    key(&mut ui, Key::Down);
    assert_eq!(checked(&group(&mut ui)), [true, false, false], "it comes around");
    key(&mut ui, Key::Up);
    assert_eq!(checked(&group(&mut ui)), [false, false, true]);
    key(&mut ui, Key::Left);
    assert_eq!(checked(&group(&mut ui)), [false, true, false]);
    // Tab leaves the group: it's one stop.
    key(&mut ui, Key::Tab);
    assert!(group(&mut ui).focused, "and there's nowhere else to go here");
    drain(&mut ui);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn a_radio_group_mirrors() {
    let (mut ui, _) = radios("ar");
    let info = group(&mut ui);
    assert_eq!(info.rect.x + info.rect.w as i32, WIDTH as i32, "a row starts on the right");
    let y = center(info.items[0].rect).1;
    let paper = ui.theme().paper;
    assert_eq!(pixel(&ui, WIDTH as i32 - 7, y), paper, "the button's at the right");
    assert_ne!(pixel(&ui, info.rect.x + 7, y), paper);
    // Left goes on through the options, since that's the way it reads.
    key(&mut ui, Key::Tab);
    key(&mut ui, Key::Left);
    assert_eq!(checked(&group(&mut ui)), [true, false, false]);
    key(&mut ui, Key::Left);
    assert_eq!(checked(&group(&mut ui)), [false, true, false]);
    key(&mut ui, Key::Right);
    assert_eq!(checked(&group(&mut ui)), [true, false, false]);
}

#[test]
fn a_disabled_radio_group_takes_nothing() {
    let (mut ui, id) = radios("en");
    let before = ui.canvas().pixels().to_vec();
    ui.set_enabled(id, false);
    ui.frame().unwrap();
    assert_ne!(before, ui.canvas().pixels(), "it looks disabled");
    let info = group(&mut ui);
    assert!(!info.enabled);
    click_center(&mut ui, info.items[1].rect);
    key(&mut ui, Key::Tab);
    assert!(!group(&mut ui).focused);
    key(&mut ui, Key::Down);
    ui.invoke(id.into(), Action::Choose(1));
    assert!(drain(&mut ui).iter().all(|e| !matches!(e, Event::Changed(_))));
    assert_eq!(checked(&group(&mut ui)), [false, false, false]);
}

/// A form of two rows: a short label and a long one, each with a field that takes what's left.
fn form(locale: &str) -> (Ui<Headless>, oscar_ui::Id<Grid>, Vec<oscar_ui::AnyId>) {
    let mut ui = open(locale);
    let root = ui.root();
    let id = ui.add(root, Grid::new(2).gap(6).padding(4));
    let a = ui.add(id, Label::new(m::save()));
    let field_a = ui.add(id, TextArea::field().label(m::name()));
    ui.set_flex(field_a, 1);
    let b = ui.add(id, Label::new(m::long_action()));
    let field_b = ui.add(id, TextArea::field().label(m::notes()));
    ui.set_flex(field_b, 1);
    ui.frame().unwrap();
    (ui, id, vec![a.into(), field_a.into(), b.into(), field_b.into()])
}

#[test]
fn a_grid_lines_labels_up_with_fields() {
    let (mut ui, _, ids) = form("en");
    let rects: Vec<Rect> = ids.iter().map(|id| rect_of(&mut ui, *id)).collect();
    let (a, field_a, b, field_b) = (rects[0], rects[1], rects[2], rects[3]);
    assert_eq!((a.x, b.x), (4, 4), "labels at the start");
    assert!(b.w > a.w, "the column fits the longer label");
    assert_eq!(field_a.x, field_b.x, "fields line up");
    assert_eq!(field_a.x, b.x + b.w as i32 + 6, "past the widest label and the gap");
    assert_eq!(field_a.w, field_b.w);
    assert_eq!(field_a.x as u32 + field_a.w + 4, WIDTH, "fields take what's left");
    assert!(field_b.y >= field_a.y + field_a.h as i32 + 6, "rows apart by the gap");
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn a_grids_rows_share_a_baseline() {
    let (mut ui, _, ids) = form("en");
    let (label, field) = (rect_of(&mut ui, ids[0]), rect_of(&mut ui, ids[1]));
    // A field has padding above its text that a label hasn't, so the label sits lower.
    assert!(label.y > field.y, "{label:?} {field:?}");
    assert!(label.y < field.y + field.h as i32);
}

#[test]
fn a_grid_mirrors() {
    let (mut ui, _, ids) = form("ar");
    let rects: Vec<Rect> = ids.iter().map(|id| rect_of(&mut ui, *id)).collect();
    let (a, field_a, b, field_b) = (rects[0], rects[1], rects[2], rects[3]);
    let right = |r: Rect| r.x + r.w as i32;
    assert_eq!((right(a), right(b)), (WIDTH as i32 - 4, WIDTH as i32 - 4), "labels at the start, on the right");
    assert_eq!(field_a.x, 4);
    assert_eq!(field_b.x, 4);
    assert_eq!(right(field_a), b.x - 6);
    assert_eq!(field_a.w, field_b.w);
}

#[test]
fn a_grid_visits_in_row_order_and_handles_a_short_last_row() {
    let mut ui = open("en");
    let root = ui.root();
    let id = ui.add(root, Grid::new(2).gap(4));
    let first = ui.add(id, Button::new(m::save()));
    let second = ui.add(id, Button::new(m::cancel()));
    let third = ui.add(id, Button::new(m::open()));
    ui.frame().unwrap();
    let order: Vec<oscar_ui::AnyId> = (0..3)
        .map(|_| {
            key(&mut ui, Key::Tab);
            ui.describe().into_iter().find(|i| i.focused).unwrap().id
        })
        .collect();
    assert_eq!(order, [oscar_ui::AnyId::from(first), second.into(), third.into()]);
    let (a, c) = (rect_of(&mut ui, first), rect_of(&mut ui, third));
    assert_eq!(a.x, c.x, "the same column");
    assert!(c.y > a.y, "the next row");
    assert_eq!(rect_of(&mut ui, second).y, a.y, "the same row");
}

#[test]
fn a_grid_without_flexible_columns_stays_inside_a_narrow_window() {
    let mut ui = open("en");
    let root = ui.root();
    let id = ui.add(root, Grid::new(2).gap(4));
    let label = ui.add(id, Label::new(m::save()));
    let long = ui.add(id, Label::new(m::long_action()));
    ui.backend_mut().pending.push_back(oscar_ui::BackendEvent::Resize { width: 120, height: 200 });
    drain(&mut ui);
    let (a, b) = (rect_of(&mut ui, label), rect_of(&mut ui, long));
    assert!(b.x + b.w as i32 <= 120, "{a:?} {b:?}");
    assert!(b.h > a.h, "the long one wraps: {a:?} {b:?}");
    assert_eq!(rect_of(&mut ui, id).w, 120);
}

fn slider(locale: &str) -> (Ui<Headless>, oscar_ui::Id<Slider>) {
    let mut ui = open(locale);
    let root = ui.root();
    let id = ui.add(root, Slider::new(m::notes(), 0, 100).step(5).with_value(50));
    ui.frame().unwrap();
    (ui, id)
}
fn slider_value(ui: &mut Ui<Headless>) -> String {
    by_role(ui, Role::Slider).value
}

#[test]
fn a_slider_moves_from_the_keyboard() {
    let (mut ui, id) = slider("en");
    assert_eq!(ui.find(Role::Slider, "Notes").unwrap().value, "50");
    let before = ui.canvas().pixels().to_vec();
    key(&mut ui, Key::Tab);
    ui.frame().unwrap();
    assert_ne!(before, ui.canvas().pixels(), "it shows it has focus");
    key(&mut ui, Key::Right);
    assert_eq!(slider_value(&mut ui), "55");
    assert_eq!(drain(&mut ui), [Event::Changed(id.into())]);
    key(&mut ui, Key::Left);
    key(&mut ui, Key::Left);
    assert_eq!(slider_value(&mut ui), "45");
    key(&mut ui, Key::Up);
    assert_eq!(slider_value(&mut ui), "50");
    key(&mut ui, Key::Down);
    assert_eq!(slider_value(&mut ui), "45");
    key(&mut ui, Key::PageUp);
    assert_eq!(slider_value(&mut ui), "95");
    key(&mut ui, Key::PageUp);
    assert_eq!(slider_value(&mut ui), "100", "no further");
    key(&mut ui, Key::Home);
    assert_eq!(slider_value(&mut ui), "0");
    drain(&mut ui);
    key(&mut ui, Key::Left);
    assert_eq!(drain(&mut ui), [], "already at the least");
    key(&mut ui, Key::End);
    assert_eq!(ui.get(id).unwrap().value(), 100);
}

#[test]
fn a_slider_follows_the_pointer_to_the_nearest_step() {
    let (mut ui, id) = slider("en");
    let rect = by_role(&mut ui, Role::Slider).rect;
    let y = rect.y + 5;
    press(&mut ui, rect.x + 5, y);
    assert_eq!(slider_value(&mut ui), "0");
    ui.input(Input::Pointer { x: rect.x + rect.w as i32 - 5, y, down: true });
    assert_eq!(slider_value(&mut ui), "100");
    ui.input(Input::Pointer { x: rect.x + rect.w as i32 / 2 + 3, y, down: true });
    assert_eq!(slider_value(&mut ui), "50", "to the nearest multiple of its step");
    release(&mut ui, rect.x + rect.w as i32 / 2 + 3, y);
    assert!(drain(&mut ui).iter().all(|e| *e == Event::Changed(id.into())));
    // Off the end of it counts as the end.
    press(&mut ui, rect.x + 5, y);
    ui.input(Input::Pointer { x: -100, y, down: true });
    assert_eq!(slider_value(&mut ui), "0");
    release(&mut ui, -100, y);
    assert_eq!(ui.backend().pixels.len(), ui.canvas().pixels().len());
}

#[test]
fn a_sliders_value_goes_with_reading_direction() {
    let (mut ui, id) = slider("ar");
    let rect = by_role(&mut ui, Role::Slider).rect;
    let y = rect.y + 5;
    press(&mut ui, rect.x + 5, y);
    release(&mut ui, rect.x + 5, y);
    assert_eq!(slider_value(&mut ui), "100", "the far end is on the left");
    press(&mut ui, rect.x + rect.w as i32 - 5, y);
    release(&mut ui, rect.x + rect.w as i32 - 5, y);
    assert_eq!(slider_value(&mut ui), "0");
    ui.update(id, |s, _| s.set_value(50));
    ui.focus(id);
    key(&mut ui, Key::Left);
    assert_eq!(slider_value(&mut ui), "55", "left goes up, since that's the way it reads");
    key(&mut ui, Key::Right);
    key(&mut ui, Key::Right);
    assert_eq!(slider_value(&mut ui), "45");
    key(&mut ui, Key::Up);
    assert_eq!(slider_value(&mut ui), "50", "up is up");
}

#[test]
fn a_slider_set_by_the_program_raises_no_event() {
    let (mut ui, id) = slider("en");
    ui.update(id, |s, _| s.set_value(72));
    assert_eq!(drain(&mut ui), []);
    assert_eq!(slider_value(&mut ui), "70", "the nearest step");
    ui.update(id, |s, _| s.set_value(1000));
    assert_eq!(slider_value(&mut ui), "100");
    ui.invoke(id.into(), Action::SetValue("25".into()));
    assert_eq!(drain(&mut ui), [Event::Changed(id.into())]);
    assert_eq!(slider_value(&mut ui), "25");
}

#[test]
fn a_disabled_slider_takes_nothing() {
    let (mut ui, id) = slider("en");
    let before = ui.canvas().pixels().to_vec();
    ui.set_enabled(id, false);
    ui.frame().unwrap();
    assert_ne!(before, ui.canvas().pixels());
    let rect = by_role(&mut ui, Role::Slider).rect;
    press(&mut ui, rect.x + 5, rect.y + 5);
    release(&mut ui, rect.x + 5, rect.y + 5);
    key(&mut ui, Key::Tab);
    key(&mut ui, Key::Right);
    assert_eq!(slider_value(&mut ui), "50");
}

fn number(locale: &str, field: NumberField) -> (Ui<Headless>, oscar_ui::Id<NumberField>, oscar_ui::Id<Button>) {
    let mut ui = open(locale);
    let root = ui.root();
    let id = ui.add(root, field);
    let other = ui.add(root, Button::new(m::save()));
    ui.focus(id);
    ui.frame().unwrap();
    (ui, id, other)
}
fn number_info(ui: &mut Ui<Headless>) -> Info {
    by_role(ui, Role::NumberField)
}

#[test]
fn a_number_field_stores_a_number() {
    let (mut ui, id, other) = number("en", NumberField::new(m::notes()));
    assert_eq!(ui.get(id).unwrap().value(), None, "empty");
    let info = ui.find(Role::NumberField, "Notes").unwrap();
    assert_eq!(info.value, "");
    typed(&mut ui, "1234");
    assert_eq!(ui.get(id).unwrap().value(), Some(1234));
    assert_eq!(ui.get(id).unwrap().text(), "1234");
    assert_eq!(number_info(&mut ui).value, "1234");
    assert!(drain(&mut ui).contains(&Event::Changed(id.into())));
    // Letters don't get in at all.
    typed(&mut ui, "x");
    assert_eq!(ui.get(id).unwrap().value(), Some(1234));
    assert_eq!(drain(&mut ui), []);
    // A separator in the middle is fine.
    typed(&mut ui, ",5");
    assert_eq!(ui.get(id).unwrap().value(), Some(12345));
    drain(&mut ui);
    // Leaving shows it the locale's way.
    ui.focus(other);
    assert_eq!(ui.get(id).unwrap().value(), Some(12345));
    assert_eq!(ui.get(id).unwrap().text(), "12,345");
    assert_eq!(drain(&mut ui), [], "the number didn't change");
    ui.frame().unwrap();
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn a_number_field_takes_the_locales_digits() {
    let (mut ui, id, other) = number("ar-EG", NumberField::new(m::notes()));
    typed(&mut ui, "\u{661}\u{662}\u{663}");
    assert_eq!(ui.get(id).unwrap().value(), Some(123), "Arabic digits");
    ui.update(id, |f, cx| f.set_value(cx, 0));
    typed(&mut ui, "45");
    assert_eq!(ui.get(id).unwrap().value(), Some(45), "Latin digits count too, after what was there");
    // It shows its number in this locale's digits, whichever were typed.
    ui.focus(other);
    assert_eq!(ui.get(id).unwrap().value(), Some(45));
    assert_eq!(ui.get(id).unwrap().text(), "\u{664}\u{665}");
    // A large one, with its sign and separators, reads back as itself, so leaving it changes nothing.
    ui.update(id, |f, cx| f.set_value(cx, -1234567));
    let text = ui.get(id).unwrap().text();
    assert!(text.contains('\u{661}') && text.contains('\u{66c}'), "{text:?}");
    drain(&mut ui);
    ui.focus(id);
    key(&mut ui, Key::End);
    ui.focus(other);
    assert_eq!(ui.get(id).unwrap().value(), Some(-1234567));
    assert_eq!(drain(&mut ui), []);
    // Its own separator gets in from the keyboard.
    ui.update(id, |f, cx| f.set_value(cx, 1));
    ui.focus(id);
    typed(&mut ui, "\u{66c}\u{662}");
    assert_eq!(ui.get(id).unwrap().value(), Some(12));
}

#[test]
fn a_number_field_keeps_to_its_range() {
    let (mut ui, id, other) = number("en", NumberField::new(m::notes()).range(0, 100).with_value(50).step(10));
    assert_eq!(number_info(&mut ui).value, "50");
    key(&mut ui, Key::Up);
    assert_eq!(ui.get(id).unwrap().value(), Some(60));
    assert_eq!(drain(&mut ui), [Event::Changed(id.into())]);
    key(&mut ui, Key::Down);
    key(&mut ui, Key::Down);
    assert_eq!(ui.get(id).unwrap().value(), Some(40));
    drain(&mut ui);
    ui.update(id, |f, cx| f.set_value(cx, 100));
    assert_eq!(drain(&mut ui), [], "the program's own change isn't an event");
    key(&mut ui, Key::Up);
    assert_eq!(drain(&mut ui), [], "already at the most");
    // Too large a number typed comes back when focus leaves, and the program hears.
    typed(&mut ui, "5");
    assert_eq!(ui.get(id).unwrap().value(), Some(100));
    drain(&mut ui);
    ui.focus(other);
    assert_eq!(ui.get(id).unwrap().value(), Some(100));
    assert_eq!(drain(&mut ui), [Event::Changed(id.into())]);
}

#[test]
fn what_isnt_a_number_goes_back_when_focus_leaves() {
    let (mut ui, id, other) = number("en", NumberField::new(m::notes()).with_value(7));
    typed(&mut ui, "-");
    assert_eq!(ui.get(id).unwrap().value(), None, "7- isn't a number");
    assert_eq!(number_info(&mut ui).value, "");
    ui.focus(other);
    assert_eq!(ui.get(id).unwrap().value(), Some(7));
    assert_eq!(number_info(&mut ui).value, "7");
    // An empty field stays empty.
    ui.update(id, |f, cx| f.set_value(cx, 3));
    ui.focus(id);
    key(&mut ui, Key::Backspace);
    assert_eq!(ui.get(id).unwrap().value(), None);
    ui.focus(other);
    assert_eq!(ui.get(id).unwrap().value(), None);
    assert_eq!(number_info(&mut ui).value, "");
}

#[test]
fn a_disabled_number_field_takes_nothing() {
    let (mut ui, id, _) = number("en", NumberField::new(m::notes()).with_value(7));
    ui.set_enabled(id, false);
    ui.frame().unwrap();
    assert!(!number_info(&mut ui).enabled);
    typed(&mut ui, "1");
    key(&mut ui, Key::Up);
    assert_eq!(ui.get(id).unwrap().value(), Some(7));
}

/// The row of the lowest ink between two points across, in physical pixels: a letter with nothing below
/// its baseline sits on that row.
fn lowest_ink(ui: &Ui<Headless>, x: std::ops::Range<u32>, y: std::ops::Range<u32>) -> Option<u32> {
    let canvas = ui.canvas();
    let dark = |pixel: u32| [pixel >> 16, pixel >> 8, pixel].iter().map(|c| c & 0xff).sum::<u32>() < 0x120;
    y.rev().find(|row| x.clone().any(|column| dark(canvas.pixels()[(row * canvas.width() + column) as usize])))
}

#[test]
fn a_row_shares_a_baseline_at_every_scale() {
    for scale in [1, 2] {
        let options = UiOptions {
            width: 600 * scale,
            height: 100 * scale,
            scale: scale.into(),
            text: text(),
            intl: Intl::new(&["en"]),
        };
        let mut ui = Ui::open(Headless::default(), options).unwrap();
        let root = ui.root();
        let row = ui.add(root, Row::new().padding(4));
        let label = AnyId::from(ui.add(row, Label::plain("H")));
        let button = AnyId::from(ui.add(row, Button::plain("H")));
        let field = ui.add(row, TextArea::field().label(m::name()));
        ui.update(field, |f, cx| f.set_text(cx, "H"));
        let select = ui.add(row, Select::new(m::size(), vec!["مرحبا".into(), "H".into()]));
        ui.update(select, |s, _| s.set_chosen(Some(1)));
        let check = AnyId::from(ui.add(row, Checkbox::new("H")));
        let radio = AnyId::from(ui.add(row, RadioGroup::new(m::size(), ["H"])));
        ui.frame().unwrap();
        // What's on each side of the letter, which isn't the letter.
        let parts = [
            (label, 0, 0),
            (button, 3, 3),
            (field.into(), 3, 3),
            (select.into(), 3, 17),
            (check, 16, 0),
            (radio, 16, 0),
        ];
        let rows: Vec<u32> = parts
            .into_iter()
            .map(|(id, before, after)| {
                let rect = ui.describe().into_iter().find(|i| i.id == id).unwrap().rect;
                let x = (rect.x as u32 + before) * scale..(rect.x as u32 + rect.w - after) * scale;
                let y = (rect.y as u32 + 2) * scale..(rect.y as u32 + rect.h - 2) * scale;
                lowest_ink(&ui, x, y).expect("the letter")
            })
            .collect();
        let spread = rows.iter().max().unwrap() - rows.iter().min().unwrap();
        assert!(spread < scale, "at scale {scale}, the letters end on rows {rows:?}");
    }
}

#[test]
fn a_number_stands_where_the_window_reads_from() {
    for (locale, at_the_start) in [("en", true), ("ar", false), ("ar-XB", false)] {
        let mut ui = open(locale);
        let root = ui.root();
        ui.add(root, NumberField::new(m::name()).with_value(12));
        ui.frame().unwrap();
        let rect = ui.describe().into_iter().find(|i| i.role == Role::NumberField).unwrap().rect;
        let middle = rect.x as u32 + rect.w / 2;
        let rows = rect.y as u32 + 3..rect.y as u32 + rect.h - 3;
        let left = lowest_ink(&ui, rect.x as u32 + 3..middle, rows.clone()).is_some();
        let right = lowest_ink(&ui, middle..rect.x as u32 + rect.w - 3, rows).is_some();
        assert_eq!((left, right), (at_the_start, !at_the_start), "{locale}");
    }
}
