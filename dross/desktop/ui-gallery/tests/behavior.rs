//! What controls promise, driven as a user would, through semantics rather than pixels.
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{
    Action, BackendEvent, Event, Headless, Input, Key, Mods, Role, Scale, Ui, UiOptions,
    widgets::{Button, Column, Label, List, ListRow, Scroll, TextArea},
};
use oscar_ui_gallery::{Form, HEIGHT, WIDTH, form, m, type_text};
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
        scale: Scale::ONE,
        text: text(),
        intl: Intl::new(&[locale]),
    };
    Ui::open(Headless::default(), options).unwrap()
}
fn opened(locale: &str) -> (Ui<Headless>, Form) {
    let mut ui = open(locale);
    let form = form(&mut ui);
    ui.frame().unwrap();
    (ui, form)
}
fn key(ui: &mut Ui<Headless>, key: Key) {
    match key {
        Key::Character(c) => ui.type_text(c.encode_utf8(&mut [0; 4])),
        _ => ui.input(Input::press(key, Mods::default())),
    }
}
/// Runs until idle and returns every event that came out.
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
fn focused_role(ui: &mut Ui<Headless>) -> Option<(Role, String)> {
    ui.describe()
        .into_iter()
        .find(|i| i.focused)
        .map(|i| (i.role, i.name))
}
fn press(ui: &mut Ui<Headless>, x: i32, y: i32) {
    ui.input(Input::Pointer { x, y, down: true });
}
fn release(ui: &mut Ui<Headless>, x: i32, y: i32) {
    ui.input(Input::Pointer { x, y, down: false });
}
fn center(rect: oscar_ui::Rect) -> (i32, i32) {
    (rect.x + rect.w as i32 / 2, rect.y + rect.h as i32 / 2)
}

#[test]
fn messages_format_in_the_window_language() {
    let (mut ui, _) = opened("en");
    assert!(ui.find(Role::Button, "Save").is_some());
    assert!(ui.find(Role::Label, "3 files selected").is_some());
    let (mut ui, _) = opened("ar");
    assert!(ui.find(Role::Button, "حفظ").is_some());
    assert!(ui.find(Role::Button, "Save").is_none());
}

#[test]
fn untranslated_language_falls_back_to_english() {
    let (mut ui, _) = opened("de");
    assert!(ui.find(Role::Button, "Save").is_some());
}

#[test]
fn tab_visits_controls_in_order_and_wraps() {
    let (mut ui, _) = opened("en");
    let mut order = Vec::new();
    for _ in 0..7 {
        key(&mut ui, Key::Tab);
        order.push(focused_role(&mut ui).unwrap().1);
    }
    assert_eq!(
        order,
        [
            "File name",
            "",
            "Notes",
            "Save a Copy to Another Folder",
            "Cancel",
            "Save",
            "File name"
        ]
    );
    ui.input(Input::press(Key::Tab, Mods(Mods::SHIFT)));
    assert_eq!(focused_role(&mut ui).unwrap().1, "Save");
}

#[test]
fn tab_brings_what_it_lands_on_into_view() {
    let mut ui = open("en");
    let root = ui.root();
    let scroll = ui.add(root, Scroll::new());
    ui.set_flex(scroll, 1);
    let column = ui.add(scroll, Column::new());
    let buttons: Vec<_> = (0..40).map(|_| ui.add(column, Button::new(m::save()))).collect();
    ui.frame().unwrap();
    let view = ui.describe().into_iter().find(|info| info.id == scroll).unwrap().rect;
    let in_view = |ui: &mut Ui<Headless>, at: usize| {
        let rect = ui.describe().into_iter().find(|info| info.id == buttons[at]).unwrap().rect;
        assert!(rect.y >= view.y && rect.y + rect.h as i32 <= view.y + view.h as i32, "{at}: {rect:?} in {view:?}");
    };
    assert_eq!(ui.get(scroll).unwrap().offset(), 0);
    // The scroll area's own bar is first.
    key(&mut ui, Key::Tab);
    for at in 0..40 {
        key(&mut ui, Key::Tab);
        ui.frame().unwrap();
        in_view(&mut ui, at);
    }
    assert!(ui.get(scroll).unwrap().offset() > 0);
    ui.input(Input::press(Key::Tab, Mods(Mods::SHIFT)));
    ui.frame().unwrap();
    in_view(&mut ui, 38);
    // Around to the start.
    for _ in 0..3 {
        key(&mut ui, Key::Tab);
    }
    ui.frame().unwrap();
    in_view(&mut ui, 0);
    assert_eq!(ui.get(scroll).unwrap().offset(), 0);
}

#[test]
fn tab_leaves_alone_what_is_taller_than_the_view() {
    let mut ui = open("en");
    let root = ui.root();
    let scroll = ui.add(root, Scroll::new());
    ui.set_flex(scroll, 1);
    let list = ui.add(scroll, List::new());
    let rows: Vec<ListRow> = (0..200).map(|at| ListRow::item(format!("{at}"), "A row".to_string())).collect();
    ui.update(list, |list, cx| list.set_rows(cx, rows));
    ui.frame().unwrap();
    ui.update(scroll, |scroll, cx| scroll.scroll_to(cx, 300));
    ui.frame().unwrap();
    key(&mut ui, Key::Tab);
    ui.frame().unwrap();
    assert_eq!(ui.get(scroll).unwrap().offset(), 300);
}

#[test]
fn enter_and_escape_reach_default_and_cancel_when_nothing_takes_them() {
    let (mut ui, form) = opened("en");
    key(&mut ui, Key::Enter);
    assert_eq!(drain(&mut ui), [Event::Activated(form.save.into())]);
    key(&mut ui, Key::Escape);
    assert_eq!(drain(&mut ui), [Event::Activated(form.cancel.into())]);
}

#[test]
fn a_focused_button_takes_enter_and_space() {
    let (mut ui, form) = opened("en");
    ui.focus(form.long);
    key(&mut ui, Key::Enter);
    key(&mut ui, Key::Character(' '));
    assert_eq!(
        drain(&mut ui),
        [
            Event::Activated(form.long.into()),
            Event::Activated(form.long.into())
        ]
    );
}

#[test]
fn a_click_activates_on_release_inside() {
    let (mut ui, form) = opened("en");
    let rect = ui.find(Role::Button, "Cancel").unwrap().rect;
    let (x, y) = center(rect);
    press(&mut ui, x, y);
    assert!(drain(&mut ui).is_empty(), "nothing yet");
    release(&mut ui, x, y);
    assert_eq!(drain(&mut ui), [Event::Activated(form.cancel.into())]);
}

#[test]
fn releasing_outside_cancels_and_returning_recovers() {
    let (mut ui, form) = opened("en");
    let rect = ui.find(Role::Button, "Cancel").unwrap().rect;
    let (x, y) = center(rect);
    press(&mut ui, x, y);
    ui.input(Input::Pointer {
        x: 2,
        y: 2,
        down: true,
    });
    release(&mut ui, 2, 2);
    assert!(drain(&mut ui).is_empty());
    press(&mut ui, x, y);
    ui.input(Input::Pointer {
        x: 2,
        y: 2,
        down: true,
    });
    ui.input(Input::Pointer { x, y, down: true });
    release(&mut ui, x, y);
    assert_eq!(drain(&mut ui), [Event::Activated(form.cancel.into())]);
}

#[test]
fn disabled_controls_take_nothing() {
    let (mut ui, form) = opened("en");
    let rect = ui.find(Role::Button, "Cancel").unwrap().rect;
    ui.set_enabled(form.cancel, false);
    let (x, y) = center(rect);
    press(&mut ui, x, y);
    release(&mut ui, x, y);
    key(&mut ui, Key::Escape);
    ui.invoke(form.cancel.into(), Action::Activate);
    let events = drain(&mut ui);
    assert!(
        !events.contains(&Event::Activated(form.cancel.into())),
        "{events:?}"
    );
    let mut names = Vec::new();
    for _ in 0..8 {
        key(&mut ui, Key::Tab);
        names.push(focused_role(&mut ui).unwrap().1);
    }
    assert!(!names.iter().any(|n| n == "Cancel"), "{names:?}");
}

#[test]
fn typing_edits_the_focused_field_and_reports_changes() {
    let (mut ui, form) = opened("en");
    ui.focus(form.name);
    type_text(&mut ui, "ab");
    assert_eq!(
        drain(&mut ui),
        [
            Event::Changed(form.name.into()),
            Event::Changed(form.name.into())
        ]
    );
    assert_eq!(ui.find(Role::TextField, "File name").unwrap().value, "ab");
    key(&mut ui, Key::Backspace);
    assert_eq!(ui.get(form.name).unwrap().text(), "a");
    drain(&mut ui);
}

