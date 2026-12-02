use oscar_desktop::protocol::{Input, Key, KeyState, Mods};
use oscar_intl::Intl;
use oscar_term::{Request, Tabs};
use oscar_text::TextSystem;
use oscar_ui::{Backend, BackendEvent, Event, Headless, Role, Scale, Ui, UiOptions};
use std::{fs, path::Path};

fn text() -> TextSystem {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut system = TextSystem::new(1 << 20);
    for font in [
        "fonts/NotoSans-Regular.ttf",
        "fonts/NotoSansMono-Regular.ttf",
    ] {
        system.register(Box::leak(
            fs::read(dir.join(font)).unwrap().into_boxed_slice(),
        ));
    }
    system
}
fn opened() -> (Ui<Headless>, Tabs) {
    let options = UiOptions {
        width: 640,
        height: 400,
        scale: Scale::ONE,
        text: text(),
        intl: Intl::new(&["en"]),
    };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let tabs = Tabs::build(&mut ui);
    ui.frame().unwrap();
    (ui, tabs)
}
fn settle(ui: &mut Ui<Headless>, tabs: &mut Tabs) {
    let now = ui.backend().clock;
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => return,
            event => tabs.handle(ui, event),
        }
    }
}
fn screen(ui: &mut Ui<Headless>) -> String {
    ui.describe()
        .into_iter()
        .find(|i| i.role == Role::Terminal && i.rect.w != 0)
        .map(|i| i.value)
        .unwrap_or_default()
}
fn press(ui: &mut Ui<Headless>, key: Key, mods: u8) {
    match key {
        Key::Character(c) if mods == 0 => ui.type_text(c.encode_utf8(&mut [0; 4])),
        _ => ui.input(Input::press(key, Mods(mods))),
    }
}

