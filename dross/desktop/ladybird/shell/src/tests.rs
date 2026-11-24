use super::*;
use oscar_desktop::protocol::Mods;

#[test]
fn native_find_and_zoom_shortcuts_preserve_text_modifiers() {
    for primary in [Mods::CTRL, Mods::SUPER] {
        assert_eq!(browser_command(Key::Character('f'), Mods(primary)), Some((36, 0, 0)));
        assert_eq!(browser_command(Key::Character('G'), Mods(primary | Mods::SHIFT)), Some((37, 0, 1)));
        assert_eq!(browser_command(Key::Character('g'), Mods(primary)), Some((37, 0, 0)));
        assert_eq!(browser_command(Key::Character('='), Mods(primary)), Some((38, 1, 0)));
        assert_eq!(browser_command(Key::Character('+'), Mods(primary | Mods::SHIFT)), Some((38, 1, 0)));
        assert_eq!(browser_command(Key::Character('-'), Mods(primary)), Some((38, (-1i32) as u32, 0)));
        assert_eq!(browser_command(Key::Character('0'), Mods(primary)), Some((38, 0, 0)));
    }
    for key in ['f', 'g', '=', '+', '-', '0'] {
        assert_eq!(browser_command(Key::Character(key), Mods(0)), None);
        assert_eq!(browser_command(Key::Character(key), Mods(Mods::CTRL | Mods::ALT)), None);
    }
}

#[test]
fn external_titles_fit_the_window_protocol() {
    use oscar_desktop::protocol::{Message, Packet};
    for title in [format!("data:text/html,{}", "x".repeat(4096)), "Page\nline\tname\0".into(), "\r\n".into()] {
        assert!(Packet::new(1, 1, Message::SetTitle(title.clone())).encode().is_err());
        let shown = window_title(&title);
        assert!(!shown.is_empty());
        assert!(Packet::new(1, 1, Message::SetTitle(shown)).encode().is_ok());
    }
    assert_eq!(window_title("Page\nline\tname\0"), "Page line name ");
}

#[test]
fn native_title_limit_preserves_whole_graphemes() {
    let family = format!("{}👩‍👩‍👧‍👦tail", "x".repeat(250));
    assert_eq!(window_title(&family), "x".repeat(250));
    let combining = "a\u{301}".repeat(100);
    assert_eq!(window_title(&combining), "a\u{301}".repeat(85));
    assert_eq!(window_title("短いタイトル 🐦"), "短いタイトル 🐦");
}
fn shell() -> Shell {
    let font = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fonts/NotoSans-Regular.ttf"
    ))
    .unwrap();
    let (mut value, mut effects) = Shell::new(&font, 800, 600).unwrap();
    value.effects(&mut effects).unwrap();
    let mut effects = value
        .chrome
        .set_tabs(
            &[Tab {
                id: TabId(1),
                title: "Page".into(),
                url: "about:blank".into(),
                can_go_back: false,
                can_go_forward: false,
                loading: false,
            }],
            TabId(1),
        )
        .unwrap();
    value.effects(&mut effects).unwrap();
    value.events.clear();
    value
}
fn event(shell: &mut Shell, event: Event) {
    let mut effects = shell.chrome.event(event, 1).unwrap();
    shell.effects(&mut effects).unwrap();
}
#[test]
fn stale_frame_cannot_survive_resize() {
    let mut shell = shell();
    let generation = shell.generation;
    let pixels = vec![0x66; 800 * 512 * 4];
    shell.frame(generation, 800, 512, &pixels).unwrap();
    shell.compose().unwrap();
    assert_eq!(shell.pixels.len(), 800 * 600);
    assert_eq!(shell.pixels[800 * 88], 0xff666666);
    shell.resize(600, 500).unwrap();
    assert!(shell.page.is_none());
    assert_eq!(shell.frame(generation, 800, 512, &pixels), Err(STALE));
    shell.compose().unwrap();
    assert_eq!(shell.pixels[600 * 88], 0xffffffff);
    assert_eq!(
        shell.frame(shell.generation, 600, 412, &[0; 4]),
        Err(INVALID)
    );
}
#[test]
fn address_navigation_reaches_engine_without_page_text() {
    let mut shell = shell();
    event(
        &mut shell,
        Event::Input(Input::press(Key::Character('l'), Mods(Mods::CTRL))),
    );
    event(&mut shell, Event::Text("https://example.test/".into()));
    event(&mut shell, Event::Input(Input::press(Key::Enter, Mods(0))));
    let navigation: Vec<_> = shell
        .events
        .iter()
        .filter(|value| value.event.kind == 10)
        .collect();
    assert_eq!(navigation.len(), 1);
    assert_eq!(navigation[0].event.tab, 1);
    assert_eq!(navigation[0].text, "https://example.test/");
    assert!(!shell.events.iter().any(|value| value.event.kind == 23));
}
#[test]
fn page_input_is_translated_below_controls() {
    let mut shell = shell();
    event(
        &mut shell,
        Event::Input(Input::Pointer {
            x: 20,
            y: 110,
            down: true,
        }),
    );
    event(
        &mut shell,
        Event::Input(Input::Pointer {
            x: 20,
            y: 110,
            down: false,
        }),
    );
    event(&mut shell, Event::Text("é".into()));
    let pointer = shell
        .events
        .iter()
        .find(|value| value.event.kind == 20)
        .unwrap();
    assert_eq!((pointer.event.x, pointer.event.y), (20, 22));
    assert!(
        shell
            .events
            .iter()
            .any(|value| value.event.kind == 23 && value.text == "é")
    );
}
#[test]
fn queue_is_bounded_and_logical_keys_preserve_unicode() {
    let mut shell = shell();
    for _ in 0..MAX_EVENTS {
        shell.enqueue(OwnedEvent::new(2, 0)).unwrap();
    }
    assert_eq!(shell.enqueue(OwnedEvent::new(2, 0)), Err(OVERFLOW));
    assert_eq!(logical_key(Key::Character('é')), 0xe9);
    assert_eq!(logical_key(Key::Enter), 0x110000);
    assert_eq!(logical_key(Key::Function(24)), 0x110118);
}
