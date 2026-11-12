use super::*;
use std::{path::Path, sync::Arc};

fn tab(id: u64, url: &str) -> Tab {
    Tab {
        id: TabId(id),
        title: format!("Page {id}"),
        url: url.into(),
        can_go_back: true,
        can_go_forward: false,
        loading: false,
    }
}
fn chrome() -> Chrome {
    let mut text = TextSystem::new(1 << 20);
    for name in [
        "NotoSans-Regular.ttf",
        "NotoSansArabic-Regular.ttf",
        "NotoSansHebrew-Regular.ttf",
    ] {
        let bytes = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../fonts")
                .join(name),
        )
        .unwrap();
        assert!(!text.register_owned(Arc::from(bytes)).is_empty());
    }
    let mut chrome = Chrome::new(text, Intl::new(&["en"])).unwrap();
    chrome
        .set_tabs(&[tab(1, "https://first.example/")], TabId(1))
        .unwrap();
    chrome
}
fn key(c: &mut Chrome, key: Key, mods: Mods) -> Effects {
    let mut effects = c.event(Event::Input(Input::press(key, mods)), 0).unwrap();
    let mut released = c
        .event(
            Event::Input(Input::Key {
                usage: 0,
                logical: key,
                state: KeyState::Release,
                mods,
            }),
            0,
        )
        .unwrap();
    effects.actions.append(&mut released.actions);
    effects.page_events.append(&mut released.page_events);
    effects.commands.append(&mut released.commands);
    effects
}
fn ctrl(c: &mut Chrome, key: char) -> Effects {
    key_with(c, Key::Character(key), Mods(Mods::CTRL))
}
fn key_with(c: &mut Chrome, k: Key, mods: Mods) -> Effects {
    key(c, k, mods)
}
fn type_text(c: &mut Chrome, text: &str) {
    for ch in text.chars() {
        c.event(
            Event::Input(Input::press(Key::Character(ch), Mods::default())),
            0,
        )
        .unwrap();
        c.event(Event::Text(ch.to_string()), 0).unwrap();
        c.event(
            Event::Input(Input::Key {
                usage: 0,
                logical: Key::Character(ch),
                state: KeyState::Release,
                mods: Mods::default(),
            }),
            0,
        )
        .unwrap();
    }
}
fn click(c: &mut Chrome, x: i32, y: i32) -> Vec<Action> {
    let mut a = c
        .event(Event::Input(Input::Pointer { x, y, down: true }), 0)
        .unwrap()
        .actions;
    a.extend(
        c.event(Event::Input(Input::Pointer { x, y, down: false }), 0)
            .unwrap()
            .actions,
    );
    a
}

#[test]
fn unfocused_pointer_activation_waits_for_real_focus_without_losing_the_click() {
    let mut c = chrome();
    assert_eq!(
        c.event(Event::Focus(false), 0).unwrap().page_events,
        [PageEvent::Focus(false)]
    );
    let down = c
        .event(
            Event::Input(Input::Pointer {
                x: 20,
                y: 100,
                down: true,
            }),
            1,
        )
        .unwrap();
    assert_eq!(
        down.page_events,
        [PageEvent::Input(Input::Pointer {
            x: 20,
            y: 12,
            down: true,
        })]
    );
    assert!(!c.window_focus, "a pointer cannot invent OS window focus");
    assert!(
        c.event(Event::Text("unfocused text".into()), 2)
            .unwrap()
            .page_events
            .is_empty()
    );
    assert!(
        c.event(
            Event::Input(Input::press(Key::Character('x'), Mods::default())),
            3,
        )
        .unwrap()
        .page_events
        .is_empty()
    );
    assert_eq!(
        c.event(Event::Focus(true), 4).unwrap().page_events,
        [PageEvent::Focus(true)]
    );
    assert_eq!(
        c.event(
            Event::Input(Input::Pointer {
                x: 20,
                y: 100,
                down: false,
            }),
            5,
        )
        .unwrap()
        .page_events,
        [PageEvent::Input(Input::Pointer {
            x: 20,
            y: 12,
            down: false,
        })]
    );
    assert!(!c.pointer_down && c.captured.is_none());
}

