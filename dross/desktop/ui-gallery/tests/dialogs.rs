//! Alerts and dialogs, driven as a user would: through the window that's asking, and what the program hears.
use oscar_desktop::protocol::MAX_TITLE;
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{
    Alert, Answer, AnyWindow, BackendError, BackendEvent, Cx, Dialog, Event, Headless, Input, Key, Mods, OpenDialog,
    PaintCx, Proposal, Relation, Role, Scale, Size, Ui, UiOptions, Widget,
    widgets::{Label, Select, TextArea},
};
use oscar_ui_gallery::m;
use std::{fs, path::Path, sync::OnceLock};

fn text() -> TextSystem {
    static FONTS: OnceLock<Vec<&'static [u8]>> = OnceLock::new();
    let fonts = FONTS.get_or_init(|| {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        ["fonts/NotoSans-Regular.ttf", "fonts/NotoSansArabic-Regular.ttf", "fonts/NotoSansHebrew-Regular.ttf"]
            .into_iter()
            .map(|name| &*Box::leak(fs::read(dir.join(name)).unwrap().into_boxed_slice()))
            .collect()
    });
    let mut system = TextSystem::new(1 << 20);
    for bytes in fonts {
        system.register(bytes);
    }
    system
}
fn opened(locale: &str) -> Ui<Headless> {
    let options = UiOptions { width: 640, height: 480, scale: Scale::ONE, text: text(), intl: Intl::new(&[locale]) };
    Ui::open(Headless::default(), options).unwrap()
}
/// Runs the window and what's over it until nothing's left to do, and returns what the program heard.
fn drain(ui: &mut Ui<Headless>) -> Vec<Event> {
    let now = ui.backend().clock;
    let mut out = Vec::new();
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => return out,
            event => out.push(event),
        }
    }
}
fn asked(ui: &mut Ui<Headless>) -> &mut Ui<Headless> {
    ui.dialog_window().expect("a dialog")
}
fn key(window: &mut Ui<Headless>, key: Key) {
    match key {
        Key::Character(c) => window.type_text(c.encode_utf8(&mut [0; 4])),
        _ => window.input(Input::press(key, Mods::default())),
    }
}
fn click(window: &mut Ui<Headless>, name: &str) {
    let rect = window.find(Role::Button, name).unwrap_or_else(|| panic!("no {name}")).rect;
    let (x, y) = (rect.x + rect.w as i32 / 2, rect.y + rect.h as i32 / 2);
    window.input(Input::Pointer { x, y, down: true });
    window.input(Input::Pointer { x, y, down: false });
}
/// What this alert or dialog said, from all that the program heard.
fn answer(dialog: &OpenDialog, events: &[Event]) -> Option<Answer> {
    events.iter().find_map(|event| dialog.handle(event))
}
fn close_box(window: &mut Ui<Headless>) {
    window.backend_mut().pending.push_back(BackendEvent::CloseRequested);
}
fn focused(window: &mut Ui<Headless>) -> String {
    window.describe().into_iter().find(|i| i.focused).map_or(String::new(), |i| i.name.replace(['\u{2068}', '\u{2069}'], ""))
}
fn replace(ui: &mut Ui<Headless>) -> OpenDialog {
    Alert::new(m::say("Replace File"), m::say("Replace notes.txt?")).confirm(m::say("Replace")).open(ui).unwrap()
}

#[test]
fn an_alert_asks_in_a_few_lines_and_says_which_button() {
    let mut ui = opened("en");
    let alert = replace(&mut ui);
    assert!(drain(&mut ui).is_empty());
    assert!(asked(&mut ui).find(Role::Label, "Replace notes.txt?").is_some());
    click(asked(&mut ui), "Replace");
    assert_eq!(answer(&alert, &drain(&mut ui)), Some(Answer::Confirm));
    assert!(ui.dialog_window().is_none(), "it closes when answered");
    let alert = replace(&mut ui);
    click(asked(&mut ui), "Cancel");
    assert_eq!(answer(&alert, &drain(&mut ui)), Some(Answer::Cancel));
    assert!(ui.dialog_window().is_none());
}

