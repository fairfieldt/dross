//! What controls promise, driven as a user would, through semantics rather than pixels.
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{
    Action, BackendEvent, Event, Headless, Input, Key, Mods, Role, Ui, UiOptions,
    widgets::{Button, Column, Label, Scroll, TextArea},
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
        scale: 1,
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
    ui.input(Input::Key {
        key,
        mods: Mods::default(),
    });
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
    ui.input(Input::Key {
        key: Key::Tab,
        mods: Mods(Mods::SHIFT),
    });
    assert_eq!(focused_role(&mut ui).unwrap().1, "Save");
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
    ui.input(Input::Key {
        key: Key::Enter,
        mods: Mods(Mods::SHIFT),
    });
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
        scale: 2,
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
        let input = Input::Key {
            key: Key::Character('x'),
            mods: Mods::default(),
        };
        ui.backend_mut()
            .pending
            .push_back(BackendEvent::Input(input));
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
    let enter = Input::Key {
        key: Key::Enter,
        mods: Mods::default(),
    };
    let tab = Input::Key {
        key: Key::Tab,
        mods: Mods::default(),
    };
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
