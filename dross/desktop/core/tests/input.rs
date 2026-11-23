use oscar_desktop::input::TextState;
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
    let surface_height = s.keyboard_height();
    send(
        &mut s,
        99,
        0,
        Message::CreateShared {
            width: 360,
            height: surface_height,
            title: "".into(),
        },
    );
    let w = app(&mut s, 1);
    let out = send(&mut s, 1, w, Message::EditorState(Some(state(7))));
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
        Message::EditorState(Some(state(7))),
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
        y: 600,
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
    let out = send(&mut s, 1, w, Message::EditorState(Some(state(8))));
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
    assert_eq!(s.work_size(), (354, 513));
    send(&mut s, 99, u32::MAX, Message::PanelVisible(false));
    assert_eq!(s.work_size(), (354, 673));
    s.name_app(1, "editor");
    s.show_home(&mut Vec::new());
    assert!(s.activate_app("editor").is_some());
    assert_eq!(s.focused(), Some(w));
    assert_eq!(s.work_size(), (354, 673));
    send(&mut s, 1, w, Message::PanelVisible(true));
    assert_eq!(s.work_size(), (354, 513));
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
    // On an editor, a stationary first finger briefly waits for a possible three-finger chord.
    let pressed = s.poll_edit_gesture(200_000_001);
    assert!(pressed.iter().any(|d| d.client == 1
        && matches!(d.packet.message, Message::Input(Input::Pointer { down: true, .. }))));
    let out = s.input(Input::TouchFrame {
        device: 1,
        time: 200_000_002,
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
    // A restarted touch driver (qcom-touchd) starts with that cancel; its first contact, even with a slot id the
    // last run used, comes down anew (the app's pointer goes down again) rather than moving a contact the seat held.
    let mut out = s.input(Input::TouchFrame {
        device: 1,
        time: 200_000_003,
        count: 1,
        contacts,
        cancel: false,
    });
    out.extend(s.poll_edit_gesture(400_000_003));
    assert!(out.iter().any(|d| d.client == 1
        && matches!(
            d.packet.message,
            Message::Input(Input::Pointer { down: true, .. })
        )));
}

#[test]
fn mobile_dialogs_stay_with_the_app_and_the_hardware_cursor_keeps_its_overlay_contract() {
    use oscar_desktop::canvas::Canvas;
    let (mut s, parent, _) = setup();
    s.name_app(1, "editor");
    assert!(s.open_child(1, parent, 2, true, true));
    let child = app(&mut s, 2);
    send(&mut s, 2, child, Message::EditorState(Some(state(42))));
    assert_eq!(s.focused(), Some(child));
    s.show_home(&mut Vec::new());
    s.activate_app("editor").unwrap();
    assert_eq!(s.focused(), Some(child));
    // The panel is a separate docked surface, painted even when app surfaces use damage culling.
    s.present_shared(99, u32::MAX, 1, |pixels| pixels.fill(0x123456))
        .unwrap();
    s.input(Input::Pointer {
        x: 10,
        y: 600,
        down: false,
    });
    s.use_hardware_cursor();
    let mut expected = Canvas::new(360, 780).unwrap();
    s.paint_reference(&mut expected);
    assert_eq!(expected.pixels()[600 * 360 + 10], 0x123456);
    assert_eq!(s.render().pixels(), expected.pixels());
    send(&mut s, 99, u32::MAX, Message::PanelVisible(false));
    s.paint_reference(&mut expected);
    assert_eq!(s.render().pixels(), expected.pixels());
}

#[test]
fn a_native_popup_suspends_typing_without_resizing_away_its_own_parent() {
    let (mut s, parent, session) = setup();
    s.input(Input::Pointer {
        x: 20,
        y: 60,
        down: true,
    });
    s.input(Input::Pointer {
        x: 20,
        y: 60,
        down: false,
    });
    let popup = send(
        &mut s,
        1,
        parent,
        Message::CreatePopup {
            anchor_x: 4,
            anchor_y: 4,
            anchor_width: 10,
            anchor_height: 10,
            width: 120,
            height: 80,
        },
    );
    assert!(
        popup
            .iter()
            .any(|d| matches!(d.packet.message, Message::PopupPlaced { .. }))
    );
    let before = s.work_size();
    let out = send(&mut s, 1, parent, Message::EditorState(None));
    assert_eq!(s.work_size(), before);
    assert!(
        out.iter()
            .any(|d| matches!(d.packet.message, Message::InputContext { state: None, .. }))
    );
    assert!(
        send(
            &mut s,
            99,
            u32::MAX,
            Message::TextEdit(TextEdit {
                session,
                sequence: 1,
                widget: 7,
                revision: 1,
                command: EditCommand::Commit("wrong".into())
            })
        )
        .is_empty()
    );
    s.show_home(&mut Vec::new());
    assert_eq!(s.work_size(), (354, 673));
    assert_eq!(s.stacking(), vec![parent]);
}
