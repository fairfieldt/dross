//! A text control's placeholder, secret and read-only variants, paste hook and edits from the program.
mod harness;
use harness::{center, click, drain, key, key_with, open, type_text};
use oscar_ui::{
    Action, BackendEvent, Event, Headless, Id, Key, Mods, Role, Ui,
    widgets::{Button, Column, Label, TextArea},
};
use oscar_ui_gallery::m;

fn field(ui: &mut Ui<Headless>, area: TextArea) -> Id<TextArea> {
    let root = ui.root();
    let field = ui.add(root, area);
    ui.frame().unwrap();
    ui.focus(field);
    field
}
fn shortcut(ui: &mut Ui<Headless>, letter: char) {
    key_with(ui, Key::Character(letter), Mods(Mods::CTRL));
}
fn rect_of(ui: &mut Ui<Headless>, id: Id<TextArea>) -> oscar_ui::Rect {
    ui.describe().into_iter().find(|i| i.id == id).unwrap().rect
}
/// Whether anything but paper, or the caret that may be blinking at the start, shows inside it.
fn inked(ui: &Ui<Headless>, rect: oscar_ui::Rect) -> bool {
    let width = ui.canvas().width() as i32;
    let pixels = ui.canvas().pixels();
    let paper = ui.theme().paper;
    (rect.y + 3..rect.y + rect.h as i32 - 3).any(|y| (rect.x + 8..rect.x + rect.w as i32 - 3).any(|x| pixels[(y * width + x) as usize] != paper))
}

#[test]
fn a_placeholder_shows_only_while_the_field_is_empty() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::field().placeholder(m::save()));
    ui.frame().unwrap();
    let rect = rect_of(&mut ui, id);
    assert!(inked(&ui, rect));
    type_text(&mut ui, " ");
    key(&mut ui, Key::Backspace);
    ui.frame().unwrap();
    assert!(inked(&ui, rect), "empty again");
    // None of it is what's in the field.
    assert_eq!(ui.get(id).unwrap().text(), "");
    assert_eq!(ui.describe().into_iter().find(|i| i.id == id).unwrap().value, "");
    assert_eq!(ui.get(id).unwrap().selection(), 0..0);
}

#[test]
fn text_replaces_the_placeholder() {
    let mut plain = open("en");
    let a = field(&mut plain, TextArea::field());
    plain.update(a, |f, cx| f.set_text(cx, "Text"));
    plain.frame().unwrap();
    let mut held = open("en");
    let b = field(&mut held, TextArea::field().placeholder(m::save()));
    held.update(b, |f, cx| f.set_text(cx, "Text"));
    held.frame().unwrap();
    assert_eq!(plain.canvas().pixels(), held.canvas().pixels());
}

#[test]
fn a_placeholder_sits_at_the_start_of_a_mirrored_field() {
    let mut ui = open("ar");
    let root = ui.root();
    let id = ui.add(root, TextArea::field().placeholder(m::save()));
    ui.frame().unwrap();
    let rect = rect_of(&mut ui, id);
    let width = ui.canvas().width() as i32;
    let paper = ui.theme().paper;
    let pixels = ui.canvas().pixels();
    let ink_at = |x: i32| (rect.y + 3..rect.y + rect.h as i32 - 3).any(|y| pixels[(y * width + x) as usize] != paper);
    assert!((rect.x + rect.w as i32 / 2..rect.x + rect.w as i32 - 3).any(ink_at));
    assert!(!(rect.x + 3..rect.x + rect.w as i32 / 2).any(ink_at));
}

#[test]
fn a_secret_shows_one_mask_per_grapheme_and_says_its_text_only_to_the_program() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::secret().label(m::name()));
    // Five scalars, three graphemes: e with a combining accent, a, and a flag.
    ui.update(id, |f, cx| f.set_text(cx, "e\u{301}a\u{1f1fa}\u{1f1f8}"));
    let info = ui.describe().into_iter().find(|i| i.id == id).unwrap();
    assert_eq!(info.value, "•••");
    assert_eq!(ui.get(id).unwrap().text(), "e\u{301}a\u{1f1fa}\u{1f1f8}");
}

