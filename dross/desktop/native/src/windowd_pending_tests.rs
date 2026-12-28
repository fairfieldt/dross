use super::*;
use oscar_desktop::protocol::{Key, KeyState, Mods};
fn connection(id: Client) -> Connection {
    // No host/native syscalls: the injected transport is the only sender,
    // and a zero placeholder prevents the test connection's Drop closing.
    Connection {
        id,
        channel: Handle(0),
        pending: VecDeque::new(),
        held: Vec::new(),
        sent_mark: 0,
        pointer_down: false,
        dropped: 0,
        surfaces: Vec::new(),
        first_presented: false,
        dead: false,
        fault: None,
    }
}
#[test]
fn sync_capability_marker_is_a_valid_open_that_an_older_launcher_ignores() {
    assert!(LAUNCHER_SYNC_CAP.starts_with(LAUNCHER_OPEN));
    let command = core::str::from_utf8(&LAUNCHER_SYNC_CAP[LAUNCHER_OPEN.len()..]).unwrap();
    assert!(command.starts_with('\0'));
    assert!(!LAUNCHER_SYNC_CAP.starts_with(LAUNCHER_ACTIVATE));
}

#[test]
fn launcher_capability_block_is_what_an_older_launcher_heard_accepts() {
    let mut surfaces = LAUNCHER_SURFACES.to_vec();
    surfaces.extend_from_slice(&MAX_SURFACES.to_le_bytes());
    assert_eq!(surfaces.len(), 8);
    assert!(surfaces.starts_with(LAUNCHER_SURFACES));
    assert_eq!(LAUNCHER_ADJUSTS, b"ADJU");
    assert_eq!(LAUNCHER_POINTER, b"PNTR");
    // The marker is the last payload-bearing message before POINTER; an older launcher's heard
    // accepts SURF/ADJU/OPEN/PNTR and its open dispatch finds no program with this command.
    assert!(LAUNCHER_SYNC_CAP.starts_with(LAUNCHER_OPEN));
    assert!(core::str::from_utf8(&LAUNCHER_SYNC_CAP[LAUNCHER_OPEN.len()..]).is_ok());
}
fn input(client: Client, sequence: u32) -> Delivery {
    Delivery {
        client,
        packet: Packet::new(
            sequence,
            client,
            Message::Input(Input::Wheel { x: 0, y: 0, delta: sequence as i32 }),
        ),
    }
}
#[test]
fn writable_peer_accepts_256_input_burst_in_exact_order() {
    let mut clients = vec![connection(1)];
    let mut received = Vec::new();
    let mut send = |_: Handle, bytes: &[u8], handles: &[Handle]| {
        assert!(handles.is_empty());
        assert!(received.len() < 256);
        received.push(Packet::decode(bytes).unwrap());
        Ok(())
    };
    for sequence in 0..256 {
        queue_with(&mut clients, vec![input(1, sequence)], &mut send);
    }
    flush_with(&mut clients[0], &mut send);
    assert!(!clients[0].dead);
    assert!(clients[0].pending.is_empty());
    assert_eq!(received.len(), 256);
    for (sequence, p) in received.iter().enumerate() {
        assert_eq!(*p, input(1, sequence as u32).packet);
    }
}
#[test]
fn existing32_boundary_flushes_before33rd_without_raising_capacity() {
    assert_eq!(MAX_PENDING, 32);
    let mut clients = vec![connection(1)];
    let mut calls = 0;
    let mut send = |_: Handle, _: &[u8], _: &[Handle]| {
        calls += 1;
        Ok(())
    };
    for sequence in 0..32 {
        queue_with(&mut clients, vec![input(1, sequence)], &mut send);
    }
    assert_eq!(clients[0].pending.len(), 32);
    // The first send only occurs at the original pending boundary.
    drop(send);
    assert_eq!(calls, 0);
    let mut send = |_: Handle, _: &[u8], _: &[Handle]| {
        calls += 1;
        Ok(())
    };
    queue_with(&mut clients, vec![input(1, 32)], &mut send);
    assert!(!clients[0].dead);
    assert_eq!(clients[0].pending.len(), 1);
    drop(send);
    assert_eq!(calls, 32);
}
#[test]
fn shouldwait_retains_head_and_order_then_recovers_when_writable() {
    let mut c = connection(1);
    for sequence in 0..32 {
        c.pending.push_back(Pending {
            packet: input(1, sequence).packet,
            memory: None,
        });
    }
    let mut attempts = 0;
    flush_with(&mut c, &mut |_, _, _| {
        attempts += 1;
        Err(Error::ShouldWait)
    });
    assert_eq!(attempts, 1);
    assert!(!c.dead);
    assert_eq!(c.pending.len(), 32);
    let mut received = Vec::new();
    assert!(pending_room_with(
        &mut c,
        &mut |_, bytes, _| {
            received.push(Packet::decode(bytes).unwrap().serial);
            Ok(())
        },
        "gamepad"
    ));
    assert!(!c.dead);
    assert!(c.pending.is_empty());
    assert_eq!(received, (0..32).collect::<Vec<_>>());
}
#[test]
fn real_slow_peer_remains_bounded_and_does_not_block_other_client() {
    let mut clients = vec![connection(1), connection(2)];
    let mut slow_attempts = 0;
    let mut healthy = Vec::new();
    let mut send = |_: Handle, bytes: &[u8], _: &[Handle]| {
        let p = Packet::decode(bytes).unwrap();
        if p.window == 1 {
            slow_attempts += 1;
            Err(Error::ShouldWait)
        } else {
            healthy.push(p.serial);
            Ok(())
        }
    };
    for sequence in 0..33 {
        queue_with(
            &mut clients,
            vec![input(1, sequence), input(2, sequence)],
            &mut send,
        );
    }
    flush_with(&mut clients[1], &mut send);
    drop(send);
    // The 33rd is dropped; the client keeps its windows.
    assert!(!clients[0].dead);
    assert_eq!(clients[0].pending.len(), 32);
    assert_eq!(clients[0].dropped, 1);
    assert_eq!(slow_attempts, 1);
    assert!(!clients[1].dead);
    assert_eq!(healthy, (0..33).collect::<Vec<_>>());
}
#[test]
fn hard_send_failure_keeps_first_fault_and_stops_without_spinning() {
    let mut clients = vec![connection(1)];
    for sequence in 0..32 {
        clients[0].pending.push_back(Pending {
            packet: input(1, sequence).packet,
            memory: None,
        });
    }
    let mut calls = 0;
    queue_with(&mut clients, vec![input(1, 32)], &mut |_, _, _| {
        calls += 1;
        Err(Error::WrongType)
    });
    assert_eq!(calls, 1);
    assert!(clients[0].dead);
    assert_eq!(clients[0].pending.len(), 32);
    assert_eq!(clients[0].fault, Some(CloseReason::Send(Error::WrongType)));
    mark_dead(&mut clients[0], CloseReason::Decode);
    assert_eq!(clients[0].fault, Some(CloseReason::Send(Error::WrongType)));
}
#[test]
fn attachment_owner_is_retained_on_shouldwait_and_disarmed_after_send() {
    let mut c = connection(1);
    c.pending.push_back(Pending {
        packet: Packet::new(1, 1, Message::ClipboardData { len: 4 }),
        memory: Some(Handle(77)),
    });
    flush_with(&mut c, &mut |_, _, handles| {
        assert_eq!(handles, [Handle(77)]);
        Err(Error::ShouldWait)
    });
    assert_eq!(c.pending.front().unwrap().memory, Some(Handle(77)));
    let mut sent = 0;
    flush_with(&mut c, &mut |_, _, handles| {
        assert_eq!(handles, [Handle(77)]);
        sent += 1;
        Ok(())
    });
    assert_eq!(sent, 1);
    assert!(c.pending.is_empty());
    // The fake capability never reaches Drop: successful native send MOVEs
    // it, and the same code disarms it before dropping the pending packet.
}

