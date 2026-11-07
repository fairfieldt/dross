use oscar_desktop::{canvas::Rect, input::*, protocol::*, server::Server};
fn state(widget: u64) -> TextState {
    TextState {
        widget,
        revision: 1,
        options: InputOptions::default(),
        context: "hé".into(),
        anchor: 3,
        focus: 3,
        caret: Rect::new(4, 4, 1, 16),
        complete: true,
    }
}
fn send(
    s: &mut Server,
    client: u32,
    window: u32,
    message: Message,
) -> Vec<oscar_desktop::server::Delivery> {
    s.request(client, Packet::new(1, window, message))
}
fn app(s: &mut Server, client: u32) -> u32 {
    let out = send(
        s,
        client,
        0,
        Message::CreateShared {
            width: 340,
            height: 400,
            title: "App".into(),
        },
    );
    out.iter()
        .find(|d| matches!(d.packet.message, Message::CreatedShared { .. }))
        .unwrap()
        .packet
        .window
}
fn setup() -> (Server, u32, u64) {
    let mut s = Server::new(360, 780).unwrap();
    s.set_input_service(99, true);
    send(
        &mut s,
        99,
        0,
        Message::CreateShared {
            width: 360,
            height: 260,
            title: "".into(),
        },
    );
    let w = app(&mut s, 1);
    let out = send(&mut s, 1, w, Message::TextState(Some(state(7))));
    let session = out
        .iter()
        .find_map(|d| {
            if let Message::InputContext {
                session,
                state: Some(_),
            } = d.packet.message
            {
                Some(session)
            } else {
                None
            }
        })
        .unwrap();
    (s, w, session)
}
#[test]
fn text_wire_and_touch_wire_validate_every_boundary() {
    let mut points = [TouchPoint::default(); 16];
    points[0] = TouchPoint {
        id: 1,
        x: 100,
        y: 200,
    };
    points[1] = TouchPoint {
        id: 2,
        x: 200,
        y: 200,
    };
    let messages = [
        Message::TextState(Some(state(7))),
        Message::InputContext {
            session: 2,
            state: None,
        },
        Message::TextEdit(TextEdit {
            session: 2,
            sequence: 1,
            widget: 7,
            revision: 1,
            command: EditCommand::Preedit {
                text: "に".into(),
                cursor: 3,
            },
        }),
        Message::TextReply(TextReply {
            session: 2,
            sequence: 1,
            accepted: true,
            state: Some(state(7)),
        }),
        Message::Input(Input::TouchFrame {
            device: 1,
            time: 42,
            count: 2,
            contacts: points,
            cancel: false,
        }),
    ];
    for message in messages {
        let p = Packet::new(3, 1, message);
        let bytes = p.encode().unwrap();
        assert_eq!(Packet::decode(&bytes).unwrap(), p);
        for n in 0..bytes.len() {
            assert!(Packet::decode(&bytes[..n]).is_err());
        }
    }
    let mut secret = state(7);
    secret.options.privacy = Privacy::Secret;
    assert!(!secret.valid());
    secret.context.clear();
    secret.anchor = 0;
    secret.focus = 0;
    secret.complete = false;
    assert!(secret.valid());
    assert!(
        Packet::new(
            0,
            0,
            Message::TextEdit(TextEdit {
                session: 1,
                sequence: 1,
                widget: 1,
                revision: 1,
                command: EditCommand::Preedit {
                    text: "é".into(),
                    cursor: 1
                }
            })
        )
        .encode()
        .is_err()
    );
}
#[test]
fn service_keeps_focus_and_ordinary_clients_cannot_inject() {
    let (mut s, w, session) = setup();
    let focus = s.focused();
    let output = s.input(Input::Pointer {
        x: 20,
        y: 530,
        down: true,
    });
    assert!(output.iter().any(|d| d.client == 99));
    assert_eq!(s.focused(), focus);
    let edit = Message::TextEdit(TextEdit {
        session,
        sequence: 1,
        widget: 7,
        revision: 1,
        command: EditCommand::Commit("x".into()),
    });
    assert!(
        !send(&mut s, 2, w, edit.clone())
            .iter()
            .any(|d| d.client == 1)
    );
    assert!(
        send(&mut s, 99, u32::MAX, edit)
            .iter()
            .any(|d| d.client == 1 && matches!(d.packet.message, Message::TextEdit(_)))
    );
}
#[test]
fn changing_field_revokes_held_input_and_duplicates() {
    let (mut s, w, old) = setup();
    let out = send(&mut s, 1, w, Message::TextState(Some(state(8))));
    let new = out
        .iter()
        .find_map(|d| {
            if let Message::InputContext { session, .. } = d.packet.message {
                Some(session)
            } else {
                None
            }
        })
        .unwrap();
    assert_ne!(old, new);
    let make = |session, widget| {
        Message::TextEdit(TextEdit {
            session,
            sequence: 1,
            widget,
            revision: 1,
            command: EditCommand::Action,
        })
    };
    assert!(send(&mut s, 99, u32::MAX, make(old, 7)).is_empty());
    assert!(
        send(&mut s, 99, u32::MAX, make(new, 8))
            .iter()
            .any(|d| d.client == 1)
    );
    assert!(send(&mut s, 99, u32::MAX, make(new, 8)).is_empty());
}
#[test]
fn hidden_panel_restores_work_area_and_app_identity_ignores_title() {
    let (mut s, w, _) = setup();
    assert_eq!(s.work_size(), (354, 445));
    send(&mut s, 99, u32::MAX, Message::PanelVisible(false));
    assert_eq!(s.work_size(), (354, 705));
    s.name_app(1, "editor");
    s.show_home(&mut Vec::new());
    assert!(s.activate_app("editor").is_some());
    assert_eq!(s.focused(), Some(w));
    assert_eq!(s.work_size(), (354, 705));
    send(&mut s, 1, w, Message::PanelVisible(true));
    assert_eq!(s.work_size(), (354, 445));
    assert!(s.activate_app("other").is_none());
}
#[test]
fn reply_that_changes_widget_revokes_the_session_and_cancel_reaches_capture() {
    let (mut s, w, session) = setup();
    let out = send(
        &mut s,
        1,
        w,
        Message::TextReply(TextReply {
            session,
            sequence: 1,
            accepted: true,
            state: Some(state(8)),
        }),
    );
    assert!(out.iter().any(
        |d| matches!(d.packet.message,Message::InputContext{session:next,..} if next!=session)
    ));
    let mut contacts = [TouchPoint::default(); 16];
    contacts[0] = TouchPoint {
        id: 4,
        x: 30,
        y: 60,
    };
    s.input(Input::TouchFrame {
        device: 1,
        time: 1,
        count: 1,
        contacts,
        cancel: false,
    });
    let out = s.input(Input::TouchFrame {
        device: 1,
        time: 2,
        count: 0,
        contacts,
        cancel: true,
    });
    assert!(out.iter().any(|d| d.client == 1
        && matches!(
            d.packet.message,
            Message::Input(Input::Touch {
                phase: TouchPhase::Cancel,
                ..
            })
        )));
}
#[test]
fn legacy_terminal_commits_utf8_and_shortcuts_without_disclosing_context() {
    use oscar_desktop::{app::Trash, shell::Environment};
    let mut app = Trash::new(760, 500).unwrap();
    app.use_byte_stream();
    app.focused = true;
    struct Files;
    impl Environment for Files {
        fn pwd(&self) -> String {
            "/".into()
        }
        fn cd(&mut self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn list(&mut self, _: &str) -> Result<String, String> {
            Ok(String::new())
        }
        fn read(&mut self, _: &str) -> Result<String, String> {
            Err(String::new())
        }
    }
    let mut env = Files;
    let s = app.text_input().unwrap();
    assert_eq!(s.options.purpose, Purpose::Terminal);
    assert!(!s.complete && s.context.is_empty());
    assert!(app.edit_text_input(&EditCommand::Commit("é".into()), &mut env));
    assert!(app.edit_text_input(
        &EditCommand::Key {
            key: Key::Character('c'),
            mods: Mods(Mods::CTRL)
        },
        &mut env
    ));
    assert!(app.edit_text_input(&EditCommand::Action, &mut env));
    assert_eq!(app.take_input(), "é\u{3}\r".as_bytes());
    assert!(!app.edit_text_input(
        &EditCommand::Preedit {
            text: "に".into(),
            cursor: 3
        },
        &mut env
    ));
    app.focused = false;
    assert!(!app.edit_text_input(&EditCommand::Commit("late".into()), &mut env));
    assert!(app.take_input().is_empty());
}