#[test]
fn a_secret_draws_the_same_whatever_its_text() {
    let draw = |text: &str| {
        let mut ui = open("en");
        let id = field(&mut ui, TextArea::secret());
        type_text(&mut ui, text);
        assert_eq!(ui.get(id).unwrap().text(), text);
        ui.frame().unwrap();
        ui.canvas().pixels().to_vec()
    };
    assert_eq!(draw("abc"), draw("WWi"));
}

#[test]
fn a_mark_typed_after_a_letter_joins_its_mask() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::secret());
    type_text(&mut ui, "e");
    type_text(&mut ui, "\u{301}");
    assert_eq!(ui.describe().into_iter().find(|i| i.id == id).unwrap().value, "•");
    assert_eq!(ui.get(id).unwrap().text(), "e\u{301}");
}

#[test]
fn a_secret_can_be_edited_in_the_middle_by_grapheme() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::secret());
    type_text(&mut ui, "ae");
    type_text(&mut ui, "\u{301}c");
    key(&mut ui, Key::Left);
    key(&mut ui, Key::Backspace);
    assert_eq!(ui.get(id).unwrap().text(), "ac", "the accent goes with its letter");
    type_text(&mut ui, "b");
    assert_eq!(ui.get(id).unwrap().text(), "abc");
    key(&mut ui, Key::Home);
    key(&mut ui, Key::Delete);
    assert_eq!(ui.get(id).unwrap().text(), "bc");
    assert!(drain(&mut ui).contains(&Event::Changed(id.into())));
}

#[test]
fn deleting_a_word_in_a_secret_doesnt_say_where_its_words_are() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::secret());
    type_text(&mut ui, "two words");
    key_with(&mut ui, Key::Backspace, Mods(Mods::CTRL));
    assert_eq!(ui.get(id).unwrap().text(), "");
}

#[test]
fn typing_replaces_what_is_selected_in_a_secret() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::secret());
    type_text(&mut ui, "abc");
    shortcut(&mut ui, 'a');
    assert_eq!(ui.get(id).unwrap().selection(), 0..3);
    type_text(&mut ui, "x");
    assert_eq!(ui.get(id).unwrap().text(), "x");
}

#[test]
fn a_secret_cant_be_copied_or_cut() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::secret());
    type_text(&mut ui, "abc");
    shortcut(&mut ui, 'a');
    shortcut(&mut ui, 'c');
    shortcut(&mut ui, 'x');
    assert_eq!(ui.clipboard(), "");
    assert_eq!(ui.get(id).unwrap().text(), "abc");
}

#[test]
fn a_secret_keeps_no_history() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::secret());
    type_text(&mut ui, "abc");
    assert!(!ui.get(id).unwrap().can_undo());
    shortcut(&mut ui, 'z');
    assert_eq!(ui.get(id).unwrap().text(), "abc");
}

#[test]
fn a_secret_can_be_cleared_from_code_and_pasted_into() {
    let mut ui = open("en");
    let other = ui.add(ui.root(), TextArea::field());
    let id = field(&mut ui, TextArea::secret());
    ui.update(other, |f, cx| {
        f.set_text(cx, "pasted");
        f.select_all(cx);
        f.copy(cx);
    });
    type_text(&mut ui, "abc");
    ui.update(id, |f, cx| f.set_text(cx, ""));
    assert_eq!(ui.get(id).unwrap().text(), "");
    assert_eq!(ui.describe().into_iter().find(|i| i.id == id).unwrap().value, "");
    shortcut(&mut ui, 'v');
    assert_eq!(ui.get(id).unwrap().text(), "pasted");
}

#[test]
fn a_secret_stays_on_one_line_and_within_its_limit() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::secret().max_bytes(4));
    ui.update(id, |f, cx| f.set_text(cx, "a\nb"));
    assert_eq!(ui.get(id).unwrap().text(), "a b");
    type_text(&mut ui, "cdef");
    assert_eq!(ui.get(id).unwrap().text(), "a bc");
}