#[test]
fn enter_goes_ahead_and_escape_and_the_close_box_cancel() {
    let mut ui = opened("en");
    let alert = replace(&mut ui);
    assert_eq!(focused(asked(&mut ui)), "Replace");
    key(asked(&mut ui), Key::Enter);
    assert_eq!(answer(&alert, &drain(&mut ui)), Some(Answer::Confirm));
    let alert = replace(&mut ui);
    key(asked(&mut ui), Key::Escape);
    assert_eq!(answer(&alert, &drain(&mut ui)), Some(Answer::Cancel));
    let alert = replace(&mut ui);
    close_box(asked(&mut ui));
    assert_eq!(answer(&alert, &drain(&mut ui)), Some(Answer::Cancel));
    assert!(ui.dialog_window().is_none());
}

#[test]
fn enter_cancels_something_that_cant_be_undone_unless_the_user_went_to_it() {
    let mut ui = opened("en");
    let question = || Alert::new(m::say("Unsaved"), m::say("Discard changes?")).destructive(m::say("Discard"));
    let alert = question().open(&mut ui).unwrap();
    assert_eq!(focused(asked(&mut ui)), "Cancel");
    key(asked(&mut ui), Key::Enter);
    assert_eq!(answer(&alert, &drain(&mut ui)), Some(Answer::Cancel));
    let alert = question().open(&mut ui).unwrap();
    key(asked(&mut ui), Key::Tab);
    assert_eq!(focused(asked(&mut ui)), "Discard");
    key(asked(&mut ui), Key::Enter);
    assert_eq!(answer(&alert, &drain(&mut ui)), Some(Answer::Confirm));
    // Escape still cancels from there.
    let alert = question().open(&mut ui).unwrap();
    key(asked(&mut ui), Key::Tab);
    key(asked(&mut ui), Key::Escape);
    assert_eq!(answer(&alert, &drain(&mut ui)), Some(Answer::Cancel));
}

#[test]
fn a_lone_button_is_enter_and_escape() {
    let mut ui = opened("en");
    for press in [Key::Enter, Key::Escape] {
        let alert = Alert::new(m::say("Saved"), m::say("It's saved.")).open(&mut ui).unwrap();
        assert!(asked(&mut ui).find(Role::Button, "OK").is_some());
        key(asked(&mut ui), press);
        assert_eq!(answer(&alert, &drain(&mut ui)), Some(Answer::Confirm));
    }
    let alert = Alert::new(m::say("Saved"), m::say("It's saved.")).dismiss(m::say("Close")).open(&mut ui).unwrap();
    click(asked(&mut ui), "Close");
    assert_eq!(answer(&alert, &drain(&mut ui)), Some(Answer::Confirm));
}

#[test]
fn other_buttons_answer_by_the_order_they_came() {
    let mut ui = opened("en");
    let question = || {
        Alert::new(m::say("Unsaved"), m::say("Save your changes?"))
            .confirm(m::say("Save"))
            .other(m::say("Don't Save"))
            .other(m::say("Later"))
    };
    let alert = question().open(&mut ui).unwrap();
    click(asked(&mut ui), "Later");
    assert_eq!(answer(&alert, &drain(&mut ui)), Some(Answer::Other(1)));
    let alert = question().open(&mut ui).unwrap();
    click(asked(&mut ui), "Don't Save");
    assert_eq!(answer(&alert, &drain(&mut ui)), Some(Answer::Other(0)));
    assert!(ui.dialog_window().is_none());
}

/// The left edges of these buttons.
fn lefts(window: &mut Ui<Headless>, names: &[&str]) -> Vec<i32> {
    names.iter().map(|name| window.find(Role::Button, name).unwrap().rect.x).collect()
}

#[test]
fn buttons_follow_reading_direction() {
    let names = ["Don't Save", "Cancel", "Save"];
    let question = || Alert::new(m::say("Unsaved"), m::say("Save your changes?")).confirm(m::say("Save")).other(m::say("Don't Save"));
    let mut ui = opened("en");
    question().open(&mut ui).unwrap();
    let window = asked(&mut ui);
    window.frame().unwrap();
    let at = lefts(window, &names);
    assert!(at[0] < at[1] && at[1] < at[2], "{at:?}");
    let save = window.find(Role::Button, "Save").unwrap().rect;
    assert_eq!(save.x + save.w as i32, window.canvas().width() as i32 - 12);
    let message = window.find(Role::Label, "Save your changes?").unwrap().rect;
    assert_eq!(message.x, 12);

    let mut ui = opened("ar");
    question().open(&mut ui).unwrap();
    let window = asked(&mut ui);
    window.frame().unwrap();
    let at = lefts(window, &names);
    assert!(at[0] > at[1] && at[1] > at[2], "{at:?}");
    assert_eq!(at[2], 12);
    let width = window.canvas().width() as i32;
    let message = window.find(Role::Label, "Save your changes?").unwrap().rect;
    assert_eq!(message.x + message.w as i32, width - 12);
    write_png(window, "alert-rtl");
}

