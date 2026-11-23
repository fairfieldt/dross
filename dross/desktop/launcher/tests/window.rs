use oscar_intl::Intl;
use oscar_launcher::{Launcher, MenuAction, Outcome, Program, matches, menu_actions};
use oscar_text::TextSystem;
use oscar_ui::{BackendEvent, Event, Headless, Input, Key, Mods, Role, Ui, UiOptions};
use std::{fs, path::Path};

fn programs() -> Vec<Program> {
    vec![
        Program {
            command: "terminal".into(),
            name: "Terminal".into(),
        },
        Program {
            command: "notepad".into(),
            name: "Notepad".into(),
        },
        Program {
            command: "oscar chat".into(),
            name: "Oscar".into(),
        },
        Program {
            command: "doom".into(),
            name: "Doom".into(),
        },
    ]
}
fn opened() -> (Ui<Headless>, Launcher) {
    open_programs(&programs())
}
fn open_programs(programs: &[Program]) -> (Ui<Headless>, Launcher) {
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
    let launcher = Launcher::build(&mut ui, programs);
    ui.frame().unwrap();
    (ui, launcher)
}
fn typed(ui: &mut Ui<Headless>, text: &str) {
    ui.type_text(text);
}
fn press(ui: &mut Ui<Headless>, key: Key) {
    ui.input(Input::press(key, Mods::default()));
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
    let en = Intl::new(&["en"]);
    assert_eq!(matches(&en, &names, ""), [0, 1, 2]);
    assert_eq!(matches(&en, &names, "te"), [0, 1], "starts first, then contains");
    assert_eq!(matches(&en, &names, "PAD"), [2, 1], "any case");
    assert_eq!(matches(&en, &names, "  no "), [1], "spaces around don't count");
    assert!(matches(&en, &names, "zzz").is_empty());
}