#[test]
fn enter_in_a_secret_still_submits() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::secret().submit_on_enter());
    key(&mut ui, Key::Enter);
    assert!(drain(&mut ui).contains(&Event::Submitted(id.into())));
}

#[test]
fn read_only_text_can_be_selected_and_copied_but_not_changed() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::lines(2, 4).read_only());
    ui.update(id, |f, cx| f.set_text(cx, "Some words"));
    type_text(&mut ui, "x");
    key(&mut ui, Key::Backspace);
    key(&mut ui, Key::Delete);
    assert_eq!(ui.get(id).unwrap().text(), "Some words");
    shortcut(&mut ui, 'a');
    assert_eq!(ui.get(id).unwrap().selection(), 0..10);
    shortcut(&mut ui, 'c');
    assert_eq!(ui.clipboard(), "Some words");
    shortcut(&mut ui, 'x');
    shortcut(&mut ui, 'v');
    shortcut(&mut ui, 'z');
    assert_eq!(ui.get(id).unwrap().text(), "Some words");
    assert!(!drain(&mut ui).iter().any(|e| matches!(e, Event::Changed(..))));
}

#[test]
fn read_only_text_changes_from_code() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::field().read_only());
    ui.update(id, |f, cx| {
        f.set_text(cx, "One");
        f.replace(cx, 0..3, "Two");
    });
    assert_eq!(ui.get(id).unwrap().text(), "Two");
    ui.update(id, |f, _| f.set_read_only(false));
    type_text(&mut ui, "!");
    assert_eq!(ui.get(id).unwrap().text(), "Two!");
}

#[test]
fn letters_and_enter_pass_through_read_only_text() {
    let mut ui = open("en");
    let root = ui.root();
    let go = ui.add(root, Button::plain("Go").default());
    let id = field(&mut ui, TextArea::lines(2, 4).read_only());
    let _ = id;
    type_text(&mut ui, "j");
    key(&mut ui, Key::Enter);
    let events = drain(&mut ui);
    assert!(events.iter().any(|e| matches!(e, Event::UnhandledKey { key: Key::Character('j'), .. })), "{events:?}");
    assert!(events.contains(&Event::Activated(go.into())), "{events:?}");
}

#[test]
fn a_paste_goes_to_the_program_when_it_asks() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::lines(1, 4).paste_to_program());
    ui.update(id, |f, cx| {
        f.set_text(cx, "line one\r\nline two");
        f.select_all(cx);
        f.copy(cx);
        f.set_text(cx, "kept");
    });
    shortcut(&mut ui, 'v');
    assert_eq!(ui.get(id).unwrap().text(), "kept");
    assert!(drain(&mut ui).contains(&Event::Pasted(id.into())));
    let pasted = ui.update(id, |f, _| f.take_pasted()).unwrap();
    assert_eq!(pasted.as_deref(), Some("line one\nline two"));
    assert_eq!(ui.update(id, |f, _| f.take_pasted()).unwrap(), None);
}

#[test]
fn a_paste_from_another_program_goes_to_the_program_too() {
    let mut backend = Headless::default();
    backend.system_clipboard = Some(String::from("from elsewhere"));
    let options = oscar_ui::UiOptions {
        width: 300,
        height: 100,
        scale: 1,
        text: harness::text(),
        intl: oscar_intl::Intl::new(&["en"]),
    };
    let mut ui = Ui::open(backend, options).unwrap();
    let id = field(&mut ui, TextArea::field().paste_to_program());
    shortcut(&mut ui, 'v');
    let events = drain(&mut ui);
    assert!(events.contains(&Event::Pasted(id.into())), "{events:?}");
    assert_eq!(ui.update(id, |f, _| f.take_pasted()).unwrap().as_deref(), Some("from elsewhere"));
    assert_eq!(ui.get(id).unwrap().text(), "");
}

#[test]
fn selection_is_in_bytes_of_the_text() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::field());
    assert_eq!(ui.get(id).unwrap().selection(), 0..0);
    ui.update(id, |f, cx| f.set_text(cx, "مرحبا abc"));
    let end = "مرحبا abc".len();
    assert_eq!(ui.get(id).unwrap().selection(), end..end);
    ui.update(id, |f, cx| f.select(cx, 2..6));
    assert_eq!(ui.get(id).unwrap().selection(), 2..6);
}

