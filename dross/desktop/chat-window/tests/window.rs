use oscar_chat_window::{ChatWindow, Failure, HEIGHT, Request, WIDTH, m, sample_conversation};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{Event, Headless, Input, Key, Mods, Role, Scale, Ui, UiOptions};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn desktop() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}
fn text() -> TextSystem {
    let mut system = TextSystem::new(1 << 20);
    for font in [
        "fonts/NotoSans-Regular.ttf",
        "fonts/NotoSansArabic-Regular.ttf",
        "fonts/NotoSansHebrew-Regular.ttf",
        "fonts/NotoSansDevanagari-Regular.ttf",
        "fonts/NotoSansThai-Regular.ttf",
        "fonts/cjk/NotoSansCJKjp-Regular.otf",
    ] {
        let file = desktop().join(font);
        let bytes = fs::read(&file)
            .unwrap_or_else(|_| panic!("{} missing; run fonts/fetch.sh", file.display()));
        system.register(Box::leak(bytes.into_boxed_slice()));
    }
    system
}
fn opened() -> (Ui<Headless>, ChatWindow) {
    let options = UiOptions {
        width: WIDTH,
        height: HEIGHT,
        scale: Scale::ONE,
        text: text(),
        intl: Intl::new(&["en"]),
    };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let window = ChatWindow::build(&mut ui);
    ui.frame().unwrap();
    (ui, window)
}
/// Runs the application's loop until nothing is left to do.
fn settle(ui: &mut Ui<Headless>, window: &mut ChatWindow) {
    let now = ui.backend().clock;
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => return,
            event => window.handle(ui, event),
        }
    }
}
fn key(ui: &mut Ui<Headless>, key: Key) {
    ui.input(Input::press(key, Mods::default()));
}
fn typed(ui: &mut Ui<Headless>, text: &str) {
    ui.type_text(text);
}
fn input_value(ui: &mut Ui<Headless>) -> String {
    ui.find(Role::TextField, "Message").unwrap().value
}

#[test]
fn enter_sends_once_and_waits_for_the_reply() {
    let (mut ui, mut w) = opened();
    typed(&mut ui, "hi Oscar");
    key(&mut ui, Key::Enter);
    settle(&mut ui, &mut w);
    assert_eq!(w.take_requests(), [Request::Send("hi Oscar".into())]);
    assert!(w.is_busy());
    assert_eq!(input_value(&mut ui), "");
    assert!(ui.find(Role::Label, "Oscar is typing…").is_some());
    typed(&mut ui, "again");
    key(&mut ui, Key::Enter);
    settle(&mut ui, &mut w);
    assert!(w.take_requests().is_empty());
    assert_eq!(input_value(&mut ui), "again", "kept for later");
    w.reply_start(&mut ui);
    w.reply_text(&mut ui, "Scram!");
    w.reply_done(&mut ui);
    assert!(!w.is_busy());
    assert!(ui.find(Role::Label, "Scram!").is_some());
    assert!(ui.find(Role::Label, "Oscar is typing…").is_none());
    key(&mut ui, Key::Enter);
    settle(&mut ui, &mut w);
    assert_eq!(w.take_requests(), [Request::Send("again".into())]);
}

#[test]
fn the_send_button_sends_and_is_disabled_while_waiting() {
    let (mut ui, mut w) = opened();
    typed(&mut ui, "hello");
    settle(&mut ui, &mut w);
    let send = ui.find(Role::Button, "Send").unwrap();
    assert!(send.enabled);
    ui.invoke(send.id, oscar_ui::Action::Activate);
    settle(&mut ui, &mut w);
    assert_eq!(w.take_requests(), [Request::Send("hello".into())]);
    assert!(!ui.find(Role::Button, "Send").unwrap().enabled);
    assert!(!ui.find(Role::Button, "Clear").unwrap().enabled);
}

#[test]
fn blank_messages_are_not_sent() {
    let (mut ui, mut w) = opened();
    typed(&mut ui, "   ");
    key(&mut ui, Key::Enter);
    settle(&mut ui, &mut w);
    assert!(w.take_requests().is_empty());
    assert!(!w.is_busy());
}

