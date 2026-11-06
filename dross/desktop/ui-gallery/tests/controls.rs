//! The newer controls, driven as a user would, through semantics rather than pixels.
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{
    Action, Event, Headless, Info, Input, Key, Mods, Rect, Role, Ui, UiOptions,
    widgets::{Checkbox, Column, Stack},
};
use oscar_ui_gallery::{HEIGHT, WIDTH, m};
use std::{fs, path::Path, sync::OnceLock};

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
        scale: 1,
        text: text(),
        intl: Intl::new(&[locale]),
    };
    Ui::open(Headless::default(), options).unwrap()
}
fn key(ui: &mut Ui<Headless>, key: Key) {
    ui.input(Input::Key { key, mods: Mods::default() });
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