#[test]
fn the_selection_of_a_secret_is_in_bytes_of_its_text() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::secret());
    ui.update(id, |f, cx| f.set_text(cx, "é日c"));
    let len = "é日c".len();
    assert_eq!(ui.get(id).unwrap().selection(), len..len);
    ui.update(id, |f, cx| f.select(cx, 2..5));
    assert_eq!(ui.get(id).unwrap().selection(), 2..5);
}

#[test]
fn before_it_is_laid_out_a_field_says_its_caret_is_at_the_end() {
    let mut ui = open("en");
    let root = ui.root();
    let id = ui.add(root, TextArea::field());
    ui.update(id, |f, cx| f.set_text(cx, "abc"));
    assert_eq!(ui.get(id).unwrap().selection(), 3..3);
    let secret = ui.add(root, TextArea::secret());
    ui.update(secret, |f, cx| f.set_text(cx, "abc"));
    assert_eq!(ui.get(secret).unwrap().selection(), 3..3);
}

#[test]
fn replace_is_one_step_to_undo_and_says_where_the_text_went() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::field());
    type_text(&mut ui, "Hello there");
    ui.update(id, |f, cx| f.select(cx, 0..5));
    let inserted = ui.update(id, |f, cx| f.replace(cx, 6..11, "world, all")).unwrap();
    assert_eq!(inserted, 6..16);
    assert_eq!(ui.get(id).unwrap().text(), "Hello world, all");
    assert_eq!(ui.get(id).unwrap().selection(), 16..16, "the caret goes after it");
    shortcut(&mut ui, 'z');
    assert_eq!(ui.get(id).unwrap().text(), "Hello there");
    assert_eq!(ui.get(id).unwrap().selection(), 0..5, "with what was selected");
    shortcut(&mut ui, 'y');
    assert_eq!(ui.get(id).unwrap().text(), "Hello world, all");
}

#[test]
fn typing_after_replace_is_a_step_of_its_own() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::field());
    type_text(&mut ui, "abc");
    ui.update(id, |f, cx| f.replace(cx, 0..3, "xyz"));
    type_text(&mut ui, "more");
    shortcut(&mut ui, 'z');
    assert_eq!(ui.get(id).unwrap().text(), "xyz");
    shortcut(&mut ui, 'z');
    assert_eq!(ui.get(id).unwrap().text(), "abc");
}

#[test]
fn the_caret_can_go_anywhere_after_replace_without_another_step() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::field());
    type_text(&mut ui, "ab");
    let inserted = ui.update(id, |f, cx| {
        let inserted = f.replace(cx, 1..1, "[ ]");
        f.select(cx, inserted.start + 1..inserted.start + 2);
        inserted
    });
    assert_eq!(inserted, Some(1..4));
    assert_eq!(ui.get(id).unwrap().selection(), 2..3);
    shortcut(&mut ui, 'z');
    assert_eq!(ui.get(id).unwrap().text(), "ab");
}

#[test]
fn replace_raises_no_event_as_the_program_knows() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::field());
    ui.update(id, |f, cx| f.replace(cx, 0..0, "abc"));
    assert!(!drain(&mut ui).iter().any(|e| matches!(e, Event::Changed(..))));
}

#[test]
fn replace_can_delete_and_snaps_and_clamps_what_its_given() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::field());
    ui.update(id, |f, cx| f.set_text(cx, "e\u{301}x"));
    // Inside the accented letter, which goes back to its start.
    let inserted = ui.update(id, |f, cx| f.replace(cx, 1..2, "")).unwrap();
    assert_eq!(inserted, 0..0);
    assert_eq!(ui.get(id).unwrap().text(), "e\u{301}x");
    ui.update(id, |f, cx| f.replace(cx, 0..3, ""));
    assert_eq!(ui.get(id).unwrap().text(), "x");
    let inserted = ui.update(id, |f, cx| f.replace(cx, 50..99, "y")).unwrap();
    assert_eq!(inserted, 1..2);
    assert_eq!(ui.get(id).unwrap().text(), "xy");
}