#[test]
fn a_failed_reply_gives_the_message_back() {
    let (mut ui, mut w) = opened();
    typed(&mut ui, "hello");
    key(&mut ui, Key::Enter);
    settle(&mut ui, &mut w);
    w.take_requests();
    w.reply_start(&mut ui);
    w.reply_failed(&mut ui, &Failure::Unreachable);
    assert!(!w.is_busy());
    assert_eq!(input_value(&mut ui), "hello");
    assert!(ui.find(Role::Label, "Can't reach the server").is_some());
    assert!(
        ui.find(Role::Label, "hello").is_none(),
        "taken out of the transcript"
    );
    key(&mut ui, Key::Enter);
    settle(&mut ui, &mut w);
    assert_eq!(w.take_requests(), [Request::Send("hello".into())]);
}

/// Keys as the window server delivers them, read in a batch by the event loop.
fn delivered(ui: &mut Ui<Headless>, keys: impl IntoIterator<Item = Key>) {
    for key in keys {
        let input = Input::press(key, Mods::default());
        let pending = &mut ui.backend_mut().pending;
        pending.push_back(oscar_ui::BackendEvent::Input(input));
        if let Key::Character(c) = key {
            pending.push_back(oscar_ui::BackendEvent::Text(c.to_string()));
        }
    }
}

#[test]
fn text_typed_right_after_enter_stays_out_of_the_sent_message() {
    let (mut ui, mut w) = opened();
    delivered(
        &mut ui,
        "first"
            .chars()
            .map(Key::Character)
            .chain([Key::Enter])
            .chain("second".chars().map(Key::Character)),
    );
    settle(&mut ui, &mut w);
    assert_eq!(w.take_requests(), [Request::Send("first".into())]);
    assert_eq!(input_value(&mut ui), "second");
}

#[test]
fn a_failure_keeps_whatever_was_typed_since() {
    let (mut ui, mut w) = opened();
    delivered(
        &mut ui,
        "first"
            .chars()
            .map(Key::Character)
            .chain([Key::Enter])
            .chain("second".chars().map(Key::Character)),
    );
    settle(&mut ui, &mut w);
    w.reply_failed(&mut ui, &Failure::Other("boom".into()));
    assert_eq!(input_value(&mut ui), "second");
    assert!(ui.find(Role::Label, "Failed: boom").is_some());
}

#[test]
fn clear_removes_the_transcript_and_resets() {
    let (mut ui, mut w) = opened();
    w.say(&mut ui, "hello");
    w.take_requests();
    w.reply_start(&mut ui);
    w.reply_text(&mut ui, "Scram!");
    w.reply_done(&mut ui);
    let clear = ui.find(Role::Button, "Clear").unwrap();
    ui.invoke(clear.id, oscar_ui::Action::Activate);
    settle(&mut ui, &mut w);
    assert_eq!(w.take_requests(), [Request::Reset]);
    assert!(ui.find(Role::Label, "Scram!").is_none());
    assert!(ui.find(Role::Label, "You").is_none());
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
}

#[test]
fn page_keys_scroll_the_transcript_from_the_input_box() {
    let (mut ui, mut w) = opened();
    for round in 0..20 {
        w.say(&mut ui, &format!("message {round}"));
        w.take_requests();
        w.reply_start(&mut ui);
        w.reply_text(&mut ui, "Scram!");
        w.reply_done(&mut ui);
    }
    settle(&mut ui, &mut w);
    let info = |ui: &mut Ui<Headless>| {
        ui.describe()
            .into_iter()
            .find(|i| i.role == Role::ScrollArea)
            .unwrap()
            .value
    };
    let at_end = info(&mut ui);
    let (offset, max) = at_end.split_once('/').unwrap();
    assert_eq!(offset, max, "the newest is showing");
    key(&mut ui, Key::PageUp);
    settle(&mut ui, &mut w);
    assert_ne!(info(&mut ui), at_end);
    key(&mut ui, Key::PageDown);
    settle(&mut ui, &mut w);
    assert_eq!(info(&mut ui), at_end);
}