#[test]
fn unfocused_pointer_capture_stays_with_the_page_across_chrome() {
    let mut c = chrome();
    c.event(
        Event::Input(Input::Pointer {
            x: 20,
            y: 100,
            down: true,
        }),
        0,
    )
    .unwrap();
    c.event(Event::Focus(false), 1).unwrap();
    for (now, down) in [(2, true), (3, false)] {
        let effects = c
            .event(
                Event::Input(Input::Pointer {
                    x: 120,
                    y: 48,
                    down,
                }),
                now,
            )
            .unwrap();
        assert_eq!(
            effects.page_events,
            [PageEvent::Input(Input::Pointer {
                x: 120,
                y: -40,
                down,
            })]
        );
        assert!(effects.actions.is_empty());
        assert!(c.page_focus, "capture must not retarget into chrome");
        assert!(!c.page_focused(), "OS focus is still absent");
        assert!(!c.window_focus);
    }
    assert!(!c.pointer_down && c.captured.is_none());
    c.event(Event::Focus(true), 4).unwrap();
    let fresh = c
        .event(
            Event::Input(Input::Pointer {
                x: 120,
                y: 48,
                down: true,
            }),
            5,
        )
        .unwrap();
    assert!(fresh.page_events.is_empty());
    assert!(!c.page_focused(), "only a new gesture can enter chrome");
}

#[test]
fn address_select_edit_submit_and_callback_use_real_controls() {
    let mut c = chrome();
    let effects = ctrl(&mut c, 'l');
    assert!(!c.page_focused());
    assert!(effects.page_events.is_empty());
    assert_eq!(
        c.ui.get(c.address).unwrap().selection(),
        0.."https://first.example/".len()
    );
    type_text(&mut c, "https://example.test/café?q=שלום");
    let mut updated = tab(1, "https://redirect.example/");
    updated.title = "Changed during edit".into();
    c.set_tabs(&[updated.clone()], TabId(1)).unwrap();
    assert_eq!(c.address_text(), "https://example.test/café?q=שלום");
    let e = key(&mut c, Key::Enter, Mods::default());
    assert_eq!(
        e.actions,
        [Action::Navigate {
            tab: TabId(1),
            url: "https://example.test/café?q=שלום".into()
        }]
    );
    assert!(c.page_focused());
    c.set_tabs(&[updated.clone()], TabId(1)).unwrap();
    assert_eq!(
        c.address_text(),
        "https://example.test/café?q=שלום",
        "keep submitted draft until a genuine URL change"
    );
    updated.url = "https://example.test/caf%C3%A9?q=%D7%A9%D7%9C%D7%95%D7%9D".into();
    c.set_tabs(&[updated.clone()], TabId(1)).unwrap();
    assert_eq!(c.address_text(), updated.url);
}

#[test]
fn preedit_is_composed_once_and_unicode_deletion_uses_graphemes() {
    let mut c = chrome();
    ctrl(&mut c, 'l');
    c.event(
        Event::Preedit(Preedit {
            utf8: "に".into(),
            cursor: Some(3),
            segments: vec![oscar_ui::PreeditSegment {
                len: 3,
                emphasis: true,
            }],
        }),
        0,
    )
    .unwrap();
    assert_eq!(c.ui.get(c.address).unwrap().composing(), Some("に"));
    c.event(Event::Text("日本".into()), 0).unwrap();
    assert_eq!(c.address_text(), "日本");
    ctrl(&mut c, 'a');
    type_text(&mut c, "e\u{301}🇺🇸");
    key(&mut c, Key::Backspace, Mods::default());
    assert_eq!(c.address_text(), "e\u{301}");
    key(&mut c, Key::Backspace, Mods::default());
    assert_eq!(c.address_text(), "");
}

