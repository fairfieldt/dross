//! Hiding a control with `Ui::set_visible`, driven through semantics.
mod harness;
use harness::{center, click, drain, key, later, open, type_text};
use oscar_ui::{
    Action, Event, Key, Role,
    widgets::{Align, Button, Column, Frame, Row, Scroll, Stack, TextArea},
};
use oscar_ui_gallery::m;

#[test]
fn a_hidden_control_takes_no_room_and_its_neighbours_close_up_with_its_gap() {
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, Row::new().gap(10));
    let first = ui.add(row, Button::plain("First"));
    let second = ui.add(row, Button::plain("Second"));
    let third = ui.add(row, Button::plain("Third"));
    let _ = (first, third);
    let place = |ui: &mut oscar_ui::Ui<oscar_ui::Headless>, name| ui.find(Role::Button, name).unwrap().rect;
    let (a, b) = (place(&mut ui, "First"), place(&mut ui, "Third"));
    ui.set_visible(second, false);
    let (a2, b2) = (place(&mut ui, "First"), place(&mut ui, "Third"));
    assert_eq!(a, a2);
    assert_eq!(b2.x, a2.x + a2.w as i32 + 10, "one gap between what's left");
    assert!(b2.x < b.x);
    assert!(ui.find(Role::Button, "Second").is_none());
    ui.set_visible(second, true);
    assert_eq!(place(&mut ui, "Third"), b);
}

#[test]
fn hiding_the_last_child_leaves_no_gap_at_the_end() {
    let mut ui = open("en");
    let root = ui.root();
    let column = ui.add(root, Column::new().gap(10));
    ui.add(column, Button::plain("First"));
    let second = ui.add(column, Button::plain("Second"));
    let height = |ui: &mut oscar_ui::Ui<oscar_ui::Headless>| {
        let id = column;
        ui.describe().into_iter().find(|i| i.id == id).unwrap().rect.h
    };
    let both = height(&mut ui);
    ui.set_visible(second, false);
    let one = ui.find(Role::Button, "First").unwrap().rect.h;
    assert!(both > one);
    assert_eq!(height(&mut ui), one);
}

#[test]
fn a_hidden_flexible_child_doesnt_make_its_row_fill() {
    let mut ui = open("en");
    let root = ui.root();
    let holder = ui.add(root, Column::new().align(Align::Start));
    let row = ui.add(holder, Row::new());
    let stretch = ui.add(row, Button::plain("Stretch"));
    ui.set_flex(stretch, 1);
    ui.add(row, Button::plain("Other"));
    let wide = ui.describe().into_iter().find(|i| i.id == row).unwrap().rect.w;
    assert_eq!(wide, oscar_ui_gallery::WIDTH);
    ui.set_visible(stretch, false);
    let info = ui.describe().into_iter().find(|i| i.id == row).unwrap();
    assert_eq!(info.rect.w, ui.find(Role::Button, "Other").unwrap().rect.w, "takes only what's shown");
}

#[test]
fn a_hidden_control_isnt_measured() {
    use oscar_ui::{Cx, Proposal, Size, Widget};
    use std::{cell::Cell, rc::Rc};
    struct Counts(Rc<Cell<u32>>);
    impl Widget for Counts {
        fn measure(&mut self, _cx: &mut Cx, _proposal: Proposal) -> Size {
            self.0.set(self.0.get() + 1);
            Size { width: 10, height: 10 }
        }
    }
    let mut ui = open("en");
    let root = ui.root();
    let times = Rc::new(Cell::new(0));
    let counted = ui.add(root, Counts(times.clone()));
    ui.set_visible(counted, false);
    ui.frame().unwrap();
    assert_eq!(times.get(), 0);
    ui.set_visible(counted, true);
    ui.frame().unwrap();
    assert!(times.get() > 0);
}

#[test]
fn a_hidden_control_takes_no_pointer_keyboard_or_action() {
    let mut ui = open("en");
    let root = ui.root();
    let button = ui.add(root, Button::plain("Go").default());
    ui.add(root, Button::plain("Below"));
    let rect = ui.find(Role::Button, "Go").unwrap().rect;
    ui.set_visible(button, false);
    ui.frame().unwrap();
    let (x, y) = center(rect);
    click(&mut ui, x, y);
    ui.invoke(button.into(), Action::Activate);
    key(&mut ui, Key::Enter);
    let events = drain(&mut ui);
    assert!(!events.iter().any(|e| matches!(e, Event::Activated(id) if *id == button)), "{events:?}");
}

#[test]
fn focus_moves_off_a_hidden_control() {
    let mut ui = open("en");
    let root = ui.root();
    let form = ui.add(root, Column::new());
    let field = ui.add(form, TextArea::field().label(m::name()));
    let next = ui.add(form, Button::plain("Next"));
    ui.focus(field);
    ui.set_visible(field, false);
    let focused = ui.describe().into_iter().find(|i| i.focused).unwrap();
    assert_eq!(focused.id, next);
}

#[test]
fn focus_moves_off_a_control_inside_what_was_hidden_and_tab_skips_it() {
    let mut ui = open("en");
    let root = ui.root();
    let group = ui.add(root, Column::new());
    let inner = ui.add(group, Button::plain("Inner"));
    let outer = ui.add(root, Button::plain("Outer"));
    ui.focus(inner);
    ui.set_visible(group, false);
    assert_eq!(ui.describe().into_iter().find(|i| i.focused).unwrap().id, outer);
    key(&mut ui, Key::Tab);
    assert_eq!(ui.describe().into_iter().find(|i| i.focused).unwrap().id, outer, "nothing else to go to");
    ui.focus(inner);
    assert_eq!(ui.describe().into_iter().find(|i| i.focused).unwrap().id, outer, "can't be focused from code");
}