#[test]
fn mixed_input_edges_and_control_replies_preserve_full_fifo_semantics() {
    let messages = [
        Message::Input(Input::press(Key::Character('x'), Mods(0))),
        Message::Input(Input::Pointer {
            x: 4,
            y: 5,
            down: true,
        }),
        Message::Input(Input::Pointer {
            x: 6,
            y: 7,
            down: false,
        }),
        Message::Input(Input::Wheel {
            x: 6,
            y: 7,
            delta: 1,
        }),
        Message::FrameDone,
    ];
    let expected = (0..80)
        .map(|serial| {
            Packet::new(
                serial,
                1,
                messages[serial as usize % messages.len()].clone(),
            )
        })
        .collect::<Vec<_>>();
    let mut clients = vec![connection(1)];
    let mut received = Vec::new();
    let mut send = |_: Handle, bytes: &[u8], handles: &[Handle]| {
        assert!(handles.is_empty());
        received.push(Packet::decode(bytes).unwrap());
        Ok(())
    };
    for packet in &expected {
        queue_with(
            &mut clients,
            vec![Delivery {
                client: 1,
                packet: packet.clone(),
            }],
            &mut send,
        );
    }
    flush_with(&mut clients[0], &mut send);
    assert!(!clients[0].dead);
    assert_eq!(received, expected);
}
fn pointer(client: Client, window: u32, x: i32, down: bool) -> Delivery {
    Delivery { client, packet: Packet::new(0, window, Message::Input(Input::Pointer { x, y: 0, down })) }
}
fn sent_input(bytes: &[u8]) -> Input {
    match Packet::decode(bytes).unwrap().message {
        Message::Input(input) => input,
        other => panic!("not input: {other:?}"),
    }
}
#[test]
fn a_slow_client_holds_only_the_latest_position_and_stays_connected() {
    let mut clients = vec![connection(1)];
    let mut sent = Vec::new();
    let mut send = |_: Handle, bytes: &[u8], _: &[Handle]| {
        sent.push(sent_input(bytes));
        Ok(())
    };
    // Far more than the client queue and the channel hold together.
    for x in 0..2000 {
        queue_with(&mut clients, vec![pointer(1, 7, x, false)], &mut send);
        release_held(&mut clients[0], &mut |_| (0, 1), &mut send);
    }
    assert!(!clients[0].dead);
    assert_eq!(clients[0].held.len(), 1);
    release_held(&mut clients[0], &mut |_| (u32::MAX / 2, 0), &mut send);
    assert!(clients[0].held.is_empty());
    // The first went out at once, and nothing since has until the client read it.
    assert_eq!(sent, [Input::Pointer { x: 0, y: 0, down: false }, Input::Pointer { x: 1999, y: 0, down: false }]);
}
#[test]
fn presses_and_other_input_keep_their_order_past_held_motion() {
    let mut clients = vec![connection(1)];
    let mut sent = Vec::new();
    let mut send = |_: Handle, bytes: &[u8], _: &[Handle]| {
        sent.push(sent_input(bytes));
        Ok(())
    };
    // Queued input that isn't the pointer: this one's shape doesn't change with the keyboard's.
    let other = Input::Wheel { x: 0, y: 0, delta: 1 };
    let key = Delivery { client: 1, packet: Packet::new(0, 7, Message::Input(other)) };
    queue_with(&mut clients, vec![pointer(1, 7, 1, false), pointer(1, 7, 2, false)], &mut send);
    queue_with(&mut clients, vec![pointer(1, 7, 3, true), key, pointer(1, 7, 4, true), pointer(1, 7, 5, false)], &mut send);
    flush_with(&mut clients[0], &mut send);
    release_held(&mut clients[0], &mut |_| (u32::MAX / 2, 0), &mut send);
    // The press and release carry their positions; motion before each of them has nothing left to say.
    assert_eq!(sent, [
        Input::Pointer { x: 3, y: 0, down: true },
        other,
        Input::Pointer { x: 5, y: 0, down: false },
    ]);
    assert!(clients[0].held.is_empty());
}
#[test]
fn a_client_past_its_limit_still_hears_the_other_button_let_go() {
    let mut clients = vec![connection(1)];
    let (press, release) = (Input::SecondaryPress { x: 1, y: 2 }, Input::SecondaryRelease { x: 3, y: 4 });
    let input = |input| vec![Delivery { client: 1, packet: Packet::new(0, 7, Message::Input(input)) }];
    let mut full = |_: Handle, _: &[u8], _: &[Handle]| Err(Error::ShouldWait);
    queue_with(&mut clients, input(press), &mut full);
    for _ in 0..MAX_PENDING * 2 {
        queue_with(&mut clients, input(Input::Wheel { x: 0, y: 0, delta: 1 }), &mut full);
    }
    queue_with(&mut clients, input(release), &mut full);
    assert!(clients[0].dropped > 0 && !clients[0].dead);
    let mut sent = Vec::new();
    let mut send = |_: Handle, bytes: &[u8], _: &[Handle]| {
        sent.push(sent_input(bytes));
        Ok(())
    };
    flush_with(&mut clients[0], &mut send);
    release_held(&mut clients[0], &mut |_| (u32::MAX / 2, 0), &mut send);
    assert_eq!((sent[0], *sent.last().unwrap()), (press, release));
    // Pressed again before that went out: the old release would end the new press.
    for _ in 0..MAX_PENDING * 2 {
        queue_with(&mut clients, input(Input::Wheel { x: 0, y: 0, delta: 1 }), &mut full);
    }
    queue_with(&mut clients, input(release), &mut full);
    queue_with(&mut clients, input(press), &mut full);
    assert!(clients[0].held.is_empty());
}
#[test]
fn each_window_of_a_client_keeps_its_own_latest_position() {
    let mut clients = vec![connection(1)];
    let mut sent = Vec::new();
    let mut send = |_: Handle, bytes: &[u8], _: &[Handle]| {
        sent.push(sent_input(bytes));
        Ok(())
    };
    queue_with(&mut clients, vec![pointer(1, 7, 1, false), pointer(1, 8, 2, false), pointer(1, 7, 3, false)], &mut send);
    release_held(&mut clients[0], &mut |_| (u32::MAX / 2, 0), &mut send);
    release_held(&mut clients[0], &mut |_| (u32::MAX / 2, 0), &mut send);
    assert_eq!(sent, [Input::Pointer { x: 3, y: 0, down: false }, Input::Pointer { x: 2, y: 0, down: false }]);
}
#[test]
fn gamepad_keyboard_state_and_focus_keep_only_their_latest() {
    let mut clients = vec![connection(1)];
    // It hasn't read something sent earlier.
    clients[0].sent_mark = 1;
    let mut sent = Vec::new();
    let mut send = |_: Handle, bytes: &[u8], _: &[Handle]| {
        sent.push(Packet::decode(bytes).unwrap().message);
        Ok(())
    };
    let mut out = Vec::new();
    for n in 0..1000 {
        out.push(Delivery { client: 1, packet: Packet::new(0, 7, Message::Input(Input::Gamepad { buttons: n, axes: [0; 6] })) });
        out.push(Delivery { client: 1, packet: Packet::new(0, 7, Message::Input(Input::KeyboardState { modifiers: n as u8, keys: [0; 6] })) });
        out.push(Delivery { client: 1, packet: Packet::new(0, 7, Message::Focus(n % 2 == 0)) });
    }
    queue_with(&mut clients, out, &mut send);
    assert!(!clients[0].dead);
    assert!(clients[0].pending.is_empty());
    release_held(&mut clients[0], &mut |_| (0, 1), &mut send);
    assert_eq!(clients[0].held.len(), 3);
    release_held(&mut clients[0], &mut |_| (u32::MAX / 2, 0), &mut send);
    drop(send);
    assert_eq!(sent, [
        Message::Input(Input::Gamepad { buttons: 999, axes: [0; 6] }),
        Message::Input(Input::KeyboardState { modifiers: (999 % 256) as u8, keys: [0; 6] }),
        Message::Focus(false),
    ]);
}
#[test]
fn past_the_limit_input_is_dropped_but_a_protocol_reply_ends_the_connection() {
    let mut clients = vec![connection(1)];
    let mut send = |_: Handle, _: &[u8], _: &[Handle]| Err(Error::ShouldWait);
    for sequence in 0..100 {
        queue_with(&mut clients, vec![input(1, sequence)], &mut send);
    }
    assert!(!clients[0].dead);
    assert_eq!(clients[0].dropped, 68);
    let reply = Delivery { client: 1, packet: Packet::new(0, 1, Message::FrameDone) };
    queue_with(&mut clients, vec![reply], &mut send);
    assert_eq!(clients[0].fault, Some(CloseReason::PendingLimit("frame-done")));
}
/// What a client believes after everything sent to it: the button, and the keys down.
fn believed(sent: &[Input]) -> (bool, Vec<u8>) {
    let (mut down, mut keys) = (false, Vec::new());
    for input in sent {
        match *input {
            Input::Pointer { down: now, .. } => down = now,
            Input::Key { usage, state: KeyState::Press, .. } => keys.push(usage),
            Input::Key { usage, state: KeyState::Release, .. } => keys.retain(|k| *k != usage),
            _ => {}
        }
    }
    (down, keys)
}
fn key(usage: u8, state: KeyState) -> Delivery {
    let input = Input::Key { usage, logical: Key::Enter, state, mods: Mods(0) };
    Delivery { client: 1, packet: Packet::new(0, 7, Message::Input(input)) }
}
/// Runs `during` with the client not reading and its queue full, then lets it catch up.
fn stalled_then_resumed(before: Vec<Delivery>, during: Vec<Delivery>) -> (bool, Vec<u8>) {
    let mut clients = vec![connection(1)];
    let mut sent = Vec::new();
    let reading = core::cell::Cell::new(true);
    let mut send = |_: Handle, bytes: &[u8], _: &[Handle]| {
        if !reading.get() {
            return Err(Error::ShouldWait);
        }
        sent.push(sent_input(bytes));
        Ok(())
    };
    queue_with(&mut clients, before, &mut send);
    flush_with(&mut clients[0], &mut send);
    reading.set(false);
    for sequence in 0..40 {
        queue_with(&mut clients, vec![input(1, sequence)], &mut send);
    }
    queue_with(&mut clients, during, &mut send);
    assert!(!clients[0].dead);
    assert!(clients[0].dropped > 0);
    reading.set(true);
    flush_with(&mut clients[0], &mut send);
    release_held(&mut clients[0], &mut |_| (u32::MAX / 2, 0), &mut send);
    assert!(clients[0].held.is_empty());
    believed(&sent)
}
#[test]
fn a_release_past_the_limit_leaves_no_button_or_key_down() {
    // Pressed while it was reading, released while it wasn't.
    let state = stalled_then_resumed(vec![pointer(1, 7, 1, true), key(4, KeyState::Press)], vec![
        pointer(1, 7, 2, true),
        pointer(1, 7, 3, false),
        key(4, KeyState::Repeat),
        key(4, KeyState::Release),
    ]);
    assert_eq!(state, (false, vec![]));
    // Pressed and released while it wasn't: the click is lost, and nothing stays down.
    let state = stalled_then_resumed(vec![], vec![
        pointer(1, 7, 1, true),
        pointer(1, 7, 2, false),
        key(5, KeyState::Press),
        key(5, KeyState::Release),
    ]);
    assert_eq!(state, (false, vec![]));
}
#[test]
fn a_button_still_down_past_the_limit_is_seen_down() {
    let state = stalled_then_resumed(vec![], vec![pointer(1, 7, 1, true), pointer(1, 7, 2, true)]);
    assert!(state.0);
    // Up, then down again and still held: the last word is down.
    let state = stalled_then_resumed(vec![pointer(1, 7, 1, true)], vec![
        pointer(1, 7, 2, false),
        pointer(1, 7, 3, true),
    ]);
    assert!(state.0);
}
#[test]
fn a_client_with_a_frame_done_always_unread_still_hears_the_pointer() {
    // As a client presenting all the time looks: it reads steadily, and one message always waits.
    let mut clients = vec![connection(1)];
    let mut sent = Vec::new();
    let mut send = |_: Handle, bytes: &[u8], _: &[Handle]| {
        sent.push(sent_input(bytes));
        Ok(())
    };
    let mut read = 0;
    for x in 0..50 {
        queue_with(&mut clients, vec![pointer(1, 7, x, false)], &mut send);
        release_held(&mut clients[0], &mut |_| (read, 1), &mut send);
        read += 2;
    }
    assert!(sent.len() >= 49, "only {} positions sent", sent.len());
}