#[test]
fn asynchronous_paste_failure_and_tab_change_cannot_retarget_text() {
    let mut c = chrome();
    ctrl(&mut c, 'l');
    assert!(ctrl(&mut c, 'v').commands.contains(&Command::ClipboardRead));
    c.event(Event::Clipboard(Err("native read timed out")), 0)
        .unwrap();
    assert_eq!(c.address_text(), "https://first.example/");
    assert!(
        ctrl(&mut c, 'v').commands.contains(&Command::ClipboardRead),
        "failure must allow a real retry"
    );
    c.event(Event::Clipboard(Ok("https://pasted.example/".into())), 0)
        .unwrap();
    assert_eq!(c.address_text(), "https://pasted.example/");
    ctrl(&mut c, 'a');
    assert!(
        ctrl(&mut c, 'c')
            .commands
            .contains(&Command::ClipboardWrite("https://pasted.example/".into()))
    );
    ctrl(&mut c, 'v');
    c.set_tabs(
        &[
            tab(1, "https://first.example/"),
            tab(2, "https://second.example/"),
        ],
        TabId(2),
    )
    .unwrap();
    c.event(Event::Clipboard(Ok("stale".into())), 0).unwrap();
    assert_eq!(c.address_text(), "https://second.example/");
}

#[test]
fn tab_buttons_activate_close_and_new_tab_focus_only_emit_runtime_actions() {
    let mut c = chrome();
    let tabs = [
        tab(1, "https://first.example/"),
        tab(2, "https://second.example/"),
    ];
    c.set_tabs(&tabs, TabId(1)).unwrap();
    let info =
        c.ui.describe()
            .into_iter()
            .find(|i| i.id == c.tabs_widget)
            .unwrap();
    let rect = info.items[1].rect;
    assert_eq!(
        click(&mut c, rect.x + 8, rect.y + 8),
        [Action::Activate(TabId(2))]
    );
    assert_eq!(
        c.active(),
        Some(TabId(1)),
        "only Servo's actual activation changes the shell model"
    );
    c.set_tabs(&tabs, TabId(2)).unwrap();
    assert_eq!(c.address_text(), tabs[1].url);
    assert_eq!(
        click(&mut c, rect.x + rect.w as i32 - 10, rect.y + 12),
        [Action::Close(TabId(2))]
    );
    assert_eq!(ctrl(&mut c, 't').actions, [Action::NewTab]);
    let next = [tabs[0].clone(), tabs[1].clone(), tab(3, "about:blank")];
    c.set_tabs(&next, TabId(3)).unwrap();
    assert!(!c.page_focused());
    assert_eq!(
        c.ui.get(c.address).unwrap().selection(),
        0.."about:blank".len()
    );
    assert_eq!(ctrl(&mut c, 'w').actions, [Action::Close(TabId(3))]);
}