#[test]
fn a_hidden_field_keeps_its_text_and_where_its_caret_is() {
    let mut ui = open("en");
    let root = ui.root();
    let field = ui.add(root, TextArea::field().label(m::name()));
    ui.focus(field);
    type_text(&mut ui, "kept");
    ui.set_visible(field, false);
    ui.frame().unwrap();
    assert_eq!(ui.get(field).unwrap().text(), "kept");
    ui.set_visible(field, true);
    ui.focus(field);
    type_text(&mut ui, " here");
    assert_eq!(ui.get(field).unwrap().text(), "kept here");
}

#[test]
fn a_hidden_scroll_keeps_where_it_was() {
    let mut ui = open("en");
    let root = ui.root();
    let scroll = ui.add(root, Scroll::new());
    ui.set_flex(scroll, 1);
    let column = ui.add(scroll, Column::new());
    for i in 0..200 {
        ui.add(column, Button::plain(format!("Line {i}")));
    }
    ui.frame().unwrap();
    ui.update(scroll, |scroll, cx| scroll.scroll_to(cx, 500));
    ui.frame().unwrap();
    assert_eq!(ui.get(scroll).unwrap().offset(), 500);
    ui.set_visible(scroll, false);
    ui.frame().unwrap();
    later(&mut ui, 1);
    ui.set_visible(scroll, true);
    ui.frame().unwrap();
    assert_eq!(ui.get(scroll).unwrap().offset(), 500);
}

#[test]
fn hiding_what_a_frame_or_stack_holds_is_safe() {
    let mut ui = open("en");
    let root = ui.root();
    let frame = ui.add(root, Frame::sunken());
    let inside = ui.add(frame, Button::plain("Framed"));
    let stack = ui.add(root, Stack::new());
    let page = ui.add(stack, Button::plain("Page"));
    assert!(ui.find(Role::Button, "Framed").is_some());
    ui.set_visible(inside, false);
    ui.set_visible(page, false);
    assert!(ui.find(Role::Button, "Framed").is_none());
    assert!(ui.find(Role::Button, "Page").is_none());
    ui.set_visible(inside, true);
    ui.set_visible(page, true);
    assert!(ui.find(Role::Button, "Framed").is_some_and(|i| i.rect.w > 0));
    assert!(ui.find(Role::Button, "Page").is_some_and(|i| i.rect.w > 0));
}

#[test]
fn a_stale_handle_and_the_root_are_ignored() {
    let mut ui = open("en");
    let root = ui.root();
    let button = ui.add(root, Button::plain("Gone"));
    ui.remove(button);
    ui.set_visible(button, false);
    ui.set_visible(root, false);
    ui.add(root, Button::plain("Still here"));
    assert!(ui.find(Role::Button, "Still here").is_some());
}

#[test]
fn hiding_a_control_mirrors_the_same_way() {
    let mut ui = open("ar");
    let root = ui.root();
    let row = ui.add(root, Row::new().gap(10));
    ui.add(row, Button::plain("First"));
    let second = ui.add(row, Button::plain("Second"));
    let third = ui.add(row, Button::plain("Third"));
    let _ = third;
    ui.set_visible(second, false);
    let first = ui.find(Role::Button, "First").unwrap().rect;
    let last = ui.find(Role::Button, "Third").unwrap().rect;
    assert_eq!(first.x, last.x + last.w as i32 + 10);
}

#[test]
fn focus_can_be_sent_into_a_control_and_finds_the_first_that_can_take_it() {
    let mut ui = open("en");
    let root = ui.root();
    let empty = ui.add(root, Column::new());
    let column = ui.add(root, Column::new());
    let hidden = ui.add(column, Button::plain("Hidden"));
    let disabled = ui.add(column, Button::plain("Disabled"));
    let usable = ui.add(column, Button::plain("Usable"));
    ui.add(column, Button::plain("Last"));
    ui.set_visible(hidden, false);
    ui.set_enabled(disabled, false);
    ui.frame().unwrap();
    assert!(!ui.focus_first_within(empty));
    assert!(ui.focus_first_within(column));
    assert!(ui.focus_within(usable));
    assert!(ui.focus_first_within(usable), "it can be the one itself");
    ui.set_visible(column, false);
    assert!(!ui.focus_first_within(column), "nothing with no room can take it");
}

#[test]
fn the_window_knows_when_the_user_last_did_anything() {
    let mut ui = open("en");
    let root = ui.root();
    ui.add(root, Button::plain("A button"));
    assert_eq!(ui.last_input(), 0, "since it opened");
    ui.backend_mut().clock = 5_000;
    ui.frame().unwrap();
    assert_eq!(ui.last_input(), 0, "drawing isn't the user");
    key(&mut ui, Key::Down);
    assert_eq!(ui.last_input(), 5_000);
    ui.backend_mut().clock = 9_000;
    ui.input(oscar_ui::Input::Pointer { x: 5, y: 5, down: false });
    assert_eq!(ui.last_input(), 9_000);
}