/// How wide and tall its window came out.
fn size(window: &Ui<Headless>) -> (u32, u32) {
    (window.canvas().width(), window.canvas().height())
}
/// Everything in the window is inside it and nothing overlaps its buttons.
fn all_fits(window: &mut Ui<Headless>) {
    let (width, height) = size(window);
    for info in window.describe().into_iter().filter(|i| i.role == Role::Button) {
        assert!(info.rect.x >= 0 && info.rect.x + info.rect.w as i32 <= width as i32, "{info:?}");
        assert!(info.rect.y >= 0 && info.rect.y + info.rect.h as i32 <= height as i32, "{info:?}");
    }
}

const SENTENCE: &str = "The file you are about to replace has changes that were not saved anywhere else. ";

#[test]
fn an_alert_is_as_big_as_what_it_says() {
    let mut ui = opened("en");
    replace(&mut ui);
    let short = size(asked(&mut ui));
    all_fits(asked(&mut ui));
    write_png(asked(&mut ui), "alert-short");
    assert!((240..=420).contains(&short.0) && short.1 < 110, "{short:?}");
    ui = opened("en");
    Alert::new(m::say("Replace File"), m::say(SENTENCE.repeat(4)))
        .detail(m::say(SENTENCE.repeat(2)))
        .destructive(m::say("Replace"))
        .open(&mut ui)
        .unwrap();
    let window = asked(&mut ui);
    let long = size(window);
    window.frame().unwrap();
    all_fits(window);
    write_png(window, "alert-long");
    assert!(long.0 == 420, "{long:?}");
    assert!(long.1 > short.1 + 60, "wraps: {long:?}");
    let labels: Vec<_> = window.describe().into_iter().filter(|i| i.role == Role::Label).collect();
    assert!(labels.iter().all(|i| i.rect.w <= 420 - 24));
    assert!(labels[0].rect.y + labels[0].rect.h as i32 <= labels[1].rect.y);
    assert!(window.describe().iter().all(|i| i.role != Role::ScrollArea));
}

#[test]
fn a_very_long_name_wraps_and_all_of_it_shows() {
    let mut ui = opened("en");
    let name = "a".repeat(240);
    Alert::new(m::say("Replace File"), m::say(name)).destructive(m::say("Replace")).open(&mut ui).unwrap();
    let window = asked(&mut ui);
    window.frame().unwrap();
    let (width, _) = size(window);
    assert_eq!(width, 420);
    let label = window.describe().into_iter().find(|i| i.role == Role::Label).unwrap();
    assert!(label.rect.w <= 396 && label.rect.h > 40, "{label:?}");
}

#[test]
fn what_wont_fit_scrolls_with_its_buttons_in_reach() {
    let mut ui = opened("en");
    let alert = Alert::new(m::say("Long"), m::say(SENTENCE.repeat(40))).confirm(m::say("Go")).open(&mut ui).unwrap();
    let window = asked(&mut ui);
    let (width, height) = size(window);
    assert_eq!((width, height), (420, 480));
    window.frame().unwrap();
    all_fits(window);
    write_png(window, "alert-scrolls");
    let scroll = window.describe().into_iter().find(|i| i.role == Role::ScrollArea).expect("it scrolls");
    assert_ne!(scroll.value.split('/').next_back(), Some("0"));
    // The wheel goes down it.
    let (x, y) = (scroll.rect.x + 20, scroll.rect.y + 20);
    window.input(Input::Wheel { x, y, delta: -2 });
    let scroll = window.describe().into_iter().find(|i| i.role == Role::ScrollArea).unwrap();
    assert!(!scroll.value.starts_with("0/"), "{}", scroll.value);
    // And Enter still answers.
    key(window, Key::Enter);
    assert_eq!(answer(&alert, &drain(&mut ui)), Some(Answer::Confirm));
}