#[test]
fn page_viewport_pointer_capture_caret_and_pixels_share_one_offset() {
    let mut c = chrome();
    c.resize(500, 300).unwrap();
    let v = c.viewport();
    assert_eq!(v, Rect::new(0, 88, 500, 212));
    assert_eq!(
        c.event(
            Event::Input(Input::Pointer {
                x: 20,
                y: 100,
                down: true
            }),
            0
        )
        .unwrap()
        .page_events,
        [PageEvent::Input(Input::Pointer {
            x: 20,
            y: 12,
            down: true
        })]
    );
    assert_eq!(
        c.event(
            Event::Input(Input::Pointer {
                x: 20,
                y: 10,
                down: false
            }),
            0
        )
        .unwrap()
        .page_events,
        [PageEvent::Input(Input::Pointer {
            x: 20,
            y: -78,
            down: false
        })]
    );
    assert!(
        c.event(
            Event::Input(Input::Wheel {
                x: 20,
                y: 20,
                delta: 1
            }),
            0
        )
        .unwrap()
        .page_events
        .is_empty()
    );
    assert_eq!(
        c.event(
            Event::Input(Input::Wheel {
                x: 20,
                y: 100,
                delta: -2
            }),
            0
        )
        .unwrap()
        .page_events,
        [PageEvent::Input(Input::Wheel {
            x: 20,
            y: 12,
            delta: -2
        })]
    );
    let state = c.page_text_state(TextState {
        enabled: true,
        content_type: ContentType::Text,
        caret_rect: Rect::new(4, 5, 1, 15),
    });
    assert_eq!(state.caret_rect, Rect::new(4, 93, 1, 15));
    let rgba = [12, 34, 56, 255].repeat(v.w as usize * v.h as usize);
    let mut out = Vec::new();
    c.compose(
        Some(PageFrame {
            width: v.w,
            height: v.h,
            rgba: &rgba,
        }),
        &mut out,
    )
    .unwrap();
    assert_eq!(out.len(), 500 * 300);
    assert!(out[500 * 88..].iter().all(|pixel| *pixel == 0xff0c2238));
    assert!(out[..500 * 88].iter().any(|pixel| *pixel != 0xff0c2238));
    assert!(
        out[500 * 84..500 * 88]
            .iter()
            .all(|pixel| *pixel == c.ui.theme().face),
        "unused chrome must retain the native face background"
    );
    let before = out.clone();
    assert!(
        c.compose(
            Some(PageFrame {
                width: 1,
                height: 1,
                rgba: &[0; 4]
            }),
            &mut out
        )
        .is_err()
    );
    assert_eq!(out, before);
}

#[test]
fn rich_text_revision_rejects_stale_edits_and_invalid_url_keeps_draft() {
    let mut c = chrome();
    ctrl(&mut c, 'l');
    let state = c.ui.backend().text_input.clone().unwrap();
    assert_eq!(state.options.purpose, input::Purpose::Url);
    assert_eq!(state.options.action, input::EnterAction::Go);
    let edit = input::TextEdit {
        session: 7,
        sequence: 1,
        widget: state.widget,
        revision: state.revision,
        command: input::EditCommand::Commit("bad address".into()),
    };
    let accepted = c.event(Event::TextEdit(edit.clone()), 0).unwrap();
    assert!(
        accepted
            .commands
            .iter()
            .any(|cmd| matches!(cmd,Command::TextReply(r) if r.accepted))
    );
    let rejected = c.event(Event::TextEdit(edit), 0).unwrap();
    assert!(
        rejected
            .commands
            .iter()
            .any(|cmd| matches!(cmd,Command::TextReply(r) if !r.accepted))
    );
    key(&mut c, Key::Enter, Mods::default());
    c.navigate_error(TabId(1), "unrendered parser internals")
        .unwrap();
    assert!(!c.page_focused());
    assert_eq!(c.address_text(), "bad address");
    assert!(
        c.ui.describe()
            .into_iter()
            .any(|i| i.id == c.error && i.shown && i.name == "Enter a valid address.")
    );
}

#[test]
fn unchanged_snapshot_stays_idle_and_many_tabs_keep_active_reachable() {
    let mut c = chrome();
    assert!(
        !c.set_tabs(&[tab(1, "https://first.example/")], TabId(1))
            .unwrap()
            .redraw
    );
    let tabs: Vec<_> = (1..=40)
        .map(|i| tab(i, &format!("https://{i}.example/")))
        .collect();
    c.set_tabs(&tabs, TabId(40)).unwrap();
    assert!(c.visible.contains(&TabId(40)));
    assert_eq!(
        key(&mut c, Key::Tab, Mods(Mods::CTRL)).actions,
        [Action::Activate(TabId(1))]
    );
    assert!(!c.set_tabs(&tabs, TabId(40)).unwrap().redraw);
    let address =
        c.ui.describe()
            .into_iter()
            .find(|i| i.id == c.address)
            .unwrap()
            .rect;
    assert!(address.y + address.h as i32 <= CHROME_HEIGHT as i32 && address.w > 100);
    assert!(
        c.set_tabs(&[tabs[0].clone(), tabs[0].clone()], TabId(1))
            .is_err()
    );
}

