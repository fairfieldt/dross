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
    let mut effects = shell.input(event, 1).unwrap();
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

fn key(tab: u64, logical: Key, state: u32, mods: u8) -> OwnedEvent {
    let mut event = OwnedEvent::new(22, tab);
    event.event.code = logical_key(logical);
    event.event.device = 4;
    event.event.flags = state;
    event.event.modifiers = u32::from(mods);
    event
}
fn text(tab: u64, value: &str) -> OwnedEvent {
    let mut event = OwnedEvent::new(23, tab);
    event.text = value.into();
    event
}

#[test]
fn committed_text_pairs_across_polls_without_changing_logical_key() {
    for (logical, committed) in [('a', "a"), ('é', "é"), ('x', "'x"), ('ل', "لا")] {
        let mut shell = shell();
        shell.enqueue(key(1, Key::Character(logical), 1, Mods::SHIFT)).unwrap();
        // A quiet poll and an unrelated frame acknowledgement are not text boundaries.
        assert!(shell.events.pop_front().is_none());
        shell.enqueue(OwnedEvent::new(3, 0)).unwrap();
        assert_eq!(shell.events.pop_front().unwrap().event.kind, 3);
        assert!(shell.events.pop_front().is_none());
        shell.enqueue(text(1, committed)).unwrap();
        let event = shell.events.pop_front().unwrap();
        assert_eq!((event.event.kind, event.event.tab, event.event.count), (22, 1, 1));
        assert_eq!(event.text, committed);
        assert_eq!(event.event.code, logical as u32);
        assert_eq!((event.event.flags, event.event.device, event.event.modifiers), (1, 4, u32::from(Mods::SHIFT)));
        assert!(shell.events.is_empty());
        assert!(shell.pending_text_key.is_none());
    }
}

#[test]
fn key_release_focus_actions_and_other_tabs_end_pending_text() {
    for boundary in [key(1, Key::Character('a'), 2, 0), OwnedEvent::new(25, 1), OwnedEvent::new(15, 2), text(2, "other")] {
        let mut shell = shell();
        shell.enqueue(key(1, Key::Character('a'), 0, 0)).unwrap();
        let kind = boundary.event.kind;
        shell.enqueue(boundary).unwrap();
        let first = shell.events.pop_front().unwrap();
        assert_eq!((first.event.kind, first.event.tab, first.event.count), (22, 1, 1));
        assert!(first.text.is_empty());
        assert_eq!(shell.events.pop_front().unwrap().event.kind, kind);
        assert!(shell.pending_text_key.is_none());
    }
    let mut shell = shell();
    shell.enqueue(key(1, Key::Character('a'), 0, 0)).unwrap();
    shell.enqueue(key(1, Key::Character('b'), 0, 0)).unwrap();
    assert!(shell.events.pop_front().unwrap().text.is_empty());
    shell.enqueue(text(1, "b")).unwrap();
    assert_eq!(shell.events.pop_front().unwrap().text, "b");
}

#[test]
fn dead_keys_and_standalone_ime_commits_preserve_order() {
    let mut shell = shell();
    shell.enqueue(key(1, Key::Dead, 0, 0)).unwrap();
    shell.enqueue(key(1, Key::Dead, 2, 0)).unwrap();
    for _ in 0..2 {
        let event = shell.events.pop_front().unwrap();
        assert_eq!(event.event.count, 1);
        assert!(event.text.is_empty());
    }
    shell.enqueue(key(1, Key::Character('e'), 0, 0)).unwrap();
    let preedit = OwnedEvent::new(24, 1);
    shell.enqueue(preedit).unwrap();
    shell.enqueue(text(1, "かな")).unwrap();
    shell.enqueue(key(1, Key::Character('1'), 0, 0)).unwrap();
    shell.enqueue(text(1, "1")).unwrap();
    let events: Vec<_> = shell.events.into_iter().map(|event| (event.event.kind, event.text)).collect();
    assert_eq!(events, [(22, "".into()), (24, "".into()), (23, "かな".into()), (22, "1".into())]);
}

#[test]
fn shortcut_keys_do_not_capture_independent_text() {
    for modifier in [Mods::CTRL, Mods::SUPER, Mods::ALT] {
        let mut shell = shell();
        shell.enqueue(key(1, Key::Character('a'), 0, modifier)).unwrap();
        shell.enqueue(text(1, "commit")).unwrap();
        let key = shell.events.pop_front().unwrap();
        assert_eq!(key.event.count, 1);
        assert!(key.text.is_empty());
        assert_eq!(shell.events.pop_front().unwrap().event.kind, 23);
    }
}

#[test]
fn pending_key_counts_towards_the_queue_bound() {
    let mut shell = shell();
    for _ in 0..MAX_EVENTS - 1 { shell.enqueue(OwnedEvent::new(3, 0)).unwrap(); }
    shell.enqueue(key(1, Key::Character('a'), 0, 0)).unwrap();
    assert_eq!(shell.enqueue(OwnedEvent::new(3, 0)), Err(OVERFLOW));
    // Pairing replaces the pending key, so it requires no extra queue slot.
    shell.enqueue(text(1, "a")).unwrap();
    assert_eq!(shell.events.len(), MAX_EVENTS);
    assert_eq!(shell.events.back().unwrap().text, "a");
}

#[test]
fn chrome_consumed_shortcut_flushes_page_key_before_navigation() {
    let mut shell = shell();
    event(&mut shell, Event::Input(Input::Pointer { x: 20, y: 110, down: true }));
    event(&mut shell, Event::Input(Input::Pointer { x: 20, y: 110, down: false }));
    shell.events.clear();
    event(&mut shell, Event::Input(Input::press(Key::Character('a'), Mods(0))));
    assert!(shell.pending_text_key.is_some());
    event(&mut shell, Event::Input(Input::press(Key::Character('t'), Mods(Mods::CTRL))));
    let first = shell.events.pop_front().unwrap();
    assert_eq!((first.event.kind, first.event.tab, first.event.count), (22, 1, 1));
    assert!(first.text.is_empty());
    assert!(shell.events.iter().any(|event| event.event.kind == 14));
    assert!(shell.pending_text_key.is_none());
}
