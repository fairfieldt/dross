//! Tooltips on labels and selects, and a button that looks like a link.
mod harness;
use harness::{center, click, drain, key, open, type_text};
use oscar_ui::{
    Action, Event, Headless, Id, Input, Key, Rect, Ui,
    widgets::{Button, Label, Row, Select},
};
use oscar_ui_gallery::m;

fn rect_of<T>(ui: &mut Ui<Headless>, id: Id<T>) -> Rect {
    ui.describe().into_iter().find(|i| i.id == id).unwrap().rect
}
fn rest_on(ui: &mut Ui<Headless>, rect: Rect) {
    let (x, y) = center(rect);
    ui.input(Input::Pointer { x, y, down: false });
    ui.backend_mut().clock += 700_000_000;
    drain(ui);
}

#[test]
fn a_label_can_say_more_when_the_pointer_rests_on_it() {
    let mut ui = open("en");
    let root = ui.root();
    let label = ui.add(root, Label::plain("5m").tooltip("2026-11-06 09:12"));
    let rect = rect_of(&mut ui, label);
    rest_on(&mut ui, rect);
    assert_eq!(ui.tooltip(), Some("2026-11-06 09:12"));
}

#[test]
fn a_labels_tooltip_can_be_the_programs_own_words() {
    let mut ui = open("en");
    let root = ui.root();
    let label = ui.add(root, Label::plain("x").tooltip(m::save()));
    let rect = rect_of(&mut ui, label);
    rest_on(&mut ui, rect);
    assert_eq!(ui.tooltip(), Some("Save"));
}

#[test]
fn a_label_with_no_tooltip_says_nothing() {
    let mut ui = open("en");
    let root = ui.root();
    let label = ui.add(root, Label::plain("Plain"));
    let rect = rect_of(&mut ui, label);
    rest_on(&mut ui, rect);
    assert_eq!(ui.tooltip(), None);
}

#[test]
fn a_tooltip_can_change() {
    let mut ui = open("en");
    let root = ui.root();
    let label = ui.add(root, Label::plain("5m").tooltip("Before"));
    ui.update(label, |l, _| l.set_tooltip("After"));
    let rect = rect_of(&mut ui, label);
    rest_on(&mut ui, rect);
    assert_eq!(ui.tooltip(), Some("After"));
}

#[test]
fn a_tooltip_can_go() {
    let mut ui = open("en");
    let root = ui.root();
    let label = ui.add(root, Label::plain("5m").tooltip("Before"));
    ui.update(label, |l, _| l.set_tooltip(""));
    let rect = rect_of(&mut ui, label);
    rest_on(&mut ui, rect);
    assert_eq!(ui.tooltip(), None);
}

#[test]
fn a_select_can_say_more_when_the_pointer_rests_on_it() {
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, Row::new());
    let select = ui.add(row, Select::new(m::name(), vec!["A".into()]).tooltip("Harness"));
    let rect = rect_of(&mut ui, select);
    rest_on(&mut ui, rect);
    assert_eq!(ui.tooltip(), Some("Harness"));
}

#[test]
fn hiding_a_control_takes_its_tooltip_with_it() {
    let mut ui = open("en");
    let root = ui.root();
    let label = ui.add(root, Label::plain("5m").tooltip("Tip"));
    let rect = rect_of(&mut ui, label);
    rest_on(&mut ui, rect);
    assert!(ui.tooltip().is_some());
    ui.set_visible(label, false);
    assert_eq!(ui.tooltip(), None);
    ui.backend_mut().clock += 700_000_000;
    drain(&mut ui);
    assert_eq!(ui.tooltip(), None, "and it doesn't come back");
}

fn link(ui: &mut Ui<Headless>) -> (Id<Button>, Rect) {
    let root = ui.root();
    let row = ui.add(root, Row::new());
    let button = ui.add(row, Button::plain("Open it").link());
    ui.frame().unwrap();
    let rect = rect_of(ui, button);
    (button, rect)
}

