//! A select whose options change while the program runs.
mod harness;
use harness::{center, click, drain, key, later, open, type_text};
use oscar_ui::{
    Action, Event, Headless, Id, Input, Key, Role, Ui,
    widgets::{Row, Select},
};
use oscar_ui_gallery::m;

fn strings(options: &[&str]) -> Vec<String> {
    options.iter().map(|o| o.to_string()).collect()
}
fn opened(ui: &mut Ui<Headless>, options: &[&str]) -> Id<Select> {
    let root = ui.root();
    let row = ui.add(root, Row::new());
    let select = ui.add(row, Select::new(m::name(), strings(options)));
    ui.frame().unwrap();
    select
}
fn rect_of(ui: &mut Ui<Headless>, select: Id<Select>) -> oscar_ui::Rect {
    ui.describe().into_iter().find(|i| i.id == select).unwrap().rect
}
fn open_popup(ui: &mut Ui<Headless>, select: Id<Select>) -> oscar_ui::Info {
    let (x, y) = center(rect_of(ui, select));
    click(ui, x, y);
    ui.frame().unwrap();
    later(ui, 1_000_000_000);
    ui.describe().into_iter().find(|i| i.role == Role::Menu).expect("open")
}
fn pick(ui: &mut Ui<Headless>, popup: &oscar_ui::Info, line: usize) {
    let (x, y) = center(popup.items[line].rect);
    ui.input(Input::Pointer { x, y, down: false });
    click(ui, x, y);
    ui.frame().unwrap();
}
fn rows_chosen(ui: &mut Ui<Headless>, select: Id<Select>) -> Vec<usize> {
    let events = drain(ui);
    let rows = events.iter().filter_map(|e| match e {
        Event::RowChosen(id, row) if *id == select => Some(*row),
        _ => None,
    });
    rows.collect()
}
fn inked(ui: &Ui<Headless>, rect: oscar_ui::Rect, x: std::ops::Range<i32>) -> bool {
    let width = ui.canvas().width() as i32;
    let pixels = ui.canvas().pixels();
    let paper = ui.theme().paper;
    (rect.y + 3..rect.y + rect.h as i32 - 3).any(|y| x.clone().any(|x| pixels[(y * width + x) as usize] != paper))
}

#[test]
fn replacing_options_keeps_the_choice_by_its_text() {
    let mut ui = open("en");
    let select = opened(&mut ui, &["a", "b", "c"]);
    ui.update(select, |s, _| s.set_chosen(Some(1)));
    ui.update(select, |s, _| s.set_options(strings(&["x", "y", "a", "b"])));
    assert_eq!(ui.get(select).unwrap().chosen(), Some(3));
    let info = ui.describe().into_iter().find(|i| i.id == select).unwrap();
    assert_eq!(info.value, "b");
}

#[test]
fn replacing_options_without_the_choice_leaves_nothing_chosen() {
    let mut ui = open("en");
    let select = opened(&mut ui, &["a", "b"]);
    ui.update(select, |s, _| s.set_chosen(Some(1)));
    ui.update(select, |s, _| s.set_options(strings(&["x", "y"])));
    assert_eq!(ui.get(select).unwrap().chosen(), None);
    assert!(drain(&mut ui).is_empty(), "the program did this, so nothing's raised");
}

#[test]
fn a_new_list_of_options_is_measured_again() {
    let mut ui = open("en");
    let select = opened(&mut ui, &["a"]);
    let narrow = rect_of(&mut ui, select).w;
    ui.update(select, |s, _| s.set_options(strings(&["A much longer option than before"])));
    assert!(rect_of(&mut ui, select).w > narrow);
}

#[test]
fn a_disabled_option_shows_in_the_popup_and_cant_be_clicked() {
    let mut ui = open("en");
    let select = opened(&mut ui, &["a", "b", "c"]);
    ui.update(select, |s, _| s.set_option_enabled(1, false));
    assert!(!ui.get(select).unwrap().option_enabled(1));
    let popup = open_popup(&mut ui, select);
    let enabled: Vec<bool> = popup.items.iter().map(|i| i.enabled).collect();
    assert_eq!(enabled, [true, false, true]);
    assert_eq!(popup.items[1].name, "b");
    pick(&mut ui, &popup, 1);
    assert!(rows_chosen(&mut ui, select).is_empty());
    pick(&mut ui, &popup, 2);
    assert_eq!(rows_chosen(&mut ui, select), [2]);
}

#[test]
fn keys_skip_a_disabled_option_in_the_popup() {
    let mut ui = open("en");
    let select = opened(&mut ui, &["a", "b", "c"]);
    ui.update(select, |s, _| {
        s.set_chosen(Some(0));
        s.set_option_enabled(1, false);
    });
    open_popup(&mut ui, select);
    key(&mut ui, Key::Down);
    key(&mut ui, Key::Enter);
    ui.frame().unwrap();
    assert_eq!(rows_chosen(&mut ui, select), [2]);
}

#[test]
fn neither_typing_nor_assistive_technology_chooses_a_disabled_option() {
    let mut ui = open("en");
    let select = opened(&mut ui, &["apple", "banana"]);
    ui.update(select, |s, _| s.set_option_enabled(1, false));
    ui.focus(select);
    type_text(&mut ui, "b");
    ui.invoke(select.into(), Action::Choose(1));
    assert!(rows_chosen(&mut ui, select).is_empty());
    ui.invoke(select.into(), Action::Choose(0));
    assert_eq!(rows_chosen(&mut ui, select), [0]);
}