#[test]
fn measured_800px_layout_and_pointer_targets() {
    let mut one = chrome();
    assert_eq!(click(&mut one, 198, 16), [Action::NewTab]);
    let mut c = chrome();
    c.set_tabs(
        &[
            tab(1, "https://first.example/"),
            tab(2, "https://second.example/"),
        ],
        TabId(1),
    )
    .unwrap();
    let descriptions = c.ui.describe();
    let tabs = descriptions.iter().find(|i| i.id == c.tabs_widget).unwrap();
    let address = descriptions.iter().find(|i| i.id == c.address).unwrap();
    println!(
        "800px chrome: viewport={:?}, tabs={:?}, address={:?}",
        c.viewport(),
        tabs.items.iter().map(|i| i.rect).collect::<Vec<_>>(),
        address.rect
    );
    assert_eq!(tabs.items[0].rect, Rect::new(4, 4, 180, 24));
    assert_eq!(tabs.items[1].rect, Rect::new(184, 4, 180, 24));
    assert_eq!(click(&mut c, 378, 16), [Action::NewTab]);
    assert_eq!(click(&mut c, 354, 16), [Action::Close(TabId(2))]);
    assert_eq!(click(&mut c, 210, 16), [Action::Activate(TabId(2))]);
    assert_eq!(click(&mut c, address.rect.x + 8, address.rect.y + 8), []);
    assert!(!c.page_focused());
}

#[test]
fn focus_loss_cancels_paste_and_escape_restores_the_actual_url() {
    let mut c = chrome();
    ctrl(&mut c, 'l');
    type_text(&mut c, "bad address");
    key(&mut c, Key::Enter, Mods::default());
    c.navigate_error(TabId(1), "parser detail").unwrap();
    let error =
        c.ui.describe()
            .into_iter()
            .find(|i| i.id == c.error)
            .unwrap();
    assert!(error.shown && error.rect.y + error.rect.h as i32 <= CHROME_HEIGHT as i32);
    ctrl(&mut c, 'v');
    c.event(Event::Focus(false), 0).unwrap();
    c.event(Event::Text("late".into()), 0).unwrap();
    c.event(Event::Clipboard(Ok("late paste".into())), 0)
        .unwrap();
    assert_eq!(c.address_text(), "bad address");
    c.event(Event::Focus(true), 0).unwrap();
    key(&mut c, Key::Escape, Mods::default());
    assert!(c.page_focused());
    assert_eq!(c.address_text(), "https://first.example/");
    assert!(
        !c.ui
            .describe()
            .into_iter()
            .find(|i| i.id == c.error)
            .unwrap()
            .shown
    );
}

#[test]
fn cursor_reentry_and_physical_shortcut_release_preserve_input_ownership() {
    let mut c = chrome();
    let hover = |c: &mut Chrome, x, y| {
        c.event(Event::Input(Input::Pointer { x, y, down: false }), 0)
            .unwrap()
    };
    assert!(
        hover(&mut c, 120, 48)
            .commands
            .contains(&Command::Cursor(Cursor::IBeam))
    );
    assert!(
        !hover(&mut c, 120, 120)
            .commands
            .iter()
            .any(|c| matches!(c, Command::Cursor(_)))
    );
    assert!(
        hover(&mut c, 120, 48)
            .commands
            .contains(&Command::Cursor(Cursor::IBeam))
    );
    let pressed = c
        .event(
            Event::Input(Input::Key {
                usage: 0x15,
                logical: Key::Character('R'),
                state: KeyState::Press,
                mods: Mods(Mods::CTRL | Mods::SHIFT),
            }),
            0,
        )
        .unwrap();
    assert_eq!(pressed.actions, [Action::Reload(TabId(1))]);
    let released = c
        .event(
            Event::Input(Input::Key {
                usage: 0x15,
                logical: Key::Character('r'),
                state: KeyState::Release,
                mods: Mods::default(),
            }),
            0,
        )
        .unwrap();
    assert!(released.page_events.is_empty());
}