#[test]
fn replace_keeps_to_the_limit_and_one_line() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::field().max_bytes(5));
    ui.update(id, |f, cx| f.set_text(cx, "abc"));
    let inserted = ui.update(id, |f, cx| f.replace(cx, 1..2, "1\n23456")).unwrap();
    assert_eq!(ui.get(id).unwrap().text(), "a1 2c");
    assert_eq!(inserted, 1..4);
}

#[test]
fn replace_works_in_a_secret() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::secret());
    ui.update(id, |f, cx| f.set_text(cx, "abc"));
    let inserted = ui.update(id, |f, cx| f.replace(cx, 1..2, "XY")).unwrap();
    assert_eq!(inserted, 1..3);
    assert_eq!(ui.get(id).unwrap().text(), "aXYc");
    assert_eq!(ui.get(id).unwrap().selection(), 3..3);
    assert!(!ui.get(id).unwrap().can_undo());
}

#[test]
fn a_control_reports_focus_only_when_asked() {
    let mut ui = open("en");
    let root = ui.root();
    let column = ui.add(root, Column::new());
    let asked = ui.add(column, TextArea::field());
    let quiet = ui.add(column, TextArea::field());
    ui.report_focus(asked);
    ui.frame().unwrap();
    let focus_events = |ui: &mut Ui<Headless>| -> Vec<Event> {
        drain(ui).into_iter().filter(|e| matches!(e, Event::FocusChanged(..))).collect()
    };
    ui.focus(quiet);
    assert!(focus_events(&mut ui).is_empty());
    ui.focus(asked);
    assert_eq!(focus_events(&mut ui), [Event::FocusChanged(asked.into(), true)]);
    key(&mut ui, Key::Tab);
    assert_eq!(focus_events(&mut ui), [Event::FocusChanged(asked.into(), false)]);
    let (x, y) = center(rect_of(&mut ui, asked));
    click(&mut ui, x, y);
    assert_eq!(focus_events(&mut ui), [Event::FocusChanged(asked.into(), true)]);
}

#[test]
fn a_window_losing_focus_isnt_a_control_losing_it() {
    let mut ui = open("en");
    let root = ui.root();
    let asked = ui.add(root, TextArea::field());
    ui.report_focus(asked);
    ui.frame().unwrap();
    ui.focus(asked);
    drain(&mut ui);
    ui.backend_mut().pending.push_back(BackendEvent::Focus(false));
    ui.backend_mut().pending.push_back(BackendEvent::Focus(true));
    let events = drain(&mut ui);
    assert!(!events.iter().any(|e| matches!(e, Event::FocusChanged(..))), "{events:?}");
    assert!(events.contains(&Event::WindowFocus(false)));
}

#[test]
fn being_hidden_or_disabled_loses_focus_and_says_so() {
    let mut ui = open("en");
    let root = ui.root();
    let asked = ui.add(root, TextArea::field());
    ui.add(root, TextArea::field());
    ui.report_focus(asked);
    ui.frame().unwrap();
    ui.focus(asked);
    drain(&mut ui);
    ui.set_visible(asked, false);
    assert!(drain(&mut ui).contains(&Event::FocusChanged(asked.into(), false)));
}

#[test]
fn a_set_value_action_works_on_each_variant() {
    let mut ui = open("en");
    let secret = field(&mut ui, TextArea::secret());
    ui.invoke(secret.into(), Action::SetValue(String::from("abc")));
    assert_eq!(ui.get(secret).unwrap().text(), "abc");
    assert_eq!(ui.describe().into_iter().find(|i| i.id == secret).unwrap().role, Role::TextField);
}

/// How tall a line of this text is on its own.
fn line_of(text: &str) -> u32 {
    let mut ui = open("en");
    let root = ui.root();
    ui.add(root, Label::plain(text));
    ui.frame().unwrap();
    ui.describe().into_iter().find(|i| i.role == Role::Label).unwrap().rect.h
}