#[test]
fn a_disabled_option_can_be_the_current_choice() {
    let mut ui = open("en");
    let select = opened(&mut ui, &["online", "offline"]);
    ui.update(select, |s, _| {
        s.set_chosen(Some(1));
        s.set_option_enabled(1, false);
    });
    let info = ui.describe().into_iter().find(|i| i.id == select).unwrap();
    assert_eq!(info.value, "offline");
    // Its popup opens with nothing highlighted, since that line can't be.
    let popup = open_popup(&mut ui, select);
    assert_eq!(popup.value, "");
}

#[test]
fn new_options_start_enabled() {
    let mut ui = open("en");
    let select = opened(&mut ui, &["a", "b"]);
    ui.update(select, |s, _| s.set_option_enabled(1, false));
    ui.update(select, |s, _| s.set_options(strings(&["a", "b"])));
    assert!(ui.get(select).unwrap().option_enabled(1));
    assert!(!ui.get(select).unwrap().option_enabled(2), "there's no such option");
}

#[test]
fn a_placeholder_shows_only_while_nothing_is_chosen() {
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, Row::new());
    let blank = ui.add(row, Select::new(m::name(), strings(&["i"])));
    let with = ui.add(row, Select::new(m::name(), strings(&["i"])).placeholder(m::save()));
    ui.frame().unwrap();
    let (blank_rect, with_rect) = (rect_of(&mut ui, blank), rect_of(&mut ui, with));
    let text_x = |r: oscar_ui::Rect| r.x + 3..r.x + r.w as i32 - 18;
    assert!(!inked(&ui, blank_rect, text_x(blank_rect)));
    assert!(inked(&ui, with_rect, text_x(with_rect)));
    // The placeholder isn't a value.
    let info = ui.describe().into_iter().find(|i| i.id == with).unwrap();
    assert_eq!(info.value, "");
    // Its width counts, and with a short option chosen only that shows, nearly at the start.
    assert!(with_rect.w > blank_rect.w);
    ui.update(with, |s, _| s.set_chosen(Some(0)));
    ui.frame().unwrap();
    let with_rect = rect_of(&mut ui, with);
    let far = with_rect.x + 12..with_rect.x + with_rect.w as i32 - 18;
    assert!(!inked(&ui, with_rect, far));
}

#[test]
fn width_between_holds_whatever_the_options() {
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, Row::new());
    let select = ui.add(row, Select::new(m::name(), strings(&["a"])).width_between(120, 160));
    assert_eq!(rect_of(&mut ui, select).w, 120, "as wide as its least");
    let long = "An option much wider than the most this select is allowed to take in any window";
    ui.update(select, |s, _| s.set_options(strings(&[long])));
    assert_eq!(rect_of(&mut ui, select).w, 160, "as wide as its most");
}

#[test]
fn what_doesnt_fit_is_cut_inside_the_control() {
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, Row::new());
    let long = "An option much wider than the most this select is allowed to take in any window";
    let select = ui.add(row, Select::new(m::name(), strings(&[long])).width_between(60, 100));
    ui.update(select, |s, _| s.set_chosen(Some(0)));
    ui.frame().unwrap();
    let rect = rect_of(&mut ui, select);
    assert_eq!(rect.w, 100);
    assert!(inked(&ui, rect, rect.x + 3..rect.x + 60));
    // Nothing runs under the arrow's edge, or out of the control.
    let width = ui.canvas().width() as i32;
    let beyond = rect.x + rect.w as i32 + 1;
    let face = ui.theme().face;
    assert!((rect.y..rect.y + rect.h as i32).all(|y| ui.canvas().pixels()[(y * width + beyond) as usize] == face));
    // The value is still all of it.
    let info = ui.describe().into_iter().find(|i| i.id == select).unwrap();
    assert_eq!(info.value, long);
}

#[test]
fn replacing_options_under_an_open_popup_chooses_what_the_user_saw() {
    let mut ui = open("en");
    let select = opened(&mut ui, &["a", "b", "c"]);
    let popup = open_popup(&mut ui, select);
    // It moves, as a live update can move it.
    ui.update(select, |s, _| s.set_options(strings(&["new", "a", "b", "c"])));
    ui.frame().unwrap();
    pick(&mut ui, &popup, 2);
    assert_eq!(rows_chosen(&mut ui, select), [3], "c is at 3 now");
    assert_eq!(ui.get(select).unwrap().option(3), Some("c"));
}

#[test]
fn an_option_gone_from_under_an_open_popup_chooses_nothing() {
    let mut ui = open("en");
    let select = opened(&mut ui, &["a", "b", "c"]);
    let popup = open_popup(&mut ui, select);
    ui.update(select, |s, _| s.set_options(strings(&["a"])));
    ui.frame().unwrap();
    pick(&mut ui, &popup, 2);
    assert!(rows_chosen(&mut ui, select).is_empty());
    assert!(!ui.describe().iter().any(|i| i.role == Role::Menu), "and it closes");
}

#[test]
fn an_option_disabled_under_an_open_popup_chooses_nothing() {
    let mut ui = open("en");
    let select = opened(&mut ui, &["a", "b"]);
    let popup = open_popup(&mut ui, select);
    ui.update(select, |s, _| s.set_option_enabled(1, false));
    ui.frame().unwrap();
    pick(&mut ui, &popup, 1);
    assert!(rows_chosen(&mut ui, select).is_empty());
}

#[test]
fn typing_folds_as_the_users_language_does() {
    // In Turkish the capital of `ı` is `I`, and of `i` it's `İ`.
    for (locale, typed, row) in [("en", "i", 0), ("tr", "i", 1), ("tr", "ı", 0)] {
        let mut ui = open(locale);
        let select = opened(&mut ui, &["Isı", "İnce"]);
        ui.focus(select);
        type_text(&mut ui, typed);
        assert_eq!(drain(&mut ui), [Event::RowChosen(select.into(), row)], "{typed} in {locale}");
    }
}