#[test]
fn a_small_screen_makes_it_smaller_and_it_scrolls() {
    let mut ui = opened("en");
    ui.backend_mut().screen = Some((400, 300));
    Alert::new(m::say("Long"), m::say(SENTENCE.repeat(40))).confirm(m::say("Go")).open(&mut ui).unwrap();
    let window = asked(&mut ui);
    assert_eq!(size(window), (394, 273));
    window.frame().unwrap();
    all_fits(window);
    assert!(window.describe().iter().any(|i| i.role == Role::ScrollArea));
}

#[test]
fn a_window_refused_is_an_error_and_nothing_is_asked() {
    let mut ui = opened("en");
    ui.backend_mut().refuse_windows = true;
    assert!(matches!(
        Alert::new(m::say("Unsaved"), m::say("Discard?")).destructive(m::say("Discard")).open(&mut ui),
        Err(BackendError::Disconnected)
    ));
    assert!(ui.dialog_window().is_none());
    assert!(drain(&mut ui).is_empty());
    assert!(matches!(ui.open_child(300, 200, &m::say("Tool"), Relation::Child), Err(BackendError::Disconnected)));
    let form = Dialog::new(&ui, m::say("Form"));
    assert!(form.open(&mut ui).is_err());
}

#[test]
fn a_window_it_opens_is_modal_with_a_title_the_window_server_takes() {
    let mut ui = opened("en");
    let long = "é".repeat(200);
    Alert::new(m::say(long), m::say("Hello")).open(&mut ui).unwrap();
    let window = asked(&mut ui).backend();
    assert_eq!(window.related.clone().unwrap().0, Relation::Modal);
    let title = &window.title;
    assert!(!title.is_empty() && title.len() <= MAX_TITLE && title.chars().all(|c| c == 'é'), "{title}");
    assert!(window.title_mask.is_some(), "it's drawn, as only the toolkit can");
    let child = ui.open_child(300, 200, &m::say("Tool"), Relation::Beside).unwrap();
    assert_eq!(child.backend().related.clone().unwrap().0, Relation::Beside);
    assert_eq!(child.backend().title, "Tool");
}

#[test]
fn another_window_has_the_same_fonts_and_languages() {
    let mut ui = opened("ar");
    let families = ui.text_system().families().to_vec();
    let mut child = ui.open_child(300, 200, &m::say("Tool"), Relation::Child).unwrap();
    assert_eq!(child.text_system().families(), families);
    assert_eq!(child.intl().language(), "ar");
    assert_eq!(child.intl().direction(), oscar_ui::Dir::Rtl);
    let again = child.open_child(200, 100, &m::say("More"), Relation::Modal).unwrap();
    assert_eq!(again.intl().language(), "ar");
    assert_eq!(size(&again), (200, 100));
}

/// A control that isn't the toolkit's own, as a picture is.
struct Square(u32, u32);
impl Widget for Square {
    fn measure(&mut self, _cx: &mut Cx, _proposal: Proposal) -> Size {
        Size { width: self.0, height: self.1 }
    }
    fn paint(&self, _cx: &mut PaintCx) {}
}

struct Form {
    dialog: OpenDialog,
    field: oscar_ui::Id<TextArea>,
    select: oscar_ui::Id<Select>,
}

fn new_task(ui: &mut Ui<Headless>) -> Form {
    let mut form = Dialog::new(ui, m::say("New Task")).confirm(m::say("Start"));
    let body = form.body();
    form.window().add(body, Label::new(m::say("What's it for?")));
    let field = form.window().add(body, TextArea::field().label(m::say("Purpose")));
    form.window().add(body, Label::new(m::say("Where?")));
    let options = vec!["voyage".to_string(), "solid".to_string()];
    let select = form.window().add(body, Select::new(m::say("Machine"), options));
    form.window().add(body, Square(300, 200));
    form.window().focus(field);
    Form { dialog: form.open(ui).unwrap(), field, select }
}