#[test]
fn matching_folds_case_as_the_users_language_does() {
    let names = [("ISO".to_string(), "x")];
    assert_eq!(matches(&Intl::new(&["en"]), &names, "is"), [0]);
    // In Turkish the capital of `ı` is `I`, and of `i` it's `İ`.
    assert_eq!(matches(&Intl::new(&["tr"]), &names, "ıs"), [0]);
    assert!(matches(&Intl::new(&["tr"]), &names, "is").is_empty());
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

#[test]
fn the_list_of_programs_says_how_to_start_each() {
    let line = oscar_launcher::app_line("oscar-chat oscar-chat-gui native 520x400 network Oscar Chat").unwrap();
    assert_eq!(line.command, "oscar-chat");
    assert_eq!(line.program, "oscar-chat-gui");
    assert!(line.native);
    assert_eq!(line.size, (520, 400));
    assert_eq!(line.reach, [oscar_launcher::Reach::Network]);
    assert_eq!(line.name, "Oscar Chat");
    let line = oscar_launcher::app_line("doom oscar-doom linux 640x400 - Doom").unwrap();
    assert!(!line.native);
    assert!(line.reach.is_empty());
    let line = oscar_launcher::app_line("webb3 oscar-webb3 native 800x640 files,network webb3").unwrap();
    assert_eq!(line.reach, [oscar_launcher::Reach::Files, oscar_launcher::Reach::Network]);
    assert_eq!(line.name, "webb3");
    let six = oscar_launcher::app_line("six oscar-six native 900x640 source,linux Six").unwrap();
    assert_eq!(six.reach, [oscar_launcher::Reach::Source, oscar_launcher::Reach::Linux]);
    // Microphone capture is a reach of its own: network or files never imply it.
    let recorder = oscar_launcher::app_line("recorder oscar-recorder native 400x300 files,microphone Recorder").unwrap();
    assert_eq!(recorder.reach, [oscar_launcher::Reach::Files, oscar_launcher::Reach::Microphone]);
    assert!(!line.reach.contains(&oscar_launcher::Reach::Microphone));
    let quake = oscar_launcher::app_line("quake oscar-quake native 960x600 gpu,audio,folder:Quake Quake (classic)").unwrap();
    assert_eq!(quake.reach, [oscar_launcher::Reach::Gpu, oscar_launcher::Reach::Audio]);
    assert_eq!(quake.folder.as_deref(), Some("Quake"));
    assert_eq!(quake.name, "Quake (classic)");
    assert_eq!(oscar_launcher::app_line("doom oscar-doom linux 640x400 - Doom").unwrap().folder, None);
    for bad in ["folder:", "folder:..", "folder:.", "folder:a/b", "folder:Quake,folder:Doom", "files,folder:Quake"] {
        assert!(oscar_launcher::app_line(&format!("quake oscar-quake native 960x600 {bad} Quake")).is_none(), "{bad}");
    }
    assert!(oscar_launcher::app_line("six oscar-six native 900x640 source,source Six").is_none());
    assert!(oscar_launcher::app_line("six oscar-six native 900x640 linus Six").is_none());
    for bad in [
        "",
        "# a comment here native 1x1 - X",
        "a b native 1x1 -",
        "a b windows 1x1 - X",
        "a b native wide - X",
        "a b native 1x1 everything X",
        "a b native 1x1 files,everything X",
        "a b native 1x1 files,files X",
        "a b native 1x1 files, X",
        "a b native 1x1 ,files X",
        "a ../b native 1x1 - X",
    ] {
        assert!(oscar_launcher::app_line(bad).is_none(), "{bad}");
    }
}

#[test]
fn a_touch_session_gets_a_field_and_rows_a_finger_can_hit() {
    use oscar_launcher::TOUCH_ROW;
    let (mut ui, mut l) = opened();
    let menu = |ui: &mut Ui<Headless>| ui.describe().into_iter().find(|i| i.role == Role::Menu).unwrap().rect;
    let field = |ui: &mut Ui<Headless>| ui.describe().into_iter().find(|i| i.role == Role::TextField).unwrap().rect;
    let before = menu(&mut ui);
    assert!(before.h / 4 < TOUCH_ROW && field(&mut ui).h < TOUCH_ROW);
    l.finger_sized(&mut ui);
    ui.frame().unwrap();
    assert_eq!(menu(&mut ui).h, 4 * TOUCH_ROW);
    assert!(field(&mut ui).h >= TOUCH_ROW);
    // The third row is where a finger expects it, and typing still narrows the list.
    let rect = menu(&mut ui);
    let (x, y) = (rect.x + 20, rect.y + (TOUCH_ROW * 2 + TOUCH_ROW / 2) as i32);
    ui.input(Input::Pointer { x, y, down: true });
    ui.input(Input::Pointer { x, y, down: false });
    assert_eq!(settle(&mut ui, &mut l), Outcome::Launch(2));
    typed(&mut ui, "do");
    settle(&mut ui, &mut l);
    assert_eq!(menu(&mut ui).h, TOUCH_ROW);
    assert_eq!(shown(&mut ui), "Doom");
}

#[test]
fn a_shell_program_is_asked_what_it_may_do_and_where_it_came_from_with_once_first() {
    use oscar_launcher::{Decision, Origin, PERMISSION_HEIGHT, Permission, Reach, reach_word};
    use oscar_ui::{Action, BackendEvent, Role};
    let fonts = || {
            let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
            let mut text = TextSystem::new(1 << 20);
            text.register(Box::leak(fs::read(dir.join("fonts/NotoSans-Regular.ttf")).unwrap().into_boxed_slice()));
            text
        };
    assert_eq!(reach_word("microphone"), Some(Reach::Microphone));
    assert_eq!(reach_word("files,microphone"), None);
    assert_eq!(reach_word("-"), None);
    let open = || {
        let options = UiOptions { width: 420, height: PERMISSION_HEIGHT, scale: 1, text: fonts(), intl: Intl::new(&["en"]) };
        let mut ui = Ui::open(Headless::default(), options).unwrap();
        let origin = Origin::parse("ssh 192.168.0.12 mic-level,sh,dropbear").unwrap();
        let prompt = Permission::build(&mut ui, &Reach::Microphone, "mic-level", Some(&origin)).unwrap();
        ui.frame().unwrap();
        (ui, prompt)
    };
    let decide = |ui: &mut Ui<Headless>, prompt: &Permission| {
        let now = ui.backend().clock;
        loop {
            match ui.wait(now).unwrap() {
                Event::Timeout => return None,
                event => {
                    if let Some(decision) = prompt.handle(&event) {
                        return Some(decision);
                    }
                }
            }
        }
    };
    let (mut ui, _) = open();
    // What it may do, where it came from, and how long Always lasts.
    assert!(ui.find(Role::Label, "mic-level wants to listen to the microphone.").is_some());
    assert!(ui.find(Role::Label, "Started over SSH from 192.168.0.12: mic-level \u{2190} sh \u{2190} dropbear").is_some());
    assert!(ui.find(Role::Label, "Always Allow lasts until you remove it in Settings, Permissions.").is_some());
    // Every line and button fits the window, the buttons in a row below the text.
    for name in ["Allow Once", "Always Allow", "Don't Allow"] {
        let r = ui.find(Role::Button, name).unwrap().rect;
        assert!(r.x >= 0 && r.x + r.w as i32 <= 420 && r.y + r.h as i32 <= PERMISSION_HEIGHT as i32, "{name} at {r:?}");
    }
    let once = ui.find(Role::Button, "Allow Once").unwrap().rect;
    assert!(once.x < ui.find(Role::Button, "Always Allow").unwrap().rect.x, "Allow Once is first");
    for (origin, said) in [("terminal - wifi,sh,unix-terminal-bridge", Some("Started in Terminal: wifi \u{2190} sh \u{2190} unix-terminal-bridge")),
                           ("other - wifi,init", Some("Started by: wifi \u{2190} init")), ("", None)] {
        let options = UiOptions { width: 420, height: PERMISSION_HEIGHT, scale: 1, text: fonts(), intl: Intl::new(&["en"]) };
        let mut ui = Ui::open(Headless::default(), options).unwrap();
        assert!(Permission::build(&mut ui, &Reach::Wifi, "wifi", Origin::parse(origin).as_ref()).is_some());
        ui.frame().unwrap();
        assert!(ui.find(Role::Label, "wifi wants to join and change Wi-Fi networks and turn Wi-Fi on or off.").is_some());
        if let Some(said) = said {
            assert!(ui.find(Role::Label, said).is_some(), "{said}");
        } else {
            assert!(ui.find(Role::Label, "Started by: wifi").is_none());
        }
    }
    // Allow Once is the default: Enter takes it.
    let (mut ui, prompt) = open();
    press(&mut ui, Key::Enter);
    assert_eq!(decide(&mut ui, &prompt), Some(Decision::Once));
    for (button, decision) in [("Allow Once", Decision::Once), ("Always Allow", Decision::Always), ("Don't Allow", Decision::Deny)] {
        let (mut ui, prompt) = open();
        let id = ui.find(Role::Button, button).unwrap().id;
        ui.invoke(id, Action::Activate);
        assert_eq!(decide(&mut ui, &prompt), Some(decision));
    }
    // From the keyboard: Tab to a button, Space to press it, in the order shown. Escape refuses.
    for (tabs, decision) in [(1, Decision::Once), (2, Decision::Always), (3, Decision::Deny)] {
        let (mut ui, prompt) = open();
        for _ in 0..tabs {
            press(&mut ui, Key::Tab);
        }
        typed(&mut ui, " ");
        assert_eq!(decide(&mut ui, &prompt), Some(decision), "{tabs} tabs");
    }
    let (mut ui, prompt) = open();
    press(&mut ui, Key::Escape);
    assert_eq!(decide(&mut ui, &prompt), Some(Decision::Deny));
    let (mut ui, prompt) = open();
    ui.backend_mut().pending.push_back(BackendEvent::CloseRequested);
    assert_eq!(decide(&mut ui, &prompt), Some(Decision::Deny));
    // There is no question to put for a reach a shell can't ask for.
    let options = UiOptions { width: 420, height: PERMISSION_HEIGHT, scale: 1, text: fonts(), intl: Intl::new(&["en"]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    assert!(Permission::build(&mut ui, &Reach::Files, "x", None).is_none());
}

#[test]
fn search_dispatches_the_visible_app_and_power_rows_with_hidden_catalog_entries() {
    let catalog = [("hidden probe", true), ("Terminal", false), ("another probe", true), ("Notepad", false)];
    let visible = || catalog.iter().filter(|(_, hidden)| !hidden).map(|(name, _)| *name);
    assert_eq!(menu_actions(visible(), false), [MenuAction::App("Terminal"), MenuAction::App("Notepad")]);
    let actions = menu_actions(visible(), true);
    let programs: Vec<_> = actions.iter().map(|action| {
        let name = match action {
            MenuAction::App(name) => *name,
            MenuAction::Restart => "Restart",
            MenuAction::ShutDown => "Shut Down",
        };
        Program { command: name.into(), name: name.into() }
    }).collect();
    for (query, expected) in [("notepad", MenuAction::App("Notepad")), ("restart", MenuAction::Restart),
                              ("shut down", MenuAction::ShutDown)] {
        let (mut ui, mut launcher) = open_programs(&programs);
        typed(&mut ui, query);
        settle(&mut ui, &mut launcher);
        press(&mut ui, Key::Enter);
        let Outcome::Launch(row) = settle(&mut ui, &mut launcher) else { panic!("no selected row for {query}"); };
        assert_eq!(actions[row], expected);
    }
}

#[test]
fn recent_and_setting_results_only_show_for_a_query() {
    let programs = [
        Program { command: "files".into(), name: "Files".into() },
        Program { command: "Work/tasks.txt".into(), name: "tasks.txt".into() },
        Program { command: "display Brightness Background".into(), name: "Display · Settings".into() },
        Program { command: "screenshot".into(), name: "Screenshot".into() },
    ];
    let (mut ui, mut launcher) = open_programs(&programs);
    launcher.search_options(&mut ui, 1..3, 1);
    assert_eq!(shown(&mut ui), "Files Screenshot");
    typed(&mut ui, "brightness");
    settle(&mut ui, &mut launcher);
    assert_eq!(shown(&mut ui), "Display · Settings");
    press(&mut ui,Key::Enter);
    assert_eq!(settle(&mut ui,&mut launcher),Outcome::Launch(2));
}