#[test]
fn keystrokes_during_a_held_frame_coalesce() {
    let (mut ui, form) = opened("en");
    ui.backend_mut().hold_frames = true;
    ui.focus(form.name);
    drain(&mut ui);
    let frames = ui.backend().frames;
    type_text(&mut ui, "hello");
    drain(&mut ui);
    assert_eq!(ui.backend().frames, frames, "still waiting for the server");
    assert!(!ui.is_clean());
    ui.backend_mut().acknowledge();
    drain(&mut ui);
    assert_eq!(ui.backend().frames, frames + 1);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn a_keystroke_redraws_much_less_than_the_window() {
    let (mut ui, form) = opened("en");
    ui.focus(form.name);
    drain(&mut ui);
    type_text(&mut ui, "x");
    drain(&mut ui);
    let area: u64 = ui
        .backend()
        .last_damage
        .iter()
        .map(|r| r.w as u64 * r.h as u64)
        .sum();
    assert!(
        area * 4 < WIDTH as u64 * HEIGHT as u64,
        "{:?}",
        ui.backend().last_damage
    );
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn an_idle_window_does_no_work() {
    let (mut ui, _) = opened("en");
    drain(&mut ui);
    let frames = ui.backend().frames;
    drain(&mut ui);
    drain(&mut ui);
    assert_eq!(ui.backend().frames, frames);
}

/// Runs what's due, and says what the window drew while a stretch of time passed, a blink at a time.
fn frames_over(ui: &mut Ui<Headless>, seconds: u64) -> u32 {
    let frames = ui.backend().frames;
    for _ in 0..seconds * 1000 / 530 {
        ui.backend_mut().clock += 530_000_000;
        drain(ui);
    }
    ui.backend().frames - frames
}

#[test]
fn a_caret_left_alone_stops_blinking_where_it_shows_and_the_window_does_nothing() {
    let (mut ui, form) = opened("en");
    ui.focus(form.name);
    drain(&mut ui);
    assert!(frames_over(&mut ui, 5) > 5, "blinking");
    frames_over(&mut ui, 10);
    assert_eq!(ui.next_timer(), None, "nothing more to do");
    let still = ui.backend().pixels.clone();
    assert_eq!(frames_over(&mut ui, 60), 0, "it drew nothing");
    // It stopped with the caret showing: the same control without focus draws differently.
    ui.focus(form.notes);
    ui.frame().unwrap();
    assert_ne!(ui.backend().pixels, still);
    // Typing, and coming back, start it again.
    assert!(frames_over(&mut ui, 3) > 2, "focus starts it");
    frames_over(&mut ui, 15);
    assert_eq!(ui.next_timer(), None);
    ui.type_text("x");
    drain(&mut ui);
    assert!(ui.next_timer().is_some());
    assert!(frames_over(&mut ui, 3) > 2, "typing starts it");
    frames_over(&mut ui, 15);
    ui.input(Input::press(Key::Left, Mods::default()));
    drain(&mut ui);
    assert!(frames_over(&mut ui, 3) > 2, "moving it starts it");
    frames_over(&mut ui, 15);
    ui.backend_mut().pending.push_back(BackendEvent::Focus(false));
    drain(&mut ui);
    ui.backend_mut().pending.push_back(BackendEvent::Focus(true));
    drain(&mut ui);
    assert!(frames_over(&mut ui, 3) > 2, "the window coming back starts it");
}

#[test]
fn the_caret_blinks_only_with_focus_and_redraws_only_itself() {
    let (mut ui, form) = opened("en");
    ui.focus(form.name);
    drain(&mut ui);
    let frames = ui.backend().frames;
    ui.backend_mut().clock += 600_000_000;
    drain(&mut ui);
    assert_eq!(ui.backend().frames, frames + 1, "blinked");
    let area: u64 = ui
        .backend()
        .last_damage
        .iter()
        .map(|r| r.w as u64 * r.h as u64)
        .sum();
    assert!(area < 200, "{:?}", ui.backend().last_damage);
    ui.backend_mut()
        .pending
        .push_back(BackendEvent::Focus(false));
    drain(&mut ui);
    let frames = ui.backend().frames;
    ui.backend_mut().clock += 5_000_000_000;
    drain(&mut ui);
    assert_eq!(ui.backend().frames, frames, "no blink without window focus");
}

#[test]
fn window_focus_is_reported_and_close_requests_reach_the_program() {
    let (mut ui, _) = opened("en");
    ui.backend_mut()
        .pending
        .push_back(BackendEvent::Focus(false));
    ui.backend_mut()
        .pending
        .push_back(BackendEvent::CloseRequested);
    ui.backend_mut().pending.push_back(BackendEvent::Woken);
    assert_eq!(
        drain(&mut ui),
        [
            Event::WindowFocus(false),
            Event::CloseRequested,
            Event::Woken
        ]
    );
}

#[test]
fn a_key_nothing_wants_goes_to_the_program() {
    let (mut ui, _) = opened("en");
    key(&mut ui, Key::PageDown);
    assert_eq!(
        drain(&mut ui),
        [Event::UnhandledKey {
            key: Key::PageDown,
            mods: Mods::default()
        }]
    );
}

#[test]
fn ctrl_tab_goes_to_the_program_and_leaves_focus_alone() {
    let (mut ui, form) = opened("en");
    ui.focus(form.save);
    drain(&mut ui);
    let mods = Mods(Mods::CTRL);
    ui.input(Input::press(Key::Tab, mods));
    assert_eq!(drain(&mut ui), [Event::UnhandledKey { key: Key::Tab, mods }]);
    assert_eq!(focused_role(&mut ui).unwrap().0, Role::Button);
    assert_eq!(focused_role(&mut ui).unwrap().1, "Save");
}

#[test]
fn right_to_left_mirrors_order_and_the_scrollbar() {
    let (mut en, form_en) = opened("en");
    let _ = form_en;
    let save_en = en.find(Role::Button, "Save").unwrap().rect;
    let cancel_en = en.find(Role::Button, "Cancel").unwrap().rect;
    assert!(save_en.x > cancel_en.x, "Save at the end, on the right");
    let (mut ar, _) = opened("ar");
    let save = ar.find(Role::Button, "حفظ").unwrap().rect;
    let cancel = ar.find(Role::Button, "إلغاء").unwrap().rect;
    assert!(save.x < cancel.x, "Save at the end, on the left");
    assert!(save.x < WIDTH as i32 / 2);
    let name = ar.find(Role::TextField, "اسم الملف").unwrap().rect;
    let label = ar.find(Role::Label, "اسم الملف").unwrap().rect;
    assert!(label.x > name.x, "the label comes first, on the right");
}

#[test]
fn the_text_inside_keeps_its_own_direction() {
    let (mut ui, form) = opened("ar");
    ui.focus(form.name);
    type_text(&mut ui, "report");
    drain(&mut ui);
    assert_eq!(ui.get(form.name).unwrap().text(), "report");
}

#[test]
fn page_keys_scroll_and_stop_at_the_ends() {
    let (mut ui, form) = opened("en");
    ui.focus(form.scroll);
    let offset = |ui: &Ui<Headless>| ui.get(form.scroll).unwrap().offset();
    assert_eq!(offset(&ui), 0);
    key(&mut ui, Key::PageDown);
    assert!(offset(&ui) > 0);
    key(&mut ui, Key::End);
    drain(&mut ui);
    let end = offset(&ui);
    key(&mut ui, Key::PageDown);
    drain(&mut ui);
    assert_eq!(offset(&ui), end);
    key(&mut ui, Key::Home);
    drain(&mut ui);
    assert_eq!(offset(&ui), 0);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn dragging_the_thumb_scrolls() {
    let (mut ui, form) = opened("en");
    let rect = ui
        .describe()
        .into_iter()
        .find(|i| i.role == Role::ScrollArea)
        .unwrap()
        .rect;
    let x = rect.x + rect.w as i32 - 9;
    press(&mut ui, x, rect.y + 4);
    ui.input(Input::Pointer {
        x,
        y: rect.y + rect.h as i32,
        down: true,
    });
    drain(&mut ui);
    assert!(ui.get(form.scroll).unwrap().offset() > 0);
    release(&mut ui, x, rect.y + rect.h as i32);
    let held = ui.get(form.scroll).unwrap().offset();
    ui.input(Input::Pointer {
        x,
        y: rect.y,
        down: false,
    });
    drain(&mut ui);
    assert_eq!(ui.get(form.scroll).unwrap().offset(), held, "released");
}

#[test]
fn a_following_scroll_stays_at_the_end_until_moved() {
    let mut ui = open("en");
    let root = ui.root();
    let scroll = ui.add(root, Scroll::new().follow_end());
    ui.set_flex(scroll, 1);
    let list = ui.add(scroll, Column::new());
    let mut lines = Vec::new();
    for _ in 0..60 {
        lines.push(ui.add(list, Label::plain("line")));
    }
    ui.frame().unwrap();
    let at_end = ui.get(scroll).unwrap().offset();
    assert!(at_end > 0);
    ui.add(list, Label::plain("one more"));
    ui.frame().unwrap();
    assert!(ui.get(scroll).unwrap().offset() > at_end, "followed");
    ui.update(scroll, |s, cx| s.scroll_to(cx, 0));
    ui.frame().unwrap();
    ui.add(list, Label::plain("and another"));
    ui.frame().unwrap();
    assert_eq!(
        ui.get(scroll).unwrap().offset(),
        0,
        "stays where the user put it"
    );
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn stale_handles_find_nothing() {
    let mut ui = open("en");
    let root = ui.root();
    let list = ui.add(root, Column::new());
    let label = ui.add(list, Label::plain("gone soon"));
    let button = ui.add(list, Button::new(m::save()));
    ui.frame().unwrap();
    ui.focus(button);
    ui.remove(list);
    assert!(ui.get(label).is_none());
    assert!(ui.update(label, |_, _| ()).is_none());
    ui.remove(label);
    ui.set_flex(button, 1);
    ui.focus(button);
    ui.invoke(button.into(), Action::Activate);
    let orphan = ui.add(list, Label::plain("nowhere"));
    assert!(ui.get(orphan).is_none());
    // A new control reusing the slot isn't found through the old handle.
    let new = ui.add(root, Label::plain("new"));
    assert!(ui.get(label).is_none());
    assert!(ui.get(new).is_some());
    assert_eq!(drain(&mut ui), []);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn a_removed_control_with_pointer_capture_is_released() {
    let mut ui = open("en");
    let root = ui.root();
    let button = ui.add(root, Button::new(m::save()));
    ui.frame().unwrap();
    let (x, y) = center(ui.find(Role::Button, "Save").unwrap().rect);
    press(&mut ui, x, y);
    ui.remove(button);
    release(&mut ui, x, y);
    assert_eq!(drain(&mut ui), []);
}

#[test]
fn set_value_and_activate_work_as_actions() {
    let (mut ui, form) = opened("en");
    ui.invoke(form.name.into(), Action::SetValue("set".into()));
    assert_eq!(ui.find(Role::TextField, "File name").unwrap().value, "set");
    ui.invoke(form.save.into(), Action::Activate);
    assert_eq!(
        drain(&mut ui),
        [
            Event::Changed(form.name.into()),
            Event::Activated(form.save.into())
        ]
    );
}

#[test]
fn a_field_stays_on_one_line_and_within_its_limit() {
    let mut ui = open("en");
    let root = ui.root();
    let field = ui.add(root, TextArea::field().max_bytes(8));
    ui.frame().unwrap();
    ui.focus(field);
    type_text(&mut ui, "ab\ncdefghij");
    drain(&mut ui);
    assert_eq!(ui.get(field).unwrap().text(), "ab cdefg");
    ui.invoke(
        field.into(),
        Action::SetValue("e\u{301}e\u{301}e\u{301}".into()),
    );
    let text = ui.get(field).unwrap().text();
    assert_eq!(text, "e\u{301}e\u{301}", "cut between graphemes");
}

#[test]
fn enter_submits_when_asked_and_shift_enter_makes_a_line() {
    let mut ui = open("en");
    let root = ui.root();
    let area = ui.add(root, TextArea::lines(2, 4).submit_on_enter());
    ui.frame().unwrap();
    ui.focus(area);
    type_text(&mut ui, "a");
    ui.input(Input::press(Key::Enter, Mods(Mods::SHIFT)));
    type_text(&mut ui, "b");
    drain(&mut ui);
    assert_eq!(ui.get(area).unwrap().text(), "a\nb");
    key(&mut ui, Key::Enter);
    assert_eq!(drain(&mut ui), [Event::Submitted(area.into())]);
}

#[test]
fn a_field_does_not_jump_when_a_taller_script_is_typed() {
    let (mut ui, form) = opened("en");
    let before = ui.find(Role::TextField, "File name").unwrap().rect;
    ui.focus(form.name);
    type_text(&mut ui, "مرحبا");
    drain(&mut ui);
    assert_eq!(ui.find(Role::TextField, "File name").unwrap().rect, before);
}

#[test]
fn clicking_places_the_caret_and_dragging_selects() {
    let mut ui = open("en");
    let root = ui.root();
    let field = ui.add(root, TextArea::field());
    ui.update(field, |f, cx| f.set_text(cx, "hello world"));
    ui.frame().unwrap();
    press(&mut ui, 300, 8);
    release(&mut ui, 300, 8);
    key(&mut ui, Key::Backspace);
    assert_eq!(ui.get(field).unwrap().text(), "hello worl");
    // Far enough in time that the next press isn't a double click.
    ui.backend_mut().clock += 1_000_000_000;
    press(&mut ui, 1, 8);
    ui.input(Input::Pointer {
        x: 300,
        y: 8,
        down: true,
    });
    release(&mut ui, 300, 8);
    key(&mut ui, Key::Backspace);
    assert_eq!(ui.get(field).unwrap().text(), "");
    drain(&mut ui);
}

#[test]
fn double_click_selects_a_word() {
    let mut ui = open("en");
    let root = ui.root();
    let field = ui.add(root, TextArea::field());
    ui.update(field, |f, cx| f.set_text(cx, "one two"));
    ui.frame().unwrap();
    press(&mut ui, 8, 8);
    release(&mut ui, 8, 8);
    press(&mut ui, 8, 8);
    release(&mut ui, 8, 8);
    key(&mut ui, Key::Backspace);
    assert_eq!(ui.get(field).unwrap().text(), " two");
    drain(&mut ui);
}

#[test]
fn pointer_input_anywhere_is_harmless() {
    let (mut ui, _) = opened("en");
    for (x, y) in [
        (-5, -5),
        (i32::MAX, i32::MAX),
        (i32::MIN, 0),
        (0, i32::MIN),
        (WIDTH as i32, HEIGHT as i32),
    ] {
        press(&mut ui, x, y);
        release(&mut ui, x, y);
    }
    drain(&mut ui);
}

#[test]
fn scale_two_doubles_the_window_and_keeps_logical_sizes() {
    let options = UiOptions {
        width: WIDTH * 2,
        height: HEIGHT * 2,
        scale: Scale::whole(2),
        text: text(),
        intl: Intl::new(&["en"]),
    };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let form = form(&mut ui);
    ui.frame().unwrap();
    let rect = ui.find(Role::Button, "Save").unwrap().rect;
    assert!(rect.x + rect.w as i32 <= WIDTH as i32);
    assert_eq!(ui.canvas().width(), WIDTH * 2);
    // A physical click lands on the logical control.
    let (x, y) = center(rect);
    press(&mut ui, x * 2, y * 2);
    release(&mut ui, x * 2, y * 2);
    assert_eq!(drain(&mut ui), [Event::Activated(form.save.into())]);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn an_input_flood_still_paints() {
    let (mut ui, form) = opened("en");
    ui.focus(form.name);
    drain(&mut ui);
    let frames = ui.backend().frames;
    for _ in 0..500 {
        let input = Input::press(Key::Character('x'), Mods::default());
        let pending = &mut ui.backend_mut().pending;
        pending.push_back(BackendEvent::Input(input));
        pending.push_back(BackendEvent::Text("x".into()));
    }
    // The application only ever sees Changed; frames must still go out along the way.
    let mut changes = 0;
    while !ui.backend().pending.is_empty() {
        if let Event::Changed(_) = ui.wait(0).unwrap() {
            changes += 1;
        }
    }
    assert!(
        ui.backend().frames >= frames + 5,
        "{} frames for {changes} changes",
        ui.backend().frames - frames
    );
}

#[test]
fn events_keep_their_order_with_input() {
    let (mut ui, form) = opened("en");
    ui.focus(form.long);
    drain(&mut ui);
    let enter = Input::press(Key::Enter, Mods::default());
    let tab = Input::press(Key::Tab, Mods::default());
    ui.backend_mut()
        .pending
        .push_back(BackendEvent::Input(enter));
    ui.backend_mut().pending.push_back(BackendEvent::Input(tab));
    assert_eq!(ui.wait(0).unwrap(), Event::Activated(form.long.into()));
    assert_eq!(
        focused_role(&mut ui).unwrap().1,
        "Save a Copy to Another Folder",
        "the Tab waits for the program"
    );
    drain(&mut ui);
    assert_eq!(focused_role(&mut ui).unwrap().1, "Cancel");
}

mod controls {
    use super::*;
    use oscar_ui::widgets::{MenuBar, MenuEntry, MenuItem, Stack, TabBar};

    fn items() -> Vec<MenuEntry> {
        vec![
            MenuEntry::Item(MenuItem::new(m::open(), 1).shortcut("Ctrl+O")),
            MenuEntry::Separator,
            MenuEntry::Item(MenuItem::new(m::save(), 2).shortcut("Ctrl+S")),
        ]
    }

    #[test]
    fn a_menu_opens_chooses_and_closes() {
        let mut ui = open("en");
        let root = ui.root();
        ui.add(root, MenuBar::new().menu(m::file(), items()).menu(m::edit(), vec![]));
        ui.frame().unwrap();
        press(&mut ui, 12, 8);
        release(&mut ui, 12, 8);
        ui.frame().unwrap();
        let popup = ui.describe().into_iter().find(|i| i.role == Role::Menu).expect("open");
        let names: Vec<&str> = popup.items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["Open", "Save"]);
        assert_eq!(popup.items[1].value, "Ctrl+S");
        // The second item, below the separator, chosen with a click.
        let (x, y) = (popup.rect.x + 8, popup.rect.y + popup.rect.h as i32 - 8);
        ui.input(Input::Pointer { x, y, down: false });
        press(&mut ui, x, y);
        release(&mut ui, x, y);
        assert_eq!(drain(&mut ui), [Event::Command(2)]);
        assert!(!ui.describe().iter().any(|i| i.role == Role::Menu), "closed");
        assert_eq!(ui.backend().pixels, ui.canvas().pixels(), "nothing left behind");
    }

    #[test]
    fn a_menu_answers_to_the_keyboard() {
        let mut ui = open("en");
        let root = ui.root();
        ui.add(root, MenuBar::new().menu(m::file(), items()));
        ui.frame().unwrap();
        press(&mut ui, 12, 8);
        release(&mut ui, 12, 8);
        key(&mut ui, Key::Down);
        key(&mut ui, Key::Down);
        key(&mut ui, Key::Enter);
        assert_eq!(drain(&mut ui), [Event::Command(2)], "the separator is skipped");
    }

    #[test]
    fn a_press_outside_or_escape_closes_a_menu_and_goes_no_further() {
        let mut ui = open("en");
        let root = ui.root();
        ui.add(root, MenuBar::new().menu(m::file(), items()));
        let save = ui.add(root, Button::new(m::save()));
        ui.frame().unwrap();
        let (x, y) = center(ui.find(Role::Button, "Save").unwrap().rect);
        press(&mut ui, 12, 8);
        release(&mut ui, 12, 8);
        ui.frame().unwrap();
        assert!(ui.describe().iter().any(|i| i.role == Role::Menu));
        press(&mut ui, 400, 300);
        release(&mut ui, 400, 300);
        assert!(!ui.describe().iter().any(|i| i.role == Role::Menu));
        press(&mut ui, 12, 8);
        release(&mut ui, 12, 8);
        key(&mut ui, Key::Escape);
        assert!(!ui.describe().iter().any(|i| i.role == Role::Menu));
        assert_eq!(drain(&mut ui), []);
        press(&mut ui, x, y);
        release(&mut ui, x, y);
        assert_eq!(drain(&mut ui), [Event::Activated(save.into())], "input works again");
        assert_eq!(ui.backend().pixels, ui.canvas().pixels());
    }

    #[test]
    fn a_menu_that_would_fall_off_the_window_stays_on_it() {
        let mut ui = open("en");
        let root = ui.root();
        let spacer = ui.add(root, Column::new());
        ui.set_flex(spacer, 1);
        ui.add(root, MenuBar::new().menu(m::file(), items()));
        ui.frame().unwrap();
        let y = HEIGHT as i32 - 8;
        press(&mut ui, 12, y);
        release(&mut ui, 12, y);
        ui.frame().unwrap();
        let popup = ui.describe().into_iter().find(|i| i.role == Role::Menu).unwrap();
        assert!(popup.rect.y + popup.rect.h as i32 <= HEIGHT as i32, "{:?}", popup.rect);
        assert_eq!(ui.backend().pixels, ui.canvas().pixels());
    }

    type Tabs = (Ui<Headless>, oscar_ui::Id<TabBar>, oscar_ui::Id<Stack>, oscar_ui::Id<TextArea>, oscar_ui::Id<TextArea>);

    fn tabs() -> Tabs {
        let mut ui = open("en");
        let root = ui.root();
        let bar = ui.add(root, TabBar::new().with_new_button(m::new_tab()));
        let stack = ui.add(root, Stack::new());
        ui.set_flex(stack, 1);
        let first = ui.add(stack, TextArea::field().label(m::name()));
        let second = ui.add(stack, TextArea::field().label(m::notes()));
        ui.update(bar, |b, _| {
            b.push("one");
            b.push("two");
        });
        ui.frame().unwrap();
        (ui, bar, stack, first, second)
    }

    #[test]
    fn tabs_report_clicks_and_hidden_pages_take_no_input() {
        let (mut ui, bar, stack, first, second) = tabs();
        let rect = ui.describe().into_iter().find(|i| i.role == Role::Tab).unwrap().rect;
        // Tab two's label.
        let (share, y) = (180, rect.y + rect.h as i32 / 2);
        press(&mut ui, share + 20, y);
        release(&mut ui, share + 20, y);
        assert_eq!(drain(&mut ui), [Event::TabSelected(bar.into(), 1)]);
        ui.update(stack, |s, _| s.show(1));
        ui.frame().unwrap();
        assert_eq!(ui.get(bar).unwrap().selected(), 1);
        // Tab order finds the bar and the showing page only.
        ui.focus(bar);
        key(&mut ui, Key::Tab);
        assert_eq!(focused_role(&mut ui).unwrap().1, "Notes");
        key(&mut ui, Key::Tab);
        assert_eq!(focused_role(&mut ui).unwrap().0, Role::Tab);
        type_text(&mut ui, "");
        ui.focus(second);
        type_text(&mut ui, "x");
        assert_eq!(ui.get(first).unwrap().text(), "");
        assert_eq!(ui.get(second).unwrap().text(), "x");
        drain(&mut ui);
        assert_eq!(ui.backend().pixels, ui.canvas().pixels());
    }

    #[test]
    fn the_close_box_and_new_button_are_reported() {
        let (mut ui, bar, ..) = tabs();
        let y = ui.describe().into_iter().find(|i| i.role == Role::Tab).unwrap().rect.y + 10;
        press(&mut ui, 180 - 8, y);
        release(&mut ui, 180 - 8, y);
        assert_eq!(drain(&mut ui), [Event::TabClosed(bar.into(), 0)]);
        press(&mut ui, 360 + 12, y);
        release(&mut ui, 360 + 12, y);
        assert_eq!(drain(&mut ui), [Event::TabAdded(bar.into())]);
    }

    #[test]
    fn removing_tabs_keeps_the_selection_sensible() {
        let (mut ui, bar, ..) = tabs();
        ui.update(bar, |b, _| {
            b.push("three");
            b.select(2);
            b.remove(0);
        });
        assert_eq!(ui.get(bar).unwrap().selected(), 1, "still three");
        ui.update(bar, |b, _| b.remove(1));
        assert_eq!(ui.get(bar).unwrap().selected(), 0);
        ui.update(bar, |b, _| b.remove(0));
        ui.update(bar, |b, _| b.remove(0));
        assert!(ui.get(bar).unwrap().is_empty());
        ui.frame().unwrap();
        ui.focus(bar);
        key(&mut ui, Key::Right);
        drain(&mut ui);
    }

    fn document() -> (Ui<Headless>, oscar_ui::Id<TextArea>) {
        let mut ui = open("en");
        let root = ui.root();
        let area = ui.add(root, TextArea::document().label(m::notes()));
        ui.set_flex(area, 1);
        ui.frame().unwrap();
        ui.focus(area);
        (ui, area)
    }
    fn ctrl(ui: &mut Ui<Headless>, c: char) {
        ui.input(Input::press(Key::Character(c), Mods(Mods::CTRL)));
    }

    #[test]
    fn a_document_takes_the_window_and_scrolls() {
        let (mut ui, area) = document();
        let rect = ui.find(Role::TextField, "Notes").unwrap().rect;
        assert_eq!(rect.h, HEIGHT);
        let long = "line\n".repeat(200);
        ui.update(area, |a, cx| a.set_text(cx, &long));
        ui.frame().unwrap();
        assert_eq!(ui.backend().pixels, ui.canvas().pixels());
        key(&mut ui, Key::PageUp);
        key(&mut ui, Key::PageUp);
        drain(&mut ui);
        key(&mut ui, Key::Character('x'));
        drain(&mut ui);
        let text = ui.get(area).unwrap().text();
        let at = text.find('x').unwrap();
        assert!(at < long.len() - 20 && at > 100, "typed where the page keys went: {at}");
        // The scrollbar drags without touching the text.
        let before = ui.get(area).unwrap().text();
        let x = rect.w as i32 - 8;
        press(&mut ui, x, HEIGHT as i32 - 4);
        release(&mut ui, x, HEIGHT as i32 - 4);
        drain(&mut ui);
        assert_eq!(ui.get(area).unwrap().text(), before);
        assert_eq!(ui.backend().pixels, ui.canvas().pixels());
    }

    #[test]
    fn copy_cut_and_paste() {
        let (mut ui, area) = document();
        type_text(&mut ui, "hello");
        ctrl(&mut ui, 'a');
        ctrl(&mut ui, 'c');
        assert_eq!(ui.clipboard(), "hello");
        ctrl(&mut ui, 'x');
        assert_eq!(ui.get(area).unwrap().text(), "");
        ctrl(&mut ui, 'v');
        ctrl(&mut ui, 'v');
        assert_eq!(ui.get(area).unwrap().text(), "hellohello");
        drain(&mut ui);
    }

    #[test]
    fn undo_steps_by_words_and_redo_restores() {
        let (mut ui, area) = document();
        type_text(&mut ui, "one two");
        assert_eq!(ui.get(area).unwrap().text(), "one two");
        ctrl(&mut ui, 'z');
        assert_eq!(ui.get(area).unwrap().text(), "one ", "the word two");
        ctrl(&mut ui, 'z');
        assert_eq!(ui.get(area).unwrap().text(), "", "the word one, with its space");
        ctrl(&mut ui, 'z');
        assert_eq!(ui.get(area).unwrap().text(), "", "nothing more");
        ctrl(&mut ui, 'y');
        ctrl(&mut ui, 'y');
        assert_eq!(ui.get(area).unwrap().text(), "one two");
        key(&mut ui, Key::Backspace);
        key(&mut ui, Key::Backspace);
        assert_eq!(ui.get(area).unwrap().text(), "one t");
        ctrl(&mut ui, 'z');
        assert_eq!(ui.get(area).unwrap().text(), "one two", "deleting undoes as a run");
        // A new edit forgets what could have been redone.
        type_text(&mut ui, "!");
        ctrl(&mut ui, 'y');
        assert_eq!(ui.get(area).unwrap().text(), "one two!");
        drain(&mut ui);
    }

    #[test]
    fn undo_restores_the_selection() {
        let (mut ui, area) = document();
        type_text(&mut ui, "abc");
        ctrl(&mut ui, 'a');
        key(&mut ui, Key::Backspace);
        ctrl(&mut ui, 'z');
        assert_eq!(ui.get(area).unwrap().text(), "abc");
        type_text(&mut ui, "x");
        assert_eq!(ui.get(area).unwrap().text(), "x", "the selection came back too");
        drain(&mut ui);
    }

    #[test]
    fn keys_a_text_control_ignores_reach_the_program() {
        let (mut ui, _) = document();
        ctrl(&mut ui, 's');
        assert_eq!(drain(&mut ui), [Event::UnhandledKey { key: Key::Character('s'), mods: Mods(Mods::CTRL) }]);
    }

    #[test]
    fn a_long_single_line_keeps_the_caret_in_view() {
        let mut ui = open("en");
        let root = ui.root();
        let field = ui.add(root, TextArea::field());
        ui.frame().unwrap();
        ui.focus(field);
        type_text(&mut ui, &"wide ".repeat(100));
        drain(&mut ui);
        // The caret bar sits inside the window, so ink shows near the right edge.
        let canvas = ui.canvas();
        let (w, row) = (canvas.width() as usize, 12usize);
        let ink = canvas.pixels()[row * w..row * w + w].iter().rev().take(40).filter(|p| **p & 0xff < 0x60).count();
        assert!(ink > 0, "text or caret near the right edge");
        assert_eq!(ui.backend().pixels, ui.canvas().pixels());
    }

    #[test]
    fn tab_goes_to_a_control_that_wants_it() {
        use oscar_ui::{Cx, Handled, InputEvent, Proposal, Size, Widget};
        struct Eats(u32);
        impl Widget for Eats {
            fn measure(&mut self, _: &mut Cx, _: Proposal) -> Size {
                Size { width: 50, height: 50 }
            }
            fn event(&mut self, _: &mut Cx, event: &InputEvent) -> Handled {
                if matches!(event, InputEvent::Key { key: Key::Tab, .. }) {
                    self.0 += 1;
                    return Handled::Yes;
                }
                Handled::No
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
        let eats = ui.add(root, Eats(0));
        ui.add(root, Button::new(m::save()));
        ui.frame().unwrap();
        ui.focus(eats);
        key(&mut ui, Key::Tab);
        assert_eq!(ui.get(eats).unwrap().0, 1);
        assert!(ui.describe().iter().any(|i| i.focused && i.id == eats));
    }
}

fn events(ui: &mut Ui<Headless>) -> Vec<Event> {
    let now = ui.backend().clock;
    let mut out = Vec::new();
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => return out,
            event => out.push(event),
        }
    }
}

#[test]
fn an_update_in_place_draws_only_what_the_control_asks_for() {
    let mut ui = open("en");
    let root = ui.root();
    let label = ui.add(root, Label::plain("Some text"));
    ui.frame().unwrap();
    let rect = ui.describe().into_iter().find(|info| info.id == label).unwrap().rect;
    let frames = ui.backend().frames;
    ui.update_in_place(label, |_, _| {});
    assert!(ui.is_clean(), "nothing measured or drawn");
    ui.frame().unwrap();
    assert_eq!(ui.backend().frames, frames);

    ui.update_in_place(label, |_, cx| cx.repaint_rect(oscar_ui::Rect::new(1, 2, 3, 4)));
    assert!(!ui.is_clean());
    ui.frame().unwrap();
    assert_eq!(ui.backend().last_damage, [oscar_ui::Rect::new(rect.x + 1, rect.y + 2, 3, 4)]);

    ui.update(label, |_, _| {});
    ui.frame().unwrap();
    assert_eq!(ui.backend().last_damage, [rect], "an update draws all of it");
}

#[test]
fn a_resize_lays_out_again_and_repaints_all_of_it() {
    let mut ui = open("en");
    let root = ui.root();
    let label = ui.add(root, Label::plain("Some text that takes up a fair amount of room across the window, more than a narrow one holds."));
    let list = ui.add(root, List::new());
    ui.set_flex(list, 1);
    ui.frame().unwrap();
    let wide = ui.find(Role::List, "").unwrap().rect;
    let tall = ui.get(label).map(|_| ()).is_some();
    assert!(tall);

    ui.backend_mut()
        .pending
        .push_back(BackendEvent::Resize { width: 300, height: 400 });
    let now = ui.backend().clock;
    let mut resized = None;
    loop {
        match ui.wait(now).unwrap() {
            Event::Resized { width, height } => resized = Some((width, height)),
            Event::Timeout => break,
            _ => {}
        }
    }
    assert_eq!(resized, Some((300, 400)));
    assert_eq!(ui.canvas().width(), 300);
    // All of the new surface arrived, whatever was there before.
    assert_eq!(ui.backend().pixels.len(), 300 * 400);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
    let narrow = ui.find(Role::List, "").unwrap().rect;
    assert_eq!(narrow.w, 300);
    // The label wraps to more lines, which leaves the list less room than the width change alone.
    assert!(narrow.y > wide.y, "{narrow:?} after {wide:?}");
}

#[test]
fn a_resize_with_a_frame_in_flight_waits_and_then_repaints_everything() {
    let mut ui = open("en");
    let root = ui.root();
    ui.add(root, Label::plain("Text"));
    ui.frame().unwrap();
    ui.backend_mut().hold_frames = true;
    ui.backend_mut()
        .pending
        .push_back(BackendEvent::Resize { width: 500, height: 300 });
    // One frame goes out to the old surface's acknowledgement.
    let now = ui.backend().clock;
    while !matches!(ui.wait(now).unwrap(), Event::Timeout) {}
    let frames = ui.backend().frames;
    ui.backend_mut().acknowledge();
    ui.backend_mut().hold_frames = false;
    while !matches!(ui.wait(now).unwrap(), Event::Timeout) {}
    assert!(ui.backend().frames >= frames);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
    assert_eq!(ui.backend().pixels.len(), 500 * 300);
}

#[test]
fn a_program_says_how_small_its_window_can_go() {
    let mut ui = open("en");
    assert_eq!(ui.backend().resizable, None);
    ui.set_resizable(200, 100).unwrap();
    assert_eq!(ui.backend().resizable, Some((200, 100)));
}

#[test]
fn a_long_list_row_is_cut_inside_the_list() {
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, oscar_ui::widgets::Row::new());
    let list = ui.add(row, List::new());
    ui.set_min_size(list, 100, 60);
    ui.update(list, |list, cx| {
        list.set_rows(cx, vec![ListRow::item("long", "A title much longer than the room this row has")])
    });
    ui.frame().unwrap();
    let rect = ui.describe().into_iter().find(|i| i.role == Role::List).unwrap().rect;
    let width = ui.canvas().width() as usize;
    let pixels = ui.canvas().pixels();
    let inked = |x: i32, y: i32| pixels[y as usize * width + x as usize] != ui.theme().face;
    let row_y = rect.y + 8;
    // Text up to the ellipsis, and nothing beyond the list.
    assert!((rect.x + 8..rect.x + rect.w as i32 - 8).any(|x| inked(x, row_y)));
    let beyond = rect.x + rect.w as i32 + 1;
    assert!((rect.y..rect.y + 20).all(|y| !inked(beyond, y)));
}

#[test]
fn a_flexible_child_keeps_its_minimum_before_the_others_share() {
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, oscar_ui::widgets::Row::new());
    ui.set_flex(row, 1);
    let first = ui.add(row, Column::new());
    let second = ui.add(row, Column::new());
    ui.set_flex(first, 1);
    ui.set_flex(second, 1);
    ui.set_min_size(first, WIDTH - 100, 0);
    ui.frame().unwrap();
    let rects: Vec<_> = ui
        .describe()
        .into_iter()
        .filter(|i| i.id == oscar_ui::AnyId::from(first) || i.id == oscar_ui::AnyId::from(second))
        .map(|i| i.rect)
        .collect();
    assert_eq!(rects[0].w, WIDTH - 100);
    // The other has what's left, after the row's gap.
    assert!(rects[1].w < 100 && rects[1].w > 0, "{rects:?}");
}

fn with_clipboard() -> Ui<Headless> {
    let options = UiOptions {
        width: WIDTH,
        height: HEIGHT,
        scale: Scale::ONE,
        text: text(),
        intl: Intl::new(&["en"]),
    };
    let mut backend = Headless::default();
    backend.system_clipboard = Some(String::from("from another program"));
    Ui::open(backend, options).unwrap()
}

#[test]
fn copy_and_paste_go_through_the_window_server() {
    let mut ui = with_clipboard();
    let root = ui.root();
    let field = ui.add(root, TextArea::field().label(m::name()));
    ui.frame().unwrap();
    ui.focus(field);
    let super_key = |c| Input::press(Key::Character(c), Mods(Mods::SUPER));
    ui.input(super_key('v'));
    // It arrives later, as the answer to the request.
    assert_eq!(ui.get(field).unwrap().text(), "");
    let _ = events(&mut ui);
    assert_eq!(ui.get(field).unwrap().text(), "from another program");

    ui.input(super_key('a'));
    ui.input(super_key('x'));
    let _ = events(&mut ui);
    assert_eq!(ui.get(field).unwrap().text(), "");
    assert_eq!(ui.backend().system_clipboard.as_deref(), Some("from another program"));

    // Nothing to paste changes nothing, and a control removed while waiting gets nothing.
    ui.backend_mut().system_clipboard = Some(String::new());
    ui.input(super_key('v'));
    let _ = events(&mut ui);
    assert_eq!(ui.get(field).unwrap().text(), "");
    ui.backend_mut().system_clipboard = Some(String::from("late"));
    ui.input(super_key('v'));
    ui.remove(field);
    let _ = events(&mut ui);
}

#[test]
fn the_wheel_scrolls_what_it_is_over_and_stops_at_the_ends() {
    let mut ui = open("en");
    let root = ui.root();
    let scroll = ui.add(root, Scroll::new());
    ui.set_flex(scroll, 1);
    let column = ui.add(scroll, Column::new());
    for line in 0..200 {
        ui.add(column, Label::plain(format!("Line {line}")));
    }
    ui.frame().unwrap();
    let rect = ui.describe().into_iter().find(|i| i.role == Role::ScrollArea).unwrap().rect;
    let wheel = |ui: &mut Ui<Headless>, delta| {
        ui.input(Input::Wheel { x: rect.x + 20, y: rect.y + 20, delta });
        ui.frame().unwrap();
        ui.get(scroll).unwrap().offset()
    };
    assert_eq!(wheel(&mut ui, 1), 0);
    let down = wheel(&mut ui, -2);
    assert!(down > 0);
    assert!(wheel(&mut ui, -1) > down);
    assert_eq!(wheel(&mut ui, 1000), 0);
    let end = wheel(&mut ui, -100_000);
    assert!(end > down);
    assert_eq!(wheel(&mut ui, -1), end);
    // Outside the window, nothing happens.
    ui.input(Input::Wheel { x: -5, y: -5, delta: 5 });
    ui.frame().unwrap();
    assert_eq!(ui.get(scroll).unwrap().offset(), end);
}

#[test]
fn the_wheel_reaches_a_document_area_and_passes_over_a_short_one() {
    let mut ui = open("en");
    let root = ui.root();
    let scroll = ui.add(root, Scroll::new());
    ui.set_flex(scroll, 1);
    let column = ui.add(scroll, Column::new());
    let short = ui.add(column, TextArea::lines(2, 2).label(m::name()));
    for line in 0..100 {
        ui.add(column, Label::plain(format!("Line {line}")));
    }
    ui.update(short, |short, cx| short.set_text(cx, "One line"));
    ui.frame().unwrap();
    let rect = ui.describe().into_iter().find(|i| i.role == Role::TextField).unwrap().rect;
    // Over a text field with nothing to scroll, the page behind it moves.
    ui.input(Input::Wheel { x: rect.x + 5, y: rect.y + 5, delta: -1 });
    ui.frame().unwrap();
    assert!(ui.get(scroll).unwrap().offset() > 0);

    let mut ui = open("en");
    let root = ui.root();
    let area = ui.add(root, TextArea::document().label(m::name()));
    ui.set_flex(area, 1);
    let long: String = (0..300).map(|n| format!("Line {n}\n")).collect();
    ui.update(area, |area, cx| area.set_text(cx, &long));
    ui.frame().unwrap();
    let before = ui.canvas().pixels().to_vec();
    let rect = ui.describe().into_iter().find(|i| i.role == Role::TextField).unwrap().rect;
    // The caret is at the end, so the document shows its end, and the wheel goes back from there.
    ui.input(Input::Wheel { x: rect.x + 5, y: rect.y + 5, delta: 2 });
    ui.frame().unwrap();
    assert_ne!(ui.canvas().pixels(), before.as_slice());
}

#[test]
fn a_selection_made_before_a_field_has_its_size_stays_in_view() {
    let field = |early: bool| {
        let mut ui = open("en");
        let root = ui.root();
        let field = ui.add(root, TextArea::field());
        let select = |ui: &mut Ui<Headless>| {
            ui.update(field, |f, cx| {
                f.set_text(cx, "untitled.md");
                f.select(cx, 0..8);
            })
        };
        if early {
            select(&mut ui);
        }
        ui.frame().unwrap();
        if !early {
            select(&mut ui);
        }
        ui.frame().unwrap();
        ui.canvas().pixels().to_vec()
    };
    assert!(field(true) == field(false));
}

mod reachable {
    use super::*;
    use oscar_ui::{
        AnyWindow,
        widgets::{Select, Stack},
    };

    fn stack_with_hidden_buttons(ui: &mut Ui<Headless>) -> (oscar_ui::Id<Button>, oscar_ui::Id<Button>) {
        let root = ui.root();
        let stack = ui.add(root, Stack::new());
        ui.set_flex(stack, 1);
        ui.add(stack, Label::new(m::name()));
        let page = ui.add(stack, Column::new());
        let ok = ui.add(page, Button::new(m::save()).default());
        let no = ui.add(page, Button::new(m::cancel()).cancel());
        ui.frame().unwrap();
        (ok, no)
    }

    #[test]
    fn enter_and_escape_skip_a_hidden_page() {
        let mut ui = open("en");
        let (ok, no) = stack_with_hidden_buttons(&mut ui);
        key(&mut ui, Key::Enter);
        key(&mut ui, Key::Escape);
        let events = drain(&mut ui);
        assert!(!events.iter().any(|e| matches!(e, Event::Activated(id) if *id == ok || *id == no)));
        assert!(events.iter().any(|e| matches!(e, Event::UnhandledKey { key: Key::Enter, .. })));
        assert!(events.iter().any(|e| matches!(e, Event::UnhandledKey { key: Key::Escape, .. })));
    }

    #[test]
    fn showing_a_page_lets_its_buttons_answer() {
        let mut ui = open("en");
        let root = ui.root();
        let stack = ui.add(root, Stack::new());
        ui.set_flex(stack, 1);
        ui.add(stack, Label::new(m::name()));
        let page = ui.add(stack, Column::new());
        let ok = ui.add(page, Button::new(m::save()).default());
        ui.update(stack, |s, _| s.show(1));
        ui.frame().unwrap();
        key(&mut ui, Key::Enter);
        let events = drain(&mut ui);
        assert!(events.iter().any(|e| matches!(e, Event::Activated(id) if *id == ok)));
    }

    #[test]
    fn hiding_a_page_moves_focus_off_it() {
        let mut ui = open("en");
        let root = ui.root();
        let stack = ui.add(root, Stack::new());
        ui.set_flex(stack, 1);
        let first = ui.add(stack, TextArea::field().label(m::name()));
        let second = ui.add(stack, TextArea::field().label(m::notes()));
        ui.frame().unwrap();
        ui.focus(first);
        ui.update(stack, |s, _| s.show(1));
        ui.frame().unwrap();
        drain(&mut ui);
        key(&mut ui, Key::Character('x'));
        drain(&mut ui);
        assert_eq!(ui.get(first).unwrap().text(), "");
        assert_eq!(ui.get(second).unwrap().text(), "x");
    }

    #[test]
    fn a_hidden_control_cant_take_focus_or_actions() {
        let mut ui = open("en");
        let root = ui.root();
        let stack = ui.add(root, Stack::new());
        ui.set_flex(stack, 1);
        ui.add(stack, Label::new(m::name()));
        let field = ui.add(stack, TextArea::field().label(m::notes()));
        let button_page = ui.add(stack, Column::new());
        let button = ui.add(button_page, Button::new(m::save()));
        ui.frame().unwrap();
        ui.focus(field);
        assert!(ui.describe().iter().all(|i| !i.focused));
        ui.invoke(button.into(), Action::Activate);
        assert!(drain(&mut ui).is_empty());
        assert!(ui.find(Role::Button, "Save").is_none());
        let hidden = ui.describe().into_iter().find(|i| i.role == Role::Button).unwrap();
        assert!(!hidden.shown);
    }

    #[test]
    fn disabling_a_container_reaches_everything_inside() {
        let mut ui = open("en");
        let root = ui.root();
        let page = ui.add(root, Column::new());
        let ok = ui.add(page, Button::new(m::save()).default());
        let field = ui.add(page, TextArea::field().label(m::name()));
        let other = ui.add(root, TextArea::field().label(m::notes()));
        ui.frame().unwrap();
        ui.focus(field);
        ui.set_enabled(page, false);
        ui.frame().unwrap();
        let button = ui.describe().into_iter().find(|i| i.role == Role::Button).unwrap();
        assert!(!button.enabled);
        // Focus went on to what's still usable, and Enter finds nothing inside.
        assert_eq!(focused_role(&mut ui).map(|f| f.1), Some(String::from("Notes")));
        key(&mut ui, Key::Character('x'));
        drain(&mut ui);
        assert_eq!(ui.get(field).unwrap().text(), "");
        assert_eq!(ui.get(other).unwrap().text(), "x");
        ui.focus(field);
        assert_eq!(focused_role(&mut ui).map(|f| f.1), Some(String::from("Notes")));
        ui.invoke(ok.into(), Action::Activate);
        ui.focus(other);
        ui.set_enabled(other, false);
        key(&mut ui, Key::Enter);
        assert!(!drain(&mut ui).iter().any(|e| matches!(e, Event::Activated(id) if *id == ok)));
        // Enabling it again restores all of it.
        ui.set_enabled(page, true);
        ui.frame().unwrap();
        key(&mut ui, Key::Enter);
        assert!(drain(&mut ui).iter().any(|e| matches!(e, Event::Activated(id) if *id == ok)));
    }

    #[test]
    fn a_disabled_container_draws_its_children_disabled() {
        let build = |enabled: bool| {
            let mut ui = open("en");
            let root = ui.root();
            let page = ui.add(root, Column::new());
            let button = ui.add(page, Button::new(m::save()));
            if !enabled {
                ui.set_enabled(page, false);
            }
            ui.set_enabled(button, true);
            ui.frame().unwrap();
            ui.backend().pixels.clone()
        };
        let direct = {
            let mut ui = open("en");
            let root = ui.root();
            let page = ui.add(root, Column::new());
            let button = ui.add(page, Button::new(m::save()));
            ui.set_enabled(button, false);
            ui.frame().unwrap();
            ui.backend().pixels.clone()
        };
        assert_ne!(build(true), build(false));
        assert_eq!(build(false), direct);
    }

    fn tall_select(ui: &mut Ui<Headless>) -> oscar_ui::Id<Select> {
        let root = ui.root();
        let options: Vec<String> = (0..100).map(|i| format!("Option {i}")).collect();
        let select = ui.add(root, Select::new(m::name(), options));
        ui.frame().unwrap();
        ui.focus(select);
        key(ui, Key::Enter);
        ui.frame().unwrap();
        select
    }
    fn popup(ui: &mut Ui<Headless>) -> oscar_ui::Info {
        ui.describe().into_iter().find(|i| i.role == Role::Menu).unwrap()
    }

    #[test]
    fn a_tall_popup_stays_in_its_window_and_the_keyboard_reaches_every_line() {
        let mut ui = open("en");
        let select = tall_select(&mut ui);
        let rect = popup(&mut ui).rect;
        assert!(rect.y >= 0 && rect.y + rect.h as i32 <= HEIGHT as i32, "{rect:?}");
        for _ in 0..99 {
            key(&mut ui, Key::Down);
        }
        ui.frame().unwrap();
        assert_eq!(popup(&mut ui).value, "Option 98");
        key(&mut ui, Key::Down);
        key(&mut ui, Key::Enter);
        ui.frame().unwrap();
        let events = drain(&mut ui);
        assert!(events.iter().any(|e| matches!(e, Event::RowChosen(id, 99) if *id == select)), "{events:?}");
    }

    #[test]
    fn the_wheel_scrolls_a_tall_popup_and_a_click_picks_what_shows() {
        let mut ui = open("en");
        let select = tall_select(&mut ui);
        let rect = popup(&mut ui).rect;
        let (x, y) = (rect.x + 20, rect.y + 40);
        let pick = |ui: &mut Ui<Headless>| {
            ui.input(Input::Pointer { x, y, down: false });
            ui.input(Input::Pointer { x, y, down: true });
            ui.input(Input::Pointer { x, y, down: false });
            ui.frame().unwrap();
            drain(ui)
        };
        ui.input(Input::Wheel { x, y, delta: -4 });
        let events = pick(&mut ui);
        let row = events
            .iter()
            .find_map(|e| match e {
                Event::RowChosen(id, row) if *id == select => Some(*row),
                _ => None,
            })
            .unwrap();
        assert!(row > 5, "scrolled to row {row}");
    }

    #[test]
    fn dragging_a_tall_popups_scrollbar_chooses_nothing() {
        let mut ui = open("en");
        let select = tall_select(&mut ui);
        let rect = popup(&mut ui).rect;
        let x = rect.x + rect.w as i32 - 4;
        ui.input(Input::Pointer { x, y: rect.y + 4, down: true });
        ui.input(Input::Pointer { x, y: rect.y + rect.h as i32 / 2, down: true });
        ui.input(Input::Pointer { x, y: rect.y + rect.h as i32 / 2, down: false });
        ui.frame().unwrap();
        let events = drain(&mut ui);
        assert!(!events.iter().any(|e| matches!(e, Event::RowChosen(id, _) if *id == select)), "{events:?}");
        // The popup is still open, and scrolled: a click now picks a line well down.
        let (px, py) = (rect.x + 20, rect.y + 40);
        ui.input(Input::Pointer { x: px, y: py, down: false });
        ui.input(Input::Pointer { x: px, y: py, down: true });
        ui.input(Input::Pointer { x: px, y: py, down: false });
        ui.frame().unwrap();
        let row = drain(&mut ui)
            .iter()
            .find_map(|e| match e {
                Event::RowChosen(id, row) if *id == select => Some(*row),
                _ => None,
            })
            .unwrap();
        assert!(row > 20, "dragged to row {row}");
    }

    #[test]
    fn any_window_takes_turns_and_sleeps_only_when_all_are_idle() {
        let mut first = open("en");
        let mut second = open("en");
        for ui in [&mut first, &mut second] {
            ui.frame().unwrap();
        }
        let root = first.root();
        let one = first.add(root, Button::new(m::save()));
        let root = second.root();
        let two = second.add(root, Button::new(m::save()));
        for ui in [&mut first, &mut second] {
            ui.frame().unwrap();
        }
        for _ in 0..2 {
            first.invoke(one.into(), Action::Activate);
            second.invoke(two.into(), Action::Activate);
        }
        let mut waiter = AnyWindow::new();
        let mut order = Vec::new();
        loop {
            let deadline = first.backend().clock;
            let mut windows = [&mut first, &mut second];
            match waiter.wait(&mut windows, deadline).unwrap() {
                (_, Event::Timeout) => break,
                (at, _) => order.push(at),
            }
        }
        assert_eq!(order, [0, 1, 0, 1]);
        // Nothing left: with a later deadline it sleeps, and the headless clock moves to it.
        let deadline = first.backend().clock + 1000;
        let mut windows = [&mut first, &mut second];
        let answer = waiter.wait(&mut windows, deadline).unwrap();
        assert_eq!(answer, (0, Event::Timeout));
        assert!(first.backend().idle);
        assert!(first.backend().clock >= deadline);
    }
}

#[test]
fn the_file_dialog_sorts_as_the_language_does() {
    use oscar_ui::{FileDialog, FileEntry};
    let listed = |locale: &str| {
        let mut ui = open(locale);
        let mut dialog = FileDialog::open(&mut ui);
        let file = |name: &str| FileEntry { name: name.into(), is_directory: false };
        let folder = FileEntry { name: "zoo".into(), is_directory: true };
        let entries = vec![file("zebra"), file("Apple"), file("äpple"), folder, file("apple"), file("banana")];
        dialog.show(&mut ui, "", entries);
        let list = ui.describe().into_iter().find(|i| i.role == Role::List).unwrap();
        list.items.iter().map(|row| row.name.as_str()).collect::<Vec<_>>().join("\n")
    };
    assert_eq!(listed("en"), "zoo/\napple\nApple\näpple\nbanana\nzebra");
    assert_eq!(listed("sv"), "zoo/\napple\nApple\nbanana\nzebra\näpple");
}

mod pseudo_locales {
    use super::*;
    use oscar_ui::widgets::{MenuBar, MenuEntry, MenuItem};

    fn menu_window(locale: &str) -> Ui<Headless> {
        let mut ui = open(locale);
        let root = ui.root();
        let item = |label: oscar_ui::Msg, command| MenuEntry::Item(MenuItem::new(label, command));
        let entries = vec![item(m::item_new(), 1), item(m::item_open(), 2)];
        ui.add(root, MenuBar::new().menu(m::menu_file(), entries).menu(m::menu_edit(), vec![]));
        ui.frame().unwrap();
        ui
    }

    #[test]
    fn menus_keep_their_access_letters() {
        for locale in ["en", "en-XA", "ar-XB"] {
            let mut ui = menu_window(locale);
            ui.input(Input::press(Key::Character('f'), Mods(Mods::ALT)));
            assert!(ui.describe().iter().any(|i| i.role == Role::Menu), "{locale}: Alt-F opens it");
            key(&mut ui, Key::Character('o'));
            assert_eq!(drain(&mut ui), [Event::Command(2)], "{locale}: O chooses Open");
        }
    }

    #[test]
    fn a_pseudo_locale_reaches_the_toolkits_own_words() {
        let mut ui = open("en-XA");
        let mut dialog = oscar_ui::FileDialog::open(&mut ui);
        dialog.show(&mut ui, "", vec![]);
        assert!(ui.find(Role::Label, "[Ƒîļé ñåɱé: ö]").is_some());
        assert!(ui.find(Role::Button, "[Çåñçéļ ]").is_some());
    }

    #[test]
    fn right_to_left_mirrors_a_select_but_not_what_it_does() {
        use oscar_ui::widgets::{Row, Select};
        let mut ui = open("ar-XB");
        let root = ui.root();
        let row = ui.add(root, Row::new());
        let options = vec!["one".to_string(), "two".to_string()];
        let select = ui.add(row, Select::new(m::size(), options));
        ui.frame().unwrap();
        let rect = ui.describe().into_iter().find(|i| i.id == oscar_ui::AnyId::from(select)).unwrap().rect;
        assert_eq!(rect.x + rect.w as i32, WIDTH as i32, "at the end of a row that starts at the right");
        press(&mut ui, rect.x + 4, rect.y + 4);
        release(&mut ui, rect.x + 4, rect.y + 4);
        assert!(ui.describe().iter().any(|i| i.role == Role::Menu), "its arrow, at the left, opens it");
    }
}

mod long_lines {
    use super::*;
    use oscar_ui::widgets::{Block, Document, Section};

    #[test]
    fn a_document_with_a_most_width_keeps_its_text_to_the_middle() {
        let mut ui = open("en");
        let root = ui.root();
        let document = ui.add(root, Document::new().most_width(300));
        let words = "Long enough to reach the end of a line that is no longer than this document's most width allows, and then some more words.";
        ui.update(document, |document, _| document.set_sections(vec![Section { key: "a".into(), blocks: vec![Block::plain(words)] }]));
        ui.frame().unwrap();
        let (width, height) = (ui.canvas().width() as i32, ui.canvas().height() as i32);
        let pixels = ui.canvas().pixels();
        let paper = pixels[0];
        let inked: Vec<i32> = (0..width).filter(|x| (0..height).any(|y| pixels[(y * width + x) as usize] != paper)).collect();
        let (first, last) = (inked[0], *inked.last().unwrap());
        assert_eq!(first, (width - 300) / 2, "it starts where the middle does");
        assert!(last < (width + 300) / 2 && last > (width + 300) / 2 - 60, "{last}: it wraps at the end of the middle");
        assert!(ui.get(document).unwrap().text_rect("Long").is_some());
    }

    #[test]
    fn a_document_in_a_view_narrower_than_its_most_width_uses_all_of_it() {
        let mut ui = open("en");
        let root = ui.root();
        let document = ui.add(root, Document::new().most_width(WIDTH * 2));
        ui.update(document, |document, _| document.set_sections(vec![Section { key: "a".into(), blocks: vec![Block::plain("Words")] }]));
        ui.frame().unwrap();
        assert_eq!(ui.get(document).unwrap().text_rect("Words").unwrap().x, 6);
    }
}

mod reading_direction_in_fields {
    use super::*;

    fn field(locale: &str, text: &str) -> (Ui<Headless>, oscar_ui::Id<TextArea>) {
        let mut ui = open(locale);
        let root = ui.root();
        let field = ui.add(root, TextArea::field());
        ui.update(field, |f, cx| f.set_text(cx, text));
        ui.frame().unwrap();
        ui.focus(field);
        (ui, field)
    }

    /// How far down the first of the field's words reaches.
    fn top_of_words(ui: &mut Ui<Headless>) -> i32 {
        ui.frame().unwrap();
        let rect = ui.describe().into_iter().find(|i| i.role == Role::TextField).unwrap().rect;
        let width = ui.canvas().width() as i32;
        let pixels = ui.canvas().pixels();
        let paper = pixels[((rect.y + rect.h as i32 / 2) * width + rect.x + 3) as usize];
        let inked = |y: i32| (rect.x + 3..rect.x + rect.w as i32 - 3).any(|x| pixels[(y * width + x) as usize] != paper);
        (rect.y + 2..rect.y + rect.h as i32 - 2).find(|y| inked(*y)).unwrap()
    }

    #[test]
    fn a_placeholder_sits_on_the_line_its_text_will() {
        let mut ui = open("en");
        let root = ui.root();
        let field = ui.add(root, TextArea::field().placeholder(m::save()));
        let placeholder = top_of_words(&mut ui);
        let words = ui.intl().format(&m::save());
        ui.update(field, |f, cx| f.set_text(cx, &words));
        assert_eq!(top_of_words(&mut ui), placeholder);
    }

    #[test]
    fn text_that_reads_right_to_left_sits_at_the_right_and_takes_presses_there() {
        let (mut ui, field) = field("en", "مرحبا");
        // Its first letter is at the right, so a press there is before all of it.
        press(&mut ui, WIDTH as i32 - 7, 8);
        release(&mut ui, WIDTH as i32 - 7, 8);
        type_text(&mut ui, "x");
        assert!(ui.get(field).unwrap().text().starts_with('x'));
    }

    #[test]
    fn a_press_beyond_text_on_the_right_is_after_left_to_right_text() {
        let (mut ui, field) = field("en", "report");
        press(&mut ui, WIDTH as i32 - 7, 8);
        release(&mut ui, WIDTH as i32 - 7, 8);
        type_text(&mut ui, "x");
        assert_eq!(ui.get(field).unwrap().text(), "reportx");
    }

    #[test]
    fn typing_into_an_empty_field_in_a_right_to_left_interface_works_from_the_right() {
        let (mut ui, field) = field("ar", "");
        type_text(&mut ui, "مرحبا");
        press(&mut ui, WIDTH as i32 - 7, 8);
        release(&mut ui, WIDTH as i32 - 7, 8);
        type_text(&mut ui, "x");
        assert!(ui.get(field).unwrap().text().starts_with('x'));
    }
}

#[test]
fn a_grid_row_that_is_hidden_takes_no_cell_and_the_rest_stay_in_their_columns() {
    let mut ui = open("en");
    let root = ui.root();
    let grid = ui.add(root, oscar_ui::widgets::Grid::new(2));
    for name in ["first", "one"] {
        ui.add(grid, Label::plain(name));
    }
    let (second, two) = (ui.add(grid, Label::plain("second")), ui.add(grid, Label::plain("two")));
    for name in ["third", "three"] {
        ui.add(grid, Label::plain(name));
    }
    ui.frame().unwrap();
    let rect_of = |ui: &mut Ui<Headless>, name: &str| ui.find(Role::Label, name).unwrap().rect;
    let (before, row_three) = (rect_of(&mut ui, "second").y, rect_of(&mut ui, "third"));
    ui.set_visible(second, false);
    ui.set_visible(two, false);
    ui.frame().unwrap();
    assert_eq!(rect_of(&mut ui, "third").y, before, "it moves up");
    assert_eq!(rect_of(&mut ui, "three").y, before);
    assert_eq!(rect_of(&mut ui, "third").x, row_three.x);
    assert_eq!(rect_of(&mut ui, "three").x, rect_of(&mut ui, "one").x, "and stays in its column");
}

#[test]
fn a_scroll_with_a_limit_is_as_tall_as_its_child_up_to_that_with_a_bar_only_past_it() {
    let mut ui = open("en");
    let root = ui.root();
    let scroll = ui.add(root, Scroll::new().at_most(40));
    let column = ui.add(scroll, Column::new());
    ui.add(column, Label::plain("one"));
    ui.frame().unwrap();
    let full = ui.find(Role::Label, "one").unwrap().rect;
    let area = ui.describe().into_iter().find(|info| info.role == Role::ScrollArea).unwrap();
    assert_eq!(area.rect.h, full.h, "no more than it needs");
    assert_eq!(full.w, area.rect.w, "with no bar");
    for _ in 0..10 {
        ui.add(column, Label::plain("more"));
    }
    ui.frame().unwrap();
    let area = ui.describe().into_iter().find(|info| info.role == Role::ScrollArea).unwrap();
    assert_eq!(area.rect.h, 40, "no more than it's allowed");
    assert!(ui.find(Role::Label, "one").unwrap().rect.w < area.rect.w, "with room for its bar");
    assert_ne!(area.value, "0/0", "and somewhere to go");
}

#[test]
fn a_select_reports_its_options_and_which_can_be_chosen() {
    let mut ui = open("en");
    let root = ui.root();
    let select = ui.add(root, oscar_ui::widgets::Select::new(m::name(), vec!["a".into(), "b".into()]));
    ui.update(select, |select, _| {
        select.set_option_enabled(1, false);
        select.set_chosen(Some(0));
    });
    ui.frame().unwrap();
    let info = ui.describe().into_iter().find(|info| info.role == Role::Select).unwrap();
    let got: Vec<(&str, bool, bool)> = info.items.iter().map(|item| (item.name.as_str(), item.enabled, item.state.selected)).collect();
    assert_eq!(got, [("a", true, true), ("b", false, false)]);
}

#[test]
fn a_column_with_a_limit_keeps_its_children_to_it_in_the_middle_of_what_it_has() {
    let mut ui = open("en");
    let root = ui.root();
    let column = ui.add(root, Column::new().most_width(200));
    ui.add(column, TextArea::field().label(m::name()));
    ui.frame().unwrap();
    let field = ui.find(Role::TextField, &ui.intl().format(&m::name())).unwrap().rect;
    assert_eq!(field.w, 200);
    assert_eq!(field.x, (WIDTH as i32 - 200) / 2);
}

#[test]
fn a_rich_editors_caret_left_alone_stops_blinking_too() {
    use oscar_ui::widgets::{RichBlock, RichEditor};
    let mut ui = open("en");
    let root = ui.root();
    let editor = ui.add(root, RichEditor::new(m::notes()));
    ui.set_flex(editor, 1);
    ui.update(editor, |editor, _| editor.set_blocks(vec![RichBlock::text("Some words", 13)]));
    ui.frame().unwrap();
    ui.focus(editor);
    drain(&mut ui);
    assert!(frames_over(&mut ui, 5) > 5, "blinking");
    frames_over(&mut ui, 10);
    assert_eq!(ui.next_timer(), None, "nothing more to do");
    assert_eq!(frames_over(&mut ui, 60), 0, "it drew nothing");
    ui.type_text("x");
    drain(&mut ui);
    assert!(ui.next_timer().is_some(), "typing starts it");
}