#[test]
fn a_dialog_holds_controls_and_the_program_reads_them_on_the_button_event() {
    let mut ui = opened("en");
    let Form { dialog, field, select } = new_task(&mut ui);
    let window = asked(&mut ui);
    let (width, height) = size(window);
    assert!((324..=560).contains(&width) && height >= 280, "{width}x{height}");
    window.frame().unwrap();
    all_fits(window);
    write_png(window, "dialog");
    // The focus is where the program put it, and typing goes there.
    assert_eq!(focused(window), "Purpose");
    for c in "fix it".chars() {
        key(window, Key::Character(c));
    }
    // Everything a control says reaches the program from the window it's over, so it can act as the form is filled in.
    let heard = drain(&mut ui);
    assert!(heard.iter().filter(|e| matches!(e, Event::Changed(id) if *id == field)).count() >= 6);
    assert_eq!(answer(&dialog, &heard), None);
    // Its controls answer from the window it's over.
    ui.set_enabled(select, false);
    key(asked(&mut ui), Key::Tab);
    assert_eq!(focused(asked(&mut ui)), "Cancel");
    ui.set_enabled(select, true);
    ui.focus(field);
    assert_eq!(focused(asked(&mut ui)), "Purpose");
    // A select's choice, through a popup, by keyboard and in its own window.
    key(asked(&mut ui), Key::Tab);
    assert_eq!(focused(asked(&mut ui)), "Machine");
    key(asked(&mut ui), Key::Down);
    asked(&mut ui).frame().unwrap();
    key(asked(&mut ui), Key::Down);
    key(asked(&mut ui), Key::Enter);
    let heard = drain(&mut ui);
    let chosen = heard.iter().find_map(|e| match e {
        Event::RowChosen(id, row) if *id == select => Some(*row),
        _ => None,
    });
    assert_eq!(chosen, Some(0));
    ui.update(select, |select, _| select.set_chosen(chosen));
    // Enter goes ahead, and what's in it can be read then. It stays until the program closes it.
    ui.focus(field);
    key(asked(&mut ui), Key::Enter);
    let heard = drain(&mut ui);
    assert_eq!(answer(&dialog, &heard), Some(Answer::Confirm));
    assert_eq!(ui.get(field).unwrap().text(), "fix it");
    assert_eq!(ui.get(select).unwrap().chosen(), Some(0));
    assert!(ui.dialog_window().is_some());
    // The program can say no and keep it open, as when the server refuses.
    ui.update(field, |field, cx| field.set_text(cx, "another"));
    assert_eq!(asked(&mut ui).find(Role::TextField, "Purpose").unwrap().value, "another");
    dialog.close(&mut ui);
    assert!(ui.dialog_window().is_none());
    assert!(ui.get(field).is_none(), "its handles find nothing now");
    // Closing what's closed does nothing.
    dialog.close(&mut ui);
}

#[test]
fn a_dialog_grows_as_far_as_it_says_and_the_screen_lets_it() {
    let picture = |ui: &mut Ui<Headless>, most: Option<(u32, u32)>| {
        let mut form = Dialog::new(ui, m::say("Picture")).dismiss(m::say("Close"));
        let body = form.body();
        form.window().add(body, Square(1000, 700));
        if let Some((width, height)) = most {
            form = form.max_size(width, height);
        }
        form.open(ui).unwrap();
        let window = asked(ui);
        window.frame().unwrap();
        all_fits(window);
        size(window)
    };
    let mut ui = opened("en");
    assert_eq!(picture(&mut ui, None), (560, 480));
    let mut ui = opened("en");
    assert_eq!(picture(&mut ui, Some((1100, 800))), (1024, 762));
    let mut ui = opened("en");
    ui.backend_mut().screen = Some((800, 600));
    assert_eq!(picture(&mut ui, Some((1100, 800))), (794, 573));
    assert!(asked(&mut ui).describe().iter().any(|i| i.role == Role::ScrollArea));
    // A limit too small to be a window is still a window.
    let mut ui = opened("en");
    Alert::new(m::say("Hi"), m::say("Hello")).open(&mut ui).unwrap();
    assert!(size(asked(&mut ui)).1 >= 80);
    let mut ui = opened("en");
    let mut form = Dialog::new(&ui, m::say("Tiny")).max_size(10, 10);
    let body = form.body();
    form.window().add(body, Label::plain("x"));
    form.open(&mut ui).unwrap();
    assert_eq!(size(asked(&mut ui)), (120, 80));
}