#[test]
fn typing_returns_to_the_input_box_from_a_button() {
    let (mut ui, mut w) = opened();
    let send = ui.find(Role::Button, "Send").unwrap();
    ui.focus(send.id);
    // Keys a focused button doesn't take go to the program, which sends typing back.
    typed(&mut ui, "x");
    settle(&mut ui, &mut w);
    assert_eq!(input_value(&mut ui), "x");
}

#[test]
fn close_is_the_programs_to_handle() {
    let (mut ui, mut w) = opened();
    ui.backend_mut()
        .pending
        .push_back(oscar_ui::BackendEvent::CloseRequested);
    settle(&mut ui, &mut w);
    assert!(w.closed);
}

#[test]
fn a_streaming_reply_redraws_without_redrawing_everything_else() {
    let (mut ui, mut w) = opened();
    w.say(&mut ui, "hello");
    w.take_requests();
    w.reply_start(&mut ui);
    settle(&mut ui, &mut w);
    w.reply_text(&mut ui, "Scram!");
    settle(&mut ui, &mut w);
    let damage = ui.backend().last_damage.clone();
    assert!(!damage.is_empty());
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
    let area: u64 = damage.iter().map(|r| r.w as u64 * r.h as u64).sum();
    assert!(area * 3 < WIDTH as u64 * HEIGHT as u64, "{damage:?}");
}

#[test]
fn any_message_id_renders() {
    let intl = Intl::new(&["en"]);
    assert_eq!(intl.format(&m::title()), "Oscar");
}

#[test]
fn golden_conversation() {
    let (mut ui, mut w) = opened();
    sample_conversation(&mut w, &mut ui);
    settle(&mut ui, &mut w);
    let canvas = ui.canvas();
    let (width, height) = (canvas.width(), canvas.height());
    let actual = desktop().join("target/ui-actual");
    fs::create_dir_all(&actual).unwrap();
    let write = |path: &Path| {
        let file = fs::File::create(path).unwrap();
        let mut encoder = png::Encoder::new(file, width, height);
        encoder.set_color(png::ColorType::Rgb);
        let mut writer = encoder.write_header().unwrap();
        let bytes: Vec<u8> = canvas
            .pixels()
            .iter()
            .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
            .collect();
        writer.write_image_data(&bytes).unwrap();
    };
    write(&actual.join("chat.png"));
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("golden");
    let line = oscar_ui_hash(width, height, canvas.pixels());
    if std::env::var_os("UPDATE_GOLDENS").is_some() {
        write(&golden.join("chat.png"));
        fs::write(golden.join("manifest.txt"), format!("chat {line}\n")).unwrap();
    } else {
        let expected = fs::read_to_string(golden.join("manifest.txt")).unwrap_or_default();
        assert_eq!(
            expected.trim(),
            format!("chat {line}"),
            "compare target/ui-actual/chat.png with chat-window/golden"
        );
    }
    assert_eq!(ui.backend().pixels, canvas.pixels());
}

fn oscar_ui_hash(width: u32, height: u32, pixels: &[u32]) -> String {
    format!(
        "{width} {height} {:016x}",
        oscar_chat_window::hash(width, height, pixels)
    )
}

#[test]
fn waiting_for_the_server_keeps_one_empty_reply_and_says_so() {
    let (mut ui, mut w) = opened();
    w.say(&mut ui, "hello");
    w.take_requests();
    w.reply_start(&mut ui);
    w.waiting(&mut ui);
    w.reply_start(&mut ui);
    w.waiting(&mut ui);
    settle(&mut ui, &mut w);
    assert!(ui.find(Role::Label, "Waiting for the server…").is_some());
    assert_eq!(
        ui.describe()
            .iter()
            .filter(|i| i.role == Role::Label && i.name == "Oscar")
            .count(),
        1
    );
    w.reply_text(&mut ui, "Scram!");
    assert!(
        ui.find(Role::Label, "Waiting for the server…").is_none(),
        "the reply is arriving"
    );
    assert!(ui.find(Role::Label, "Oscar is typing…").is_some());
    w.reply_done(&mut ui);
    assert!(ui.find(Role::Label, "Scram!").is_some());
    assert!(ui.find(Role::Label, "Oscar is typing…").is_none());
}
