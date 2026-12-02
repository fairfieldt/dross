use oscar_intl::Intl;
use oscar_notepad::{Failure, Notepad, Request, m};
use oscar_text::TextSystem;
use oscar_ui::{BackendEvent, Event, Headless, Input, Key, Mods, Role, Scale, Ui, UiOptions};
use std::{fs, path::Path};

fn text() -> TextSystem {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut system = TextSystem::new(1 << 20);
    system.register(Box::leak(
        fs::read(dir.join("fonts/NotoSans-Regular.ttf"))
            .unwrap()
            .into_boxed_slice(),
    ));
    system
}
fn opened() -> (Ui<Headless>, Notepad) {
    let options = UiOptions {
        width: 640,
        height: 480,
        scale: Scale::ONE,
        text: text(),
        intl: Intl::new(&["en"]),
    };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let app = Notepad::build(&mut ui);
    ui.frame().unwrap();
    (ui, app)
}
fn settle(ui: &mut Ui<Headless>, app: &mut Notepad) {
    let now = ui.backend().clock;
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => return,
            event => {
                app.handle(ui, event);
            }
        }
    }
}
/// Clicks a button of the alert that's open.
fn answer(ui: &mut Ui<Headless>, app: &mut Notepad, name: &str) {
    let alert = ui.dialog_window().expect("an alert");
    let rect = alert.find(Role::Button, name).unwrap().rect;
    let (x, y) = (rect.x + 4, rect.y + 4);
    alert.input(Input::Pointer { x, y, down: true });
    alert.input(Input::Pointer { x, y, down: false });
    settle(ui, app);
}
fn typed(ui: &mut Ui<Headless>, text: &str) {
    ui.type_text(text);
}
fn ctrl(ui: &mut Ui<Headless>, c: char) {
    ui.input(Input::press(Key::Character(c), Mods(Mods::CTRL)));
}
fn document(ui: &mut Ui<Headless>) -> String {
    ui.find(Role::TextField, "Document").unwrap().value
}
fn visible(ui: &mut Ui<Headless>, role: Role, name: &str) -> bool {
    ui.find(role, name).is_some_and(|i| i.rect.w != 0)
}
fn title(ui: &Ui<Headless>, app: &Notepad) -> String {
    ui.intl()
        .format(&app.title())
        .chars()
        .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
        .collect()
}

#[test]
fn starts_empty_with_focus_in_the_document() {
    let (mut ui, mut app) = opened();
    typed(&mut ui, "hello");
    settle(&mut ui, &mut app);
    assert_eq!(document(&mut ui), "hello");
    assert!(app.is_changed());
    assert_eq!(title(&ui, &app), "*Untitled - Notepad");
}

#[test]
fn undoing_back_to_the_saved_text_clears_the_changed_mark() {
    let (mut ui, mut app) = opened();
    typed(&mut ui, "hello");
    settle(&mut ui, &mut app);
    ctrl(&mut ui, 'z');
    settle(&mut ui, &mut app);
    assert!(!app.is_changed());
}

#[test]
fn saving_a_new_document_asks_for_a_path() {
    let (mut ui, mut app) = opened();
    typed(&mut ui, "words");
    ctrl(&mut ui, 's');
    settle(&mut ui, &mut app);
    assert!(app.take_requests().is_empty());
    assert!(visible(&mut ui, Role::TextField, "File path"));
    assert_eq!(
        ui.find(Role::TextField, "File path").unwrap().value,
        ""
    );
    typed(&mut ui, "note.txt");
    ui.input(Input::press(Key::Enter, Mods::default()));
    settle(&mut ui, &mut app);
    assert_eq!(
        app.take_requests(),
        [Request::Save("note.txt".into(), "words".into())]
    );
    app.saved(&mut ui, "note.txt", "words");
    settle(&mut ui, &mut app);
    assert!(!app.is_changed());
    assert_eq!(title(&ui, &app), "note.txt - Notepad");
    assert!(ui.find(Role::Label, "Saved note.txt").is_some());
    // Saving again goes straight to the same file.
    typed(&mut ui, "!");
    ctrl(&mut ui, 's');
    settle(&mut ui, &mut app);
    assert_eq!(
        app.take_requests(),
        [Request::Save("note.txt".into(), "words!".into())]
    );
}

#[test]
fn opening_replaces_the_document() {
    let (mut ui, mut app) = opened();
    ctrl(&mut ui, 'o');
    settle(&mut ui, &mut app);
    typed(&mut ui, "a.txt");
    let ok = ui.find(Role::Button, "OK").unwrap().id;
    ui.invoke(ok, oscar_ui::Action::Activate);
    settle(&mut ui, &mut app);
    assert_eq!(app.take_requests(), [Request::Open("a.txt".into())]);
    app.opened(&mut ui, "a.txt", "contents\nhere");
    settle(&mut ui, &mut app);
    assert_eq!(document(&mut ui), "contents\nhere");
    assert_eq!(app.path(), Some("a.txt"));
    assert!(!app.is_changed());
    // Typing goes to the document.
    typed(&mut ui, "x");
    settle(&mut ui, &mut app);
    assert!(document(&mut ui).ends_with("herex"));
}

