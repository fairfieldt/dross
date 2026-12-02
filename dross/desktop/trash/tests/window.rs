//! What the window promises, driven as a user would, through input and semantics.
use oscar_desktop::{
    keyboard::ascii_key,
    protocol::{Input, Key, KeyState, MAX_TEXT, Mods},
    server::Server,
    shell::Environment,
    theme::Theme,
};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_trash::{HEIGHT, MIN_HEIGHT, MIN_WIDTH, Trash, WIDTH, local::LocalWindow, m};
use oscar_ui::{Action, Backend, BackendEvent, Event, Headless, Info, Rect, Role, Scale, Ui, UiOptions};
use std::{fs, path::Path};

struct Files;
impl Environment for Files {
    fn pwd(&self) -> String {
        "/".into()
    }
    fn cd(&mut self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn list(&mut self, _: &str) -> Result<String, String> {
        Ok("notes".into())
    }
    fn read(&mut self, path: &str) -> Result<String, String> {
        if path == "notes" { Ok("hello from a file".into()) } else { Err("file not found".into()) }
    }
}

fn options(width: u32, height: u32, language: &str) -> UiOptions {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut text = TextSystem::new(1 << 20);
    for font in [
        "fonts/NotoSans-Regular.ttf",
        "fonts/NotoSansMono-Regular.ttf",
    ] {
        text.register(Box::leak(
            fs::read(dir.join(font)).unwrap().into_boxed_slice(),
        ));
    }
    UiOptions {
        width,
        height,
        scale: Scale::ONE,
        text,
        intl: Intl::new(&[language]),
    }
}
fn window(width: u32, height: u32) -> Ui<Headless> {
    Ui::open(Headless::default(), options(width, height, "en")).unwrap()
}
fn settle<B: Backend>(ui: &mut Ui<B>, app: &mut Trash) {
    let now = ui.backend().now();
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => return,
            event => app.handle(ui, event, &mut Files),
        }
    }
}
fn shell() -> (Ui<Headless>, Trash) {
    let mut ui = window(WIDTH, HEIGHT);
    let mut app = Trash::shell(&mut ui);
    settle(&mut ui, &mut app);
    (ui, app)
}
fn terminal() -> (Ui<Headless>, Trash) {
    let mut ui = window(WIDTH, HEIGHT);
    let mut app = Trash::terminal(&mut ui);
    settle(&mut ui, &mut app);
    (ui, app)
}
fn screen<B: Backend>(ui: &mut Ui<B>) -> String {
    ui.describe().into_iter().find(|i| i.role == Role::Terminal).map(|i| i.value).unwrap_or_default()
}
fn typed(ui: &mut Ui<Headless>, app: &mut Trash, text: &str) {
    for c in text.chars() {
        match c {
            '\n' => ui.input(Input::press(Key::Enter, Mods(0))),
            _ => ui.type_text(c.encode_utf8(&mut [0; 4])),
        }
        settle(ui, app);
    }
}
fn press(ui: &mut Ui<Headless>, app: &mut Trash, key: Key, mods: u8) {
    match key {
        Key::Character(c) if mods == 0 => ui.type_text(c.encode_utf8(&mut [0; 4])),
        _ => ui.input(Input::press(key, Mods(mods))),
    }
    settle(ui, app);
}
fn button<B: Backend>(ui: &mut Ui<B>, name: &str) -> Info {
    ui.find(Role::Button, name).unwrap_or_else(|| panic!("no button {name}"))
}
fn click(ui: &mut Ui<Headless>, app: &mut Trash, name: &str) {
    let id = button(ui, name).id;
    ui.invoke(id, Action::Activate);
    settle(ui, app);
}
fn focused(ui: &mut Ui<Headless>) -> Info {
    ui.describe().into_iter().find(|i| i.focused).expect("something has focus")
}
fn center(rect: Rect) -> (i32, i32) {
    (rect.x + rect.w as i32 / 2, rect.y + rect.h as i32 / 2)
}
fn pointer(ui: &mut Ui<Headless>, app: &mut Trash, x: i32, y: i32, down: bool) {
    ui.input(Input::Pointer { x, y, down });
    settle(ui, app);
}
fn bar(ui: &mut Ui<Headless>) -> Info {
    ui.describe().into_iter().find(|i| i.role == Role::ScrollArea).expect("the scrollbar")
}
fn lines(count: usize) -> Vec<u8> {
    (0..count).flat_map(|n| format!("line {n}\r\n").into_bytes()).collect()
}