#[test]
fn a_link_works_by_click_enter_space_and_action() {
    let mut ui = open("en");
    let (button, rect) = link(&mut ui);
    let activated = Event::Activated(button.into());
    let (x, y) = center(rect);
    click(&mut ui, x, y);
    assert!(drain(&mut ui).contains(&activated), "click");
    ui.focus(button);
    key(&mut ui, Key::Enter);
    assert!(drain(&mut ui).contains(&activated), "Enter");
    type_text(&mut ui, " ");
    assert!(drain(&mut ui).contains(&activated), "Space");
    ui.invoke(button.into(), Action::Activate);
    assert!(drain(&mut ui).contains(&activated), "action");
    assert!(ui.find(oscar_ui::Role::Button, "Open it").is_some());
}

#[test]
fn a_link_has_no_panel_and_draws_in_the_link_color_with_a_line_under() {
    let mut ui = open("en");
    let (_, rect) = link(&mut ui);
    let width = ui.canvas().width() as i32;
    let pixels = ui.canvas().pixels();
    let (face, link_color) = (ui.theme().face, ui.theme().link);
    let at = |x: i32, y: i32| pixels[(y * width + x) as usize];
    // No edge at its corners.
    assert_eq!(at(rect.x, rect.y), face);
    assert_eq!(at(rect.x + rect.w as i32 - 1, rect.y + rect.h as i32 - 1), face);
    // A full run of it is the underline.
    let line = (rect.y..rect.y + rect.h as i32).any(|y| (rect.x + 2..rect.x + rect.w as i32 - 2).all(|x| at(x, y) == link_color));
    assert!(line);
}

#[test]
fn a_disabled_link_isnt_in_the_link_color_and_does_nothing() {
    let mut ui = open("en");
    let (button, rect) = link(&mut ui);
    ui.set_enabled(button, false);
    ui.frame().unwrap();
    let width = ui.canvas().width() as i32;
    let link_color = ui.theme().link;
    let pixels = ui.canvas().pixels();
    let any = (rect.y..rect.y + rect.h as i32).any(|y| (rect.x..rect.x + rect.w as i32).any(|x| pixels[(y * width + x) as usize] == link_color));
    assert!(!any);
    let (x, y) = center(rect);
    click(&mut ui, x, y);
    assert!(!drain(&mut ui).iter().any(|e| matches!(e, Event::Activated(..))));
}

#[test]
fn a_link_is_smaller_than_a_button_with_the_same_words() {
    let mut ui = open("en");
    let (_, rect) = link(&mut ui);
    let root = ui.root();
    let row = ui.add(root, Row::new());
    let plain = ui.add(row, Button::plain("Open it"));
    ui.frame().unwrap();
    let button = rect_of(&mut ui, plain);
    assert!(rect.w < button.w && rect.h < button.h);
}

#[test]
fn a_link_with_too_little_room_says_what_fits_and_the_rest_in_a_tooltip() {
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, Row::new());
    let space = ui.add(row, Row::new());
    ui.set_min_size(space, 40, 0);
    let words = "A link with a great many more words than will ever fit in its room";
    let button = ui.add(row, Button::plain(words).link());
    ui.set_min_size(row, 0, 20);
    ui.update(row, |_, _| {});
    ui.frame().unwrap();
    let rect = rect_of(&mut ui, button);
    assert!(rect.w <= oscar_ui_gallery::WIDTH, "{rect:?}");
    rest_on(&mut ui, rect);
    assert_eq!(ui.tooltip(), Some(words), "cut short, so it says the rest");
}

#[test]
fn a_link_that_fits_has_no_tooltip() {
    let mut ui = open("en");
    let (_, rect) = link(&mut ui);
    rest_on(&mut ui, rect);
    assert_eq!(ui.tooltip(), None);
}

#[test]
fn a_buttons_label_can_become_someone_elses_words() {
    let mut ui = open("en");
    let (button, _) = link(&mut ui);
    ui.update(button, |button, _| button.set_plain("Elsewhere"));
    ui.frame().unwrap();
    assert!(ui.find(oscar_ui::Role::Button, "Elsewhere").is_some());
    assert!(ui.find(oscar_ui::Role::Button, "Open it").is_none());
}
