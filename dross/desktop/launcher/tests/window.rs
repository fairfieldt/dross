use oscar_intl::Intl;
use oscar_launcher::{Launcher, Outcome, Program, m, matches};
use oscar_text::TextSystem;
use oscar_ui::{BackendEvent, Event, Headless, Input, Key, Mods, Role, Ui, UiOptions};
use std::{fs, path::Path};

fn programs() -> Vec<Program> {
    vec![
        Program {
            command: "terminal",
            name: m::terminal(),
        },
        Program {
            command: "notepad",
            name: m::notepad(),
        },
        Program {
            command: "oscar chat",
            name: m::chat(),
        },
        Program {
            command: "doom",
            name: m::doom(),
        },
    ]
}
fn opened() -> (Ui<Headless>, Launcher) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut text = TextSystem::new(1 << 20);
    text.register(Box::leak(
        fs::read(dir.join("fonts/NotoSans-Regular.ttf"))
            .unwrap()
            .into_boxed_slice(),
    ));
    let options = UiOptions {
        width: 420,
        height: 190,
        scale: 1,
        text,
        intl: Intl::new(&["en"]),
    };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let launcher = Launcher::build(&mut ui, &programs());
    ui.frame().unwrap();
    (ui, launcher)
}
fn typed(ui: &mut Ui<Headless>, text: &str) {
    for c in text.chars() {
        ui.input(Input::Key {
            key: Key::Character(c),
            mods: Mods::default(),
        });
    }
}
fn press(ui: &mut Ui<Headless>, key: Key) {
    ui.input(Input::Key {
        key,
        mods: Mods::default(),
    });
}
/// Runs until idle. Returns the first thing that isn't Stay.
fn settle(ui: &mut Ui<Headless>, launcher: &mut Launcher) -> Outcome {
    let now = ui.backend().clock;
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => return Outcome::Stay,
            event => match launcher.handle(ui, event) {
                Outcome::Stay => {}
                outcome => return outcome,
            },
        }
    }
}
fn shown(ui: &mut Ui<Headless>) -> String {
    ui.describe()
        .into_iter()
        .find(|i| i.role == Role::Menu)
        .map(|i| i.name)
        .unwrap_or_default()
}

#[test]
fn matching_prefers_starts_over_contains() {
    let names = [
        ("Terminal".to_string(), "terminal"),
        ("Notepad".to_string(), "notepad"),
        ("Pad Man".to_string(), "x"),
    ];
    assert_eq!(matches(&names, ""), [0, 1, 2]);
    assert_eq!(matches(&names, "te"), [0, 1], "starts first, then contains");
    assert_eq!(matches(&names, "PAD"), [2, 1], "any case");
    assert_eq!(matches(&names, "  no "), [1], "spaces around don't count");
    assert!(matches(&names, "zzz").is_empty());
}

#[test]
fn all_programs_show_until_you_type() {
    let (mut ui, mut l) = opened();
    assert_eq!(shown(&mut ui), "Terminal Notepad Oscar Doom");
    typed(&mut ui, "no");
    settle(&mut ui, &mut l);
    assert_eq!(shown(&mut ui), "Notepad");
    press(&mut ui, Key::Backspace);
    press(&mut ui, Key::Backspace);
    settle(&mut ui, &mut l);
    assert_eq!(shown(&mut ui), "Terminal Notepad Oscar Doom");
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn enter_starts_the_best_match() {
    let (mut ui, mut l) = opened();
    typed(&mut ui, "do");
    settle(&mut ui, &mut l);
    press(&mut ui, Key::Enter);
    assert_eq!(settle(&mut ui, &mut l), Outcome::Launch(3));
}

#[test]
fn a_command_name_matches_too() {
    let (mut ui, mut l) = opened();
    typed(&mut ui, "chat");
    settle(&mut ui, &mut l);
    assert_eq!(shown(&mut ui), "Oscar");
}

#[test]
fn arrows_move_the_highlight_and_wrap() {
    let (mut ui, mut l) = opened();
    press(&mut ui, Key::Down);
    press(&mut ui, Key::Down);
    settle(&mut ui, &mut l);
    press(&mut ui, Key::Enter);
    assert_eq!(settle(&mut ui, &mut l), Outcome::Launch(2));
    let (mut ui, mut l) = opened();
    press(&mut ui, Key::Up);
    settle(&mut ui, &mut l);
    press(&mut ui, Key::Enter);
    assert_eq!(
        settle(&mut ui, &mut l),
        Outcome::Launch(3),
        "up from the top wraps"
    );
    assert_eq!(ui.backend().pixels.len(), ui.canvas().pixels().len());
}

#[test]
fn enter_with_no_match_does_nothing() {
    let (mut ui, mut l) = opened();
    typed(&mut ui, "zzz");
    settle(&mut ui, &mut l);
    press(&mut ui, Key::Enter);
    assert_eq!(settle(&mut ui, &mut l), Outcome::Stay);
}

#[test]
fn escape_and_losing_focus_dismiss() {
    let (mut ui, mut l) = opened();
    press(&mut ui, Key::Escape);
    assert_eq!(settle(&mut ui, &mut l), Outcome::Dismiss);
    let (mut ui, mut l) = opened();
    ui.backend_mut()
        .pending
        .push_back(BackendEvent::Focus(false));
    assert_eq!(settle(&mut ui, &mut l), Outcome::Dismiss);
}

#[test]
fn clicking_a_row_starts_it() {
    let (mut ui, mut l) = opened();
    let rect = ui
        .describe()
        .into_iter()
        .find(|i| i.role == Role::Menu)
        .unwrap()
        .rect;
    let (x, y) = (rect.x + 20, rect.y + rect.h as i32 * 3 / 8);
    ui.input(Input::Pointer { x, y, down: false });
    ui.input(Input::Pointer { x, y, down: true });
    ui.input(Input::Pointer { x, y, down: false });
    assert_eq!(settle(&mut ui, &mut l), Outcome::Launch(1));
}