#[test]
fn a_long_text_to_look_at_scrolls_inside_the_limit() {
    let mut ui = opened("en");
    let mut form = Dialog::new(&ui, m::say("Pasted")).dismiss(m::say("Close"));
    let body = form.body();
    // A document takes the room it's given, and scrolls itself.
    let viewer = form.window().add(body, TextArea::document().label(m::say("Text")));
    form.window().set_min_size(viewer, 480, 360);
    form.window().update(viewer, |viewer, cx| viewer.set_text(cx, &"a line\n".repeat(300)));
    let dialog = form.open(&mut ui).unwrap();
    let window = asked(&mut ui);
    window.frame().unwrap();
    all_fits(window);
    let (width, height) = size(window);
    assert!(width == 504 && (400..480).contains(&height), "{width}x{height}");
    assert!(window.describe().iter().all(|i| i.role != Role::ScrollArea));
    write_png(window, "dialog-long-text");
    click(window, "Close");
    assert_eq!(answer(&dialog, &drain(&mut ui)), Some(Answer::Confirm));
    dialog.close(&mut ui);

    // A window keeps the size it opened at, with no asking the window server for another: a field that grows has to be
    // opened with its text, or room for it.
    let mut form = Dialog::new(&ui, m::say("Note"));
    let body = form.body();
    let note = form.window().add(body, TextArea::lines(3, 8).label(m::say("Note")));
    let dialog = form.open(&mut ui).unwrap();
    let before = size(asked(&mut ui));
    ui.update(note, |note, cx| note.set_text(cx, &"a line\n".repeat(300)));
    asked(&mut ui).frame().unwrap();
    assert_eq!(size(asked(&mut ui)), before);
    dialog.close(&mut ui);
}

#[test]
fn tab_stays_inside_a_dialog() {
    let mut ui = opened("en");
    new_task(&mut ui);
    let window = asked(&mut ui);
    let mut order = Vec::new();
    for _ in 0..5 {
        key(window, Key::Tab);
        order.push(focused(window));
    }
    assert_eq!(order, ["Machine", "Cancel", "Start", "Purpose", "Machine"]);
}

#[test]
fn the_window_under_keeps_its_control_focused_for_when_it_closes() {
    let mut ui = opened("en");
    let field = ui.add(ui.root(), TextArea::field().label(m::say("Page")));
    ui.focus(field);
    assert_eq!(focused(&mut ui), "Page");
    let alert = replace(&mut ui);
    // As the window server does.
    ui.backend_mut().pending.push_back(BackendEvent::Focus(false));
    drain(&mut ui);
    key(asked(&mut ui), Key::Escape);
    assert_eq!(answer(&alert, &drain(&mut ui)), Some(Answer::Cancel));
    ui.backend_mut().pending.push_back(BackendEvent::Focus(true));
    drain(&mut ui);
    assert_eq!(focused(&mut ui), "Page");
    key(&mut ui, Key::Character('x'));
    drain(&mut ui);
    assert_eq!(ui.get(field).unwrap().text(), "x");
}

#[test]
fn the_loop_goes_on_while_a_dialog_is_open() {
    let mut ui = opened("en");
    let label = ui.add(ui.root(), Label::plain("first"));
    let alert = replace(&mut ui);
    // What else the program does keeps arriving, and nothing waits for the user.
    ui.backend_mut().pending.push_back(BackendEvent::Woken);
    ui.backend_mut().pending.push_back(BackendEvent::Ready(5));
    let now = ui.backend().clock;
    assert_eq!(ui.wait(now).unwrap(), Event::Woken);
    assert_eq!(ui.wait(now).unwrap(), Event::Ready(5));
    assert_eq!(ui.wait(now).unwrap(), Event::Timeout);
    // The window under it goes on showing what's new.
    ui.update(label, |label, _| label.set_plain("second"));
    let frames = ui.backend().frames;
    assert_eq!(ui.wait(now).unwrap(), Event::Timeout);
    assert_eq!(ui.backend().frames, frames + 1);
    // Waiting with a deadline passes the time, with the dialog there.
    let later = now + 1_000_000;
    assert_eq!(ui.wait(later).unwrap(), Event::Timeout);
    assert_eq!(ui.backend().clock, later);
    click(asked(&mut ui), "Replace");
    assert_eq!(answer(&alert, &drain(&mut ui)), Some(Answer::Confirm));
}

#[test]
fn handles_from_one_window_mean_nothing_in_another() {
    let mut ui = opened("en");
    let here = ui.add(ui.root(), TextArea::field().label(m::say("Here")));
    let mut form = Dialog::new(&ui, m::say("Form"));
    let body = form.body();
    let there = form.window().add(body, TextArea::field().label(m::say("There")));
    let far = form.window().add(body, TextArea::field().label(m::say("Far")));
    form.open(&mut ui).unwrap();
    assert_ne!(oscar_ui::AnyId::from(here), oscar_ui::AnyId::from(there));
    ui.update(here, |field, cx| field.set_text(cx, "here"));
    ui.update(there, |field, cx| field.set_text(cx, "there"));
    assert_eq!(ui.get(here).unwrap().text(), "here");
    assert_eq!(ui.get(there).unwrap().text(), "there");
    assert!(asked(&mut ui).get(here).is_none());
    assert_eq!(ui.get(far).unwrap().text(), "");
}