#[test]
fn it_opens_at_the_prompt_with_the_terminal_ready_for_typing() {
    let (mut ui, mut app) = shell();
    assert_eq!(screen(&mut ui), "trash%");
    assert_eq!(focused(&mut ui).role, Role::Terminal);
    typed(&mut ui, &mut app, "echo works\n");
    let text = screen(&mut ui);
    assert_eq!(text.lines().nth(1), Some("works"), "{text}");
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn the_parts_are_where_they_have_always_been() {
    let (mut ui, _) = shell();
    let rect = |ui: &mut Ui<Headless>, name| button(ui, name).rect;
    assert_eq!(rect(&mut ui, ">_"), Rect::new(8, 9, 48, 48));
    assert_eq!(rect(&mut ui, "Files"), Rect::new(8, 61, 48, 48));
    assert_eq!(rect(&mut ui, "Help"), Rect::new(8, 113, 48, 48));
    let panel = HEIGHT as i32 - 38;
    assert_eq!(rect(&mut ui, "Clear"), Rect::new(72, panel, 80, 26));
    assert_eq!(rect(&mut ui, "Older"), Rect::new(158, panel, 80, 26));
    assert_eq!(rect(&mut ui, "Newer"), Rect::new(244, panel, 80, 26));
    assert_eq!(rect(&mut ui, "Quit"), Rect::new(330, panel, 64, 26));
    assert_eq!(bar(&mut ui).rect, Rect::new(WIDTH as i32 - 26, 8, 18, HEIGHT - 60));
    let terminal = ui.describe().into_iter().find(|i| i.role == Role::Terminal).unwrap();
    assert_eq!(terminal.rect, Rect::new(68, 10, WIDTH - 98, HEIGHT - 64));
    // The window's own colors, as the theme has them.
    let pixels = ui.canvas().pixels();
    assert_eq!(pixels[0], Theme::FACE);
    let at = |x: u32, y: u32| pixels[(y * WIDTH + x) as usize];
    assert_eq!(at(6, HEIGHT - 10), Theme::SHADOW, "the dock");
    assert_eq!(at(WIDTH - 10, HEIGHT - 10), Theme::PANEL, "the front panel");
    assert_eq!(at(WIDTH - 40, 50), Theme::TERMINAL, "the terminal");
}

#[test]
fn it_mirrors_as_a_whole_in_a_right_to_left_language() {
    let mut ui = Ui::open(Headless::default(), options(WIDTH, HEIGHT, "ar")).unwrap();
    let mut app = Trash::shell(&mut ui);
    settle(&mut ui, &mut app);
    let right = WIDTH as i32;
    assert_eq!(button(&mut ui, ">_").rect, Rect::new(right - 8 - 48, 9, 48, 48));
    assert_eq!(bar(&mut ui).rect.x, 8);
    assert_eq!(ui.canvas().pixels()[(WIDTH * (HEIGHT - 10) + WIDTH - 7) as usize], Theme::SHADOW, "the dock");
}

#[test]
fn the_grid_is_what_the_programs_that_start_it_tell_the_shell() {
    // deck/build-desktop.py and oscar-sessioncheck for the Deck, aarch64/test-virtio.py, and ../README.md.
    for (width, height, grid) in [(800, 500, (87, 24)), (WIDTH, HEIGHT, (82, 24))] {
        let mut ui = window(width, height);
        let app = Trash::terminal(&mut ui);
        assert_eq!(app.grid(&ui), Some(grid), "{width}x{height}");
    }
}

#[test]
fn it_works_at_the_smallest_size() {
    let mut ui = window(MIN_WIDTH, MIN_HEIGHT);
    let mut app = Trash::shell(&mut ui);
    settle(&mut ui, &mut app);
    typed(&mut ui, &mut app, "echo small\n");
    assert!(screen(&mut ui).contains("small"));
    assert!(button(&mut ui, "Clear").rect.w > 0);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn the_dock_runs_its_commands_and_gives_the_terminal_the_keyboard() {
    let (mut ui, mut app) = shell();
    click(&mut ui, &mut app, "Files");
    assert!(screen(&mut ui).contains("notes"));
    assert_eq!(focused(&mut ui).role, Role::Terminal);
    click(&mut ui, &mut app, "Help");
    assert!(screen(&mut ui).contains("history  pwd"), "{}", screen(&mut ui));
    assert_eq!(focused(&mut ui).role, Role::Terminal);
    let clear = button(&mut ui, "Clear").id;
    ui.focus(clear);
    click(&mut ui, &mut app, ">_");
    assert_eq!(focused(&mut ui).role, Role::Terminal);
}

#[test]
fn clear_empties_the_terminal_and_starts_the_shell_again() {
    let (mut ui, mut app) = shell();
    typed(&mut ui, &mut app, "echo gone\n");
    click(&mut ui, &mut app, "Clear");
    assert_eq!(screen(&mut ui), "trash%");
    assert_eq!(focused(&mut ui).role, Role::Terminal);
    // The shell's history went too: Up finds nothing to bring back.
    press(&mut ui, &mut app, Key::Up, 0);
    assert_eq!(screen(&mut ui), "trash%");
}

#[test]
fn a_button_needs_its_press_and_release_on_it() {
    let (mut ui, mut app) = shell();
    let (x, y) = center(button(&mut ui, "Clear").rect);
    typed(&mut ui, &mut app, "echo kept\n");
    pointer(&mut ui, &mut app, x, y, true);
    pointer(&mut ui, &mut app, 700, 480, false);
    assert!(screen(&mut ui).contains("kept"), "released elsewhere");
    pointer(&mut ui, &mut app, x, y, true);
    pointer(&mut ui, &mut app, x, y, false);
    assert_eq!(screen(&mut ui), "trash%");
}

#[test]
fn tab_goes_round_the_controls_and_the_terminal_keeps_tab_for_itself() {
    let (mut ui, mut app) = shell();
    press(&mut ui, &mut app, Key::Tab, Mods::CTRL);
    assert_eq!(focused(&mut ui).name, ">_");
    for name in ["Files", "Help", "Clear", "Older", "Newer", "Quit"] {
        press(&mut ui, &mut app, Key::Tab, 0);
        assert_eq!(focused(&mut ui).name, name);
    }
    press(&mut ui, &mut app, Key::Tab, 0);
    assert_eq!(focused(&mut ui).role, Role::ScrollArea);
    press(&mut ui, &mut app, Key::Tab, Mods::SHIFT);
    assert_eq!(focused(&mut ui).name, "Quit");
    // Past the last control is the terminal, where Tab is the terminal's.
    press(&mut ui, &mut app, Key::Tab, 0);
    press(&mut ui, &mut app, Key::Tab, 0);
    assert_eq!(focused(&mut ui).role, Role::Terminal);
    press(&mut ui, &mut app, Key::Tab, 0);
    assert_eq!(focused(&mut ui).role, Role::Terminal);
    // And backwards from the first control.
    press(&mut ui, &mut app, Key::Tab, Mods::CTRL);
    press(&mut ui, &mut app, Key::Tab, Mods::SHIFT);
    assert_eq!(focused(&mut ui).role, Role::Terminal);
}

#[test]
fn ctrl_tab_moves_between_the_terminal_and_the_controls() {
    let (mut ui, mut app) = shell();
    press(&mut ui, &mut app, Key::Tab, Mods::CTRL);
    assert_eq!(focused(&mut ui).name, ">_");
    // Typing goes nowhere from there.
    typed(&mut ui, &mut app, "x");
    assert_eq!(screen(&mut ui), "trash%");
    press(&mut ui, &mut app, Key::Tab, 0);
    press(&mut ui, &mut app, Key::Tab, Mods::CTRL);
    assert_eq!(focused(&mut ui).role, Role::Terminal);
    typed(&mut ui, &mut app, "x");
    assert_eq!(screen(&mut ui), "trash% x");
    press(&mut ui, &mut app, Key::Tab, Mods::CTRL);
    assert_eq!(focused(&mut ui).name, ">_");
}

#[test]
fn enter_and_space_use_the_button_with_focus() {
    let (mut ui, mut app) = shell();
    press(&mut ui, &mut app, Key::Tab, Mods::CTRL);
    press(&mut ui, &mut app, Key::Tab, 0);
    press(&mut ui, &mut app, Key::Enter, 0);
    assert!(screen(&mut ui).contains("notes"));
    press(&mut ui, &mut app, Key::Tab, Mods::CTRL);
    press(&mut ui, &mut app, Key::Tab, 0);
    press(&mut ui, &mut app, Key::Character(' '), 0);
    assert_eq!(screen(&mut ui).matches("notes").count(), 2);
}

#[test]
fn page_keys_older_and_newer_move_through_the_history_from_anywhere() {
    let (mut ui, mut app) = terminal();
    app.feed(&mut ui, &lines(100));
    settle(&mut ui, &mut app);
    let bottom = screen(&mut ui);
    assert!(bottom.contains("line 99"));
    let top_of = |text: &str| text.lines().next().unwrap().to_string();
    // Half a page, whichever way it's asked for.
    let (_, rows) = app.grid(&ui).unwrap();
    let half = rows / 2;
    press(&mut ui, &mut app, Key::PageUp, 0);
    let older = screen(&mut ui);
    assert_eq!(top_of(&older), format!("line {}", 100 - rows + 1 - half));
    press(&mut ui, &mut app, Key::PageDown, 0);
    assert_eq!(screen(&mut ui), bottom);
    click(&mut ui, &mut app, "Older");
    assert_eq!(screen(&mut ui), older);
    click(&mut ui, &mut app, "Newer");
    assert_eq!(screen(&mut ui), bottom);
    // From a control, too, and none of it reaches the peer.
    let quit = button(&mut ui, "Quit").id;
    ui.focus(quit);
    press(&mut ui, &mut app, Key::PageUp, 0);
    assert_eq!(screen(&mut ui), older);
    assert!(app.take_input().is_empty());
    press(&mut ui, &mut app, Key::PageDown, 0);
    assert_eq!(screen(&mut ui), bottom);
}

#[test]
fn the_scrollbar_follows_the_history_and_moves_it() {
    let (mut ui, mut app) = terminal();
    assert_eq!(bar(&mut ui).value, "0/0");
    app.feed(&mut ui, &lines(100));
    settle(&mut ui, &mut app);
    let (_, rows) = app.grid(&ui).unwrap();
    let max = 101 - rows;
    assert_eq!(bar(&mut ui).value, format!("{max}/{max}"), "at the end");
    let bottom = screen(&mut ui);

    // Dragging, with the pointer held wherever it goes.
    let rect = bar(&mut ui).rect;
    let (x, y) = center(rect);
    pointer(&mut ui, &mut app, x, rect.y, true);
    assert_eq!(bar(&mut ui).value, format!("0/{max}"), "the top");
    assert!(screen(&mut ui).starts_with("line 0\n"));
    pointer(&mut ui, &mut app, 5, y, true);
    let middle = (y - rect.y) as usize * max / (rect.h as usize - 1);
    assert_eq!(bar(&mut ui).value, format!("{middle}/{max}"));
    pointer(&mut ui, &mut app, 5, 9999, true);
    assert_eq!(bar(&mut ui).value, format!("{max}/{max}"), "below it");
    assert_eq!(screen(&mut ui), bottom);
    pointer(&mut ui, &mut app, 5, 9999, false);
    pointer(&mut ui, &mut app, x, rect.y, false);
    assert_eq!(bar(&mut ui).value, format!("{max}/{max}"), "released");
    assert_eq!(focused(&mut ui).role, Role::ScrollArea);

    // The keyboard, once it has focus.
    press(&mut ui, &mut app, Key::Up, 0);
    assert_eq!(bar(&mut ui).value, format!("{}/{max}", max - 1));
    press(&mut ui, &mut app, Key::Home, 0);
    assert!(screen(&mut ui).starts_with("line 0\n"));
    press(&mut ui, &mut app, Key::Down, 0);
    press(&mut ui, &mut app, Key::PageDown, 0);
    assert_eq!(bar(&mut ui).value, format!("{}/{max}", 1 + rows));
    press(&mut ui, &mut app, Key::PageUp, 0);
    assert_eq!(bar(&mut ui).value, format!("1/{max}"));
    press(&mut ui, &mut app, Key::End, 0);
    assert_eq!(screen(&mut ui), bottom);

    // What moves the terminal moves the bar.
    click(&mut ui, &mut app, "Older");
    assert_eq!(bar(&mut ui).value, format!("{}/{max}", max - rows / 2));
    let terminal = ui.describe().into_iter().find(|i| i.role == Role::Terminal).unwrap().rect;
    ui.input(Input::Wheel { x: terminal.x + 5, y: terminal.y + 5, delta: 1 });
    settle(&mut ui, &mut app);
    assert_eq!(bar(&mut ui).value, format!("{}/{max}", max - rows / 2 - 3));
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn a_click_on_the_terminal_gives_it_the_keyboard() {
    let (mut ui, mut app) = shell();
    let quit = button(&mut ui, "Quit").id;
    ui.focus(quit);
    settle(&mut ui, &mut app);
    let rect = ui.describe().into_iter().find(|i| i.role == Role::Terminal).unwrap().rect;
    let (x, y) = center(rect);
    pointer(&mut ui, &mut app, x, y, true);
    pointer(&mut ui, &mut app, x, y, false);
    assert_eq!(focused(&mut ui).role, Role::Terminal);
    assert!(!app.closed);
}

#[test]
fn a_byte_stream_runs_no_commands() {
    let (mut ui, mut app) = terminal();
    assert!(ui.find(Role::Button, "Files").is_none());
    assert!(ui.find(Role::Button, "Help").is_none());
    assert_eq!(button(&mut ui, ">_").rect, Rect::new(8, 9, 48, 48));
    assert_eq!(screen(&mut ui), "");
    press(&mut ui, &mut app, Key::Character('c'), Mods::CTRL);
    assert_eq!(app.take_input(), b"\x03");
    assert!(app.take_input().is_empty());
    app.feed(&mut ui, b"\x1b[32mexternal peer\x1b[0m\r\n");
    settle(&mut ui, &mut app);
    assert_eq!(app.line(&ui, 0).trim_end(), "external peer");
    typed(&mut ui, &mut app, "ls\n");
    assert_eq!(app.take_input(), b"ls\r");
    assert_eq!(screen(&mut ui), "external peer", "the peer echoes, or not");
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn keys_become_what_a_peer_expects_and_return_to_the_end() {
    let (mut ui, mut app) = terminal();
    for (key, mods, sent) in [
        (Key::Tab, 0, &b"\t"[..]),
        (Key::Up, 0, b"\x1b[A"),
        (Key::Escape, 0, b"\x1b"),
        (Key::Backspace, 0, &[0x7f]),
    ] {
        press(&mut ui, &mut app, key, mods);
        assert_eq!(app.take_input(), sent);
    }
    press(&mut ui, &mut app, Key::Character('é'), 0);
    assert_eq!(app.take_input(), "é".as_bytes());

    app.feed(&mut ui, &lines(100));
    settle(&mut ui, &mut app);
    let bottom = screen(&mut ui);
    press(&mut ui, &mut app, Key::PageUp, 0);
    assert_ne!(screen(&mut ui), bottom);
    typed(&mut ui, &mut app, "x");
    assert_eq!(screen(&mut ui), bottom);
    let (_, rows) = app.grid(&ui).unwrap();
    assert_eq!(bar(&mut ui).value, format!("{0}/{0}", 101 - rows));
    assert_eq!(app.take_input(), b"x");
}

#[test]
fn a_peer_that_stops_reading_loses_keys_but_nothing_grows() {
    let (mut ui, mut app) = terminal();
    for _ in 0..MAX_TEXT + 10 {
        ui.type_text("x");
        settle(&mut ui, &mut app);
    }
    assert_eq!(app.take_input().len(), MAX_TEXT);
}

#[test]
fn exit_closes_the_window_and_quit_does_too() {
    let (mut ui, mut app) = shell();
    typed(&mut ui, &mut app, "exit\n");
    assert!(app.closed);
    let (mut ui, mut app) = terminal();
    click(&mut ui, &mut app, "Quit");
    assert!(app.closed);
    let (mut ui, mut app) = shell();
    ui.backend_mut().pending.push_back(BackendEvent::CloseRequested);
    settle(&mut ui, &mut app);
    assert!(app.closed);
}

#[test]
fn a_command_runs_as_if_typed() {
    let (mut ui, mut app) = shell();
    app.command(&mut ui, "cat notes", &mut Files);
    settle(&mut ui, &mut app);
    assert!(screen(&mut ui).contains("hello from a file"));
    app.command(&mut ui, "exit", &mut Files);
    assert!(app.closed);
}

#[test]
fn the_title_says_which_it_is() {
    let intl = Intl::new(&["en"]);
    assert_eq!(intl.format(&Trash::title(false)), "Trash");
    assert_eq!(intl.format(&Trash::title(true)), "Terminal");
    assert_eq!(intl.format(&m::prompt()), ">_");
}

#[test]
fn losing_the_windows_focus_stops_nothing_and_repaints() {
    let (mut ui, mut app) = shell();
    let focused_pixels = ui.canvas().pixels().to_vec();
    ui.backend_mut().pending.push_back(BackendEvent::Focus(false));
    settle(&mut ui, &mut app);
    assert_ne!(ui.canvas().pixels(), focused_pixels.as_slice(), "the cursor shows it");
    ui.backend_mut().pending.push_back(BackendEvent::Focus(true));
    settle(&mut ui, &mut app);
    assert_eq!(ui.canvas().pixels(), focused_pixels.as_slice());
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn a_whole_session_goes_over_the_wire_to_a_real_window_server() {
    let server = Server::new(1024, 768).unwrap();
    let backend = LocalWindow::open(server, WIDTH, HEIGHT, "Trash").unwrap();
    let mut ui = Ui::open(backend, options(WIDTH, HEIGHT, "en")).unwrap();
    let mut app = Trash::shell(&mut ui);
    settle(&mut ui, &mut app);
    assert!(ui.backend().can_present(), "the server took the frame");
    for byte in "echo works".bytes() {
        let (usage, _) = ascii_key(byte).unwrap();
        for state in [KeyState::Press, KeyState::Release] {
            ui.backend_mut().input(Input::SeatKey { usage, state, modifiers: 0 }).unwrap();
        }
        settle(&mut ui, &mut app);
    }
    ui.backend_mut().input(Input::press(Key::Enter, Mods(0))).unwrap();
    settle(&mut ui, &mut app);
    assert_eq!(app.line(&ui, 1).trim_end(), "works");
    // What the toolkit drew is what's on the screen, and the window has the focus's title tab.
    let canvas = ui.canvas().pixels().to_vec();
    let backend = ui.backend_mut();
    let shown = backend.server.render().pixels().to_vec();
    assert!(shown.contains(&Theme::TAB));
    assert!(contains_row(&shown, 1024, &canvas[WIDTH as usize * 20..WIDTH as usize * 21]));
    // The server's close box and the window's close.
    assert_eq!(backend.server.window_count(), 1);
    backend.close().unwrap();
    assert_eq!(backend.server.window_count(), 0);
}
fn contains_row(screen: &[u32], width: usize, row: &[u32]) -> bool {
    screen.chunks(width).any(|line| line.windows(row.len()).any(|at| at == row))
}

#[test]
fn a_frame_waits_for_the_last_to_be_taken() {
    let mut backend = Headless::default();
    backend.hold_frames = true;
    let mut ui = Ui::open(backend, options(WIDTH, HEIGHT, "en")).unwrap();
    let mut app = Trash::shell(&mut ui);
    settle(&mut ui, &mut app);
    assert_eq!(ui.backend().frames, 1);
    typed(&mut ui, &mut app, "x");
    assert_eq!(ui.backend().frames, 1, "no second frame before the acknowledgement");
    ui.backend_mut().acknowledge();
    settle(&mut ui, &mut app);
    assert_eq!(ui.backend().frames, 2);
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn random_bytes_never_panic_and_never_leave_stale_pixels() {
    let (mut ui, mut app) = terminal();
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
        app.feed(&mut ui, &bytes);
        if round % 7 == 0 {
            settle(&mut ui, &mut app);
            assert_eq!(ui.backend().pixels, ui.canvas().pixels(), "round {round}");
        }
    }
}

/// A key on an Arabic keyboard: which one it is, what it is there, and with what held.
fn arabic(usage: u8, letter: char, mods: u8) -> Input {
    Input::Key { usage, logical: Key::Character(letter), state: KeyState::Press, mods: Mods(mods) }
}

#[test]
fn ctrl_and_alt_work_on_a_layout_that_isnt_latin() {
    let (mut ui, mut app) = terminal();
    // Ctrl-C is on the key with waw hamza, Alt-F on the key with beh.
    ui.input(arabic(0x06, 'ؤ', Mods::CTRL));
    settle(&mut ui, &mut app);
    assert_eq!(app.take_input(), [3]);
    ui.input(arabic(0x09, 'ب', Mods::ALT));
    settle(&mut ui, &mut app);
    assert_eq!(app.take_input(), b"\x1bf");
    // In the shell too.
    let (mut ui, mut app) = shell();
    typed(&mut ui, &mut app, "x");
    ui.input(arabic(0x06, 'ؤ', Mods::CTRL));
    settle(&mut ui, &mut app);
    assert!(screen(&mut ui).contains("^C"), "{}", screen(&mut ui));
}

#[test]
fn text_of_several_scalars_goes_in_whole_and_keys_with_no_meaning_do_nothing() {
    let (mut ui, mut app) = terminal();
    ui.input(arabic(0x05, 'ل', 0));
    ui.text("لا");
    settle(&mut ui, &mut app);
    assert_eq!(app.take_input(), "لا".as_bytes());
    // A modifier on its own doesn't move the view, or come out as an escape under Alt.
    app.feed(&mut ui, &lines(100));
    settle(&mut ui, &mut app);
    press(&mut ui, &mut app, Key::PageUp, 0);
    let older = screen(&mut ui);
    for key in [Key::Shift, Key::Control, Key::Alt, Key::Super, Key::CapsLock, Key::Menu, Key::Dead] {
        press(&mut ui, &mut app, key, Mods::ALT);
    }
    assert_eq!(app.take_input(), b"");
    assert_eq!(screen(&mut ui), older);
}

#[test]
fn a_seat_key_through_the_window_server_types_on_its_layout() {
    let mut server = Server::new(1024, 768).unwrap();
    server.set_layouts("ar");
    let backend = LocalWindow::open(server, WIDTH, HEIGHT, "Trash").unwrap();
    let mut ui = Ui::open(backend, options(WIDTH, HEIGHT, "en")).unwrap();
    let mut app = Trash::shell(&mut ui);
    settle(&mut ui, &mut app);
    for usage in [0x16, 0x05] {
        ui.backend_mut().input(Input::SeatKey { usage, state: KeyState::Press, modifiers: 0 }).unwrap();
        ui.backend_mut().input(Input::SeatKey { usage, state: KeyState::Release, modifiers: 0 }).unwrap();
        settle(&mut ui, &mut app);
    }
    assert!(screen(&mut ui).contains("سلا"), "{}", screen(&mut ui));
}

/// Everything drawn again on a new canvas, from what the terminal holds now, against what the backend had.
fn matches_a_full_repaint(ui: &mut Ui<Headless>, app: &mut Trash, at: &str) {
    settle(ui, app);
    let shown = ui.backend().pixels.clone();
    app.feed(ui, b"");
    let (width, height) = (ui.canvas().width(), ui.canvas().height());
    ui.backend_mut().pending.push_back(BackendEvent::Resize { width, height });
    settle(ui, app);
    let full = &ui.backend().pixels;
    if let Some(wrong) = shown.iter().zip(full).position(|(a, b)| a != b) {
        let (x, y) = (wrong as u32 % width, wrong as u32 / width);
        panic!("{at}: pixel {x}, {y} shows {:06x}, and a full repaint shows {:06x}", shown[wrong], full[wrong]);
    }
}
fn overlaps(a: Rect, b: Rect) -> bool {
    let both = a.intersect(b);
    both.w != 0 && both.h != 0
}

// What `Backend::present` is told is all that `Window::present_damage` copies to the window server.
#[test]
fn a_key_presents_two_cells_and_nothing_around_the_terminal() {
    // The default window, and the one the RISC-V desktop gives it.
    for (width, height) in [(WIDTH, HEIGHT), (1000, 700)] {
        let mut ui = window(width, height);
        let mut app = Trash::shell(&mut ui);
        settle(&mut ui, &mut app);
        let (scrollbar, older) = (bar(&mut ui).rect, button(&mut ui, "Older").rect);
        // The first key also tells the scrollbar how long a page is.
        press(&mut ui, &mut app, Key::Character('l'), 0);
        for letter in "s -l".chars() {
            let frames = ui.backend().frames;
            press(&mut ui, &mut app, Key::Character(letter), 0);
            assert_eq!(ui.backend().frames, frames + 1, "one present");
            let damage = ui.backend().last_damage.clone();
            assert_eq!(damage.len(), 1, "{damage:?}");
            assert_eq!((damage[0].w, damage[0].h), (2 * 8, 18), "{damage:?}");
            assert!(!overlaps(damage[0], scrollbar) && !overlaps(damage[0], older), "{damage:?}");
            matches_a_full_repaint(&mut ui, &mut app, "a key");
        }
        let frames = ui.backend().frames;
        press(&mut ui, &mut app, Key::Left, 0);
        assert_eq!(ui.backend().frames, frames + 1);
        assert_eq!(ui.backend().last_damage[0].h, 18, "the cursor moved along its row");
        matches_a_full_repaint(&mut ui, &mut app, "the cursor");
    }
}

#[test]
fn the_scrollbar_redraws_when_the_history_grows() {
    let (mut ui, mut app) = terminal();
    app.feed(&mut ui, &lines(100));
    matches_a_full_repaint(&mut ui, &mut app, "lines");
    let before = bar(&mut ui).value;
    app.feed(&mut ui, b"one more\r\n");
    settle(&mut ui, &mut app);
    assert_ne!(bar(&mut ui).value, before);
    matches_a_full_repaint(&mut ui, &mut app, "the scrollbar");
}

#[test]
fn random_keys_and_bytes_show_what_a_full_repaint_shows() {
    let rounds: u64 = std::env::var("TERM_FUZZ_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(60);
    let mut state = 0x9E3779B97F4A7C15u64;
    let mut next = move |limit: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % limit
    };
    for scale in [1, 2] {
        for peer in [false, true] {
            let mut ui = Ui::open(Headless::default(), UiOptions { scale: scale.into(), ..options(WIDTH, HEIGHT, "en") }).unwrap();
            let mut app = if peer { Trash::terminal(&mut ui) } else { Trash::shell(&mut ui) };
            settle(&mut ui, &mut app);
            for round in 0..rounds {
                let what = next(14);
                match what {
                    0..=3 => press(&mut ui, &mut app, Key::Character((b'a' + next(26) as u8) as char), 0),
                    4 => press(&mut ui, &mut app, Key::Enter, 0),
                    5 => press(&mut ui, &mut app, Key::Backspace, 0),
                    6 => press(&mut ui, &mut app, [Key::Left, Key::Right, Key::Up, Key::Down][next(4) as usize], 0),
                    7 => press(&mut ui, &mut app, [Key::PageUp, Key::PageDown][next(2) as usize], 0),
                    8 => press(&mut ui, &mut app, Key::Character(['l', 'c', 'u'][next(3) as usize]), Mods::CTRL),
                    9 => {
                        click(&mut ui, &mut app, ["Older", "Newer", "Clear"][next(3) as usize]);
                    }
                    10 => {
                        let delta = next(5) as i32 - 2;
                        ui.input(Input::Wheel { x: 200, y: 100, delta });
                        settle(&mut ui, &mut app);
                    }
                    11 => {
                        ui.backend_mut().pending.push_back(BackendEvent::Focus(next(2) == 0));
                        settle(&mut ui, &mut app);
                    }
                    12 => {
                        let (width, height) = (MIN_WIDTH * scale + next(400) as u32, MIN_HEIGHT * scale + next(300) as u32);
                        ui.backend_mut().pending.push_back(BackendEvent::Resize { width, height });
                        settle(&mut ui, &mut app);
                    }
                    _ => {
                        let bytes = lines(next(40) as usize);
                        if peer {
                            app.feed(&mut ui, &bytes);
                            app.feed(&mut ui, b"\x1b[3;3H\x1b[42mcolor\x1b[0m\x1b[?1049h\x1b[1;1Hfull\x1b[?1049l");
                        } else {
                            app.command(&mut ui, "help", &mut Files);
                        }
                    }
                }
                matches_a_full_repaint(&mut ui, &mut app, &format!("scale {scale}, peer {peer}, round {round}: {what}"));
            }
        }
    }
}

#[test]
fn virtual_keyboard_commits_and_shortcuts_reach_the_native_terminal_stream() {
    use oscar_ui::input::{EditCommand, Purpose, TextEdit};
    let (mut ui, mut app) = terminal();
    ui.frame().unwrap();
    for (i, command) in [
        EditCommand::Commit("é".into()),
        EditCommand::Key {
            key: Key::Character('c'),
            mods: Mods(Mods::CTRL),
        },
        EditCommand::Action,
    ]
    .into_iter()
    .enumerate()
    {
        let state = ui
            .backend()
            .text_input
            .clone()
            .expect("terminal input snapshot");
        assert_eq!(state.options.purpose, Purpose::Terminal);
        assert!(!state.complete && state.context.is_empty());
        ui.backend_mut()
            .pending
            .push_back(BackendEvent::TextEdit(TextEdit {
                session: 1,
                sequence: i as u32 + 1,
                widget: state.widget,
                revision: state.revision,
                command,
            }));
        settle(&mut ui, &mut app);
        ui.frame().unwrap();
        assert!(ui.backend().text_replies.last().unwrap().accepted);
    }
    assert_eq!(app.take_input(), "é\u{3}\r".as_bytes());
}