#[test]
fn a_limit_of_lines_is_that_many_lines_of_the_text_it_holds() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::lines(2, 3));
    let height = |ui: &mut Ui<Headless>| ui.describe().into_iter().find(|i| i.role == Role::TextField).unwrap().rect;
    let empty = height(&mut ui).h;
    // The first letter of a taller script moves nothing.
    ui.update(id, |f, cx| f.set_text(cx, "م"));
    ui.frame().unwrap();
    assert_eq!(height(&mut ui).h, empty);

    let latin = line_of("Mg");
    ui.update(id, |f, cx| f.set_text(cx, "one\ntwo\nthree\nfour\nfive\nsix"));
    ui.frame().unwrap();
    let rect = height(&mut ui);
    assert!(rect.h >= latin * 3 && rect.h < latin * 4, "{} for lines of {latin}", rect.h);
    // The caret's line shows whole.
    let caret = ui.backend().text_states.last().unwrap().caret_rect;
    assert!(caret.y >= rect.y && caret.y + caret.h as i32 <= rect.y + rect.h as i32, "{caret:?} in {rect:?}");

    // A taller script gets the same number of its own lines.
    let tall = line_of("مرحبا");
    ui.update(id, |f, cx| f.set_text(cx, "مرحبا\nمرحبا\nمرحبا\nمرحبا\nمرحبا"));
    ui.frame().unwrap();
    assert!(height(&mut ui).h >= tall * 3, "{} for lines of {tall}", height(&mut ui).h);
}

#[test]
fn shift_enter_on_one_line_is_left_to_the_program() {
    let mut ui = open("en");
    let id = field(&mut ui, TextArea::field().submit_on_enter());
    ui.focus(id);
    ui.input(oscar_ui::Input::press(Key::Enter, oscar_ui::Mods(oscar_ui::Mods::SHIFT)));
    let heard = drain(&mut ui);
    assert!(heard.contains(&Event::UnhandledKey { key: Key::Enter, mods: oscar_ui::Mods(oscar_ui::Mods::SHIFT) }), "{heard:?}");
    assert!(!heard.iter().any(|event| matches!(event, Event::Submitted(_))), "{heard:?}");
    assert_eq!(ui.get(id).unwrap().text(), "");
}

#[test]
fn narrow_damage_matches_full_redraw_for_unicode_selection_wrapping_and_preedit() {
    use oscar_intl::Intl;
    use oscar_ui::{Input, Preedit, UiOptions};
    for scale in [1, 2] {
        for locale in ["en", "ar"] {
            let mut ui = Ui::open(Headless::default(), UiOptions {
                width: 360, height: 240, scale, text: harness::text(), intl: Intl::new(&[locale]),
            }).unwrap();
            let id = field(&mut ui, TextArea::document());
            ui.set_flex(id, 1);
            ui.update(id, |a, cx| a.set_text(cx, "a e\u{301} אבג مرحبا"));
            ui.frame().unwrap();
            let check = |ui: &mut Ui<Headless>| {
                drain(ui);
                let partial = ui.backend().pixels.clone();
                ui.update(id, |_, _| {});
                ui.frame().unwrap();
                assert_eq!(partial, ui.backend().pixels, "scale {scale}, locale {locale}");
            };
            for text in ["x", "\u{301}", " more words to wrap across a line", "\nnext line"] {
                ui.type_text(text);
                check(&mut ui);
            }
            for key in [Key::Backspace, Key::Home, Key::Delete] {
                ui.input(Input::press(key, Mods::default()));
                check(&mut ui);
            }
            ui.input(Input::press(Key::Home, Mods(Mods::SHIFT)));
            check(&mut ui);
            ui.type_text("replacement");
            check(&mut ui);
            ui.preedit(&Preedit { utf8: "e\u{301}".into(), cursor: Some(3), segments: Vec::new() });
            check(&mut ui);
            ui.type_text("é");
            check(&mut ui);
            ui.backend_mut().pending.push_back(BackendEvent::Resize { width: 240, height: 120 });
            check(&mut ui);
            ui.type_text(&"a long line ".repeat(100));
            check(&mut ui);
            ui.input(Input::press(Key::Home, Mods(Mods::CTRL)));
            check(&mut ui);
        }
    }
}