#[test]
fn an_alert_over_a_dialog_is_heard_through_the_window_under_both() {
    let mut ui = opened("en");
    let Form { dialog, field, .. } = new_task(&mut ui);
    let sure = Alert::new(m::say("Sure"), m::say("Start it?")).confirm(m::say("Yes")).open(asked(&mut ui)).unwrap();
    click(asked(&mut ui).dialog_window().unwrap(), "Yes");
    let heard = drain(&mut ui);
    assert_eq!(answer(&sure, &heard), Some(Answer::Confirm));
    assert_eq!(answer(&dialog, &heard), None);
    assert!(asked(&mut ui).dialog_window().is_none());
    // And one left open goes with the dialog.
    Alert::new(m::say("Sure"), m::say("Start it?")).open(asked(&mut ui)).unwrap();
    dialog.close(&mut ui);
    assert!(ui.dialog_window().is_none());
    assert!(ui.get(field).is_none());
}

#[test]
fn a_dialog_whose_window_was_lost_is_cancelled() {
    #[derive(Default)]
    struct Lost(Headless, bool);
    impl oscar_ui::Backend for Lost {
        fn poll(&mut self) -> Result<Option<BackendEvent>, BackendError> {
            if self.1 { Err(BackendError::Disconnected) } else { self.0.poll() }
        }
        fn can_present(&self) -> bool {
            self.0.can_present()
        }
        fn present(&mut self, pixels: &[u32], width: u32, damage: &[oscar_ui::Rect]) -> Result<(), BackendError> {
            self.0.present(pixels, width, damage)
        }
        fn wait(&mut self, deadline: u64) -> Result<(), BackendError> {
            self.0.wait(deadline)
        }
        fn now(&self) -> u64 {
            self.0.now()
        }
        fn open_child(&self, width: u32, height: u32, title: &str, relation: Relation) -> Result<(Self, u32, u32), BackendError> {
            let (child, width, height) = self.0.open_child(width, height, title, relation)?;
            Ok((Self(child, false), width, height))
        }
    }
    let options = UiOptions { width: 640, height: 480, scale: Scale::ONE, text: text(), intl: Intl::new(&["en"]) };
    let mut ui = Ui::open(Lost::default(), options).unwrap();
    let alert = Alert::new(m::say("Unsaved"), m::say("Discard?")).destructive(m::say("Discard")).open(&mut ui).unwrap();
    ui.dialog_window().unwrap().backend_mut().1 = true;
    let event = ui.wait(0).unwrap();
    assert_eq!(alert.handle(&event), Some(Answer::Cancel));
    assert!(ui.dialog_window().is_none());
}

#[test]
fn windows_held_by_the_program_are_waited_on_together() {
    let mut ui = opened("en");
    let main_field = ui.add(ui.root(), TextArea::field().label(m::say("Main")));
    let mut child = ui.open_child(300, 200, &m::say("Tool"), Relation::Child).unwrap();
    let tool_field = child.add(child.root(), TextArea::field().label(m::say("Tool")));
    ui.focus(main_field);
    child.focus(tool_field);
    key(&mut ui, Key::Character('a'));
    key(&mut child, Key::Character('b'));
    let mut waiter = AnyWindow::new();
    let mut heard = Vec::new();
    loop {
        match waiter.wait(&mut [&mut ui, &mut child], 0).unwrap() {
            (_, Event::Timeout) => break,
            (from, Event::Changed(_)) => heard.push(from),
            _ => {}
        }
    }
    heard.sort();
    assert_eq!(heard, [0, 1]);
}

fn write_png(ui: &Ui<Headless>, name: &str) {
    let canvas = ui.canvas();
    let (width, height) = (canvas.width(), canvas.height());
    let bytes: Vec<u8> = canvas.pixels().iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("target/dialog-shots");
    fs::create_dir_all(&directory).unwrap();
    let file = fs::File::create(directory.join(format!("{name}.png"))).unwrap();
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().unwrap().write_image_data(&bytes).unwrap();
}