#[test]
fn failures_say_what_happened_and_keep_the_document() {
    let (mut ui, mut app) = opened();
    typed(&mut ui, "keep me");
    settle(&mut ui, &mut app);
    app.open_failed(&mut ui, "/x", &Failure::NotText);
    ui.frame().unwrap();
    assert!(
        ui.find(Role::Label, "Can't open /x: not a text file")
            .is_some()
    );
    app.save_failed(
        &mut ui,
        "/y",
        &Failure::Other("read-only file system".into()),
    );
    ui.frame().unwrap();
    assert!(
        ui.find(Role::Label, "Can't save /y: read-only file system")
            .is_some()
    );
    assert_eq!(document(&mut ui), "keep me");
    assert!(app.is_changed());
}

#[test]
fn unsaved_changes_are_guarded() {
    let (mut ui, mut app) = opened();
    typed(&mut ui, "precious");
    ctrl(&mut ui, 'n');
    settle(&mut ui, &mut app);
    assert_eq!(document(&mut ui), "precious", "not yet");
    let alert = ui.dialog_window().expect("an alert");
    assert!(alert.find(Role::Label, "Discard unsaved changes?").is_some());
    assert_eq!(alert.backend().related.as_ref().unwrap().0, oscar_ui::Relation::Modal);
    // Asking again, as a quick second press does, doesn't ask twice.
    ctrl(&mut ui, 'n');
    settle(&mut ui, &mut app);
    // Cancel keeps it and returns to the document.
    answer(&mut ui, &mut app, "Cancel");
    assert!(ui.dialog_window().is_none());
    assert_eq!(document(&mut ui), "precious");
    typed(&mut ui, "!");
    settle(&mut ui, &mut app);
    assert_eq!(document(&mut ui), "precious!");
    // Enter means Cancel, so that a stray press loses nothing.
    ctrl(&mut ui, 'n');
    settle(&mut ui, &mut app);
    ui.dialog_window().unwrap().input(Input::press(Key::Enter, Mods::default()));
    settle(&mut ui, &mut app);
    assert!(ui.dialog_window().is_none());
    assert_eq!(document(&mut ui), "precious!");
    // Escape too.
    ctrl(&mut ui, 'n');
    settle(&mut ui, &mut app);
    ui.dialog_window().unwrap().input(Input::press(Key::Escape, Mods::default()));
    settle(&mut ui, &mut app);
    assert_eq!(document(&mut ui), "precious!");
    // Discard goes ahead.
    ctrl(&mut ui, 'n');
    settle(&mut ui, &mut app);
    answer(&mut ui, &mut app, "Discard");
    assert_eq!(document(&mut ui), "");
    assert!(!app.is_changed());
}

#[test]
fn opening_over_unsaved_changes_asks_first_then_asks_for_the_path() {
    let (mut ui, mut app) = opened();
    typed(&mut ui, "precious");
    ctrl(&mut ui, 'o');
    settle(&mut ui, &mut app);
    assert!(!visible(&mut ui, Role::TextField, "File path"));
    answer(&mut ui, &mut app, "Discard");
    assert!(visible(&mut ui, Role::TextField, "File path"));
}

#[test]
fn with_no_room_to_ask_nothing_is_lost() {
    let (mut ui, mut app) = opened();
    typed(&mut ui, "precious");
    settle(&mut ui, &mut app);
    ui.backend_mut().refuse_windows = true;
    ctrl(&mut ui, 'n');
    settle(&mut ui, &mut app);
    assert_eq!(document(&mut ui), "precious");
    assert!(ui.find(Role::Label, "No room for another window.").is_some());
    ui.backend_mut().pending.push_back(BackendEvent::CloseRequested);
    settle(&mut ui, &mut app);
    assert!(!app.closed);
}

#[test]
fn closing_with_unsaved_changes_asks_and_without_them_closes() {
    let (mut ui, mut app) = opened();
    typed(&mut ui, "x");
    settle(&mut ui, &mut app);
    ui.backend_mut()
        .pending
        .push_back(BackendEvent::CloseRequested);
    settle(&mut ui, &mut app);
    assert!(!app.closed);
    // The alert's own close box keeps it open.
    ui.dialog_window().unwrap().backend_mut().pending.push_back(BackendEvent::CloseRequested);
    settle(&mut ui, &mut app);
    assert!(!app.closed);
    assert!(ui.dialog_window().is_none());
    ui.backend_mut()
        .pending
        .push_back(BackendEvent::CloseRequested);
    settle(&mut ui, &mut app);
    answer(&mut ui, &mut app, "Discard");
    assert!(app.closed);
    let (mut ui, mut app) = opened();
    ui.backend_mut()
        .pending
        .push_back(BackendEvent::CloseRequested);
    settle(&mut ui, &mut app);
    assert!(app.closed);
}