#[test]
fn opens_one_shell_and_shows_its_output() {
    let (mut ui, mut tabs) = opened();
    assert_eq!(tabs.take_requests(), [Request::Spawn(1)]);
    tabs.output(&mut ui, 1, b"hello\r\nworld");
    settle(&mut ui, &mut tabs);
    assert_eq!(
        screen(&mut ui).lines().take(2).collect::<Vec<_>>(),
        ["hello", "world"]
    );
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn output_arriving_before_the_first_layout_is_kept() {
    let options = UiOptions {
        width: 640,
        height: 400,
        scale: Scale::ONE,
        text: text(),
        intl: Intl::new(&["en"]),
    };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let mut tabs = Tabs::build(&mut ui);
    tabs.output(&mut ui, 1, b"early");
    ui.frame().unwrap();
    assert!(screen(&mut ui).starts_with("early"));
}

#[test]
fn the_grid_fits_the_window() {
    let (ui, tabs) = opened();
    let (cols, rows) = tabs.grid_of(&ui, 1).unwrap();
    assert!((60..=90).contains(&cols), "{cols}");
    assert!((15..=25).contains(&rows), "{rows}");
}

#[test]
fn keys_become_what_a_shell_expects() {
    let (mut ui, mut tabs) = opened();
    tabs.take_requests();
    let sent = |ui: &mut Ui<Headless>, tabs: &mut Tabs| -> Vec<u8> {
        settle(ui, tabs);
        tabs.take_requests()
            .into_iter()
            .flat_map(|r| {
                if let Request::Write(1, bytes) = r {
                    bytes
                } else {
                    vec![]
                }
            })
            .collect()
    };
    press(&mut ui, Key::Character('l'), 0);
    press(&mut ui, Key::Character('s'), 0);
    press(&mut ui, Key::Enter, 0);
    assert_eq!(sent(&mut ui, &mut tabs), b"ls\r");
    press(&mut ui, Key::Tab, 0);
    assert_eq!(sent(&mut ui, &mut tabs), b"\t", "completion, not focus");
    press(&mut ui, Key::Character('c'), Mods::CTRL);
    assert_eq!(sent(&mut ui, &mut tabs), [3]);
    press(&mut ui, Key::Up, 0);
    assert_eq!(sent(&mut ui, &mut tabs), b"\x1b[A");
    press(&mut ui, Key::Escape, 0);
    assert_eq!(sent(&mut ui, &mut tabs), b"\x1b");
    press(&mut ui, Key::Backspace, 0);
    assert_eq!(sent(&mut ui, &mut tabs), [0x7f]);
    press(&mut ui, Key::Character('é'), 0);
    assert_eq!(sent(&mut ui, &mut tabs), "é".as_bytes());
}

#[test]
fn tabs_are_separate_shells() {
    let (mut ui, mut tabs) = opened();
    tabs.take_requests();
    press(&mut ui, Key::Character('t'), Mods::CTRL | Mods::SHIFT);
    settle(&mut ui, &mut tabs);
    assert_eq!(tabs.take_requests(), [Request::Spawn(2)]);
    assert_eq!(tabs.tab_count(), 2);
    tabs.output(&mut ui, 1, b"first");
    tabs.output(&mut ui, 2, b"second");
    settle(&mut ui, &mut tabs);
    ui.frame().unwrap();
    assert!(screen(&mut ui).starts_with("second"), "the new tab shows");
    press(&mut ui, Key::Character('x'), 0);
    settle(&mut ui, &mut tabs);
    assert_eq!(tabs.take_requests(), [Request::Write(2, b"x".to_vec())]);
    press(&mut ui, Key::PageUp, Mods::CTRL);
    settle(&mut ui, &mut tabs);
    ui.frame().unwrap();
    assert!(screen(&mut ui).starts_with("first"));
    press(&mut ui, Key::Character('y'), 0);
    settle(&mut ui, &mut tabs);
    assert_eq!(tabs.take_requests(), [Request::Write(1, b"y".to_vec())]);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn closing_a_tab_ends_its_shell_and_the_last_closes_the_window() {
    let (mut ui, mut tabs) = opened();
    tabs.take_requests();
    press(&mut ui, Key::Character('T'), Mods::CTRL | Mods::SHIFT);
    settle(&mut ui, &mut tabs);
    tabs.take_requests();
    press(&mut ui, Key::Character('W'), Mods::CTRL | Mods::SHIFT);
    settle(&mut ui, &mut tabs);
    assert_eq!(tabs.take_requests(), [Request::Kill(2)]);
    assert!(!tabs.closed);
    assert_eq!(tabs.tab_count(), 1);
    press(&mut ui, Key::Character('w'), Mods::CTRL | Mods::SHIFT);
    settle(&mut ui, &mut tabs);
    assert!(tabs.closed);
}

#[test]
fn a_shell_that_exits_takes_its_tab_with_it() {
    let (mut ui, mut tabs) = opened();
    press(&mut ui, Key::Character('t'), Mods::CTRL | Mods::SHIFT);
    settle(&mut ui, &mut tabs);
    tabs.take_requests();
    tabs.shell_ended(&mut ui, 1);
    assert_eq!(tabs.tab_count(), 1);
    assert!(tabs.take_requests().is_empty(), "nothing left to kill");
    // Late output for a closed tab is harmless.
    tabs.output(&mut ui, 1, b"late");
    settle(&mut ui, &mut tabs);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn scrollback_shows_with_shift_page_up_and_typing_returns() {
    let (mut ui, mut tabs) = opened();
    tabs.take_requests();
    let many: String = (0..100).map(|n| format!("line {n}\r\n")).collect();
    tabs.output(&mut ui, 1, many.as_bytes());
    settle(&mut ui, &mut tabs);
    let bottom = screen(&mut ui);
    assert!(bottom.contains("line 99"));
    press(&mut ui, Key::PageUp, Mods::SHIFT);
    settle(&mut ui, &mut tabs);
    let earlier = screen(&mut ui);
    assert_ne!(earlier, bottom);
    assert!(!earlier.contains("line 99"));
    press(&mut ui, Key::Character('x'), 0);
    settle(&mut ui, &mut tabs);
    assert_eq!(screen(&mut ui), bottom, "typing returns to the bottom");
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn colors_and_cursor_reach_the_screen() {
    let (mut ui, mut tabs) = opened();
    tabs.output(&mut ui, 1, b"\x1b[41mred background\x1b[0m");
    settle(&mut ui, &mut tabs);
    let (red, canvas) = (0xc65d5d, ui.canvas());
    assert!(canvas.pixels().contains(&red), "the background color shows");
    assert!(canvas.pixels().contains(&0xf3c54d), "the cursor shows");
}

#[test]
fn window_focus_and_close() {
    let (mut ui, mut tabs) = opened();
    ui.backend_mut()
        .pending
        .push_back(BackendEvent::Focus(false));
    settle(&mut ui, &mut tabs);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
    ui.backend_mut()
        .pending
        .push_back(BackendEvent::CloseRequested);
    settle(&mut ui, &mut tabs);
    assert!(tabs.closed);
}

#[test]
fn random_bytes_never_panic_and_never_leave_stale_pixels() {
    let (mut ui, mut tabs) = opened();
    let mut state = 0x9E3779B97F4A7C15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for round in 0..300 {
        let length = (next() % 400) as usize;
        let bytes: Vec<u8> = (0..length)
            .map(|_| match next() % 5 {
                0 => 0x1b,
                1 => b"[;?0123456789mHJKABCDfrlh"[(next() % 25) as usize],
                2 => (next() % 32) as u8,
                3 => (next() % 256) as u8,
                _ => b' ' + (next() % 90) as u8,
            })
            .collect();
        tabs.output(&mut ui, 1, &bytes);
        if round % 7 == 0 {
            settle(&mut ui, &mut tabs);
            assert_eq!(ui.backend().pixels, ui.canvas().pixels(), "round {round}");
        }
    }
    let _ = ui.backend().now();
}

fn resize(ui: &mut Ui<Headless>, width: u32, height: u32) {
    ui.backend_mut()
        .pending
        .push_back(BackendEvent::Resize { width, height });
}

#[test]
fn a_resize_tells_the_showing_shell_and_a_hidden_tab_waits_until_it_shows() {
    let (mut ui, mut tabs) = opened();
    settle(&mut ui, &mut tabs);
    tabs.add_tab(&mut ui);
    settle(&mut ui, &mut tabs);
    tabs.take_requests();
    let second = tabs.grid_of(&ui, 2).unwrap();

    resize(&mut ui, 800, 500);
    settle(&mut ui, &mut tabs);
    let requests = tabs.take_requests();
    let [Request::Resize(2, cols, rows)] = requests.as_slice() else {
        panic!("{requests:?}")
    };
    assert!((*cols, *rows) > second, "{second:?} to {cols} x {rows}");
    assert_eq!(tabs.grid_of(&ui, 2), Some((*cols, *rows)));
    // The hidden first tab keeps its old grid...
    assert_eq!(tabs.grid_of(&ui, 1), Some(second));

    // ...until it's chosen.
    ui.input(Input::press(Key::PageUp, Mods(Mods::CTRL)));
    settle(&mut ui, &mut tabs);
    assert!(
        tabs.take_requests()
            .iter()
            .any(|r| matches!(r, Request::Resize(1, c, _) if c == cols))
    );
}

#[test]
fn a_shell_hears_nothing_when_the_size_stays_the_same() {
    let (mut ui, mut tabs) = opened();
    settle(&mut ui, &mut tabs);
    tabs.take_requests();
    resize(&mut ui, 640, 400);
    settle(&mut ui, &mut tabs);
    assert!(tabs.take_requests().is_empty());
}

#[test]
fn paste_and_the_wheel_reach_the_terminal() {
    let options = UiOptions {
        width: 640,
        height: 400,
        scale: Scale::ONE,
        text: text(),
        intl: Intl::new(&["en"]),
    };
    let mut backend = Headless::default();
    backend.system_clipboard = Some(String::from("ls -l"));
    let mut ui = Ui::open(backend, options).unwrap();
    let mut tabs = Tabs::build(&mut ui);
    ui.frame().unwrap();
    settle(&mut ui, &mut tabs);
    tabs.take_requests();
    press(&mut ui, Key::Character('v'), Mods::SUPER);
    settle(&mut ui, &mut tabs);
    settle(&mut ui, &mut tabs);
    assert_eq!(tabs.take_requests(), [Request::Write(1, b"ls -l".to_vec())]);

    let lines: Vec<u8> = (0..200).flat_map(|n| format!("line {n}\r\n").into_bytes()).collect();
    tabs.output(&mut ui, 1, &lines);
    ui.frame().unwrap();
    let bottom = ui.canvas().pixels().to_vec();
    let rect = ui.describe().into_iter().find(|i| i.role == Role::Terminal && i.rect.w != 0).unwrap().rect;
    ui.input(Input::Wheel { x: rect.x + 5, y: rect.y + 5, delta: 2 });
    ui.frame().unwrap();
    assert_ne!(ui.canvas().pixels(), bottom.as_slice(), "the history shows");
    ui.input(Input::Wheel { x: rect.x + 5, y: rect.y + 5, delta: -2 });
    ui.frame().unwrap();
    assert_eq!(ui.canvas().pixels(), bottom.as_slice(), "back at the end");
    settle(&mut ui, &mut tabs);
    assert!(tabs.take_requests().is_empty());
}

#[test]
fn ctrl_alt_and_super_work_on_a_layout_that_isnt_latin() {
    let (mut ui, mut tabs) = opened();
    let sent = |ui: &mut Ui<Headless>, tabs: &mut Tabs| -> Vec<u8> {
        settle(ui, tabs);
        tabs.take_requests()
            .into_iter()
            .flat_map(|r| if let Request::Write(1, bytes) = r { bytes } else { vec![] })
            .collect()
    };
    let arabic = |usage, letter, mods| Input::Key {
        usage,
        logical: Key::Character(letter),
        state: KeyState::Press,
        mods: Mods(mods),
    };
    sent(&mut ui, &mut tabs);
    // Ctrl-C is on the key with waw hamza, Alt-F on the key with beh.
    ui.input(arabic(0x06, 'ؤ', Mods::CTRL));
    assert_eq!(sent(&mut ui, &mut tabs), [3]);
    ui.input(arabic(0x09, 'ب', Mods::ALT));
    assert_eq!(sent(&mut ui, &mut tabs), b"\x1bf");
    // Super-T makes a tab.
    ui.input(arabic(0x17, 'ف', Mods::SUPER));
    settle(&mut ui, &mut tabs);
    assert_eq!(tabs.tab_count(), 2);
}

#[test]
fn text_is_sent_as_it_comes_and_keys_with_no_meaning_go_on_to_the_program() {
    let (mut ui, mut tabs) = opened();
    settle(&mut ui, &mut tabs);
    tabs.take_requests();
    // Lam and alef from one key, and a dead key's result. The key says nothing more.
    ui.input(Input::Key {
        usage: 0x05,
        logical: Key::Character('ل'),
        state: KeyState::Press,
        mods: Mods(0),
    });
    ui.text("لا");
    ui.input(Input::Key {
        usage: 0x05,
        logical: Key::Character('ل'),
        state: KeyState::Release,
        mods: Mods(0),
    });
    let sent = |ui: &mut Ui<Headless>, tabs: &mut Tabs| -> Vec<u8> {
        settle(ui, tabs);
        tabs.take_requests()
            .into_iter()
            .flat_map(|r| if let Request::Write(1, bytes) = r { bytes } else { vec![] })
            .collect()
    };
    assert_eq!(sent(&mut ui, &mut tabs), "لا".as_bytes());
    // A function key means something to programs in it.
    press(&mut ui, Key::Function(5), 0);
    assert_eq!(sent(&mut ui, &mut tabs), b"\x1b[15~");
    // Modifier keys and the menu key don't, nor a dead key, and Alt held adds nothing.
    for key in [Key::Shift, Key::Control, Key::Alt, Key::Super, Key::CapsLock, Key::Menu, Key::Dead] {
        press(&mut ui, key, Mods::ALT);
        assert_eq!(sent(&mut ui, &mut tabs), b"", "{key:?}");
    }
}