#[test]
fn two_touch_contacts_coalesce_independently_and_keep_releases_when_the_peer_stalls() {
    use oscar_desktop::protocol::TouchPhase;
    let mut clients = vec![connection(1)];
    let mut sent = Vec::new();
    let reading = core::cell::Cell::new(true);
    let mut send = |_: Handle, bytes: &[u8], _: &[Handle]| {
        if !reading.get() {
            return Err(Error::ShouldWait);
        }
        sent.push(Packet::decode(bytes).unwrap());
        Ok(())
    };
    let touch = |id, x, phase| Delivery {
        client: 1,
        packet: Packet::new(
            0,
            7,
            Message::Input(Input::Touch {
                device: 3,
                id,
                x,
                y: 10,
                phase,
                time: 0,
            }),
        ),
    };
    queue_with(
        &mut clients,
        vec![touch(1, 1, TouchPhase::Down), touch(2, 2, TouchPhase::Down)],
        &mut send,
    );
    flush_with(&mut clients[0], &mut send);
    reading.set(false);
    for i in 0..2000 {
        queue_with(
            &mut clients,
            vec![
                touch(1, i, TouchPhase::Move),
                touch(2, 2000 - i, TouchPhase::Move),
            ],
            &mut send,
        );
    }
    assert_eq!(clients[0].held.len(), 2);
    for i in 0..40 {
        queue_with(&mut clients, vec![input(1, i)], &mut send);
    }
    queue_with(
        &mut clients,
        vec![
            touch(1, 1999, TouchPhase::Up),
            touch(2, 1, TouchPhase::Cancel),
        ],
        &mut send,
    );
    assert!(!clients[0].dead);
    assert_eq!(clients[0].held.len(), 2);
    assert_eq!(clients[0].pending.len(), MAX_PENDING);
    reading.set(true);
    flush_with(&mut clients[0], &mut send);
    release_held(&mut clients[0], &mut |_| (u32::MAX / 2, 0), &mut send);
    let touches: Vec<_> = sent
        .iter()
        .filter_map(|p| match p.message {
            Message::Input(Input::Touch { id, phase, .. }) => Some((id, phase)),
            _ => None,
        })
        .collect();
    assert_eq!(
        touches,
        vec![
            (1, TouchPhase::Down),
            (2, TouchPhase::Down),
            (1, TouchPhase::Up),
            (2, TouchPhase::Cancel)
        ]
    );
}