#[test]
fn menu_items_work_like_their_shortcuts() {
    let (mut ui, mut app) = opened();
    let rect = ui
        .describe()
        .into_iter()
        .find(|i| i.role == Role::MenuBar)
        .unwrap()
        .rect;
    let y = rect.y + 8;
    // Edit is the second title; open it, then Select All at the bottom and Cut.
    let click = |ui: &mut Ui<Headless>, x: i32, y: i32| {
        ui.input(Input::Pointer { x, y, down: false });
        ui.input(Input::Pointer { x, y, down: true });
        ui.input(Input::Pointer { x, y, down: false });
    };
    typed(&mut ui, "cut me");
    settle(&mut ui, &mut app);
    click(&mut ui, 50, y);
    ui.frame().unwrap();
    let popup = ui
        .describe()
        .into_iter()
        .find(|i| i.role == Role::Menu)
        .expect("Edit menu");
    assert!(popup.items.iter().any(|i| i.name == "Select All"), "{:?}", popup.items);
    click(
        &mut ui,
        popup.rect.x + 8,
        popup.rect.y + popup.rect.h as i32 - 8,
    );
    settle(&mut ui, &mut app);
    ctrl(&mut ui, 'x');
    settle(&mut ui, &mut app);
    assert_eq!(document(&mut ui), "");
    assert_eq!(ui.clipboard(), "cut me");
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn messages_exist() {
    let intl = Intl::new(&["en"]);
    assert_eq!(intl.format(&m::title()), "Untitled - Notepad");
}

/// The Edit menu's Undo line, read by opening the menu.
fn undo_line(ui: &mut Ui<Headless>) -> oscar_ui::Item {
    let bar = ui.describe().into_iter().find(|i| i.role == Role::MenuBar).unwrap();
    let edit = bar.items.iter().find(|i| i.name == "Edit").unwrap().rect;
    let (x, y) = (edit.x + 8, edit.y + 8);
    ui.input(Input::Pointer { x, y, down: true });
    ui.input(Input::Pointer { x, y, down: false });
    ui.frame().unwrap();
    let menu = ui.describe().into_iter().find(|i| i.role == Role::Menu).expect("Edit menu");
    ui.input(Input::press(Key::Escape, Mods::default()));
    menu.items.iter().find(|i| i.name == "Undo").cloned().unwrap()
}

#[test]
fn undo_is_offered_only_when_theres_something_to_undo() {
    let (mut ui, mut app) = opened();
    assert!(!undo_line(&mut ui).enabled);
    typed(&mut ui, "words");
    settle(&mut ui, &mut app);
    assert!(undo_line(&mut ui).enabled);
    ctrl(&mut ui, 'z');
    settle(&mut ui, &mut app);
    assert_eq!(document(&mut ui), "");
    assert!(!undo_line(&mut ui).enabled);
    typed(&mut ui, "more");
    settle(&mut ui, &mut app);
    assert!(undo_line(&mut ui).enabled);
    // A file just opened has no history.
    app.opened(&mut ui, "a.txt", "text");
    settle(&mut ui, &mut app);
    assert!(!undo_line(&mut ui).enabled);
}

#[path = "../src/acceptance.rs"]
mod acceptance;

#[test]
fn acceptance_drives_prompts_and_reopens_in_a_fresh_app() {
    let mut disk = std::collections::BTreeMap::new();
    for cycle in 0..8 {
        let path = format!("notepadcheck-model/cycle-{cycle}.txt");
        let text = format!("unique model cycle {cycle}\nreadback\n");
        let mut io = |request| match request {
            Request::Save(path, text) => { disk.insert(path, text); Ok(None) }
            Request::Open(path) => Ok(disk.get(&path).cloned()),
        };
        {
            let (mut ui, mut app) = opened();
            acceptance::save(&mut ui, &mut app, &path, &text, &mut io).unwrap();
        }
        let (mut ui, mut app) = opened();
        acceptance::open(&mut ui, &mut app, &path, &text, &mut io).unwrap();
    }
    assert_eq!(disk.len(), 8);
}

#[test]
fn acceptance_rejects_denied_save_missing_stale_and_corrupted_readback() {
    let (mut ui, mut app) = opened();
    let mut denied = |_| Err(Failure::Other("denied".into()));
    assert_eq!(acceptance::save(&mut ui, &mut app, "scope/note.txt", "new", &mut denied), Err("save IO"));
    assert!(app.is_changed());
    for reply in [None, Some("stale".into()), Some("neX".into())] {
        let (mut ui, mut app) = opened();
        let mut io = |_| Ok(reply.clone());
        assert!(acceptance::open(&mut ui, &mut app, "scope/note.txt", "new", &mut io).is_err());
    }
}
