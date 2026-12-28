use oscar_desktop::{
    canvas::{Canvas, Painter, Rect},
    popup::{PopupClient, PopupNews},
    protocol::*,
    server::{CURSOR_SHAPES, Client, Delivery, POPUP_MARGIN, Server, cursor_image, place_popup},
    shell::{self, Environment, Shell},
    terminal::{self, Terminal},
    theme::Theme,
};

#[derive(Default)]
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
        if path == "notes" {
            Ok("hello from a file".into())
        } else {
            Err("file not found".into())
        }
    }
}
fn create(s: &mut Server, client: u32, width: u32, height: u32) -> u32 {
    let out = s.request(
        client,
        Packet::new(
            1,
            0,
            Message::Create {
                width,
                height,
                title: "Test".into(),
            },
        ),
    );
    assert!(matches!(out[0].packet.message, Message::Created { .. }));
    out[0].packet.window
}
fn reply(
    s: &mut Server,
    client: u32,
    window: u32,
    message: Message,
) -> Vec<oscar_desktop::server::Delivery> {
    s.request(client, Packet::new(2, window, message))
}

#[test]
fn wire_round_trips_and_rejects_all_truncations() {
    let messages = [
        Message::Create {
            width: 120,
            height: 80,
            title: "Trash".into(),
        },
        Message::Created {
            width: 120,
            height: 80,
        },
        Message::Upload {
            offset: 2,
            pixels: vec![0x112233, 0xffffff],
        },
        Message::Present,
        Message::FrameDone,
        Message::Close,
        Message::Closed,
        Message::CloseRequested,
        Message::Focus(true),
        Message::ConnectChild { modal: true, over: false },
        Message::Error(Fault::Ownership),
        Message::Input(Input::Pointer {
            x: -5,
            y: 100,
            down: true,
        }),
        Message::Input(Input::press(Key::Character('é'), Mods(3))),
    ];
    for message in messages {
        let packet = Packet::new(7, 13, message);
        let bytes = packet.encode().unwrap();
        assert_eq!(Packet::decode(&bytes), Ok(packet));
        for len in 0..bytes.len() {
            assert!(Packet::decode(&bytes[..len]).is_err());
        }
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(Packet::decode(&trailing).is_err());
    }
}
#[test]
fn wire_rejects_versions_scalars_flags_and_oversize() {
    let mut bytes = Packet::new(1, 1, Message::Present).encode().unwrap();
    bytes[4] = VERSION as u8 + 1;
    assert_eq!(Packet::decode(&bytes), Err(Fault::Version));
    let mut bytes = Packet::new(
        1,
        1,
        Message::Input(Input::press(Key::Character('a'), Mods(0))),
    )
    .encode()
    .unwrap();
    bytes[HEADER..HEADER + 4].copy_from_slice(&0xd800u32.to_le_bytes());
    assert!(Packet::decode(&bytes).is_err());
    bytes[HEADER..HEADER + 4].copy_from_slice(&65u32.to_le_bytes());
    assert!(Packet::decode(&bytes).is_ok());
    // An unknown modifier, a usage that isn't a key's, a state that doesn't exist.
    for (at, value) in [(HEADER + 6, 128), (HEADER + 4, 2), (HEADER + 4, 0xe8), (HEADER + 5, 3)] {
        let before = bytes[at];
        bytes[at] = value;
        assert!(Packet::decode(&bytes).is_err(), "byte {at} = {value}");
        bytes[at] = before;
    }
    // A function key past F24, or none at all.
    for code in [0x110100u32, 0x110119, 0x11fffe, 0x110000 + 0x1f] {
        bytes[HEADER..HEADER + 4].copy_from_slice(&code.to_le_bytes());
        assert!(Packet::decode(&bytes).is_err(), "{code:#x}");
    }
    assert!(
        Packet::new(
            1,
            1,
            Message::Upload {
                offset: 0,
                pixels: vec![0; MAX_PACKET]
            }
        )
        .encode()
        .is_err()
    );
}
#[test]
fn wire_random_inputs_never_panic() {
    let mut n = 7u64;
    for size in 0..1024 {
        let mut bytes = vec![0; size];
        for b in &mut bytes {
            n ^= n << 13;
            n ^= n >> 7;
            n ^= n << 17;
            *b = n as u8;
        }
        if size >= HEADER {
            bytes[..4].copy_from_slice(b"OSCR");
            bytes[4..6].copy_from_slice(&VERSION.to_le_bytes());
            // Opcodes in use, so that it reaches what reads each message.
            bytes[6] = (n >> 8) as u8 % 64;
            bytes[7] = 0;
            bytes[16..20].copy_from_slice(&((size - HEADER) as u32).to_le_bytes());
        }
        let _ = Packet::decode(&bytes);
    }
}
#[test]
fn clients_cannot_mutate_another_window_or_inject_input() {
    let mut s = Server::new(640, 480).unwrap();
    let id = create(&mut s, 1, 200, 100);
    for message in [
        Message::Close,
        Message::Present,
        Message::Upload {
            offset: 0,
            pixels: vec![0xff0000],
        },
    ] {
        assert_eq!(
            reply(&mut s, 2, id, message)[0].packet.message,
            Message::Error(Fault::Ownership)
        );
    }
    assert_eq!(
        reply(
            &mut s,
            1,
            id,
            Message::Input(Input::press(Key::Enter, Mods(0)))
        )[0]
        .packet
        .message,
        Message::Error(Fault::Unknown)
    );
    assert_eq!(s.window_count(), 1);
}
#[test]
fn upload_is_atomic_at_present_and_bounds_are_checked() {
    let mut s = Server::new(640, 480).unwrap();
    let id = create(&mut s, 1, 200, 100);
    let before = s.render().pixels().to_vec();
    assert!(
        reply(
            &mut s,
            1,
            id,
            Message::Upload {
                offset: 0,
                pixels: vec![0xff0000; 20000]
            }
        )
        .is_empty()
    );
    assert_eq!(s.render().pixels(), before);
    assert_eq!(
        reply(
            &mut s,
            1,
            id,
            Message::Upload {
                offset: u32::MAX,
                pixels: vec![1]
            }
        )[0]
        .packet
        .message,
        Message::Error(Fault::Geometry)
    );
    let out = reply(&mut s, 1, id, Message::Present);
    assert_eq!(out[0].packet.serial, 2);
    assert_eq!(out[0].packet.message, Message::FrameDone);
    assert_ne!(s.render().pixels(), before);
}
#[test]
fn a_window_opens_over_the_one_that_asked() {
    let mut s = Server::new(1920, 1080).unwrap();
    let page = create(&mut s, 1, 800, 600);
    let spot = |s: &Server, id: u32| s.window_rect(id).unwrap();
    let (x, y, w, h) = spot(&s, page);
    s.open_over(1, page, 2);
    let tool = create(&mut s, 2, 400, 200);
    let (tx, ty, tw, th) = spot(&s, tool);
    assert!(tx > x && ty > y && tx + tw as i32 <= x + w as i32 && ty + th as i32 <= y + h as i32);
    assert_eq!(s.focused(), Some(tool));
    // It stays on the screen, however large it is.
    s.open_over(1, page, 3);
    let large = create(&mut s, 3, 1800, 1000);
    let (lx, ly, ..) = spot(&s, large);
    assert!(lx >= 0 && ly >= 0);
    // Another client's window isn't one to be placed against.
    s.open_over(7, page, 4);
    let elsewhere = create(&mut s, 4, 200, 100);
    assert_ne!(spot(&s, elsewhere).0, x + (w as i32 - spot(&s, elsewhere).2 as i32) / 2);
}
/// A window of a new client, whose windows are children of `parent`.
fn child(s: &mut Server, owner: u32, parent: u32, client: u32, modal: bool, width: u32, height: u32) -> u32 {
    assert!(s.open_child(owner, parent, client, modal, true));
    create(s, client, width, height)
}
/// Where a press lands in a window's content, its title, and its close box.
fn in_content(s: &Server, id: u32) -> (i32, i32) {
    let (x, y, ..) = s.window_rect(id).unwrap();
    (x + 10, y + 34)
}
fn on_title(s: &Server, id: u32) -> (i32, i32) {
    let (x, y, ..) = s.window_rect(id).unwrap();
    (x + 40, y + 8)
}
fn on_close(s: &Server, id: u32) -> (i32, i32) {
    let (x, y, w, _) = s.window_rect(id).unwrap();
    (x + w as i32 - 13, y + 10)
}
fn press(s: &mut Server, (x, y): (i32, i32)) -> Vec<oscar_desktop::server::Delivery> {
    let mut out = s.input(Input::Pointer { x, y, down: true });
    out.extend(s.input(Input::Pointer { x, y, down: false }));
    out
}
fn press_content(s: &mut Server, id: u32) -> Vec<Delivery> {
    let spot = in_content(s, id);
    press(s, spot)
}
fn press_close(s: &mut Server, id: u32) -> Vec<Delivery> {
    let spot = on_close(s, id);
    press(s, spot)
}
fn hears(out: &[oscar_desktop::server::Delivery], window: u32) -> Vec<Message> {
    out.iter().filter(|d| d.packet.window == window).map(|d| d.packet.message.clone()).collect()
}

#[test]
fn wire_rejects_a_bad_child_connection() {
    for (modal, over) in [(2, 0), (0, 2), (255, 255)] {
        let mut bytes = Packet::new(1, 1, Message::ConnectChild { modal: false, over: false }).encode().unwrap();
        bytes[HEADER] = modal;
        bytes[HEADER + 1] = over;
        assert_eq!(Packet::decode(&bytes), Err(Fault::Malformed));
    }
    // It brings a channel, so it means nothing as a plain request.
    let mut s = Server::new(640, 480).unwrap();
    let id = create(&mut s, 1, 200, 100);
    let out = reply(&mut s, 1, id, Message::ConnectChild { modal: true, over: true });
    assert_eq!(out[0].packet.message, Message::Error(Fault::Unknown));
}

#[test]
fn a_child_opens_centered_over_its_parent_and_on_the_screen() {
    let mut s = Server::new(1920, 1080).unwrap();
    let page = create(&mut s, 1, 800, 600);
    let (x, y, w, h) = s.window_rect(page).unwrap();
    let tool = child(&mut s, 1, page, 2, false, 300, 200);
    let (tx, ty, tw, th) = s.window_rect(tool).unwrap();
    assert_eq!((tx, ty), (x + (w - tw) as i32 / 2, y + (h - th) as i32 / 2));
    assert_eq!(s.focused(), Some(tool));
    // Nearly as large as the screen, it still has to stay on it.
    let (right, bottom) = (x + w as i32 - 40, y + h as i32 - 40);
    s.input(Input::Pointer { x: on_title(&s, page).0, y: on_title(&s, page).1, down: true });
    s.input(Input::Pointer { x: right + 1000, y: bottom + 400, down: true });
    s.input(Input::Pointer { x: right + 1000, y: bottom + 400, down: false });
    let large = child(&mut s, 1, page, 3, true, 1500, 900);
    let (lx, ly, lw, lh) = s.window_rect(large).unwrap();
    assert!(lx >= 0 && ly >= 0 && lx + lw as i32 <= 1920 && ly + lh as i32 <= 1080);
    // One that wouldn't fit at all is made to, and told what it got if it reads that.
    let understands = Packet::new(1, 0, Message::Understands { features: UNDERSTANDS_ADJUSTED });
    assert!(s.request(4, understands.clone()).is_empty());
    let huge = s.request(4, Packet::new(1, 0, Message::Create { width: 3000, height: 2000, title: "Big".into() }));
    assert_eq!(huge[0].packet.message, Message::Created { width: 1914, height: 1053 });
    assert_eq!(huge[1].packet.message, Message::Adjusted { what: Adjustment::Size, width: 1914, height: 1053 });
    // One that doesn't say so (an app from before) learns its size from the reply alone.
    let quiet = s.request(14, Packet::new(1, 0, Message::Create { width: 3000, height: 2000, title: "Big".into() }));
    assert_eq!(quiet[0].packet.message, Message::Created { width: 1914, height: 1053 });
    assert!(!quiet.iter().any(|d| matches!(d.packet.message, Message::Adjusted { .. })));
    assert!(s.open_child(1, page, 5, true, true));
    let fitted = s.request(5, Packet::new(1, 0, Message::CreateShared { width: 3000, height: 2000, title: "Big".into() }));
    assert_eq!(fitted[0].packet.message, Message::CreatedShared { width: 1914, height: 1021 });
    assert_eq!(s.window_rect(fitted[0].packet.window).unwrap(), (0, 0, 1920, 1048));
    // Too small is made a window's smallest.
    assert!(s.open_child(1, page, 6, true, true));
    assert!(s.request(6, understands).is_empty());
    let small = s.request(6, Packet::new(1, 0, Message::Create { width: 40, height: 40, title: "Small".into() }));
    assert_eq!(small[0].packet.message, Message::Created { width: 120, height: 80 });
    assert_eq!(small[1].packet.message, Message::Adjusted { what: Adjustment::Size, width: 120, height: 80 });
}

#[test]
fn a_child_shows_the_window_color_before_its_first_frame() {
    let mut s = Server::new(1920, 1080).unwrap();
    let page = create(&mut s, 1, 800, 600);
    let dialog = child(&mut s, 1, page, 2, true, 300, 200);
    let (x, y) = in_content(&s, dialog);
    let width = s.dimensions().0 as i32;
    assert_eq!(s.render().pixels()[(y * width + x) as usize], oscar_desktop::theme::Theme::FACE);
}

#[test]
fn a_child_can_open_where_there_is_room() {
    let mut s = Server::new(1920, 1080).unwrap();
    let page = create(&mut s, 1, 800, 600);
    let (x, _, w, _) = s.window_rect(page).unwrap();
    assert!(s.open_child(1, page, 2, false, false));
    let spelling = create(&mut s, 2, 400, 270);
    assert_eq!(s.window_rect(spelling).unwrap().0, x + w as i32 + 16);
    // Still related.
    press_content(&mut s, page);
    assert_eq!(s.stacking(), [page, spelling]);
    assert_eq!(s.focused(), Some(page));
}

#[test]
fn a_child_stays_above_its_parent_and_rises_with_it() {
    let mut s = Server::new(1920, 1080).unwrap();
    let page = create(&mut s, 1, 800, 600);
    let other = create(&mut s, 9, 300, 200);
    let tool = child(&mut s, 1, page, 2, false, 300, 200);
    // Opening it brings its family forward.
    assert_eq!(s.stacking(), [other, page, tool]);
    press_content(&mut s, other);
    assert_eq!(s.stacking(), [page, tool, other]);
    assert_eq!(s.focused(), Some(other));
    // Raising the parent raises the child, which stays above. The parent has the focus and the press.
    let out = press_content(&mut s, page);
    assert_eq!(s.stacking(), [other, page, tool]);
    assert_eq!(s.focused(), Some(page));
    assert!(hears(&out, page).iter().any(|m| matches!(m, Message::Input(Input::Pointer { down: true, .. }))));
    // Pressing the child raises the whole family too.
    press_content(&mut s, other);
    press_content(&mut s, tool);
    assert_eq!(s.stacking(), [other, page, tool]);
    assert_eq!(s.focused(), Some(tool));
    // A non-modal child leaves its parent working: dragged by its title, it moves.
    let before = s.window_rect(page).unwrap();
    let (x, y) = on_title(&s, page);
    s.input(Input::Pointer { x, y, down: true });
    s.input(Input::Pointer { x: x + 30, y: y + 30, down: true });
    s.input(Input::Pointer { x: x + 30, y: y + 30, down: false });
    assert_eq!(s.window_rect(page).unwrap().0, before.0 + 30);
    // Sibling children trade places above their parent.
    let second = child(&mut s, 1, page, 3, false, 200, 100);
    assert_eq!(s.stacking(), [other, page, tool, second]);
    press_content(&mut s, tool);
    assert_eq!(s.stacking(), [other, page, second, tool]);
    // Each Alt-Tab takes the next window that can have the keyboard, with its family.
    let alt_tab = Input::press(Key::Tab, Mods(Mods::ALT));
    s.input(alt_tab);
    assert_eq!(s.focused(), Some(other));
    assert_eq!(s.stacking(), [page, second, tool, other]);
    s.input(alt_tab);
    assert_eq!(s.focused(), Some(page));
    assert_eq!(s.stacking(), [other, page, second, tool]);
}

#[test]
fn closing_or_losing_a_parent_closes_its_children() {
    let mut s = Server::new(1920, 1080).unwrap();
    let page = create(&mut s, 1, 800, 600);
    let other = create(&mut s, 9, 300, 200);
    let dialog = child(&mut s, 1, page, 2, true, 300, 200);
    let question = child(&mut s, 2, dialog, 3, true, 200, 100);
    let out = reply(&mut s, 1, page, Message::Close);
    assert_eq!(s.stacking(), [other]);
    assert_eq!(s.focused(), Some(other));
    for (client, window) in [(2, dialog), (3, question)] {
        assert!(out.iter().any(|d| d.client == client && d.packet.window == window && d.packet.message == Message::Closed));
    }
    // Its pieces are gone from their clients' reach, and a late message only hears so.
    let out = reply(&mut s, 2, dialog, Message::Present);
    assert_eq!(out[0].packet.message, Message::Error(Fault::Ownership));

    // Losing the parent's client does the same, including children of its children.
    let page = create(&mut s, 11, 800, 600);
    let dialog = child(&mut s, 11, page, 12, false, 300, 200);
    let question = child(&mut s, 12, dialog, 13, true, 200, 100);
    let out = s.disconnect(11);
    assert_eq!(s.stacking(), [other]);
    assert!(hears(&out, dialog).contains(&Message::Closed));
    assert!(hears(&out, question).contains(&Message::Closed));

    // A child closing gives the keyboard back to what's under it, and takes nothing with it.
    let page = create(&mut s, 21, 800, 600);
    let dialog = child(&mut s, 21, page, 22, true, 300, 200);
    assert_eq!(s.focused(), Some(dialog));
    let out = reply(&mut s, 22, dialog, Message::Close);
    assert_eq!(s.focused(), Some(page));
    assert!(hears(&out, page).contains(&Message::Focus(true)));
    assert_eq!(s.stacking(), [other, page]);
}

#[test]
fn a_modal_child_takes_all_its_parents_input() {
    let mut s = Server::new(1920, 1080).unwrap();
    let page = shared_window(&mut s, 1, 800, 600);
    reply(&mut s, 1, page, Message::SetResizable { min_width: 300, min_height: 200 });
    let other = create(&mut s, 9, 300, 200);
    let dialog = child(&mut s, 1, page, 2, true, 300, 200);

    // Pressing the parent, anywhere, only brings the dialog forward.
    press_content(&mut s, other);
    assert_eq!(s.focused(), Some(other));
    let out = press_content(&mut s, page);
    assert_eq!(s.focused(), Some(dialog));
    assert_eq!(s.stacking(), [other, page, dialog]);
    assert!(hears(&out, page).is_empty(), "{:?}", hears(&out, page));
    let before = s.window_rect(page).unwrap();
    for spot in [on_title(&s, page), on_close(&s, page)] {
        let out = press(&mut s, spot);
        assert!(hears(&out, page).is_empty());
    }
    // Its title doesn't drag, nor its edge resize.
    let (x, y) = on_title(&s, page);
    s.input(Input::Pointer { x, y, down: true });
    let out = s.input(Input::Pointer { x: x + 50, y: y + 50, down: true });
    assert!(hears(&out, page).is_empty());
    s.input(Input::Pointer { x: x + 50, y: y + 50, down: false });
    let (ex, ey) = (before.0 + before.2 as i32 - 1, before.1 + 200);
    s.input(Input::Pointer { x: ex, y: ey, down: true });
    let out = s.input(Input::Pointer { x: ex + 50, y: ey, down: true });
    assert!(hears(&out, page).is_empty());
    s.input(Input::Pointer { x: ex + 50, y: ey, down: false });
    assert_eq!(s.window_rect(page).unwrap(), before);

    // Motion, the wheel and the other button don't reach it, and the other button comes forward too.
    let (x, y) = in_content(&s, page);
    let out = s.input(Input::Pointer { x, y, down: false });
    assert!(hears(&out, page).is_empty());
    assert!(s.input(Input::Wheel { x: 0, y: 0, delta: 1 }).is_empty());
    press_content(&mut s, other);
    s.input(Input::Pointer { x, y, down: false });
    let out = s.input(Input::SecondaryPress { x: 0, y: 0 });
    assert_eq!(s.focused(), Some(dialog));
    assert!(hears(&out, page).is_empty());

    // The rest of a refused press doesn't reach the dialog either, even when it moves over it.
    let (dx, dy) = in_content(&s, dialog);
    s.input(Input::Pointer { x, y, down: true });
    let out = s.input(Input::Pointer { x: dx, y: dy, down: true });
    assert!(hears(&out, dialog).is_empty());
    s.input(Input::Pointer { x: dx, y: dy, down: false });

    // The keyboard goes to the dialog, and the keyboard can't go round it.
    let key = Input::press(Key::Character('a'), Mods(0));
    assert_eq!(hears(&s.input(key), dialog).len(), 1);
    let alt_tab = Input::press(Key::Tab, Mods(Mods::ALT));
    s.input(alt_tab);
    assert_eq!(s.focused(), Some(other));
    s.input(alt_tab);
    assert_eq!(s.focused(), Some(dialog));

    // The dialog's own close box and controls work.
    let out = press_close(&mut s, dialog);
    assert!(hears(&out, dialog).contains(&Message::CloseRequested));
    let out = press_content(&mut s, dialog);
    assert!(hears(&out, dialog).iter().any(|m| matches!(m, Message::Input(Input::Pointer { down: true, .. }))));

    // Once it's gone, the parent is back.
    reply(&mut s, 2, dialog, Message::Close);
    assert_eq!(s.focused(), Some(page));
    let out = press_content(&mut s, page);
    assert!(hears(&out, page).iter().any(|m| matches!(m, Message::Input(Input::Pointer { down: true, .. }))));
    let out = press_close(&mut s, page);
    assert!(hears(&out, page).contains(&Message::CloseRequested));
}

#[test]
fn a_modal_child_of_a_modal_child_is_where_input_goes() {
    let mut s = Server::new(1920, 1080).unwrap();
    let page = create(&mut s, 1, 800, 600);
    let files = child(&mut s, 1, page, 2, true, 440, 320);
    let question = child(&mut s, 2, files, 3, true, 200, 100);
    for pressed_on in [page, files] {
        let out = press_content(&mut s, pressed_on);
        assert!(hears(&out, pressed_on).is_empty());
        assert_eq!(s.focused(), Some(question));
    }
    assert_eq!(s.stacking(), [page, files, question]);
    reply(&mut s, 3, question, Message::Close);
    assert_eq!(s.focused(), Some(files));
    let out = press_content(&mut s, page);
    assert!(hears(&out, page).is_empty());
    assert_eq!(s.focused(), Some(files));
}

#[test]
fn a_press_under_way_when_a_modal_child_opens_finishes() {
    let mut s = Server::new(1920, 1080).unwrap();
    let page = create(&mut s, 1, 800, 600);
    let (x, y) = in_content(&s, page);
    s.input(Input::Pointer { x, y, down: true });
    let dialog = child(&mut s, 1, page, 2, true, 300, 200);
    let out = s.input(Input::Pointer { x, y, down: false });
    assert_eq!(hears(&out, page), [Message::Input(Input::Pointer { x: 7, y: 10, down: false })]);
    assert_eq!(s.focused(), Some(dialog));
    let out = s.input(Input::Pointer { x, y, down: true });
    assert!(hears(&out, page).is_empty());
}

#[test]
fn windows_are_related_only_by_the_client_that_owns_the_parent() {
    let mut s = Server::new(1920, 1080).unwrap();
    let page = create(&mut s, 1, 800, 600);
    // Another client can't make itself or anyone a child of this window, and so can't block it.
    assert!(!s.open_child(7, page, 7, true, true));
    assert!(!s.open_child(7, page, 8, true, true));
    assert!(!s.open_child(7, 999, 8, true, true));
    assert!(!s.owns(7, page));
    let not_child = create(&mut s, 7, 300, 200);
    let out = press_content(&mut s, page);
    assert!(!hears(&out, page).is_empty());
    assert_eq!(s.stacking(), [not_child, page]);
    // No message makes a relation: packets naming one are refused, whoever sends them.
    let out = reply(&mut s, 7, page, Message::ConnectChild { modal: true, over: true });
    assert_eq!(out[0].packet.message, Message::Error(Fault::Ownership));
    let out = reply(&mut s, 1, page, Message::ConnectChild { modal: true, over: true });
    assert_eq!(out[0].packet.message, Message::Error(Fault::Unknown));
    press_content(&mut s, page);
    assert_eq!(s.focused(), Some(page));
}

#[test]
fn relations_cannot_make_a_cycle() {
    let mut s = Server::new(1920, 1080).unwrap();
    let page = create(&mut s, 1, 800, 600);
    let dialog = child(&mut s, 1, page, 2, true, 300, 200);
    // The child's client declares the parent's client to be its child's: only windows opened from now on are.
    assert!(s.open_child(2, dialog, 1, true, true));
    let third = create(&mut s, 1, 200, 100);
    assert_eq!(s.stacking(), [page, dialog, third]);
    // And relations stay what they were made: this is still a straight line, with one top.
    assert_eq!(s.focused(), Some(third));
    press_content(&mut s, page);
    assert_eq!(s.focused(), Some(third));
    reply(&mut s, 1, page, Message::Close);
    assert_eq!(s.window_count(), 0);
}

#[test]
fn a_child_of_a_window_that_has_gone_is_refused() {
    let mut s = Server::new(1920, 1080).unwrap();
    let page = create(&mut s, 1, 800, 600);
    assert!(s.open_child(1, page, 2, true, true));
    reply(&mut s, 1, page, Message::Close);
    let out = s.request(2, Packet::new(1, 0, Message::CreateShared { width: 200, height: 100, title: "Late".into() }));
    assert_eq!(out[0].packet.message, Message::Error(Fault::Ownership));
    assert_eq!(s.window_count(), 0);
}

#[test]
fn many_children_are_bounded_and_end_with_their_parent() {
    let mut s = Server::new(1920, 1080).unwrap();
    let page = create(&mut s, 1, 200, 100);
    let mut parent = (1, page);
    for client in 2..17 {
        let id = child(&mut s, parent.0, parent.1, client, client % 2 == 0, 200, 100);
        parent = (client, id);
    }
    assert_eq!(s.window_count(), 16);
    assert!(s.open_child(parent.0, parent.1, 17, true, true));
    let out = s.request(17, Packet::new(1, 0, Message::CreateShared { width: 200, height: 100, title: "More".into() }));
    assert_eq!(out[0].packet.message, Message::Error(Fault::Limit));
    // A client that never reads and never closes still can't hold the desktop: its window answers to its parent.
    let out = reply(&mut s, 1, page, Message::Close);
    assert_eq!(out.iter().filter(|d| d.packet.message == Message::Closed).count(), 16);
    assert_eq!(s.window_count(), 0);
}

/// Anything at all, from every side, and what must always be true afterward.
#[test]
fn related_windows_hold_up_under_anything() {
    use std::collections::BTreeMap;
    let mut seed = 0x1234_5678_9abc_def0u64;
    let mut next = move |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below.max(1)
    };
    let mut s = Server::new(800, 600).unwrap();
    // Each window's owner, parent and whether it's modal, as the test made them.
    let mut known: BTreeMap<u32, (u32, Option<u32>, bool)> = BTreeMap::new();
    let mut next_client = 100;
    let mut held = false;
    for round in 0..6_000 {
        let live: Vec<u32> = s.stacking();
        known.retain(|id, _| live.contains(id));
        let any = |n: u64| live.get(n as usize % live.len().max(1)).copied();
        match next(13) {
            0..=2 => {
                let parent = any(next(16)).filter(|_| next(4) != 0);
                next_client += 1;
                let (client, modal) = (next_client, next(2) == 0);
                if let Some(parent) = parent {
                    let owner = known[&parent].0;
                    assert!(s.open_child(owner, parent, client, modal, next(2) == 0));
                }
                let (width, height) = (120 + next(900) as u32, 80 + next(700) as u32);
                let out = s.request(client, Packet::new(1, 0, Message::CreateShared { width, height, title: "W".into() }));
                if let Some(Delivery { packet: Packet { window, message: Message::CreatedShared { .. }, .. }, .. }) = out.first() {
                    known.insert(*window, (client, parent, parent.is_some() && modal));
                }
            }
            3 => {
                if let Some(id) = any(next(16)) {
                    reply(&mut s, known[&id].0, id, Message::Close);
                }
            }
            4 => {
                if let Some(id) = any(next(16)) {
                    s.disconnect(known[&id].0);
                }
            }
            5 => {
                // Asking from the wrong client changes nothing.
                if let Some(id) = any(next(16)) {
                    assert!(!s.open_child(known[&id].0 + 1_000_000, id, next_client + 1, true, true));
                    reply(&mut s, known[&id].0 + 1_000_000, id, Message::Close);
                }
            }
            6 => {
                s.input(Input::press(Key::Tab, Mods(Mods::ALT)));
            }
            7 => {
                s.input(Input::Wheel { x: 0, y: 0, delta: 1 });
            }
            8 => {
                s.input(Input::SecondaryPress { x: 0, y: 0 });
            }
            9 => {
                s.input(Input::press(Key::Character('a'), Mods(0)));
            }
            _ => {
                let (x, y, down) = (next(800) as i32, next(600) as i32, next(2) == 0);
                let starting = down && !held;
                held = down;
                for delivery in s.input(Input::Pointer { x, y, down }) {
                    // Nothing with a modal child hears a press start.
                    if starting && matches!(delivery.packet.message, Message::Input(Input::Pointer { down: true, .. })) {
                        assert!(!known.values().any(|(_, parent, modal)| *modal && *parent == Some(delivery.packet.window)));
                    }
                }
            }
        }
        let live = s.stacking();
        known.retain(|id, _| live.contains(id));
        assert_eq!(known.len(), live.len());
        let place = |id: u32| live.iter().position(|w| *w == id).unwrap();
        let root = |mut id: u32| {
            while let Some(parent) = known[&id].1 {
                id = parent;
            }
            id
        };
        for (id, (_, parent, modal)) in &known {
            // A parent is there, below its child, and older, so there's no cycle.
            if let Some(parent) = parent {
                assert!(place(*parent) < place(*id) && parent < id);
            }
            // The keyboard is never on a window with a modal child.
            if *modal {
                assert_ne!(s.focused(), *parent);
            }
        }
        // A family is together.
        let roots: Vec<u32> = live.iter().map(|id| root(*id)).collect();
        for (at, family) in roots.iter().enumerate() {
            assert!(at == 0 || roots[at - 1] == *family || !roots[..at].contains(family), "{roots:?}");
        }
        assert!(s.focused().is_none_or(|id| live.contains(&id)));
        // Raising a family repaints all it should.
        if round % 16 == 0 {
            check_matches(&mut s, "related windows");
        }
    }
}

#[test]
fn quota_disconnect_and_stale_ids() {
    let mut s = Server::new(1024, 768).unwrap();
    s.set_total_pixels(512 * 1024);
    let id = create(&mut s, 1, 760, 500);
    let out = s.request(
        2,
        Packet::new(
            1,
            0,
            Message::Create {
                width: 760,
                height: 500,
                title: "Large".into(),
            },
        ),
    );
    assert_eq!(out[0].packet.message, Message::Error(Fault::Limit));
    s.disconnect(1);
    assert_eq!(s.window_count(), 0);
    assert_eq!(s.focused(), None);
    let next = create(&mut s, 2, 760, 500);
    assert_ne!(next, id);
    assert_eq!(
        reply(&mut s, 1, id, Message::Present)[0].packet.message,
        Message::Error(Fault::Ownership)
    );
}
#[test]
fn focus_cycle_drag_close_and_pointer_capture() {
    let mut s = Server::new(640, 480).unwrap();
    let a = create(&mut s, 1, 200, 100);
    let b = create(&mut s, 2, 200, 100);
    assert_eq!(s.focused(), Some(b));
    let out = s.input(Input::press(Key::Tab, Mods(Mods::ALT)));
    assert_eq!(s.focused(), Some(a));
    assert!(
        out.iter()
            .any(|d| d.client == 1 && d.packet.message == Message::Focus(true))
    );
    s.input(Input::Pointer {
        x: 90,
        y: 50,
        down: true,
    });
    s.input(Input::Pointer {
        x: 400,
        y: 250,
        down: true,
    });
    s.input(Input::Pointer {
        x: 400,
        y: 250,
        down: false,
    });
    // First window was dragged by its title to (388,242).
    let out = s.input(Input::Pointer {
        x: 580,
        y: 250,
        down: true,
    });
    assert!(
        out.iter()
            .any(|d| d.packet.window == a && d.packet.message == Message::CloseRequested)
    );
    s.input(Input::Pointer {
        x: 580,
        y: 250,
        down: false,
    });
    let out = s.input(Input::Pointer {
        x: 400,
        y: 280,
        down: true,
    });
    assert!(out.iter().any(|d| matches!(
        d.packet.message,
        Message::Input(Input::Pointer { down: true, .. })
    )));
    let out = s.input(Input::Pointer {
        x: 10,
        y: 10,
        down: false,
    });
    assert!(out.iter().any(|d| d.packet.window == a && matches!(d.packet.message, Message::Input(Input::Pointer { x, down: false, .. }) if x < 0)));
}
#[test]
fn the_bitmap_font_shows_a_box_for_a_letter_it_doesnt_have() {
    let drawn = |letter: &str| {
        let mut c = Canvas::new(20, 20).unwrap();
        c.text(0, 0, letter, 0xffffff, Rect::new(0, 0, 20, 20));
        c
    };
    let missing = drawn("日");
    assert_ne!(missing.pixels(), drawn("?").pixels());
    // Each corner of the box is lit, and its middle isn't.
    let lit = |x: i32, y: i32| missing.pixels()[(y * 20 + x) as usize] == 0xffffff;
    let right = oscar_desktop::canvas::char_w() - 2;
    assert!(lit(1, 2) && lit(right, 2) && lit(1, 13) && lit(right, 13));
    assert!(!lit(right / 2, 7));
    // It stays inside what it's given.
    let mut c = Canvas::new(20, 20).unwrap();
    c.text(0, 0, "日", 0xffffff, Rect::new(0, 0, 3, 4));
    assert!(c.pixels().chunks(20).enumerate().all(|(y, row)| {
        row.iter()
            .enumerate()
            .all(|(x, p)| *p == 0 || (x < 3 && y < 4))
    }));
}

#[test]
fn canvas_clips_completely_disjoint_and_extreme_rectangles() {
    let mut c = Canvas::new(10, 10).unwrap();
    for r in [
        Rect::new(100, 0, 4, 4),
        Rect::new(-100, 0, 4, 4),
        Rect::new(i32::MAX, i32::MAX, u32::MAX, u32::MAX),
    ] {
        c.fill(r, 1);
    }
    c.blit(&Canvas::new(5, 5).unwrap(), 100, 0);
    assert!(c.pixels().iter().all(|&p| p == 0));
    c.fill(Rect::new(-2, -2, 4, 4), 0xff00);
    assert_eq!(c.pixels().iter().filter(|&&p| p == 0xff00).count(), 4);
}
#[test]
fn terminal_chunk_boundaries_do_not_change_output() {
    let bytes = b"hello\r\n\x1b[31;1mred\x1b[0m \xc3\xa9\x1b[2;3H!\x1b]0;ignored\x07ok";
    let mut full = Terminal::new(20, 4).unwrap();
    full.feed(bytes);
    for chunk in 1..=bytes.len() {
        let mut t = Terminal::new(20, 4).unwrap();
        for bytes in bytes.chunks(chunk) {
            t.feed(bytes);
        }
        assert_eq!(t.cells(), full.cells());
        assert_eq!(t.cursor(), full.cursor());
    }
}
#[test]
fn terminal_wrap_erase_color_and_alternate_screen() {
    let mut t = Terminal::new(5, 3).unwrap();
    t.feed(b"12345");
    assert_eq!(t.cursor(), (4, 0));
    t.feed(b"X");
    assert_eq!(t.line(1), "X    ");
    t.feed(b"\x1b[2;2H\x1b[38;2;1;2;3mY\x1b[K");
    assert_eq!(t.cells()[6].fg, 0x010203);
    let saved = t.cells().to_vec();
    let cursor = t.cursor();
    t.feed(b"\x1b[?1049hother\x1b[?1049l");
    assert_eq!(t.cells(), saved);
    assert_eq!(t.cursor(), cursor);
    t.feed(b"\x1b[2J");
    assert!(t.cells().iter().all(|c| c.ch == ' '));
}
#[test]
fn terminal_scroll_regions_and_bounded_history() {
    let mut t = Terminal::new(8, 4).unwrap();
    t.feed(b"top\x1b[4;1Hbottom\x1b[2;3r\x1b[3;1Hx\r\ny");
    assert!(t.line(0).starts_with("top"));
    assert!(t.line(3).starts_with("bottom"));
    assert_eq!(t.history_len(), 0);
    t.feed(b"\x1b[r");
    for _ in 0..1000 {
        t.feed(b"line\r\n");
    }
    assert_eq!(t.history_len(), 256);
    t.scroll_view(10000);
    assert_eq!(t.view_offset(), 256);
    assert!(t.visible().iter().any(|cell| cell.ch == 'l'));
}
#[test]
fn terminal_escape_flood_and_invalid_utf8_recover() {
    let mut t = Terminal::new(20, 4).unwrap();
    t.feed(b"\x1b]");
    t.feed(&vec![b'x'; 100000]);
    t.feed(b"\x1b\\OK\xff\xc3!");
    assert!(t.line(0).starts_with("OK\u{fffd}\u{fffd}!"));
    t.feed(b"\x1b[");
    t.feed(&vec![b'9'; 10000]);
    t.feed(b"mZ");
    assert!(t.line(0).contains('Z'));
}
#[test]
fn terminal_key_encoding() {
    assert_eq!(
        terminal::encode_key(Key::Character('c'), Mods(Mods::CTRL)),
        b"\x03"
    );
    assert_eq!(terminal::encode_key(Key::Up, Mods(0)), b"\x1b[A");
    assert_eq!(terminal::encode_key(Key::Character('f'), Mods(Mods::ALT)), b"\x1bf");
    assert_eq!(terminal::encode_key(Key::Left, Mods(Mods::ALT)), b"\x1b\x1b[D");
    assert_eq!(terminal::encode_key(Key::Function(1), Mods(0)), b"\x1bOP");
    assert_eq!(terminal::encode_key(Key::Function(5), Mods(0)), b"\x1b[15~");
    assert_eq!(terminal::encode_key(Key::Function(12), Mods(0)), b"\x1b[24~");
    assert_eq!(terminal::encode_key(Key::Insert, Mods(0)), b"\x1b[2~");
    // These mean nothing to a terminal, so the program can have them, and Alt adds no escape.
    for key in [Key::Shift, Key::Alt, Key::Super, Key::CapsLock, Key::Menu, Key::Dead, Key::Function(13)] {
        assert_eq!(terminal::encode_key(key, Mods(Mods::ALT)), b"");
    }
    // With Ctrl or Alt only a Latin letter means anything, and the toolkit tries that next.
    assert_eq!(terminal::encode_key(Key::Character('ؤ'), Mods(Mods::CTRL)), b"");
    assert_eq!(terminal::encode_key(Key::Character('é'), Mods(Mods::ALT)), b"");
}
#[test]
fn shell_quotes_errors_and_empty_arguments() {
    assert_eq!(
        shell::parse("echo 'a b' \"\" c\\ d").unwrap(),
        ["echo", "a b", "", "c d"]
    );
    for line in [
        "echo 'unfinished",
        "echo \\",
        "echo hi | cat",
        "echo hi; exit",
    ] {
        assert!(shell::parse(line).is_err());
    }
}
#[test]
fn shell_editing_history_and_files() {
    let mut t = Terminal::new(80, 20).unwrap();
    let mut shell = Shell::default();
    let mut env = Files;
    shell.start(&mut t);
    for c in "echo aé".chars() {
        shell.key(Key::Character(c), Mods(0), &mut t, &mut env);
    }
    shell.key(Key::Left, Mods(0), &mut t, &mut env);
    shell.key(Key::Backspace, Mods(0), &mut t, &mut env);
    assert_eq!(shell.line(), "echo é");
    shell.key(Key::Enter, Mods(0), &mut t, &mut env);
    shell.key(Key::Up, Mods(0), &mut t, &mut env);
    assert_eq!(shell.line(), "echo é");
    shell.key(Key::Down, Mods(0), &mut t, &mut env);
    assert_eq!(shell.line(), "");
    shell.command("cat notes", &mut t, &mut env);
    assert!((0..20).any(|row| t.line(row).contains("hello from a file")));
}
#[test]
fn complete_session_uses_wire_upload_ack_and_disconnect() {
    let mut server = Server::new(1024, 768).unwrap();
    let (width, height) = (760, 500);
    let create = Packet::new(1, 0, Message::Create { width, height, title: "Test".into() });
    let mut window = 0;
    for d in server.request(1, Packet::decode(&create.encode().unwrap()).unwrap()) {
        let packet = Packet::decode(&d.packet.encode().unwrap()).unwrap();
        if packet.message == (Message::Created { width, height }) {
            window = packet.window;
        }
    }
    assert_ne!(window, 0);
    // What's typed arrives at the window with focus, as sent.
    let key = Input::press(Key::Character('a'), Mods(0));
    let out = server.input(key);
    assert!(out.iter().any(|d| d.client == 1 && d.packet.window == window && d.packet.message == Message::Input(key)));
    // A whole frame in packets that fit a channel's limit shows only once it's presented.
    let surface = vec![0x123456; (width * height) as usize];
    let chunk = (MAX_PACKET - HEADER - 4) / 4;
    for (i, pixels) in surface.chunks(chunk).enumerate() {
        let upload = Message::Upload { offset: (i * chunk) as u32, pixels: pixels.into() };
        let wire = Packet::new(2, window, upload).encode().unwrap();
        assert!(server.request(1, Packet::decode(&wire).unwrap()).is_empty());
    }
    assert!(!server.render().pixels().iter().any(|p| p & 0xffffff == 0x123456));
    let wire = Packet::new(2, window, Message::Present).encode().unwrap();
    let out = server.request(1, Packet::decode(&wire).unwrap());
    assert!(out.iter().any(|d| d.packet.serial == 2 && d.packet.message == Message::FrameDone));
    let pixels = server.render().pixels();
    assert!(pixels.contains(&0x123456));
    assert!(pixels.contains(&Theme::TAB), "the title tab of the window with focus");
    server.request(1, Packet::new(3, window, Message::Close));
    assert_eq!(server.window_count(), 0);
}

#[test]
fn shared_surface_snapshot_checks_owner_size_and_legacy_mixing() {
    let mut server = Server::new(640, 480).unwrap();
    let replies = server.request(
        7,
        Packet::new(
            1,
            0,
            Message::CreateShared {
                width: 160,
                height: 100,
                title: "Shared".into(),
            },
        ),
    );
    let id = replies
        .iter()
        .find(|d| matches!(d.packet.message, Message::CreatedShared { .. }))
        .unwrap()
        .packet
        .window;
    let before = server.render().pixels().to_vec();
    assert!(
        server
            .present_shared(8, id, 2, |pixels| pixels.fill(0x123456))
            .is_err()
    );
    assert_eq!(server.render().pixels(), before);
    let upload = server.request(
        7,
        Packet::new(
            2,
            id,
            Message::Upload {
                offset: 0,
                pixels: vec![1],
            },
        ),
    );
    assert!(matches!(upload[0].packet.message, Message::Error(_)));
    let legacy = server.request(7, Packet::new(2, id, Message::Present));
    assert!(matches!(legacy[0].packet.message, Message::Error(_)));
    let done = server
        .present_shared(7, id, 3, |pixels| pixels.fill(0xff123456))
        .unwrap();
    assert_eq!(done.packet, Packet::new(3, id, Message::FrameDone));
    assert!(server.render().pixels().iter().any(|p| p & 0xffffff == 0x123456));
    server.disconnect(7);
    assert!(server.present_shared(7, id, 4, |_| {}).is_err());
}

#[test]
fn physical_keyboard_snapshots_roundtrip_and_reject_rollover_codes() {
    let packet = Packet::new(
        0,
        0,
        Message::Input(Input::KeyboardState {
            modifiers: 0x81,
            keys: [4, 82, 0, 0, 0, 0],
        }),
    );
    assert_eq!(Packet::decode(&packet.encode().unwrap()).unwrap(), packet);
    for keys in [[1, 0, 0, 0, 0, 0], [0xe0, 0, 0, 0, 0, 0]] {
        let packet = Packet::new(
            0,
            0,
            Message::Input(Input::KeyboardState { modifiers: 0, keys }),
        );
        assert!(packet.encode().is_err());
    }
    let mut bad = packet.encode().unwrap();
    bad[oscar_desktop::protocol::HEADER + 1] = 2;
    assert!(Packet::decode(&bad).is_err());
}

#[test]
fn external_painter_and_software_fallback_share_scene() {
    let mut server = Server::new(640, 480).unwrap();
    server.request(
        1,
        Packet::new(
            1,
            0,
            Message::Create {
                width: 160,
                height: 100,
                title: "Scene".into(),
            },
        ),
    );
    let mut canvas = Canvas::new(640, 480).unwrap();
    server.paint(&mut canvas).unwrap();
    assert_eq!(server.render().pixels(), canvas.pixels());
    server.input(Input::Pointer {
        x: 200,
        y: 200,
        down: false,
    });
    server.paint(&mut canvas).unwrap();
    assert_eq!(server.render().pixels(), canvas.pixels());
}

#[test]
fn focus_change_supplies_current_physical_keyboard_state() {
    let mut server = Server::new(640, 480).unwrap();
    let keys = Input::KeyboardState {
        modifiers: 1,
        keys: [82, 0, 0, 0, 0, 0],
    };
    assert!(server.input(keys).is_empty());
    let replies = server.request(
        1,
        Packet::new(
            1,
            0,
            Message::CreateShared {
                width: 160,
                height: 100,
                title: "Keys".into(),
            },
        ),
    );
    assert!(
        replies
            .iter()
            .any(|d| d.packet.message == Message::Input(keys))
    );
    let released = Input::KeyboardState {
        modifiers: 0,
        keys: [0; 6],
    };
    assert_eq!(
        server.input(released).last().unwrap().packet.message,
        Message::Input(released)
    );
}

/// What a full repaint shows, for comparing with what incremental painting left on screen.
fn reference(s: &mut Server) -> Vec<u32> {
    let (width, height) = s.dimensions();
    let mut full = Canvas::new(width, height).unwrap();
    s.paint_reference(&mut full);
    full.pixels().to_vec()
}
fn check_matches(s: &mut Server, what: &str) {
    let want = reference(s);
    let got = s.render().pixels().to_vec();
    if let Some(at) = got.iter().zip(&want).position(|(a, b)| a != b) {
        let (width, _) = s.dimensions();
        panic!(
            "{what}: stale pixel at {},{}",
            at as u32 % width,
            at as u32 / width
        );
    }
}

#[test]
fn incremental_painting_matches_a_full_repaint() {
    let mut s = Server::new(800, 600).unwrap();
    check_matches(&mut s, "empty desktop");
    let a = create(&mut s, 1, 200, 150);
    check_matches(&mut s, "first window");
    let b = create(&mut s, 2, 300, 200);
    check_matches(&mut s, "second window");
    reply(
        &mut s,
        1,
        a,
        Message::Upload {
            offset: 0,
            pixels: vec![0xff0000; 30000],
        },
    );
    reply(&mut s, 1, a, Message::Present);
    check_matches(&mut s, "present");
    // Pointer moves, including over windows and off the edges.
    for (x, y) in [
        (5, 5),
        (100, 60),
        (799, 599),
        (0, 0),
        (400, 300),
        (798, 300),
    ] {
        s.input(Input::Pointer { x, y, down: false });
        check_matches(&mut s, "pointer move");
    }
    // Drag each window by its title, past the screen's edges.
    for (x, y) in [(120, 50), (500, 90)] {
        s.input(Input::Pointer { x, y, down: true });
        check_matches(&mut s, "press");
        for (dx, dy) in [
            (40, 30),
            (-200, -100),
            (900, 900),
            (-900, -900),
            (3, 0),
            (0, 3),
        ] {
            s.input(Input::Pointer {
                x: x + dx,
                y: y + dy,
                down: true,
            });
            check_matches(&mut s, "drag");
        }
        s.input(Input::Pointer { x, y, down: false });
        check_matches(&mut s, "release");
    }
    // Focus cycling raises windows and changes title colors.
    s.input(Input::press(Key::Tab, Mods(Mods::ALT)));
    check_matches(&mut s, "alt-tab");
    reply(&mut s, 2, b, Message::Close);
    check_matches(&mut s, "close");
    s.disconnect(1);
    check_matches(&mut s, "disconnect");
}

#[test]
fn random_operations_never_leave_stale_pixels() {
    let mut state = 0x2545F4914F6CDD1Du64;
    let mut next = move |limit: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % limit
    };
    let mut s = Server::new(640, 480).unwrap();
    let mut windows: Vec<(u32, u32)> = Vec::new();
    let mut down = false;
    for round in 0..600 {
        match next(12) {
            0 if windows.len() < 4 => {
                let client = 1 + windows.len() as u32;
                let id = create(
                    &mut s,
                    client,
                    120 + next(180) as u32,
                    80 + next(120) as u32,
                );
                windows.push((client, id));
            }
            1 if !windows.is_empty() => {
                let (client, id) = windows.remove(next(windows.len() as u64) as usize);
                reply(&mut s, client, id, Message::Close);
            }
            2 if !windows.is_empty() => {
                let (client, id) = windows[next(windows.len() as u64) as usize];
                reply(
                    &mut s,
                    client,
                    id,
                    Message::Upload {
                        offset: 0,
                        pixels: vec![next(0xffffff) as u32; 200],
                    },
                );
                reply(&mut s, client, id, Message::Present);
            }
            3 => s
                .input(Input::press(Key::Tab, Mods(Mods::ALT)))
                .clear(),
            4 | 5 => {
                down = !down;
                s.input(Input::Pointer {
                    x: next(640) as i32,
                    y: next(480) as i32,
                    down,
                })
                .clear();
            }
            _ => s
                .input(Input::Pointer {
                    x: next(700) as i32 - 30,
                    y: next(540) as i32 - 30,
                    down,
                })
                .clear(),
        }
        // Painting only sometimes lets damage from several operations accumulate.
        if next(3) == 0 {
            check_matches(&mut s, &format!("round {round}"));
        }
    }
    check_matches(&mut s, "end");
}

#[test]
fn a_pointer_move_repaints_only_around_the_pointer() {
    let mut s = Server::new(800, 600).unwrap();
    create(&mut s, 1, 300, 200);
    s.render();
    s.input(Input::Pointer {
        x: 400,
        y: 400,
        down: false,
    });
    let (_, damage) = s.render_damage();
    let area: u64 = damage.iter().map(|r| r.w as u64 * r.h as u64).sum();
    assert!(area <= 2 * 12 * 19, "{damage:?}");
    let (_, damage) = s.render_damage();
    assert!(damage.is_empty(), "nothing further to do");
    assert!(!s.is_dirty());
}

#[test]
fn a_present_repaints_only_its_window() {
    let mut s = Server::new(800, 600).unwrap();
    let id = create(&mut s, 1, 300, 200);
    s.render();
    reply(&mut s, 1, id, Message::Present);
    let (_, damage) = s.render_damage();
    let area: u64 = damage.iter().map(|r| r.w as u64 * r.h as u64).sum();
    assert_eq!(area, 300 * 200, "{damage:?}");
}

#[test]
fn dragging_a_window_repaints_where_it_was_and_where_it_is() {
    let mut s = Server::new(800, 600).unwrap();
    create(&mut s, 1, 300, 200);
    s.render();
    // Find the title bar by pressing along the top of the screen.
    let mut grabbed = None;
    'search: for y in (0..200).step_by(4) {
        for x in (0..400).step_by(20) {
            s.input(Input::Pointer { x, y, down: false });
            s.render();
            s.input(Input::Pointer { x, y, down: true });
            s.render();
            s.input(Input::Pointer {
                x: x + 7,
                y: y + 7,
                down: true,
            });
            let (_, damage) = s.render_damage();
            let area: u64 = damage.iter().map(|r| r.w as u64 * r.h as u64).sum();
            s.input(Input::Pointer {
                x: x + 7,
                y: y + 7,
                down: false,
            });
            s.render();
            if area > 300 * 200 {
                grabbed = Some((x, y, area));
                break 'search;
            }
        }
    }
    assert!(grabbed.is_some(), "no press started a drag");
    check_matches(&mut s, "after drag");
}

#[test]
fn nothing_changed_means_nothing_to_paint_for_either_renderer() {
    let mut s = Server::new(800, 600).unwrap();
    assert!(s.is_dirty(), "the first frame");
    s.render();
    assert!(!s.is_dirty());
    create(&mut s, 1, 200, 100);
    assert!(s.is_dirty());
    // A renderer of its own paints through `paint`, which must also leave the server idle.
    let mut frame = Canvas::new(800, 600).unwrap();
    s.paint(&mut frame).unwrap();
    assert!(!s.is_dirty(), "an idle desktop draws nothing");
    s.input(Input::Pointer {
        x: 5,
        y: 5,
        down: false,
    });
    assert!(s.is_dirty());
    s.paint(&mut frame).unwrap();
    assert!(!s.is_dirty());
    // And the CPU screen, unused meanwhile, catches up when it's next asked for.
    check_matches(&mut s, "after a renderer's frames");
}

#[test]
fn the_pointer_is_an_arrow_with_its_tip_at_the_position() {
    let mut s = Server::new(320, 240).unwrap();
    s.input(Input::Pointer {
        x: 100,
        y: 100,
        down: false,
    });
    let pixels = s.render().pixels().to_vec();
    let at = |x: usize, y: usize| pixels[y * 320 + x];
    assert_eq!(at(100, 100), 0x101010, "the tip");
    assert_eq!(at(101, 105), 0xffffff, "filled");
    assert_eq!(at(100, 110), 0x101010, "the outline's straight edge");
    // At the screen's far corner it's clipped, not a crash.
    s.input(Input::Pointer {
        x: 319,
        y: 239,
        down: false,
    });
    check_matches(&mut s, "corner");
}

#[test]
fn super_space_goes_to_a_listening_launcher_and_otherwise_to_the_window() {
    let mut s = Server::new(800, 600).unwrap();
    create(&mut s, 1, 200, 100);
    let hot_key = Input::press(Key::Character(' '), Mods(Mods::SUPER));
    assert_eq!(s.input(hot_key).len(), 1, "no launcher: the window gets it");
    assert!(!s.take_launcher_request());
    s.set_launcher();
    assert!(s.input(hot_key).is_empty(), "taken");
    assert!(s.take_launcher_request());
    assert!(!s.take_launcher_request(), "once");
    let space = Input::press(Key::Character(' '), Mods::default());
    assert_eq!(s.input(space).len(), 1, "a plain space still types");
}

#[test]
fn the_steam_button_opens_a_listening_launcher_once_per_press() {
    const STEAM: u32 = 1 << 8;
    let gamepad = |buttons| Input::Gamepad { buttons, axes: [0; 6] };
    let mut s = Server::new(800, 600).unwrap();
    create(&mut s, 1, 200, 100);
    s.input(gamepad(STEAM));
    assert!(!s.take_launcher_request(), "no launcher");
    s.input(gamepad(0));
    s.set_launcher();
    assert_eq!(s.input(gamepad(STEAM)).len(), 1, "the window still hears the gamepad");
    assert!(s.take_launcher_request());
    s.input(gamepad(STEAM | 1));
    assert!(!s.take_launcher_request(), "still held");
    s.input(gamepad(1));
    assert!(!s.take_launcher_request(), "let go");
    s.input(gamepad(STEAM));
    assert!(s.take_launcher_request(), "pressed again");
}

#[test]
fn the_super_modifier_survives_the_wire() {
    let packet = Packet::new(
        0,
        3,
        Message::Input(Input::press(Key::Character('c'), Mods(Mods::SUPER | Mods::SHIFT))),
    );
    assert_eq!(Packet::decode(&packet.encode().unwrap()).unwrap(), packet);
    let mut bad = packet.encode().unwrap();
    let at = bad.len() - 1;
    bad[at] = 32;
    assert!(
        Packet::decode(&bad).is_err(),
        "unknown modifiers are still refused"
    );
}

#[test]
fn titles_change_and_repaint_and_stay_bounded() {
    let mut s = Server::new(800, 600).unwrap();
    let id = create(&mut s, 1, 200, 100);
    s.render();
    let before = s.render().pixels().to_vec();
    assert!(reply(&mut s, 1, id, Message::SetTitle("Changed".into())).is_empty());
    assert_ne!(s.render().pixels(), before);
    check_matches(&mut s, "title");
    let long = Packet::new(1, id, Message::SetTitle("x".repeat(500)));
    assert!(long.encode().is_err());
    let hostile = Packet::new(1, id, Message::SetTitle("a\u{7}b".into()));
    assert!(hostile.encode().is_err());
    let other = s.request(2, Packet::new(1, id, Message::SetTitle("stolen".into())));
    assert_eq!(other[0].packet.message, Message::Error(Fault::Ownership));
}

#[test]
fn a_centered_client_opens_in_the_middle_and_leaves_others_placed_as_usual() {
    let mut s = Server::new(800, 600).unwrap();
    s.set_centered(9);
    let a = create(&mut s, 1, 200, 100);
    let _ = a;
    create(&mut s, 9, 200, 100);
    s.render();
    let pixels = s.render().pixels().to_vec();
    // The window's yellow title tab is near the screen's middle, across.
    let row = (600 - 127) / 3 + 10;
    let middle = &pixels[row * 800 + 280..row * 800 + 520];
    assert!(middle.contains(&0xf3c54d), "the focused title tab");
}

// Resizing. A shared 400x300 window opens at x=78, y=42 on an empty desktop, so its frame ends at
// x=484 and y=369.
const RIGHT: i32 = 78 + 406 - 1;
const BOTTOM: i32 = 42 + 327 - 1;

fn shared_window(s: &mut Server, client: u32, width: u32, height: u32) -> u32 {
    s.request(
        client,
        Packet::new(
            1,
            0,
            Message::CreateShared {
                width,
                height,
                title: "Shared".into(),
            },
        ),
    )
    .iter()
    .find(|d| matches!(d.packet.message, Message::CreatedShared { .. }))
    .unwrap()
    .packet
    .window
}
fn resizable(s: &mut Server) -> u32 {
    let id = shared_window(s, 7, 400, 300);
    let replies = s.request(
        7,
        Packet::new(
            2,
            id,
            Message::SetResizable {
                min_width: 200,
                min_height: 150,
            },
        ),
    );
    assert!(replies.is_empty(), "{:?}", replies.len());
    id
}
fn pointer(s: &mut Server, x: i32, y: i32, down: bool) -> Vec<Message> {
    s.input(Input::Pointer { x, y, down })
        .into_iter()
        .map(|d| d.packet.message)
        .collect()
}
fn configures(messages: &[Message]) -> Vec<(u32, u32, u32)> {
    messages
        .iter()
        .filter_map(|m| match m {
            Message::Configure {
                generation,
                width,
                height,
            } => Some((*generation, *width, *height)),
            _ => None,
        })
        .collect()
}

#[test]
fn resize_messages_round_trip() {
    for message in [
        Message::SetResizable {
            min_width: 200,
            min_height: 150,
        },
        Message::Configure {
            generation: 9,
            width: 640,
            height: 480,
        },
        Message::PresentConfigured { generation: 9 },
    ] {
        let packet = Packet::new(3, 4, message);
        assert_eq!(Packet::decode(&packet.encode().unwrap()).unwrap(), packet);
    }
}

#[test]
fn a_window_takes_a_new_size_only_with_a_frame_of_that_size() {
    let mut s = Server::new(1280, 800).unwrap();
    let id = resizable(&mut s);
    pointer(&mut s, RIGHT, 200, false);
    pointer(&mut s, RIGHT, 200, true);
    let moved = pointer(&mut s, RIGHT + 100, 200, true);
    assert_eq!(configures(&moved), [(1, 500, 300)]);
    // The client hears nothing of the pointer during a resize.
    assert!(moved.iter().all(|m| !matches!(m, Message::Input(_))));

    // Until the client answers, the window is as it was: its old frames still present.
    s.render();
    assert!(s.present_shared(7, id, 5, |pixels| {
        assert_eq!(pixels.len(), 400 * 300);
        pixels.fill(0x111111);
    }).is_ok());
    // Later moves wait for the answer, and only the last matters.
    assert!(configures(&pointer(&mut s, RIGHT + 150, 200, true)).is_empty());
    assert!(configures(&pointer(&mut s, RIGHT + 200, 200, true)).is_empty());

    // A wrong generation isn't that answer.
    assert_eq!(
        s.present_configured(7, id, 6, 2, |_| {}).err(),
        Some(Fault::Unknown)
    );
    assert_eq!(
        s.present_configured(8, id, 6, 1, |_| {}).err(),
        Some(Fault::Ownership)
    );
    let out = s
        .present_configured(7, id, 6, 1, |pixels| {
            assert_eq!(pixels.len(), 500 * 300);
            pixels.fill(0xff222222);
        })
        .unwrap();
    assert_eq!(out[0].packet, Packet::new(6, id, Message::FrameDone));
    let next: Vec<Message> = out.into_iter().skip(1).map(|d| d.packet.message).collect();
    assert_eq!(configures(&next), [(2, 600, 300)]);
    // The pixel past the old right edge is the new frame. Its top byte means nothing.
    assert_eq!(s.render().pixels()[(100 * 1280 + 78 + 3 + 450) as usize] & 0xffffff, 0x222222);

    // Letting go leaves the last offer standing.
    pointer(&mut s, RIGHT + 200, 200, false);
    let out = s
        .present_configured(7, id, 7, 2, |pixels| assert_eq!(pixels.len(), 600 * 300))
        .unwrap();
    assert_eq!(out.len(), 1);
    assert!(configures(&pointer(&mut s, 900, 700, false)).is_empty());
}

#[test]
fn only_a_window_that_says_so_can_be_resized() {
    let mut s = Server::new(1280, 800).unwrap();
    shared_window(&mut s, 7, 400, 300);
    pointer(&mut s, RIGHT, BOTTOM, true);
    assert!(configures(&pointer(&mut s, RIGHT + 50, BOTTOM + 50, true)).is_empty());
    pointer(&mut s, RIGHT + 50, BOTTOM + 50, false);

    // Nor can a client make its own window bigger: an impossible minimum is made possible, and the client told.
    let mut s = Server::new(1280, 800).unwrap();
    let id = shared_window(&mut s, 7, 400, 300);
    // Silently, to a client that doesn't read Adjusted.
    let quiet = Message::SetResizable { min_width: 500, min_height: 400 };
    assert!(s.request(7, Packet::new(2, id, quiet)).is_empty());
    assert!(s.request(7, Packet::new(2, 0, Message::Understands { features: UNDERSTANDS_ADJUSTED })).is_empty());
    for ((min_width, min_height), made) in
        [((100, 150), (120, 150)), ((200, 50), (200, 80)), ((500, 150), (400, 150)), ((200, 400), (200, 300))]
    {
        let replies = s.request(
            7,
            Packet::new(
                2,
                id,
                Message::SetResizable {
                    min_width,
                    min_height,
                },
            ),
        );
        assert_eq!(
            replies[0].packet.message,
            Message::Adjusted { what: Adjustment::Minimum, width: made.0, height: made.1 }
        );
    }
    // A minimum that fits is taken as it is, without a reply.
    let fits = Message::SetResizable { min_width: 200, min_height: 150 };
    assert!(s.request(7, Packet::new(2, id, fits)).is_empty());
    // Another client's window, and a window whose client uploads its frames, are refused.
    let setting = Message::SetResizable {
        min_width: 200,
        min_height: 150,
    };
    let replies = s.request(8, Packet::new(2, id, setting.clone()));
    assert_eq!(replies[0].packet.message, Message::Error(Fault::Ownership));
    let legacy = create(&mut s, 9, 200, 200);
    let replies = s.request(9, Packet::new(2, legacy, setting));
    assert_eq!(replies[0].packet.message, Message::Error(Fault::Unknown));
    // A surface nobody offered can't be presented.
    assert_eq!(
        s.present_configured(7, id, 3, 1, |_| {}).err(),
        Some(Fault::Unknown)
    );
}

#[test]
fn resizing_stops_at_the_minimum_the_screen_and_the_budget() {
    let mut s = Server::new(1280, 800).unwrap();
    s.set_total_pixels(2_000_000);
    let id = resizable(&mut s);
    pointer(&mut s, RIGHT, BOTTOM, true);
    // Smaller than the minimum, from the corner.
    let moved = pointer(&mut s, 0, 0, true);
    assert_eq!(configures(&moved), [(1, 200, 150)]);
    s.present_configured(7, id, 3, 1, |_| {}).unwrap();
    // Bigger than the screen: the frame stops at its edges.
    let moved = pointer(&mut s, 5000, 5000, true);
    assert_eq!(configures(&moved), [(2, 1280 - 78 - 6, 800 - 32 - 42 - 24 - 3)]);
    s.present_configured(7, id, 3, 2, |_| {}).unwrap();
    pointer(&mut s, 5000, 5000, false);

    // A budget keeps the last size that fit, here the one the window already has.
    let mut s = Server::new(1280, 800).unwrap();
    s.set_total_pixels(400 * 300 + 1000);
    let id = resizable(&mut s);
    pointer(&mut s, RIGHT, 200, true);
    assert!(configures(&pointer(&mut s, RIGHT + 100, 200, true)).is_empty());
    let moved = pointer(&mut s, RIGHT + 2, 200, true);
    assert_eq!(configures(&moved), [(1, 402, 300)]);
    s.present_configured(7, id, 3, 1, |_| {}).unwrap();
    pointer(&mut s, RIGHT + 2, 200, false);
}

#[test]
fn the_left_edge_moves_and_the_right_edge_stays() {
    let mut s = Server::new(1280, 800).unwrap();
    let id = resizable(&mut s);
    pointer(&mut s, 78, 200, true);
    let moved = pointer(&mut s, 58, 200, true);
    assert_eq!(configures(&moved), [(1, 420, 300)]);
    s.present_configured(7, id, 3, 1, |pixels| pixels.fill(0x333333))
        .unwrap();
    // The window now starts 20 pixels further left.
    assert_eq!(s.render().pixels()[(100 * 1280 + 58 + 3) as usize], 0x333333);
    // It can't pass the screen's left edge.
    let moved = pointer(&mut s, -500, 200, true);
    assert_eq!(configures(&moved), [(2, 478, 300)]);
    pointer(&mut s, -500, 200, false);
}

#[test]
fn an_edge_outside_the_frame_still_takes_a_press_and_the_title_bar_does_not() {
    let mut s = Server::new(1280, 800).unwrap();
    resizable(&mut s);
    // Just beyond the right border.
    pointer(&mut s, RIGHT + 3, 200, true);
    assert_eq!(
        configures(&pointer(&mut s, RIGHT + 13, 200, true)),
        [(1, 410, 300)]
    );
    pointer(&mut s, RIGHT + 13, 200, false);

    // The title bar's row drags instead, however close to the edge.
    let mut s = Server::new(1280, 800).unwrap();
    resizable(&mut s);
    pointer(&mut s, RIGHT, 50, true);
    assert!(configures(&pointer(&mut s, RIGHT + 50, 50, true)).is_empty());
    pointer(&mut s, RIGHT + 50, 50, false);
}

#[test]
fn closing_a_window_mid_resize_ends_it() {
    let mut s = Server::new(1280, 800).unwrap();
    let id = resizable(&mut s);
    pointer(&mut s, RIGHT, 200, true);
    pointer(&mut s, RIGHT + 50, 200, true);
    s.disconnect(7);
    assert!(pointer(&mut s, RIGHT + 90, 200, true).is_empty());
    assert_eq!(
        s.present_configured(7, id, 3, 1, |_| {}).err(),
        Some(Fault::Ownership)
    );
    pointer(&mut s, RIGHT + 90, 200, false);
}

#[test]
fn a_window_can_be_as_big_as_the_budget_allows() {
    let mut s = Server::new(1920, 1080).unwrap();
    // More than the old limit of 512 Ki pixels.
    s.set_total_pixels(2_000_000);
    shared_window(&mut s, 7, 1600, 1000);
    let refused = s.request(
        8,
        Packet::new(
            1,
            0,
            Message::CreateShared {
                width: 800,
                height: 600,
                title: "Over".into(),
            },
        ),
    );
    assert_eq!(refused[0].packet.message, Message::Error(Fault::Limit));
}

#[test]
fn a_terminal_keeps_its_text_across_a_resize() {
    let mut t = Terminal::new(20, 5).unwrap();
    t.feed(b"one\r\ntwo\r\nthree\r\nfour\r\nfive");
    assert_eq!(t.cursor(), (4, 4));
    // Narrower cuts text; the cursor comes inside.
    t.resize(3, 5).unwrap();
    assert_eq!(t.line(2).trim_end(), "thr");
    assert_eq!(t.cursor(), (2, 4));
    // Wider doesn't bring it back, and new space is blank.
    t.resize(20, 5).unwrap();
    assert_eq!(t.line(2).trim_end(), "thr");
    // Shorter keeps the cursor's line by moving the top into the history.
    t.resize(20, 2).unwrap();
    assert_eq!(t.line(0).trim_end(), "fou");
    assert_eq!(t.line(1).trim_end(), "fiv");
    assert_eq!(t.history_len(), 3);
    assert_eq!(t.cursor().1, 1);
    // Taller adds room below and text carries on from the cursor.
    t.resize(20, 6).unwrap();
    assert_eq!(t.visible().len(), 20 * 6);
    t.feed(b"\r\nsix");
    assert_eq!(t.line(2).trim_end(), "six");
    // History wider and narrower than the grid still draws full rows.
    t.resize(2, 2).unwrap();
    t.scroll_view(2);
    assert_eq!(t.visible().len(), 2 * 2);
    t.resize(30, 2).unwrap();
    t.scroll_view(2);
    assert_eq!(t.visible().len(), 30 * 2);
    assert!(t.resize(0, 2).is_err());
    assert!(t.resize(2, 129).is_err());
}

#[test]
fn a_terminal_resizes_both_screens() {
    let mut t = Terminal::new(10, 4).unwrap();
    t.feed(b"main");
    t.feed(b"\x1b[?1049h\x1b[2Jalt");
    t.resize(5, 2).unwrap();
    assert_eq!(t.line(0).trim_end(), "alt");
    t.feed(b"\x1b[?1049l");
    assert_eq!(t.line(0).trim_end(), "main");
    // A scroll region ends, so scrolling uses the whole new screen.
    let mut t = Terminal::new(10, 6).unwrap();
    t.feed(b"\x1b[2;3r\x1b[1;1Htop");
    t.resize(10, 3).unwrap();
    t.feed(b"\x1b[3;1H\r\nnext");
    assert_eq!(t.line(2).trim_end(), "next");
    assert_eq!(t.history_len(), 1);
}

const KENSINGTON: &[u8] = &[
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x05,
    0x15, 0x00, 0x25, 0x01, 0x95, 0x05, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x03, 0x81, 0x01,
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x03,
    0x81, 0x06, 0xc0, 0xc0,
];

#[test]
fn a_real_mouse_report_format_gives_its_wheel() {
    let format = oscar_desktop::hid::parse_mouse(KENSINGTON).unwrap();
    assert!(format.has_wheel());
    let report = format.read(&[0b00101, 3, 0xfd, 0xff]).unwrap();
    assert_eq!(report.buttons, 0b101);
    assert_eq!((report.dx, report.dy, report.wheel), (3, -3, -1));
    assert!(format.read(&[1, 2, 3]).is_none());
}

#[test]
fn report_ids_and_wide_fields_are_followed() {
    use oscar_desktop::hid::parse_mouse;
    let descriptor = [
        0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x07, 0x05, 0x09, 0x19, 0x01, 0x29, 0x03, 0x15,
        0x00, 0x25, 0x01, 0x95, 0x03, 0x75, 0x01, 0x81, 0x02, 0x95, 0x05, 0x81, 0x01, 0x05, 0x01,
        0x09, 0x30, 0x09, 0x31, 0x16, 0x01, 0x80, 0x26, 0xff, 0x7f, 0x75, 0x10, 0x95, 0x02, 0x81,
        0x06, 0xc0,
    ];
    let format = parse_mouse(&descriptor).unwrap();
    assert!(!format.has_wheel());
    let report = format.read(&[7, 1, 0x34, 0x12, 0xff, 0xff]).unwrap();
    assert_eq!((report.buttons, report.dx, report.dy), (1, 0x1234, -1));
    // Another report from the device isn't this one.
    assert!(format.read(&[8, 1, 0, 0, 0, 0]).is_none());
}

#[test]
fn what_is_not_a_relative_mouse_keeps_the_boot_format() {
    use oscar_desktop::hid::parse_mouse;
    // An absolute pointer, as a tablet has.
    let mut absolute = KENSINGTON.to_vec();
    absolute[49] = 0x02;
    assert!(parse_mouse(&absolute).is_none());
    assert!(parse_mouse(&[]).is_none());
    // Cut short at every length, and with noise, it never panics.
    for end in 0..KENSINGTON.len() {
        let _ = parse_mouse(&KENSINGTON[..end]);
    }
    let mut state = 0x9e37_79b9u32;
    for _ in 0..4000 {
        let bytes: Vec<u8> = (0..64)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect();
        if let Some(format) = parse_mouse(&bytes) {
            let _ = format.read(&bytes);
        }
    }
}

#[test]
fn wheel_goes_to_the_window_under_the_pointer_focused_or_not() {
    let packet = Packet::new(0, 0, Message::Input(Input::Wheel { x: 1, y: -2, delta: -3 }));
    assert_eq!(Packet::decode(&packet.encode().unwrap()).unwrap(), packet);

    let mut s = Server::new(1280, 800).unwrap();
    let back = shared_window(&mut s, 7, 300, 200);
    let front = shared_window(&mut s, 8, 300, 200);
    assert_eq!(s.focused(), Some(front));
    pointer(&mut s, 78 + 3 + 10, 42 + 24 + 20, false);
    let out = s.input(Input::Wheel { x: 0, y: 0, delta: 2 });
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].packet.window, back);
    assert_eq!(out[0].packet.message, Message::Input(Input::Wheel { x: 10, y: 20, delta: 2 }));
    // Over the desktop, it goes nowhere.
    pointer(&mut s, 1200, 780, false);
    assert!(s.input(Input::Wheel { x: 0, y: 0, delta: 2 }).is_empty());
}

#[test]
fn only_the_focused_window_after_input_can_paste() {
    for packet in [
        Packet::new(1, 2, Message::ClipboardOffer { len: 5 }),
        Packet::new(1, 2, Message::ClipboardRequest),
        Packet::new(1, 2, Message::Connect { over: true }),
        Packet::new(1, 2, Message::ClipboardData { len: 5 }),
    ] {
        assert_eq!(Packet::decode(&packet.encode().unwrap()).unwrap(), packet);
    }
    let mut s = Server::new(1280, 800).unwrap();
    let back = shared_window(&mut s, 7, 300, 200);
    let front = shared_window(&mut s, 8, 300, 200);
    // Only the focused window can copy, and only text.
    assert_eq!(s.set_clipboard(7, back, b"no".to_vec()), Err(Fault::Ownership));
    assert_eq!(s.set_clipboard(7, front, b"no".to_vec()), Err(Fault::Ownership));
    assert_eq!(s.set_clipboard(8, front, vec![0xff]), Err(Fault::Malformed));
    assert_eq!(
        s.set_clipboard(8, front, vec![b'x'; MAX_CLIPBOARD + 1]),
        Err(Fault::Limit)
    );
    s.set_clipboard(8, front, b"secret".to_vec()).unwrap();
    // Being focused isn't enough: no input has arrived since it opened.
    assert_eq!(s.paste(8, front), b"");
    let key = Input::press(Key::Character('v'), Mods(Mods::SUPER));
    s.input(key);
    // A background program gets nothing, and doesn't use up the user's paste.
    assert_eq!(s.paste(7, back), b"");
    assert_eq!(s.paste(7, front), b"");
    assert_eq!(s.paste(8, front), b"secret");
    // One input, one paste.
    assert_eq!(s.paste(8, front), b"");
    // Another window can have it after the user goes there and asks.
    pointer(&mut s, 78 + 50, 42 + 100, false);
    pointer(&mut s, 78 + 50, 42 + 100, true);
    pointer(&mut s, 78 + 50, 42 + 100, false);
    assert_eq!(s.focused(), Some(back));
    assert_eq!(s.paste(7, back), b"secret");
    // Focus moving away ends what the input allowed.
    s.input(key);
    s.input(Input::press(Key::Tab, Mods(Mods::ALT)));
    assert_eq!(s.paste(8, front), b"");
}

#[test]
fn captured_lcd_deck_mouse_preserves_buttons_motion_and_wheel() {
    use oscar_desktop::hid::{MouseReport, parse_mouse};
    let format = parse_mouse(include_bytes!("data/steamdeck-mouse.hid")).unwrap();
    assert!(format.has_wheel());
    assert_eq!(format.read(&[3, 0xf9, 12, 0xff, 0]),
        Some(MouseReport {buttons:3,dx:-7,dy:12,wheel:-1}));
    assert_eq!(format.read(&[0,0,0]), None);
}

#[test]
fn gamepad_snapshots_roundtrip_follow_focus_and_reject_injection() {
    let state=Input::Gamepad{buttons:(1<<0)|(1<<23),axes:[-32767,32767,15,-15,0,32767]};
    let packet=Packet::new(0,0,Message::Input(state));
    assert_eq!(Packet::decode(&packet.encode().unwrap()).unwrap(),packet);
    let mut bad=packet.encode().unwrap();
    bad[oscar_desktop::protocol::HEADER+3]=0x80;
    assert!(Packet::decode(&bad).is_err());
    assert!(Packet::new(0,0,Message::Input(Input::Gamepad{buttons:0,axes:[0,0,0,0,-1,0]})).encode().is_err());
    let mut server=Server::new(640,480).unwrap();
    assert!(server.input(state).is_empty());
    let replies=server.request(1,Packet::new(1,0,Message::CreateShared{width:160,height:100,title:"Game".into()}));
    assert!(replies.iter().any(|d|d.packet.message==Message::Input(state)));
    let rejected=server.request(1,packet);
    assert!(rejected.iter().all(|d|!matches!(d.packet.message,Message::Input(_))));
    let released=Input::Gamepad{buttons:0,axes:[0;6]};
    assert_eq!(server.input(released).last().unwrap().packet.message,Message::Input(released));
}

/// A packet with this opcode and payload.
fn forged(op: u16, payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"OSCR");
    bytes.extend_from_slice(&VERSION.to_le_bytes());
    bytes.extend_from_slice(&op.to_le_bytes());
    bytes.extend_from_slice(&[0; 8]);
    bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    bytes.extend_from_slice(payload);
    bytes
}

fn preedit(text: &str, cursor: Option<u32>, segments: &[(u32, bool)]) -> Message {
    Message::Preedit(Preedit {
        utf8: text.into(),
        cursor,
        segments: segments.iter().map(|&(len, emphasis)| PreeditSegment { len, emphasis }).collect(),
    })
}

#[test]
fn keys_text_and_composition_roundtrip() {
    let messages = [
        Message::Input(Input::Key {
            usage: 0x06,
            logical: Key::Character('ؤ'),
            state: KeyState::Repeat,
            mods: Mods(Mods::SUPER | Mods::CAPS),
        }),
        Message::Input(Input::Key {
            usage: 0x45,
            logical: Key::Function(12),
            state: KeyState::Release,
            mods: Mods(0),
        }),
        Message::Input(Input::press(Key::Dead, Mods(0))),
        Message::Input(Input::press(Key::Super, Mods(Mods::SUPER))),
        Message::Input(Input::press(Key::VolumeUp, Mods(0))),
        Message::Input(Input::press(Key::VolumeDown, Mods(0))),
        Message::Input(Input::press(Key::Power, Mods(0))),
        Message::Input(Input::SeatKey { usage: 0xe6, state: KeyState::Press, modifiers: 0x40 }),
        Message::Text("لا".into()),
        preedit("", None, &[]),
        preedit("かn", Some(3), &[(3, false), (1, true)]),
        preedit("か", None, &[(3, false)]),
        Message::TextState(TextState {
            enabled: true,
            content_type: ContentType::Password,
            caret_rect: Rect::new(-4, 300, 1, 18),
        }),
    ];
    for message in messages {
        let packet = Packet::new(7, 13, message);
        let bytes = packet.encode().unwrap();
        assert_eq!(Packet::decode(&bytes), Ok(packet));
        for len in 0..bytes.len() {
            assert!(Packet::decode(&bytes[..len]).is_err());
        }
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(Packet::decode(&trailing).is_err());
    }
}

#[test]
fn malformed_seat_keys_are_refused() {
    assert!(Packet::decode(&forged(40, &[0x04, 0, 0])).is_ok());
    for payload in [
        &[0x04, 3, 0][..],
        &[0, 0, 0],
        &[2, 0, 0],
        &[0xe8, 0, 0],
        &[0x04, 0],
        &[0x04, 0, 0, 0],
    ] {
        assert!(Packet::decode(&forged(40, payload)).is_err(), "{payload:?}");
    }
    let no_usage = Input::SeatKey { usage: 0, state: KeyState::Press, modifiers: 0 };
    assert!(Packet::new(0, 0, Message::Input(no_usage)).encode().is_err());
}

#[test]
fn malformed_text_is_refused() {
    assert!(Packet::decode(&forged(41, "é".as_bytes())).is_ok());
    assert!(Packet::decode(&forged(41, &[])).is_err(), "says nothing");
    assert!(Packet::decode(&forged(41, &[0xff])).is_err(), "not UTF-8");
    assert!(Packet::decode(&forged(41, b"a\nb")).is_err(), "Enter is a key");
    assert!(Packet::decode(&forged(41, &vec![b'x'; MAX_TEXT + 1])).is_err());
    for text in ["", "a\tb", "\u{7f}"] {
        assert!(Packet::new(1, 1, Message::Text(text.into())).encode().is_err());
    }
}

#[test]
fn malformed_composition_is_refused() {
    let valid = Packet::new(0, 0, preedit("かn", Some(4), &[(3, false), (1, true)]));
    let bytes = valid.encode().unwrap();
    assert_eq!(Packet::decode(&bytes), Ok(valid));
    for bad in [
        preedit("かn", Some(1), &[(3, false), (1, true)]), // A cursor inside a scalar.
        preedit("かn", Some(5), &[(3, false), (1, true)]), // Past the end.
        preedit("かn", Some(0), &[(3, false)]),            // Pieces too short,
        preedit("かn", Some(0), &[(3, false), (2, true)]), // too long,
        preedit("かn", Some(0), &[(2, false), (2, true)]), // or inside a scalar.
        preedit("かn", Some(0), &[(0, false), (3, false), (1, true)]), // An empty piece.
        preedit("かn", Some(0), &[]),                      // None at all.
        preedit("", Some(0), &[]),                         // Nothing to have a cursor in.
        preedit("", None, &[(0, false)]),
        preedit("a\nb", None, &[(3, false)]),              // A line break.
        preedit("x", None, &[(1, false), (u32::MAX, false)]), // A sum that overflows.
    ] {
        assert!(Packet::new(0, 0, bad).encode().is_err());
    }
    let too_many = vec![(1, false); MAX_PREEDIT_SEGMENTS + 1];
    let text = "x".repeat(too_many.len());
    assert!(Packet::new(0, 0, preedit(&text, None, &too_many)).encode().is_err());

    // The same, past the encoder that would refuse them.
    let segment = |len: u32, emphasis: u8| {
        let mut bytes = len.to_le_bytes().to_vec();
        bytes.push(emphasis);
        bytes
    };
    let payload = |cursor: u32, count: u8, segments: &[Vec<u8>], text: &[u8]| {
        let mut bytes = cursor.to_le_bytes().to_vec();
        bytes.push(count);
        for segment in segments {
            bytes.extend_from_slice(segment);
        }
        bytes.extend_from_slice(text);
        bytes
    };
    let good = payload(u32::MAX, 1, &[segment(1, 0)], b"x");
    assert!(Packet::decode(&forged(42, &good)).is_ok());
    assert!(Packet::decode(&forged(42, &good[..4])).is_err(), "no count");
    let bad = [
        payload(u32::MAX, 2, &[segment(1, 0)], b"x"),        // More pieces than there's room for.
        payload(u32::MAX, 255, &[segment(1, 0)], b"x"),
        payload(u32::MAX, 1, &[segment(1, 2)], b"x"),        // Emphasis that isn't a boolean.
        payload(u32::MAX, 1, &[segment(1, 0)], &[0xff]),     // Not UTF-8.
        payload(0, 1, &[segment(u32::MAX, 0)], b"x"),        // A piece far too long.
        payload(7, 1, &[segment(1, 0)], b"x"),               // A cursor past the end.
    ];
    for payload in bad {
        assert!(Packet::decode(&forged(42, &payload)).is_err(), "{payload:?}");
    }
}

#[test]
fn malformed_text_state_is_refused() {
    let good = Message::TextState(TextState {
        enabled: true,
        content_type: ContentType::Number,
        caret_rect: Rect::new(1, 2, 3, 4),
    });
    let bytes = Packet::new(1, 1, good).encode().unwrap();
    assert!(Packet::decode(&bytes).is_ok());
    for (at, value) in [(HEADER, 2), (HEADER + 1, 3), (HEADER + 13, 0xff), (HEADER + 17, 0xff)] {
        let mut bad = bytes.clone();
        bad[at] = value;
        assert!(Packet::decode(&bad).is_err(), "byte {at}");
    }
    let huge = TextState { caret_rect: Rect::new(0, 0, MAX_DIMENSION + 1, 1), ..TextState::default() };
    assert!(Packet::new(1, 1, Message::TextState(huge)).encode().is_err());
}

/// A key's press and release through the window server's layout, with what the window hears.
fn typed_on(s: &mut Server, usage: u8, modifiers: u8) -> Vec<Message> {
    let mut heard = Vec::new();
    for state in [KeyState::Press, KeyState::Release] {
        heard.extend(s.input(Input::SeatKey { usage, state, modifiers }).into_iter().map(|d| d.packet.message));
    }
    heard
}
fn text_of(heard: &[Message]) -> String {
    heard
        .iter()
        .filter_map(|m| {
            if let Message::Text(text) = m {
                Some(text.as_str())
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn a_seat_key_becomes_key_and_text_for_the_focused_window() {
    let mut s = Server::new(800, 600).unwrap();
    create(&mut s, 1, 200, 100);
    let heard = typed_on(&mut s, 0x04, 0x02);
    assert_eq!(
        heard,
        [
            Message::Input(Input::Key {
                usage: 0x04,
                logical: Key::Character('A'),
                state: KeyState::Press,
                mods: Mods(Mods::SHIFT),
            }),
            Message::Text("A".into()),
            Message::Input(Input::Key {
                usage: 0x04,
                logical: Key::Character('A'),
                state: KeyState::Release,
                mods: Mods(Mods::SHIFT),
            }),
        ]
    );
    let repeat = s.input(Input::SeatKey {
        usage: 0x04,
        state: KeyState::Repeat,
        modifiers: 0,
    });
    assert!(matches!(
        repeat[0].packet.message,
        Message::Input(Input::Key {
            state: KeyState::Repeat,
            ..
        })
    ));
    assert_eq!(repeat[1].packet.message, Message::Text("a".into()));
    // With a shortcut modifier there's a key and nothing typed.
    let heard = typed_on(&mut s, 0x06, 0x08);
    assert!(text_of(&heard).is_empty());
    assert!(matches!(heard[0], Message::Input(Input::Key { logical: Key::Character('c'), .. })));
    // Enter is a key.
    assert!(text_of(&typed_on(&mut s, 0x28, 0)).is_empty());
}

#[test]
fn only_a_press_or_a_repeat_lets_the_window_paste() {
    let mut s = Server::new(800, 600).unwrap();
    let id = create(&mut s, 1, 200, 100);
    s.set_clipboard(1, id, b"copied".to_vec()).unwrap();
    s.input(Input::SeatKey { usage: 0x19, state: KeyState::Press, modifiers: 0x08 });
    assert_eq!(s.paste(1, id), b"copied");
    s.input(Input::SeatKey { usage: 0x19, state: KeyState::Release, modifiers: 0x08 });
    assert_eq!(s.paste(1, id), b"", "a release isn't another request");
}

#[test]
fn window_keys_keep_their_releases_from_windows() {
    let mut s = Server::new(800, 600).unwrap();
    let a = create(&mut s, 1, 200, 100);
    let b = create(&mut s, 2, 200, 100);
    assert_eq!(s.focused(), Some(b));
    let out = s.input(Input::SeatKey { usage: 0x2b, state: KeyState::Press, modifiers: 0x04 });
    assert_eq!(s.focused(), Some(a), "Alt-Tab, from the keys of a keyboard");
    assert!(out.iter().all(|d| !matches!(d.packet.message, Message::Input(_))));
    let out = s.input(Input::SeatKey { usage: 0x2b, state: KeyState::Release, modifiers: 0x04 });
    assert!(out.is_empty(), "the release of a key the server took goes nowhere");
    // Super-Space opens the launcher once for a press, however long it's held.
    s.set_launcher();
    let hot = |state| Input::SeatKey { usage: 0x2c, state, modifiers: 0x08 };
    assert!(s.input(hot(KeyState::Press)).is_empty());
    assert!(s.take_launcher_request());
    assert!(s.input(hot(KeyState::Repeat)).is_empty());
    assert!(!s.take_launcher_request());
    assert!(s.input(hot(KeyState::Release)).is_empty());
    assert!(!text_of(&typed_on(&mut s, 0x2c, 0)).is_empty(), "a plain space still types");
}

#[test]
fn games_still_hear_the_keyboard_state_on_any_layout() {
    let mut s = Server::new(800, 600).unwrap();
    s.set_layouts("ar");
    create(&mut s, 1, 200, 100);
    let state = Input::KeyboardState { modifiers: 0x02, keys: [0x1a, 0, 0, 0, 0, 0] };
    let out = s.input(state);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].packet.message, Message::Input(state));
}

/// A window as a server's client, sending what it wants from the keyboard.
fn text_field(s: &mut Server, client: Client, window: u32, content_type: ContentType) -> Vec<Delivery> {
    let state = TextState { enabled: true, content_type, caret_rect: Rect::new(10, 20, 1, 18) };
    s.request(client, Packet::new(0, window, Message::TextState(state)))
}

#[test]
fn the_test_composer_works_only_for_a_window_that_takes_composition() {
    let mut s = Server::new(800, 600).unwrap();
    s.set_layouts("test-composer");
    let id = create(&mut s, 1, 200, 100);
    // No text control: just typing.
    assert_eq!(text_of(&typed_on(&mut s, 0x04, 0)), "a");
    assert!(text_field(&mut s, 1, id, ContentType::Text).is_empty());
    assert_eq!(s.text_state(id).unwrap().caret_rect, Rect::new(10, 20, 1, 18));
    // Keys it takes aren't heard at all, release included, and what's composed comes as it changes.
    let press = |s: &mut Server, usage| -> Vec<Message> {
        s.input(Input::SeatKey {
            usage,
            state: KeyState::Press,
            modifiers: 0,
        })
        .into_iter()
        .map(|d| d.packet.message)
        .collect()
    };
    let release = |s: &mut Server, usage| {
        s.input(Input::SeatKey {
            usage,
            state: KeyState::Release,
            modifiers: 0,
        })
    };
    assert_eq!(press(&mut s, 0x11), [preedit("n", Some(1), &[(1, true)])]);
    assert!(release(&mut s, 0x11).is_empty());
    assert_eq!(press(&mut s, 0x0c), [preedit("に", Some(3), &[(3, false)])]);
    release(&mut s, 0x0c);
    assert_eq!(press(&mut s, 0x11), [preedit("にn", Some(4), &[(3, false), (1, true)])]);
    release(&mut s, 0x11);
    // The cursor moves within it, and typing goes where it is.
    assert_eq!(press(&mut s, 0x50), [preedit("にn", Some(3), &[(3, false), (1, true)])]);
    release(&mut s, 0x50);
    assert_eq!(press(&mut s, 0x4f), [preedit("にn", Some(4), &[(3, false), (1, true)])]);
    release(&mut s, 0x4f);
    assert_eq!(press(&mut s, 0x2a), [preedit("に", Some(3), &[(3, false)])]);
    release(&mut s, 0x2a);
    assert_eq!(press(&mut s, 0x11), [preedit("にn", Some(4), &[(3, false), (1, true)])]);
    release(&mut s, 0x11);
    // Space commits and goes no further. A waiting n becomes ん.
    assert_eq!(press(&mut s, 0x2c), [Message::Text("にん".into())]);
    assert!(release(&mut s, 0x2c).is_empty());
    // Now it's a plain space.
    assert_eq!(text_of(&typed_on(&mut s, 0x2c, 0)), " ");
    // Escape cancels and goes no further.
    press(&mut s, 0x04);
    release(&mut s, 0x04);
    assert_eq!(press(&mut s, 0x29), [Message::Preedit(Preedit::default())]);
    release(&mut s, 0x29);
    // Backspace to nothing cancels too. Held down, it doesn't go on to what's committed.
    press(&mut s, 0x04);
    release(&mut s, 0x04);
    assert_eq!(press(&mut s, 0x2a), [Message::Preedit(Preedit::default())]);
    assert!(s.input(Input::SeatKey { usage: 0x2a, state: KeyState::Repeat, modifiers: 0 }).is_empty());
    release(&mut s, 0x2a);
    // Anything else commits, then is heard.
    press(&mut s, 0x04);
    release(&mut s, 0x04);
    let heard = press(&mut s, 0x37);
    assert_eq!(heard[0], Message::Text("あ".into()));
    assert!(matches!(heard[1], Message::Input(Input::Key { logical: Key::Character('.'), .. })));
    assert_eq!(heard[2], Message::Text(".".into()));
    release(&mut s, 0x37);
    // A shortcut does too, and types nothing.
    press(&mut s, 0x04);
    release(&mut s, 0x04);
    let heard: Vec<Message> = s.input(Input::SeatKey { usage: 0x06, state: KeyState::Press, modifiers: 0x08 }).into_iter().map(|d| d.packet.message).collect();
    assert_eq!(heard[0], Message::Text("あ".into()));
    assert!(matches!(heard[1], Message::Input(Input::Key { logical: Key::Character('c'), .. })));
    assert_eq!(heard.len(), 2);
}

#[test]
fn a_password_or_a_number_isnt_composed() {
    for content_type in [ContentType::Password, ContentType::Number] {
        let mut s = Server::new(800, 600).unwrap();
        s.set_layouts("test-composer");
        let id = create(&mut s, 1, 200, 100);
        text_field(&mut s, 1, id, content_type);
        assert_eq!(text_of(&typed_on(&mut s, 0x04, 0)), "a");
    }
}

#[test]
fn a_control_that_stops_taking_text_ends_the_composition() {
    let mut s = Server::new(800, 600).unwrap();
    s.set_layouts("test-composer");
    let id = create(&mut s, 1, 200, 100);
    text_field(&mut s, 1, id, ContentType::Text);
    typed_on(&mut s, 0x04, 0);
    let off = s.request(1, Packet::new(0, id, Message::TextState(TextState::default())));
    assert_eq!(off.len(), 1);
    assert_eq!(off[0].packet.message, Message::Preedit(Preedit::default()));
    assert_eq!(text_of(&typed_on(&mut s, 0x04, 0)), "a", "just typing now");
    // Off when nothing's being composed says nothing.
    let off = s.request(1, Packet::new(0, id, Message::TextState(TextState::default())));
    assert!(off.is_empty());
}

#[test]
fn losing_focus_commits_to_the_window_that_was_composing() {
    let mut s = Server::new(800, 600).unwrap();
    s.set_layouts("test-composer");
    let a = create(&mut s, 1, 200, 100);
    text_field(&mut s, 1, a, ContentType::Text);
    typed_on(&mut s, 0x04, 0);
    let create = Message::Create { width: 200, height: 100, title: "Next".into() };
    let out = s.request(2, Packet::new(1, 0, create));
    let b = out[0].packet.window;
    assert_ne!(a, b);
    let to_a: Vec<&Message> = out.iter().filter(|d| d.packet.window == a).map(|d| &d.packet.message).collect();
    assert_eq!(to_a, [&Message::Text("あ".into()), &Message::Focus(false)]);
    // A window closing with a composition doesn't hear about it, and the next starts clean.
    text_field(&mut s, 2, b, ContentType::Text);
    typed_on(&mut s, 0x04, 0);
    s.disconnect(2);
    assert_eq!(s.focused(), Some(a));
    let out: Vec<Message> = s.input(Input::SeatKey { usage: 0x0c, state: KeyState::Press, modifiers: 0 }).into_iter().map(|d| d.packet.message).collect();
    assert_eq!(out, [preedit("い", Some(3), &[(3, false)])]);
}

#[test]
fn a_shortcut_moves_between_the_sessions_layouts() {
    let mut s = Server::new(800, 600).unwrap();
    s.set_layouts("us,ar");
    create(&mut s, 1, 200, 100);
    assert_eq!(text_of(&typed_on(&mut s, 0x16, 0)), "s");
    assert!(typed_on(&mut s, 0x2c, 0x0a).is_empty(), "Super-Shift-Space is the server's");
    assert_eq!(text_of(&typed_on(&mut s, 0x16, 0)), "س");
    typed_on(&mut s, 0x2c, 0x0a);
    assert_eq!(text_of(&typed_on(&mut s, 0x16, 0)), "s");
}

#[test]
fn a_long_composition_stays_something_the_wire_can_carry() {
    let mut s = Server::new(800, 600).unwrap();
    s.set_layouts("test-composer");
    let id = create(&mut s, 1, 200, 100);
    text_field(&mut s, 1, id, ContentType::Text);
    // Letters that stay letters and letters that become kana: each makes another segment.
    for at in 0..200 {
        let usage = if at % 2 == 0 { 0x1b } else { 0x04 };
        for delivery in s.input(Input::SeatKey { usage, state: KeyState::Press, modifiers: 0 }) {
            delivery.packet.encode().unwrap();
        }
    }
    let out = s.input(Input::SeatKey { usage: 0x2c, state: KeyState::Press, modifiers: 0 });
    out[0].packet.encode().unwrap();
    assert!(matches!(&out[0].packet.message, Message::Text(text) if !text.is_empty()));
}

#[test]
fn a_client_cant_send_keys_or_text_or_speak_for_another_window() {
    let mut s = Server::new(800, 600).unwrap();
    let id = create(&mut s, 1, 200, 100);
    let refused = |s: &mut Server, client, message| {
        let out = s.request(client, Packet::new(0, id, message));
        assert!(matches!(out[0].packet.message, Message::Error(_)), "{:?}", out[0].packet.message);
        assert_eq!(out[0].client, client);
    };
    refused(&mut s, 1, Message::Text("x".into()));
    refused(&mut s, 1, Message::Preedit(Preedit::default()));
    refused(&mut s, 1, Message::Input(Input::SeatKey { usage: 4, state: KeyState::Press, modifiers: 0 }));
    refused(&mut s, 1, Message::Input(Input::press(Key::Enter, Mods(0))));
    refused(&mut s, 2, Message::TextState(TextState::default()));
    assert_eq!(s.text_state(id), Some(TextState::default()));
}

#[test]
fn a_seat_key_reaches_a_modal_child_and_alt_tab_doesnt_land_under_one() {
    let mut s = Server::new(1024, 768).unwrap();
    let other = create(&mut s, 1, 200, 100);
    let page = create(&mut s, 2, 300, 200);
    let dialog = child(&mut s, 2, page, 3, true, 120, 80);
    assert_eq!(s.focused(), Some(dialog));
    // Keys and what they type go to the child, on any layout.
    let out = s.input(Input::SeatKey { usage: 0x04, state: KeyState::Press, modifiers: 0 });
    assert!(!out.is_empty() && out.iter().all(|d| d.packet.window == dialog), "the parent hears nothing");
    assert_eq!(out[1].packet.message, Message::Text("a".into()));
    s.input(Input::SeatKey { usage: 0x04, state: KeyState::Release, modifiers: 0 });
    // Alt-Tab goes to the other program's window, and back to the child, never to what's under it.
    let tab = |s: &mut Server| {
        s.input(Input::SeatKey { usage: 0x2b, state: KeyState::Press, modifiers: 0x04 });
        s.input(Input::SeatKey { usage: 0x2b, state: KeyState::Release, modifiers: 0x04 });
        s.focused().unwrap()
    };
    assert_eq!(tab(&mut s), other);
    assert_eq!(tab(&mut s), dialog);
    assert_eq!(tab(&mut s), other);
    assert_eq!(tab(&mut s), dialog);
}

#[test]
fn a_modal_child_opening_commits_what_its_parent_was_composing() {
    let mut s = Server::new(1024, 768).unwrap();
    s.set_layouts("test-composer");
    let page = create(&mut s, 1, 300, 200);
    text_field(&mut s, 1, page, ContentType::Text);
    typed_on(&mut s, 0x04, 0);
    assert!(s.open_child(1, page, 2, true, true));
    let create_child = Message::Create { width: 120, height: 80, title: "Dialog".into() };
    let out = s.request(2, Packet::new(1, 0, create_child));
    let to_page: Vec<&Message> = out.iter().filter(|d| d.packet.window == page).map(|d| &d.packet.message).collect();
    assert_eq!(to_page, [&Message::Text("あ".into()), &Message::Focus(false)]);
}

fn key_input(s: &mut Server) -> Vec<Delivery> {
    s.input(Input::Key {
        usage: 0x04,
        logical: Key::Character('a'),
        state: KeyState::Press,
        mods: Mods(0),
    })
}
fn key_press(s: &mut Server) {
    key_input(s);
}
fn alt_tab(s: &mut Server) -> Vec<Delivery> {
    s.input(Input::Key {
        usage: 0x2b,
        logical: Key::Tab,
        state: KeyState::Press,
        mods: Mods(Mods::ALT),
    })
}
fn ask_popup(s: &mut Server, client: u32, parent: u32, anchor: Rect, width: u32, height: u32) -> Vec<Delivery> {
    s.request(
        client,
        Packet::new(
            0x8000_0001,
            parent,
            Message::CreatePopup {
                anchor_x: anchor.x,
                anchor_y: anchor.y,
                anchor_width: anchor.w,
                anchor_height: anchor.h,
                width,
                height,
            },
        ),
    )
}
/// A window of client 7 and a popup on it, with the window's content at (81, 66) on a 1280x800 screen.
fn window_and_popup(s: &mut Server) -> (u32, u32) {
    let id = shared_window(s, 7, 300, 200);
    key_press(s);
    let out = ask_popup(s, 7, id, Rect::new(10, 150, 40, 20), 100, 120);
    let popup = out
        .iter()
        .find(|d| matches!(d.packet.message, Message::PopupPlaced { .. }))
        .unwrap_or_else(|| {
            panic!(
                "{:?}",
                out.iter().map(|d| &d.packet.message).collect::<Vec<_>>()
            )
        })
        .packet
        .window;
    (id, popup)
}
fn pixel(s: &mut Server, x: i32, y: i32) -> u32 {
    let (width, _) = s.dimensions();
    s.render().pixels()[y as usize * width as usize + x as usize]
}

#[test]
fn window_messages_of_v2_round_trip_and_reject_what_is_wrong() {
    let messages = [
        Message::CreatePopup {
            anchor_x: -5,
            anchor_y: 7,
            anchor_width: 0,
            anchor_height: 4096,
            width: 1,
            height: 4096,
        },
        Message::PopupPlaced {
            x: -9,
            y: 900,
            width: 30,
            height: 40,
            room_x: -100,
            room_y: -200,
            room_width: 1264,
            room_height: 784,
        },
        Message::SetCursor(Cursor::Arrow),
        Message::SetCursor(Cursor::IBeam),
        Message::SetCursor(Cursor::Hand),
        Message::SetCursor(Cursor::ResizeHorizontal),
        Message::SetCursor(Cursor::ResizeVertical),
        Message::SetCursor(Cursor::Hidden),
        Message::Input(Input::SecondaryRelease { x: -4, y: 9 }),
        Message::SetTitleMask {
            title: "مرحبا".into(),
            width: 3,
            height: 2,
            mask: vec![1, 2, 3, 4, 5, 6],
        },
        Message::SetTitleMask {
            title: "x".repeat(MAX_TITLE),
            width: MAX_TITLE_MASK_WIDTH,
            height: MAX_TITLE_MASK_HEIGHT,
            mask: vec![9; (MAX_TITLE_MASK_WIDTH * MAX_TITLE_MASK_HEIGHT) as usize],
        },
        Message::SetDirection { rtl: true },
        Message::CreateShared {
            width: 120,
            height: 80,
            title: "x".repeat(MAX_TITLE),
        },
        Message::SetTitle("x".repeat(MAX_TITLE)),
    ];
    for message in messages {
        let packet = Packet::new(7, 13, message);
        let bytes = packet.encode().unwrap();
        assert_eq!(Packet::decode(&bytes), Ok(packet));
        for len in [0, HEADER - 1, HEADER, HEADER + 7, bytes.len() - 1] {
            assert!(Packet::decode(&bytes[..len.min(bytes.len() - 1)]).is_err());
        }
        let mut trailing = bytes.clone();
        trailing.push(0);
        let length = trailing.len() as u32 - HEADER as u32;
        trailing[16..20].copy_from_slice(&length.to_le_bytes());
        // A mask's length is its size, and anything else has a fixed length.
        assert!(Packet::decode(&trailing).is_err());
    }
    for refused in [
        Message::CreatePopup { anchor_x: 0, anchor_y: 0, anchor_width: 0, anchor_height: 0, width: 0, height: 1 },
        Message::CreatePopup { anchor_x: 0, anchor_y: 0, anchor_width: 0, anchor_height: 0, width: 4097, height: 1 },
        Message::CreatePopup { anchor_x: 0, anchor_y: 0, anchor_width: 4097, anchor_height: 0, width: 1, height: 1 },
        Message::SetTitleMask { title: String::new(), width: 0, height: 1, mask: vec![] },
        Message::SetTitleMask { title: String::new(), width: 2, height: 2, mask: vec![0; 3] },
        Message::SetTitleMask { title: String::new(), width: MAX_TITLE_MASK_WIDTH + 1, height: 1, mask: vec![0; MAX_TITLE_MASK_WIDTH as usize + 1] },
        Message::SetTitleMask { title: String::new(), width: 1, height: MAX_TITLE_MASK_HEIGHT + 1, mask: vec![0; MAX_TITLE_MASK_HEIGHT as usize + 1] },
        Message::SetTitleMask { title: "a\u{7}".into(), width: 1, height: 1, mask: vec![0] },
        Message::SetTitleMask { title: "x".repeat(MAX_TITLE + 1), width: 1, height: 1, mask: vec![0] },
        Message::SetTitle("x".repeat(MAX_TITLE + 1)),
    ] {
        assert!(Packet::new(1, 1, refused).encode().is_err());
    }
    let wire = |op: u16, payload: &[u8]| {
        let mut bytes = Packet::new(1, 1, Message::Present).encode().unwrap();
        bytes[6..8].copy_from_slice(&op.to_le_bytes());
        bytes[16..20].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(payload);
        bytes
    };
    let numbers = |values: &[u32]| {
        values
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<u8>>()
    };
    assert!(Packet::decode(&wire(37, &[6])).is_err(), "no such cursor");
    assert!(Packet::decode(&wire(39, &[2])).is_err(), "not a boolean");
    assert!(Packet::decode(&wire(35, &numbers(&[0, 0, 0, 0, 0, 1]))).is_err(), "no width");
    assert!(Packet::decode(&wire(36, &numbers(&[0, 0, 1, 5000, 0, 0, 10, 10]))).is_err(), "too tall");
    assert!(Packet::decode(&wire(36, &numbers(&[0, 0, 1, 1, 0, 0, 5000, 10]))).is_err(), "too much room");
    // A mask with sizes that overflow when multiplied, a title longer than what follows it, and a title that isn't UTF-8.
    let mut mask = numbers(&[0xffff_ffff, 0xffff_ffff, 0]);
    assert!(Packet::decode(&wire(38, &mask)).is_err());
    mask = numbers(&[1, 1, 0xffff_ffff]);
    mask.push(0);
    assert!(Packet::decode(&wire(38, &mask)).is_err());
    mask = numbers(&[1, 1, 1]);
    mask.extend_from_slice(&[0xff, 0]);
    assert!(Packet::decode(&wire(38, &mask)).is_err());
}

#[test]
fn popups_stay_on_the_screen_and_beside_their_window() {
    let screen = (800, 600);
    let parent = Rect::new(100, 100, 200, 100);
    // Under the anchor, past the window's edge.
    let at = |anchor, w, h| place_popup(parent, parent, anchor, w, h, false, screen);
    assert_eq!(at(Rect::new(10, 80, 30, 20), 150, 300), Rect::new(110, 200, 150, 300));
    // No room under it, so above.
    let low = Rect::new(100, 450, 200, 100);
    assert_eq!(
        place_popup(low, low, Rect::new(10, 80, 30, 20), 150, 200, false, screen),
        Rect::new(110, 330, 150, 200)
    );
    // No room either way: the side with more, kept on the screen.
    let mid = Rect::new(100, 300, 200, 100);
    assert_eq!(
        place_popup(mid, mid, Rect::new(0, 0, 10, 10), 50, 550, false, screen),
        Rect::new(100, 0, 50, 550)
    );
    // No room to the right: from the anchor's other edge.
    let right = Rect::new(600, 100, 190, 100);
    assert_eq!(
        place_popup(right, right, Rect::new(150, 0, 40, 20), 200, 50, false, screen),
        Rect::new(590, 120, 200, 50)
    );
    assert_eq!(
        place_popup(right, right, Rect::new(100, 0, 40, 20), 300, 50, false, screen),
        Rect::new(440, 120, 300, 50)
    );
    // Mirrored, it hangs from the far edge, and flips the other way.
    let left = Rect::new(0, 100, 200, 100);
    assert_eq!(
        place_popup(parent, parent, Rect::new(10, 0, 30, 20), 100, 50, true, screen),
        Rect::new(40, 120, 100, 50)
    );
    assert_eq!(
        place_popup(left, left, Rect::new(10, 0, 30, 20), 100, 50, true, screen),
        Rect::new(10, 120, 100, 50)
    );
    // An anchor outside the window counts as its nearest edge, so a popup can't appear anywhere else.
    assert_eq!(
        place_popup(parent, parent, Rect::new(i32::MAX, i32::MAX, u32::MAX, u32::MAX), 50, 50, false, screen),
        Rect::new(300, 200, 50, 50)
    );
    assert_eq!(
        place_popup(parent, parent, Rect::new(i32::MIN, i32::MIN, 0, 0), 50, 50, false, screen),
        Rect::new(100, 100, 50, 50)
    );
    // Replacing a popup that went past its window, the anchor can be on that popup.
    let with_popup = Rect::new(100, 100, 200, 300);
    assert_eq!(
        place_popup(parent, with_popup, Rect::new(0, 250, 150, 0), 150, 50, false, screen),
        Rect::new(100, 350, 150, 50)
    );
    assert_eq!(
        place_popup(parent, with_popup, Rect::new(0, 900, 150, 0), 150, 50, false, screen),
        Rect::new(100, 400, 150, 50)
    );
    // Too big for the screen: cut down, always leaving some of the screen to press on.
    let huge = at(Rect::new(0, 0, 0, 0), 4096, 4096);
    assert_eq!((huge.w, huge.h), (800 - POPUP_MARGIN, 600 - POPUP_MARGIN));
    assert!(huge.x >= 0 && huge.y >= 0);
    assert!(huge.x as u32 + huge.w <= 800 && huge.y as u32 + huge.h <= 600);
}

/// The taskbar's height: popups and windows stay above it.
const TASKBAR: u32 = 32;

#[test]
fn a_popup_goes_past_its_window_and_shows_what_it_is_given() {
    let mut s = Server::new(1280, 800).unwrap();
    let id = shared_window(&mut s, 7, 300, 200);
    key_press(&mut s);
    s.render();
    let out = ask_popup(&mut s, 7, id, Rect::new(10, 150, 40, 20), 100, 120);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].client, 7);
    assert_eq!(out[0].packet.serial, 0x8000_0001);
    assert_eq!(
        out[0].packet.message,
        Message::PopupPlaced {
            x: 10,
            y: 170,
            width: 100,
            height: 120,
            room_x: -81,
            room_y: -66,
            room_width: 1280 - POPUP_MARGIN,
            // Above the taskbar, whose presses are its own.
            room_height: 800 - TASKBAR - POPUP_MARGIN,
        }
    );
    let popup = out[0].packet.window;
    assert_ne!(popup, id);
    assert_eq!(s.window_rect(popup), Some((91, 236, 100, 120)));
    assert_eq!(s.popup(), Some(popup));
    s.present_shared(7, popup, 5, |pixels| pixels.fill(0xabcdef)).unwrap();
    check_matches(&mut s, "a popup appears");
    // Below the window's frame, which ends at 66 + 200 + 3, with no decoration of its own.
    assert_eq!(pixel(&mut s, 91, 236), 0xabcdef);
    assert_eq!(pixel(&mut s, 190, 355), 0xabcdef);
    assert_eq!(pixel(&mut s, 150, 300), 0xabcdef);
    assert_ne!(pixel(&mut s, 191, 356), 0xabcdef, "no more than its size");
    // It goes away with its pixels, and takes nothing with it.
    let closed = s.request(7, Packet::new(3, popup, Message::Close));
    assert_eq!(closed[0].packet.message, Message::Closed);
    assert_eq!(s.popup(), None);
    assert_eq!(s.focused(), Some(id));
    check_matches(&mut s, "a popup goes");
    assert_ne!(pixel(&mut s, 150, 300), 0xabcdef);
}

#[test]
fn only_a_focused_window_that_heard_from_the_user_opens_a_popup() {
    let mut s = Server::new(1280, 800).unwrap();
    let back = shared_window(&mut s, 8, 200, 100);
    let front = shared_window(&mut s, 7, 200, 100);
    let anchor = Rect::new(0, 0, 10, 10);
    let refused = |out: Vec<Delivery>| {
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].packet.message, Message::Error(Fault::Ownership));
        assert_eq!(out[0].packet.serial, 0x8000_0001);
    };
    // Nothing from the user yet: opening a window isn't asking for a menu.
    refused(ask_popup(&mut s, 7, front, anchor, 50, 50));
    // From the background, whatever the user does elsewhere.
    key_press(&mut s);
    refused(ask_popup(&mut s, 8, back, anchor, 50, 50));
    // On another program's window.
    refused(ask_popup(&mut s, 8, front, anchor, 50, 50));
    assert_eq!(s.popup(), None);
    // A key to the window allows one.
    let placed = ask_popup(&mut s, 7, front, anchor, 50, 50);
    assert!(matches!(placed[0].packet.message, Message::PopupPlaced { .. }));
    let first = placed[0].packet.window;
    // A popup can't be the parent of another.
    refused(ask_popup(&mut s, 7, first, anchor, 50, 50));
    // It may replace the one it has without asking the user again, as when a submenu opens under the pointer.
    let replaced = ask_popup(&mut s, 7, front, anchor, 60, 60);
    assert_eq!(replaced[0].packet.message, Message::Closed);
    assert_eq!(replaced[0].packet.window, first);
    assert!(matches!(replaced[1].packet.message, Message::PopupPlaced { .. }));
    let second = replaced[1].packet.window;
    assert_eq!(s.popup(), Some(second));
    // Once that's closed, it's used what the key allowed.
    s.request(7, Packet::new(3, second, Message::Close));
    refused(ask_popup(&mut s, 7, front, anchor, 50, 50));
    // A press on its content allows another, and so does the other button.
    let (x, y, ..) = s.window_rect(front).unwrap();
    pointer(&mut s, x + 20, y + 40, true);
    pointer(&mut s, x + 20, y + 40, false);
    let placed = ask_popup(&mut s, 7, front, anchor, 50, 50);
    assert!(matches!(placed[0].packet.message, Message::PopupPlaced { .. }));
    s.request(7, Packet::new(3, placed[0].packet.window, Message::Close));
    s.input(Input::SecondaryPress { x: 0, y: 0 });
    let placed = ask_popup(&mut s, 7, front, anchor, 50, 50);
    assert!(matches!(placed[0].packet.message, Message::PopupPlaced { .. }));
    s.request(7, Packet::new(3, placed[0].packet.window, Message::Close));
    // A press on its title bar isn't for the program.
    pointer(&mut s, x + 20, y + 8, true);
    pointer(&mut s, x + 20, y + 8, false);
    refused(ask_popup(&mut s, 7, front, anchor, 50, 50));
}

#[test]
fn a_popup_takes_no_focus_and_the_keyboard_stays_with_its_window() {
    let mut s = Server::new(1280, 800).unwrap();
    let (id, popup) = window_and_popup(&mut s);
    assert_eq!(s.focused(), Some(id));
    let out = key_input(&mut s);
    assert_eq!(out.len(), 1);
    assert_eq!((out[0].client, out[0].packet.window), (7, id));
    // A press in the popup is the popup's, and focus stays.
    let (x, y, ..) = s.window_rect(popup).unwrap();
    let out = s.input(Input::Pointer { x: x + 5, y: y + 6, down: true });
    assert_eq!(s.focused(), Some(id));
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].packet.window, popup);
    assert_eq!(
        out[0].packet.message,
        Message::Input(Input::Pointer { x: 5, y: 6, down: true })
    );
    // Dragged off it, it keeps hearing until the release, and then the popup's still there.
    let out = s.input(Input::Pointer { x: 900, y: 700, down: true });
    assert_eq!(out[0].packet.window, popup);
    let out = s.input(Input::Pointer { x: 900, y: 700, down: false });
    assert_eq!(out[0].packet.window, popup);
    assert_eq!(s.popup(), Some(popup));
}

#[test]
fn a_press_outside_closes_a_popup_and_on_its_window_goes_no_further() {
    let mut s = Server::new(1280, 800).unwrap();
    let (id, popup) = window_and_popup(&mut s);
    let (x, y, ..) = s.window_rect(id).unwrap();
    let out = s.input(Input::Pointer { x: x + 200, y: y + 40, down: true });
    assert_eq!(out.len(), 1, "only the popup's end");
    assert_eq!((out[0].client, out[0].packet.window), (7, popup));
    assert_eq!(out[0].packet.message, Message::Closed);
    assert_eq!(s.popup(), None);
    assert_eq!(s.focused(), Some(id));
    assert!(s.input(Input::Pointer { x: x + 210, y: y + 40, down: true }).is_empty());
    assert!(s.input(Input::Pointer { x: x + 210, y: y + 40, down: false }).is_empty());
    // That press allows no new popup, so a program can't hold one up against the user.
    let refused = ask_popup(&mut s, 7, id, Rect::new(0, 0, 0, 0), 50, 50);
    assert_eq!(refused[0].packet.message, Message::Error(Fault::Ownership));
    // And then all is as usual.
    let out = s.input(Input::Pointer { x: x + 211, y: y + 40, down: false });
    assert_eq!(out[0].packet.window, id);

    // On another program's window it closes the popup and does what it always does.
    let mut s = Server::new(1280, 800).unwrap();
    let other = shared_window(&mut s, 8, 200, 100);
    let (id, popup) = window_and_popup(&mut s);
    let (ox, oy, ..) = s.window_rect(other).unwrap();
    assert!(ox > 0);
    let out = s.input(Input::Pointer { x: ox + 20, y: oy + 40, down: true });
    let to = |d: &Delivery| (d.client, d.packet.window, d.packet.message.clone());
    let out: Vec<_> = out.iter().map(to).collect();
    assert!(out.contains(&(7, popup, Message::Closed)));
    assert!(out.contains(&(7, id, Message::Focus(false))));
    assert!(out.contains(&(8, other, Message::Focus(true))));
    assert!(out.iter().any(|d| d.1 == other && matches!(d.2, Message::Input(Input::Pointer { down: true, .. }))));
    assert_eq!(s.focused(), Some(other));

    // On the bare desktop too, and on its window's own title bar, which still drags.
    let mut s = Server::new(1280, 800).unwrap();
    let (_, popup) = window_and_popup(&mut s);
    let out = s.input(Input::Pointer { x: 1200, y: 700, down: true });
    assert!(out.iter().any(|d| d.packet.window == popup && d.packet.message == Message::Closed));
    assert_eq!(s.focused(), None);
    let mut s = Server::new(1280, 800).unwrap();
    let (id, popup) = window_and_popup(&mut s);
    let (x, y, ..) = s.window_rect(id).unwrap();
    let out = s.input(Input::Pointer { x: x + 40, y: y + 8, down: true });
    assert_eq!(out[0].packet.window, popup);
    s.input(Input::Pointer { x: x + 60, y: y + 28, down: true });
    assert_eq!(s.window_rect(id).map(|r| (r.0, r.1)), Some((x + 20, y + 20)));
}

#[test]
fn the_other_button_closes_a_popup_too() {
    let mut s = Server::new(1280, 800).unwrap();
    let (id, popup) = window_and_popup(&mut s);
    let (x, y, ..) = s.window_rect(popup).unwrap();
    s.input(Input::Pointer { x: x + 5, y: y + 5, down: false });
    let out = s.input(Input::SecondaryPress { x: 0, y: 0 });
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].packet.message, Message::Closed);
    assert_eq!(s.focused(), Some(id));

    // Elsewhere, it goes on to what's there.
    let mut s = Server::new(1280, 800).unwrap();
    let other = shared_window(&mut s, 8, 200, 100);
    let (_, popup) = window_and_popup(&mut s);
    let (ox, oy, ..) = s.window_rect(other).unwrap();
    s.input(Input::Pointer { x: ox + 20, y: oy + 40, down: false });
    let out = s.input(Input::SecondaryPress { x: 0, y: 0 });
    assert!(out.iter().any(|d| d.packet.window == popup && d.packet.message == Message::Closed));
    assert!(out.iter().any(|d| d.packet.window == other && matches!(d.packet.message, Message::Input(_))));
    assert_eq!(s.focused(), Some(other));
}

#[test]
fn focus_leaving_closes_a_popup() {
    // Alt-Tab.
    let mut s = Server::new(1280, 800).unwrap();
    shared_window(&mut s, 8, 200, 100);
    let (_, popup) = window_and_popup(&mut s);
    let out = alt_tab(&mut s);
    assert!(out.iter().any(|d| d.packet.window == popup && d.packet.message == Message::Closed));
    assert_eq!(s.popup(), None);
    // A new window, even another program's, which gets focus as any new window does.
    let mut s = Server::new(1280, 800).unwrap();
    let (_, popup) = window_and_popup(&mut s);
    let new = s.request(
        9,
        Packet::new(1, 0, Message::CreateShared { width: 200, height: 100, title: "New".into() }),
    );
    let closed = new.iter().position(|d| d.packet.window == popup && d.packet.message == Message::Closed);
    assert_eq!(closed, Some(0));
    assert_eq!(s.popup(), None);
    // Alone, Alt-Tab still leaves a window with focus and no popup.
    let mut s = Server::new(1280, 800).unwrap();
    let (id, _) = window_and_popup(&mut s);
    alt_tab(&mut s);
    assert_eq!((s.popup(), s.focused()), (None, Some(id)));
}

#[test]
fn a_popup_does_not_outlast_its_window_or_its_owner() {
    let mut s = Server::new(1280, 800).unwrap();
    let keep = shared_window(&mut s, 8, 200, 100);
    let (id, popup) = window_and_popup(&mut s);
    let out = s.request(7, Packet::new(3, id, Message::Close));
    assert!(out.iter().any(|d| d.packet.window == popup && d.packet.message == Message::Closed));
    assert_eq!(s.popup(), None);
    assert_eq!(s.focused(), Some(keep));
    assert_eq!(s.window_count(), 1);
    check_matches(&mut s, "window and popup gone");

    let mut s = Server::new(1280, 800).unwrap();
    let keep = shared_window(&mut s, 8, 200, 100);
    window_and_popup(&mut s);
    s.disconnect(7);
    assert_eq!(s.popup(), None);
    assert_eq!(s.focused(), Some(keep));
    assert_eq!(s.window_count(), 1);
    check_matches(&mut s, "owner gone");

    // A window closing with focus never hands it to a popup: there's none left by then.
    let mut s = Server::new(1280, 800).unwrap();
    let (id, _) = window_and_popup(&mut s);
    s.disconnect(7);
    assert_eq!((s.focused(), s.window_count(), s.window_rect(id)), (None, 0, None));
}

#[test]
fn a_popup_hears_only_what_is_on_it() {
    let mut s = Server::new(1280, 800).unwrap();
    let other = shared_window(&mut s, 8, 400, 400);
    let (id, popup) = window_and_popup(&mut s);
    let (px, py, ..) = s.window_rect(popup).unwrap();
    // Moving over it, it hears where on it the pointer is.
    let out = s.input(Input::Pointer { x: px + 3, y: py + 4, down: false });
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].packet.window, popup);
    assert_eq!(out[0].packet.message, Message::Input(Input::Pointer { x: 3, y: 4, down: false }));
    let out = s.input(Input::Wheel { x: 0, y: 0, delta: -1 });
    assert_eq!(out[0].packet.window, popup);
    assert_eq!(out[0].packet.message, Message::Input(Input::Wheel { x: 3, y: 4, delta: -1 }));
    // Off it, over another program, the owner hears nothing of the pointer or the wheel.
    let (ox, oy, ow, oh) = s.window_rect(other).unwrap();
    let (x, y) = (ox + ow as i32 - 10, oy + oh as i32 - 10);
    let out = s.input(Input::Pointer { x, y, down: false });
    assert!(out.iter().all(|d| d.client == 8), "the owner of the popup hears nothing");
    let out = s.input(Input::Wheel { x: 0, y: 0, delta: 1 });
    assert!(out.iter().all(|d| d.client == 8));
    // Nor can anyone else work it.
    assert_eq!(s.present_shared(8, popup, 1, |_| {}).err(), Some(Fault::Ownership));
    let stolen = s.request(8, Packet::new(1, popup, Message::Close));
    assert_eq!(stolen[0].packet.message, Message::Error(Fault::Ownership));
    assert_eq!(s.popup(), Some(popup));
    let _ = id;
}

#[test]
fn a_popup_has_no_title_bar_edges_or_close_box() {
    let mut s = Server::new(1280, 800).unwrap();
    let (_, popup) = window_and_popup(&mut s);
    for message in [
        Message::SetTitle("title".into()),
        Message::SetTitleMask { title: "t".into(), width: 1, height: 1, mask: vec![255] },
        Message::SetDirection { rtl: true },
        Message::SetResizable { min_width: 120, min_height: 80 },
    ] {
        let out = s.request(7, Packet::new(2, popup, message));
        assert_eq!(out[0].packet.message, Message::Error(Fault::Unknown));
    }
    // A press anywhere on it is only input: not its top right corner's close box, nor its top's drag.
    let (x, y, w, _) = s.window_rect(popup).unwrap();
    let out = s.input(Input::Pointer { x: x + w as i32 - 10, y: y + 8, down: true });
    assert!(matches!(out[0].packet.message, Message::Input(_)));
    s.input(Input::Pointer { x: x + w as i32 + 50, y: y + 50, down: true });
    assert_eq!(s.window_rect(popup).map(|r| (r.0, r.1)), Some((x, y)));
}

#[test]
fn popups_are_charged_like_windows_and_refused_when_over() {
    let mut s = Server::new(1280, 800).unwrap();
    s.set_total_pixels(300 * 200 + 1000);
    let id = shared_window(&mut s, 7, 300, 200);
    key_press(&mut s);
    let out = ask_popup(&mut s, 7, id, Rect::new(0, 0, 0, 0), 100, 100);
    assert_eq!(out[0].packet.message, Message::Error(Fault::Limit));
    // That wasn't used up, and a small one fits.
    let out = ask_popup(&mut s, 7, id, Rect::new(0, 0, 0, 0), 10, 100);
    assert!(matches!(out[0].packet.message, Message::PopupPlaced { .. }));
    // A window's size is charged the same way, so a popup can't make room for more than the budget.
    let refused = s.request(
        8,
        Packet::new(
            1,
            0,
            Message::CreateShared {
                width: 120,
                height: 80,
                title: "More".into(),
            },
        ),
    );
    assert_eq!(
        refused.last().unwrap().packet.message,
        Message::Error(Fault::Limit)
    );

    // With every window open, there's no slot for a popup, but one never holds a slot from a window.
    let mut s = Server::new(1280, 800).unwrap();
    let mut last = 0;
    for _ in 0..oscar_desktop::server::MAX_WINDOWS {
        last = shared_window(&mut s, 7, 120, 80);
    }
    key_press(&mut s);
    let out = ask_popup(&mut s, 7, last, Rect::new(0, 0, 0, 0), 10, 10);
    assert_eq!(out[0].packet.message, Message::Error(Fault::Limit));
    s.request(7, Packet::new(9, last, Message::Close));
    key_press(&mut s);
    let id = s.focused().unwrap();
    let out = ask_popup(&mut s, 7, id, Rect::new(0, 0, 0, 0), 10, 10);
    assert!(matches!(out[0].packet.message, Message::PopupPlaced { .. }));
    let opened = s.request(8, Packet::new(1, 0, Message::CreateShared { width: 120, height: 80, title: "T".into() }));
    assert!(opened.iter().any(|d| matches!(d.packet.message, Message::CreatedShared { .. })));
    assert_eq!(s.popup(), None);
}

#[test]
fn a_program_can_not_hold_the_screen_with_a_popup() {
    let mut s = Server::new(640, 480).unwrap();
    let id = shared_window(&mut s, 7, 300, 200);
    for (x, y) in [(i32::MIN, i32::MIN), (i32::MAX, i32::MAX), (0, 0), (299, 199)] {
        key_press(&mut s);
        let out = ask_popup(&mut s, 7, id, Rect::new(x, y, 4096, 4096), 4096, 4096);
        let placed = out.iter().find(|d| matches!(d.packet.message, Message::PopupPlaced { .. })).unwrap();
        let popup = placed.packet.window;
        let (px, py, w, h) = s.window_rect(popup).unwrap();
        assert_eq!((w, h), (640 - POPUP_MARGIN, 480 - TASKBAR - POPUP_MARGIN));
        assert!(px >= 0 && py >= 0 && px as u32 + w <= 640 && py as u32 + h <= 480 - TASKBAR);
        // However it asks, some of the screen is left, and the user's press there ends it.
        let (free_x, free_y) = (if px > 0 { 0 } else { 639 }, 0);
        let free_y = if py > 0 { free_y } else { 479 - TASKBAR as i32 };
        let out = s.input(Input::Pointer { x: free_x, y: free_y, down: true });
        assert!(out.iter().any(|d| d.packet.window == popup && d.packet.message == Message::Closed), "{x} {y}");
        s.input(Input::Pointer { x: free_x, y: free_y, down: false });
        // That press took focus from the window, so it can't come straight back.
        let refused = ask_popup(&mut s, 7, id, Rect::new(0, 0, 0, 0), 10, 10);
        assert!(matches!(refused[0].packet.message, Message::Error(Fault::Ownership)));
        let (wx, wy, ..) = s.window_rect(id).unwrap();
        s.input(Input::Pointer { x: wx + 8, y: wy + 40, down: true });
        s.input(Input::Pointer { x: wx + 8, y: wy + 40, down: false });
    }
}

#[test]
fn random_popups_never_leave_stale_pixels_or_break_the_rules() {
    let mut n = 0x9e3779b97f4a7c15u64;
    let mut next = move |max: u32| {
        n ^= n << 13;
        n ^= n >> 7;
        n ^= n << 17;
        (n >> 16) as u32 % max
    };
    let mut s = Server::new(800, 600).unwrap();
    let mut windows: Vec<(u32, u32)> = Vec::new();
    for step in 0..3000 {
        match next(12) {
            0 => {
                let client = next(3) + 1;
                let out = s.request(
                    client,
                    Packet::new(1, 0, Message::CreateShared { width: 120 + next(200), height: 80 + next(200), title: "w".into() }),
                );
                if let Some(d) = out.iter().find(|d| matches!(d.packet.message, Message::CreatedShared { .. })) {
                    windows.push((client, d.packet.window));
                }
            }
            1 if !windows.is_empty() => {
                let (client, id) = windows.remove(next(windows.len() as u32) as usize);
                s.request(client, Packet::new(2, id, Message::Close));
            }
            2 if !windows.is_empty() => {
                let (client, id) = windows[next(windows.len() as u32) as usize];
                let anchor = Rect::new(next(1000) as i32 - 500, next(1000) as i32 - 500, next(100), next(100));
                ask_popup(&mut s, client, id, anchor, 1 + next(900), 1 + next(900));
            }
            3 => {
                if let Some(popup) = s.popup() {
                    let color = next(0xffffff);
                    // Its owner is whoever's window has focus.
                    let owner = windows.iter().find(|w| Some(w.1) == s.focused()).map(|w| w.0).unwrap();
                    s.present_shared(owner, popup, 1, |pixels| pixels.fill(color)).unwrap();
                }
            }
            4 => {
                key_input(&mut s);
            }
            5 => {
                alt_tab(&mut s);
            }
            6 => {
                s.input(Input::SecondaryPress { x: 0, y: 0 });
            }
            7 if !windows.is_empty() => {
                let (client, id) = windows[next(windows.len() as u32) as usize];
                let shapes = [Cursor::Arrow, Cursor::IBeam, Cursor::Hand, Cursor::ResizeHorizontal, Cursor::ResizeVertical, Cursor::Hidden];
                let cursor = shapes[next(6) as usize];
                s.request(client, Packet::new(2, id, Message::SetCursor(cursor)));
                s.request(client, Packet::new(2, id, Message::SetDirection { rtl: next(2) == 1 }));
            }
            8 if !windows.is_empty() => {
                let (client, id) = windows[next(windows.len() as u32) as usize];
                let (width, height) = (1 + next(300), 1 + next(19));
                let mask = vec![next(256) as u8; (width * height) as usize];
                s.request(client, Packet::new(2, id, Message::SetTitleMask { title: "m".into(), width, height, mask }));
            }
            _ => {
                let down = next(3) == 0;
                s.input(Input::Pointer { x: next(800) as i32, y: next(600) as i32, down });
            }
        }
        // One popup at most, on the focused window, and the rest of the rules hold after anything.
        if let Some(popup) = s.popup() {
            assert!(s.focused().is_some(), "step {step}");
            assert_ne!(s.focused(), Some(popup), "step {step}");
            let (x, y, w, h) = s.window_rect(popup).unwrap();
            assert!(x >= 0 && y >= 0 && x as u32 + w <= 800 && y as u32 + h <= 600, "step {step}");
        }
        windows.retain(|w| s.window_rect(w.1).is_some());
        if step % 16 == 0 {
            check_matches(&mut s, "random popups");
        }
    }
}

/// A window of client 7 and a modal child of it from client 9, which has focus.
fn window_and_modal_child(s: &mut Server) -> (u32, u32) {
    let parent = shared_window(s, 7, 500, 400);
    assert!(s.open_child(7, parent, 9, true, true));
    let child = shared_window(s, 9, 200, 100);
    assert_eq!(s.focused(), Some(child));
    (parent, child)
}

#[test]
fn a_modal_dialog_can_have_a_popup_and_its_parent_can_not_reach_either() {
    let mut s = Server::new(1280, 800).unwrap();
    let (parent, child) = window_and_modal_child(&mut s);
    key_press(&mut s);
    let out = ask_popup(&mut s, 9, child, Rect::new(10, 90, 40, 10), 100, 200);
    assert!(matches!(out[0].packet.message, Message::PopupPlaced { .. }), "{:?}", out[0].packet.message);
    let popup = out[0].packet.window;
    assert_eq!(s.focused(), Some(child));
    assert_eq!(*s.stacking().last().unwrap(), popup, "on top of its family");
    // It works as any popup does.
    let (x, y, ..) = s.window_rect(popup).unwrap();
    let press = s.input(Input::Pointer { x: x + 5, y: y + 5, down: true });
    assert_eq!(press.len(), 1);
    assert_eq!(press[0].packet.window, popup);
    s.input(Input::Pointer { x: x + 5, y: y + 5, down: false });
    // A press on the parent, out of the dialog's reach, closes it. The parent hears nothing, of it or its release.
    let (px, py, pw, ph) = s.window_rect(parent).unwrap();
    let (at_x, at_y) = (px + pw as i32 - 20, py + ph as i32 - 20);
    assert!(s.window_rect(child).is_some_and(|(cx, cy, cw, ch)| !Rect::new(cx, cy, cw, ch).contains(at_x, at_y)));
    let press = s.input(Input::Pointer { x: at_x, y: at_y, down: true });
    assert!(press.iter().any(|d| d.packet.window == popup && d.packet.message == Message::Closed));
    assert!(press.iter().all(|d| d.packet.window != parent), "not the parent");
    assert!(press.iter().all(|d| !matches!(d.packet.message, Message::Input(_))));
    assert_eq!(s.focused(), Some(child));
    let release = s.input(Input::Pointer { x: at_x, y: at_y, down: false });
    assert!(release.is_empty());
    assert_eq!(s.popup(), None);
    // That allows no new one, so a program can't keep one up against the user.
    let refused = ask_popup(&mut s, 9, child, Rect::new(0, 0, 0, 0), 10, 10);
    assert_eq!(refused[0].packet.message, Message::Error(Fault::Ownership));
    // A press on the dialog itself closes the next one and goes no further there, as on any window.
    key_press(&mut s);
    let out = ask_popup(&mut s, 9, child, Rect::new(10, 90, 40, 10), 100, 200);
    let popup = out[0].packet.window;
    let (cx, cy, ..) = s.window_rect(child).unwrap();
    let press = s.input(Input::Pointer { x: cx + 100, y: cy + 40, down: true });
    assert_eq!(press.len(), 1);
    assert_eq!((press[0].packet.window, &press[0].packet.message), (popup, &Message::Closed));
    assert!(s.input(Input::Pointer { x: cx + 100, y: cy + 40, down: false }).is_empty());
    // And its other button.
    key_press(&mut s);
    let out = ask_popup(&mut s, 9, child, Rect::new(10, 90, 40, 10), 100, 200);
    let popup = out[0].packet.window;
    s.input(Input::Pointer { x: at_x, y: at_y, down: false });
    let press = s.input(Input::SecondaryPress { x: 0, y: 0 });
    assert!(press.iter().any(|d| d.packet.window == popup && d.packet.message == Message::Closed));
    assert!(press.iter().all(|d| d.packet.window != parent));
    assert_eq!(s.focused(), Some(child));
}

#[test]
fn a_window_under_a_modal_child_can_not_open_a_popup() {
    let mut s = Server::new(1280, 800).unwrap();
    let (parent, child) = window_and_modal_child(&mut s);
    let anchor = Rect::new(0, 0, 10, 10);
    // Keys go to the child, and a press on the parent goes nowhere, so nothing allows it.
    key_press(&mut s);
    let (px, py, pw, ph) = s.window_rect(parent).unwrap();
    let (x, y) = (px + pw as i32 - 20, py + ph as i32 - 20);
    s.input(Input::Pointer { x, y, down: true });
    s.input(Input::Pointer { x, y, down: false });
    let refused = ask_popup(&mut s, 7, parent, anchor, 50, 50);
    assert_eq!(refused[0].packet.message, Message::Error(Fault::Ownership));
    // A press on it that raises its child doesn't let the child open one either.
    let refused = ask_popup(&mut s, 9, child, anchor, 50, 50);
    assert!(matches!(refused[0].packet.message, Message::PopupPlaced { .. }), "the key was the child's");
    let popup = refused[0].packet.window;
    s.request(9, Packet::new(3, popup, Message::Close));
    s.input(Input::Pointer { x, y, down: true });
    s.input(Input::Pointer { x, y, down: false });
    let refused = ask_popup(&mut s, 9, child, anchor, 50, 50);
    assert_eq!(refused[0].packet.message, Message::Error(Fault::Ownership));
    // The other button is the same.
    s.input(Input::SecondaryPress { x: 0, y: 0 });
    let refused = ask_popup(&mut s, 9, child, anchor, 50, 50);
    assert_eq!(refused[0].packet.message, Message::Error(Fault::Ownership));
    // Once it's gone, its parent is a window like any other.
    s.request(9, Packet::new(3, child, Message::Close));
    assert_eq!(s.focused(), Some(parent));
    key_press(&mut s);
    let placed = ask_popup(&mut s, 7, parent, anchor, 50, 50);
    assert!(matches!(placed[0].packet.message, Message::PopupPlaced { .. }));
}

#[test]
fn a_child_opening_closes_a_popup_on_its_parent() {
    let mut s = Server::new(1280, 800).unwrap();
    let (parent, popup) = window_and_popup(&mut s);
    assert!(s.open_child(7, parent, 9, true, true));
    let opened = s.request(9, Packet::new(1, 0, Message::CreateShared { width: 200, height: 100, title: "Dialog".into() }));
    assert!(opened.iter().any(|d| d.packet.window == popup && d.client == 7 && d.packet.message == Message::Closed));
    assert_eq!(s.popup(), None);
    // The press under way when it opened doesn't help the parent.
    let refused = ask_popup(&mut s, 7, parent, Rect::new(0, 0, 0, 0), 50, 50);
    assert_eq!(refused[0].packet.message, Message::Error(Fault::Ownership));
}

#[test]
fn a_popup_goes_with_its_dialog_and_the_family_goes_together() {
    let mut s = Server::new(1280, 800).unwrap();
    let (parent, child) = window_and_modal_child(&mut s);
    key_press(&mut s);
    let popup = ask_popup(&mut s, 9, child, Rect::new(0, 0, 0, 0), 50, 50)[0].packet.window;
    let closed = s.request(9, Packet::new(3, child, Message::Close));
    assert!(closed.iter().any(|d| d.packet.window == popup && d.packet.message == Message::Closed));
    assert_eq!((s.popup(), s.focused()), (None, Some(parent)));
    check_matches(&mut s, "dialog and popup gone");

    // With the parent's program gone, the dialog goes, and its popup, to a program still running.
    let mut s = Server::new(1280, 800).unwrap();
    let (parent, child) = window_and_modal_child(&mut s);
    key_press(&mut s);
    let popup = ask_popup(&mut s, 9, child, Rect::new(0, 0, 0, 0), 50, 50)[0].packet.window;
    let gone = s.disconnect(7);
    assert!(gone.iter().any(|d| d.client == 9 && d.packet.window == popup && d.packet.message == Message::Closed));
    assert!(gone.iter().any(|d| d.client == 9 && d.packet.window == child && d.packet.message == Message::Closed));
    assert_eq!(s.window_count(), 0);
    assert_eq!(s.window_rect(parent), None);
    check_matches(&mut s, "all gone");

    // A window that isn't modal still works: a press on its parent closes the child's popup, and raises the parent.
    let mut s = Server::new(1280, 800).unwrap();
    let parent = shared_window(&mut s, 7, 500, 400);
    assert!(s.open_child(7, parent, 9, false, true));
    let child = shared_window(&mut s, 9, 200, 100);
    key_press(&mut s);
    let popup = ask_popup(&mut s, 9, child, Rect::new(0, 0, 0, 0), 50, 50)[0].packet.window;
    let (px, py, pw, ph) = s.window_rect(parent).unwrap();
    let press = s.input(Input::Pointer { x: px + pw as i32 - 20, y: py + ph as i32 - 20, down: true });
    assert!(press.iter().any(|d| d.packet.window == popup && d.packet.message == Message::Closed));
    assert!(press.iter().any(|d| d.packet.window == parent && matches!(d.packet.message, Message::Input(_))));
    assert_eq!(s.focused(), Some(parent));
    assert_eq!(s.stacking(), [parent, child], "the child stays above it");
    // Then its own popup sits above the child, as the top of the family.
    let popup = ask_popup(&mut s, 7, parent, Rect::new(0, 0, 0, 0), 50, 50)[0].packet.window;
    assert_eq!(s.stacking(), [parent, child, popup]);
    check_matches(&mut s, "a popup over a child");
}

#[test]
fn a_window_under_a_modal_child_offers_no_cursor() {
    let mut s = Server::new(1280, 800).unwrap();
    let (parent, child) = window_and_modal_child(&mut s);
    s.present_shared(7, parent, 1, |p| p.fill(0x808080)).unwrap();
    assert!(s.request(7, Packet::new(2, parent, Message::SetCursor(Cursor::IBeam))).is_empty());
    let (px, py, pw, ph) = s.window_rect(parent).unwrap();
    let (x, y) = (px + pw as i32 - 40, py + ph as i32 - 40);
    s.input(Input::Pointer { x, y, down: false });
    assert!(pointer_is(&mut s, x, y, Cursor::Arrow));
    s.request(9, Packet::new(3, child, Message::Close));
    check_matches(&mut s, "its child gone");
    assert!(pointer_is(&mut s, x, y, Cursor::IBeam), "and then it does");
}

#[test]
fn a_window_opening_under_the_pointer_changes_its_shape() {
    let mut s = Server::new(1280, 800).unwrap();
    let parent = shared_window(&mut s, 7, 500, 400);
    s.present_shared(7, parent, 1, |p| p.fill(0x808080)).unwrap();
    assert!(s.request(7, Packet::new(2, parent, Message::SetCursor(Cursor::IBeam))).is_empty());
    let (px, py, pw, ph) = s.window_rect(parent).unwrap();
    // Somewhere the child won't cover: its parent is no longer offering anything there.
    let (x, y) = (px + pw as i32 - 20, py + ph as i32 - 20);
    s.input(Input::Pointer { x, y, down: false });
    assert!(pointer_is(&mut s, x, y, Cursor::IBeam));
    assert!(s.open_child(7, parent, 9, true, true));
    let child = shared_window(&mut s, 9, 200, 100);
    check_matches(&mut s, "a modal child opened");
    assert!(pointer_is(&mut s, x, y, Cursor::Arrow));
    s.request(9, Packet::new(3, child, Message::Close));
    assert!(pointer_is(&mut s, x, y, Cursor::IBeam));
    // And right under it: a new window takes over, with its own.
    let (x, y) = (px + pw as i32 / 2, py + ph as i32 / 2);
    s.input(Input::Pointer { x, y, down: false });
    assert!(pointer_is(&mut s, x, y, Cursor::IBeam));
    assert!(s.open_child(7, parent, 10, false, true));
    let child = shared_window(&mut s, 10, 200, 100);
    s.present_shared(10, child, 1, |p| p.fill(0x808080)).unwrap();
    check_matches(&mut s, "a child opened under the pointer");
    assert!(pointer_is(&mut s, x, y, Cursor::Arrow));
}

#[test]
fn a_new_popup_shows_what_it_replaces_until_its_first_frame() {
    let mut s = Server::new(1280, 800).unwrap();
    let id = shared_window(&mut s, 7, 300, 200);
    key_press(&mut s);
    let out = ask_popup(&mut s, 7, id, Rect::new(10, 150, 40, 20), 100, 120);
    let first = out[0].packet.window;
    let (x, y, ..) = s.window_rect(first).unwrap();
    // Before any frame, it's the color menus are, so that it doesn't flash black.
    assert_eq!(pixel(&mut s, x + 50, y + 50), Theme::FACE);
    s.present_shared(7, first, 1, |pixels| pixels.fill(0x336699)).unwrap();
    assert_eq!(pixel(&mut s, x + 50, y + 50), 0x336699);
    // A bigger one in its place, as when a menu opens another.
    let out = ask_popup(&mut s, 7, id, Rect::new(10, 150, 40, 20), 200, 120);
    let second = out.iter().find(|d| matches!(d.packet.message, Message::PopupPlaced { .. })).unwrap().packet.window;
    assert_eq!(s.window_rect(second).map(|r| (r.0, r.1)), Some((x, y)));
    check_matches(&mut s, "replaced");
    assert_eq!(pixel(&mut s, x + 50, y + 50), 0x336699, "what was there still is");
    assert_eq!(pixel(&mut s, x + 150, y + 50), Theme::FACE, "and the new part is plain");
}

#[test]
fn a_client_popup_makes_sense_of_messages_that_cross() {
    let placed = |serial, id| {
        let message = Message::PopupPlaced {
            x: -3,
            y: 4,
            width: 10,
            height: 20,
            room_x: -7,
            room_y: -8,
            room_width: 600,
            room_height: 500,
        };
        Packet::new(serial, id, message)
    };
    let mut c = PopupClient::default();
    let first = c.ask();
    assert_eq!(
        c.read(1, &placed(first, 5)),
        PopupNews::Placed { placed: Rect::new(-3, 4, 10, 20), room: Rect::new(-7, -8, 600, 500) }
    );
    assert_eq!(c.open(), Some(5));
    assert!(c.can_present());
    c.presented();
    assert!(!c.can_present());
    assert_eq!(c.read(1, &Packet::new(0, 5, Message::FrameDone)), PopupNews::FrameDone);
    assert!(c.can_present());
    // Its input comes in the window's coordinates.
    let input = Message::Input(Input::Pointer { x: 1, y: 2, down: true });
    assert_eq!(
        c.read(1, &Packet::new(0, 5, input.clone())),
        PopupNews::Input(Input::Pointer { x: -2, y: 6, down: true })
    );
    assert_eq!(
        c.read(1, &Packet::new(0, 5, Message::Input(Input::Wheel { x: 1, y: 2, delta: 3 }))),
        PopupNews::Input(Input::Wheel { x: -2, y: 6, delta: 3 })
    );
    // The window's own messages are left alone, and an error about a popup's frame is no refusal.
    assert_eq!(c.read(1, &Packet::new(0, 1, input.clone())), PopupNews::Other);
    assert_eq!(c.read(1, &Packet::new(9, 1, Message::Error(Fault::Unknown))), PopupNews::Other);
    assert_eq!(c.read(1, &Packet::new(9, 5, Message::Error(Fault::Ownership))), PopupNews::Stale);
    // The server closes it.
    assert_eq!(c.read(1, &Packet::new(0, 5, Message::Closed)), PopupNews::Dismissed);
    assert_eq!(c.open(), None);
    assert!(!c.can_present());

    // The client closes it as the server does: what's on its way doesn't matter.
    let serial = c.ask();
    c.read(1, &placed(serial, 6));
    assert_eq!(c.close(), Some(6));
    assert_eq!(c.close(), None);
    for late in [Message::Closed, Message::FrameDone, input.clone(), Message::Error(Fault::Ownership)] {
        assert_eq!(c.read(1, &Packet::new(9, 6, late)), PopupNews::Stale);
    }
    // Closed while asking: the answer is unwanted, and closed by whoever hears it.
    let serial = c.ask();
    assert_eq!(c.close(), None);
    assert_eq!(c.read(1, &placed(serial, 7)), PopupNews::Unwanted(7));
    let serial = c.ask();
    c.close();
    assert_eq!(c.read(1, &Packet::new(serial, 1, Message::Error(Fault::Limit))), PopupNews::Stale);
    // A second ask abandons the first, and only its own answer counts.
    let (one, two) = (c.ask(), c.ask());
    assert_ne!(one, two);
    assert_eq!(c.read(1, &placed(one, 8)), PopupNews::Unwanted(8));
    assert_eq!(c.read(1, &Packet::new(one, 1, Message::Error(Fault::Limit))), PopupNews::Stale);
    assert_eq!(c.read(1, &Packet::new(two, 1, Message::Error(Fault::Limit))), PopupNews::Refused);
    // Replacing forgets the old one, whose end is then old news.
    let serial = c.ask();
    c.read(1, &placed(serial, 9));
    let serial = c.ask();
    assert_eq!(c.open(), None);
    assert_eq!(c.read(1, &Packet::new(0, 9, Message::Closed)), PopupNews::Stale);
    assert!(matches!(c.read(1, &placed(serial, 10)), PopupNews::Placed { .. }));
    // What a window server has no reason to say about a popup.
    assert_eq!(c.read(1, &Packet::new(0, 10, Message::Focus(true))), PopupNews::Invalid);
}

/// Whether the pointer's drawn like this at (x, y), by the pixels where its shapes differ.
fn pointer_is(s: &mut Server, x: i32, y: i32, cursor: Cursor) -> bool {
    let (white, ink) = (0xffffff, 0x101010);
    let pixels: [(i32, i32, u32); 2] = match cursor {
        // The tip, and its fill.
        Cursor::Arrow => [(0, 0, ink), (1, 5, white)],
        // Its stem, and the serif above.
        Cursor::IBeam => [(0, 0, white), (-1, -7, white)],
        // The fingertip, and its palm.
        Cursor::Hand => [(0, 1, white), (0, 9, white)],
        Cursor::ResizeHorizontal => [(0, 0, white), (-6, 0, white)],
        Cursor::ResizeVertical => [(0, 0, white), (0, -6, white)],
        // The window's own gray, where the arrow would be.
        Cursor::Hidden => [(0, 0, 0x808080), (1, 5, 0x808080)],
    };
    pixels.iter().all(|(dx, dy, color)| pixel(s, x + dx, y + dy) == *color)
}

#[test]
fn a_window_names_the_cursor_shown_over_its_content() {
    let mut s = Server::new(1280, 800).unwrap();
    let back = shared_window(&mut s, 8, 200, 100);
    let front = shared_window(&mut s, 7, 200, 100);
    s.present_shared(8, back, 1, |p| p.fill(0x808080)).unwrap();
    s.present_shared(7, front, 1, |p| p.fill(0x808080)).unwrap();
    let (x, y, ..) = s.window_rect(front).unwrap();
    let (cx, cy) = (x + 60, y + 60);
    s.input(Input::Pointer { x: cx, y: cy, down: false });
    assert!(pointer_is(&mut s, cx, cy, Cursor::Arrow));
    for cursor in [Cursor::IBeam, Cursor::Hand, Cursor::Hidden, Cursor::ResizeHorizontal, Cursor::ResizeVertical, Cursor::Arrow] {
        assert!(s.request(7, Packet::new(2, front, Message::SetCursor(cursor))).is_empty());
        check_matches(&mut s, "a new cursor");
        assert!(pointer_is(&mut s, cx, cy, cursor), "{cursor:?}");
    }
    s.request(7, Packet::new(2, front, Message::SetCursor(Cursor::IBeam)));
    // Over the title bar, it's the server's. So it is over the desktop, and over the other window it's that window's.
    s.input(Input::Pointer { x: x + 40, y: y + 8, down: false });
    check_matches(&mut s, "over the title bar");
    assert!(pointer_is(&mut s, x + 40, y + 8, Cursor::Arrow));
    s.input(Input::Pointer { x: 1200, y: 700, down: false });
    assert!(pointer_is(&mut s, 1200, 700, Cursor::Arrow));
    let (ox, oy, ..) = s.window_rect(back).unwrap();
    s.input(Input::Pointer { x: ox + 60, y: oy + 60, down: false });
    assert!(pointer_is(&mut s, ox + 60, oy + 60, Cursor::Arrow));
    // A program in the background can't change what's shown over another's window.
    s.input(Input::Pointer { x: cx, y: cy, down: false });
    s.request(8, Packet::new(2, back, Message::SetCursor(Cursor::Hand)));
    assert!(pointer_is(&mut s, cx, cy, Cursor::IBeam));
    let stolen = s.request(8, Packet::new(2, front, Message::SetCursor(Cursor::Hand)));
    assert_eq!(stolen[0].packet.message, Message::Error(Fault::Ownership));
    // Dragged out of the window, what it named stays until the release.
    s.input(Input::Pointer { x: cx, y: cy, down: true });
    s.input(Input::Pointer { x: 1200, y: 700, down: true });
    assert!(pointer_is(&mut s, 1200, 700, Cursor::IBeam));
    s.input(Input::Pointer { x: 1200, y: 700, down: false });
    assert!(pointer_is(&mut s, 1200, 700, Cursor::Arrow));
    check_matches(&mut s, "after the drag");
}

#[test]
fn a_popup_has_its_own_cursor_and_a_gone_window_leaves_none() {
    let mut s = Server::new(1280, 800).unwrap();
    let id = shared_window(&mut s, 7, 300, 200);
    s.request(7, Packet::new(2, id, Message::SetCursor(Cursor::IBeam)));
    s.present_shared(7, id, 1, |p| p.fill(0x808080)).unwrap();
    let (x, y, ..) = s.window_rect(id).unwrap();
    s.input(Input::Pointer { x: x + 30, y: y + 40, down: false });
    assert!(pointer_is(&mut s, x + 30, y + 40, Cursor::IBeam));
    key_press(&mut s);
    // It opens under the pointer, which becomes the popup's arrow, and goes back when it closes.
    let out = ask_popup(&mut s, 7, id, Rect::new(0, 0, 0, 0), 100, 100);
    let popup = out[0].packet.window;
    s.present_shared(7, popup, 1, |p| p.fill(0x808080)).unwrap();
    check_matches(&mut s, "popup under the pointer");
    assert!(pointer_is(&mut s, x + 30, y + 40, Cursor::Arrow));
    s.request(7, Packet::new(2, popup, Message::Close));
    check_matches(&mut s, "popup gone from under the pointer");
    assert!(pointer_is(&mut s, x + 30, y + 40, Cursor::IBeam));
    s.disconnect(7);
    check_matches(&mut s, "window gone from under the pointer");
    assert!(pointer_is(&mut s, x + 30, y + 40, Cursor::Arrow));
}

fn mask_message(width: u32, height: u32, fill: u8) -> Message {
    Message::SetTitleMask {
        title: "Mask".into(),
        width,
        height,
        mask: vec![fill; (width * height) as usize],
    }
}

#[test]
fn a_title_mask_is_blitted_and_a_title_with_none_uses_the_bitmap_font() {
    let mut s = Server::new(800, 600).unwrap();
    let id = shared_window(&mut s, 7, 400, 100);
    let (x, y, ..) = s.window_rect(id).unwrap();
    // The tab starts at the title's corner, and the text 10 further in.
    let (tab_x, tab_y) = (x + 3, y + 3);
    s.render();
    let bitmap = s.render().pixels().to_vec();
    assert!(s.request(7, Packet::new(2, id, mask_message(30, 10, 255))).is_empty());
    assert_eq!(s.window_title(id), Some("Mask"));
    check_matches(&mut s, "a mask");
    assert_ne!(s.render().pixels(), &bitmap[..]);
    // Centered in the bar's 19 rows, in the tab's ink, with the tab's own color around it.
    let top = tab_y + (19 - 10) / 2;
    assert_eq!(pixel(&mut s, tab_x + 10, top), Theme::INK);
    assert_eq!(pixel(&mut s, tab_x + 39, top + 9), Theme::INK);
    assert_eq!(pixel(&mut s, tab_x + 40, top + 9), Theme::TAB);
    assert_eq!(pixel(&mut s, tab_x + 9, top), Theme::TAB);
    // Half coverage blends.
    s.request(7, Packet::new(2, id, mask_message(30, 10, 128)));
    let blend = pixel(&mut s, tab_x + 10, top);
    assert!(blend != Theme::INK && blend != Theme::TAB, "{blend:06x}");
    // Coverage of nothing is nothing.
    s.request(7, Packet::new(2, id, mask_message(30, 10, 0)));
    assert_eq!(pixel(&mut s, tab_x + 10, top), Theme::TAB);
    // An inactive window's tab uses its colors.
    s.request(7, Packet::new(2, id, mask_message(30, 10, 255)));
    let other = shared_window(&mut s, 8, 120, 80);
    assert_eq!(pixel(&mut s, tab_x + 10, top), Theme::PAPER);
    s.request(8, Packet::new(2, other, Message::Close));
    assert_eq!(pixel(&mut s, tab_x + 10, top), Theme::INK);
    // Text instead takes the mask away.
    s.request(7, Packet::new(2, id, Message::SetTitle("Shared".into())));
    assert_eq!(s.render().pixels(), &bitmap[..]);
    assert_eq!(s.window_title(id), Some("Shared"));
}

#[test]
fn a_title_mask_never_leaves_its_tab() {
    let mut s = Server::new(800, 600).unwrap();
    let id = shared_window(&mut s, 7, 200, 100);
    let (x, y, ..) = s.window_rect(id).unwrap();
    s.request(7, Packet::new(2, id, mask_message(MAX_TITLE_MASK_WIDTH, MAX_TITLE_MASK_HEIGHT, 255)));
    check_matches(&mut s, "a wide mask");
    // The tab has half the title bar: 100 pixels of the window's 200.
    let tab_end = x + 3 + 100;
    assert_eq!(pixel(&mut s, tab_end - 2, y + 10), Theme::INK);
    assert_ne!(pixel(&mut s, tab_end + 1, y + 10), Theme::INK);
    // Nor do sizes that don't add up reach the renderer.
    let lying = Message::SetTitleMask { title: "x".into(), width: 40, height: 10, mask: vec![255; 39] };
    assert_eq!(s.request(7, Packet::new(2, id, lying))[0].packet.message, Message::Error(Fault::Malformed));
    let huge = Message::SetTitleMask { title: "x".into(), width: 5000, height: 1, mask: vec![255; 5000] };
    assert_eq!(s.request(7, Packet::new(2, id, huge))[0].packet.message, Message::Error(Fault::Malformed));
    let stolen = s.request(8, Packet::new(2, id, mask_message(1, 1, 255)));
    assert_eq!(stolen[0].packet.message, Message::Error(Fault::Ownership));
    assert_eq!(s.window_title(id), Some("Mask"));
}

#[test]
fn the_direction_flag_mirrors_the_tab_and_the_close_box() {
    let mut s = Server::new(800, 600).unwrap();
    let id = shared_window(&mut s, 7, 300, 100);
    let (x, y, w, _) = s.window_rect(id).unwrap();
    let close_at_right = (x + w as i32 - 13, y + 10);
    let close_at_left = (x + 13, y + 10);
    let press = |s: &mut Server, (at_x, at_y): (i32, i32)| {
        let out = pointer(s, at_x, at_y, true);
        pointer(s, at_x, at_y, false);
        out.contains(&Message::CloseRequested)
    };
    assert!(press(&mut s, close_at_right));
    assert!(!press(&mut s, close_at_left));
    s.request(7, Packet::new(2, id, mask_message(30, 10, 255)));
    let tab_at_right = (x + w as i32 - 3 - 54 + 10, y + 3 + 4);
    assert_ne!(pixel(&mut s, tab_at_right.0, tab_at_right.1), Theme::INK);
    assert_eq!(pixel(&mut s, x + 3 + 10, y + 3 + 4), Theme::INK);

    assert!(s.request(7, Packet::new(2, id, Message::SetDirection { rtl: true })).is_empty());
    check_matches(&mut s, "mirrored");
    assert!(press(&mut s, close_at_left));
    assert!(!press(&mut s, close_at_right));
    // The tab's width is the mask's and its margins: 54 in all.
    assert_eq!(pixel(&mut s, tab_at_right.0, tab_at_right.1), Theme::INK);
    assert_ne!(pixel(&mut s, x + 3 + 10, y + 3 + 4), Theme::INK);
    // Text with no mask goes in the mirrored tab too.
    s.request(7, Packet::new(2, id, Message::SetTitle("Doom".into())));
    check_matches(&mut s, "mirrored bitmap");
    s.request(7, Packet::new(2, id, Message::SetDirection { rtl: false }));
    assert!(press(&mut s, close_at_right));
    let stolen = s.request(8, Packet::new(2, id, Message::SetDirection { rtl: true }));
    assert_eq!(stolen[0].packet.message, Message::Error(Fault::Ownership));
}

#[test]
fn every_renderer_gets_the_same_masks_and_cursors() {
    #[derive(Default)]
    struct Count {
        masks: Vec<(u32, u32, usize, u32)>,
        fills: usize,
    }
    impl Painter for Count {
        fn bounds(&self) -> Rect {
            Rect::new(0, 0, 800, 600)
        }
        fn fill(&mut self, _: Rect, _: u32) {
            self.fills += 1;
        }
        fn text(&mut self, _: i32, _: i32, _: &str, _: u32, _: Rect) {}
        fn blit(&mut self, _: &Canvas, _: i32, _: i32) {}
        fn mask(&mut self, _: i32, _: i32, width: u32, height: u32, coverage: &[u8], color: u32, _: Rect) {
            self.masks.push((width, height, coverage.len(), color));
        }
        fn pixel(&mut self, _: i32, _: i32, _: u32) {}
        fn desktop(&mut self, _: u32) {}
    }
    let mut s = Server::new(800, 600).unwrap();
    let id = shared_window(&mut s, 7, 300, 100);
    s.request(7, Packet::new(2, id, mask_message(30, 10, 9)));
    let mut painter = Count::default();
    s.paint(&mut painter).unwrap();
    // The same shaped title appears on the frame and its taskbar button.
    assert_eq!(painter.masks, [(30, 10, 300, Theme::INK); 2]);
    assert!(painter.fills > 0);
}
/// Damage repaints skip what's covered and join what moved: they must still give exactly what a full repaint does.
#[test]
fn damage_repaints_match_a_full_repaint_exactly() {
    fn step(s: &mut Server, ids: &[u32], n: u32) {
        // A small generator: the sequence only has to reach overlaps, moves and presents, the same in both servers.
        let r = n.wrapping_mul(2654435761) >> 7;
        let id = ids[r as usize % ids.len()];
        match n % 6 {
            0 | 1 => {
                // A present of part of the window, or with no rectangles, of all of it.
                let color = 0xff00_0000 | r & 0xff_ffff;
                let part = Rect::new((r % 90) as i32, ((r >> 6) % 60) as i32, 1 + (r >> 3) % 30, 1 + (r >> 9) % 20);
                let rects = if n.is_multiple_of(12) { vec![] } else { vec![part, Rect::new(part.x + 40, part.y + 3, 7, 7)] };
                s.present_damage(1, id, n, &rects, |_, pixels| pixels.fill(color)).unwrap();
            }
            2 => {
                let at = (r as i32 % 620, (r >> 9) as i32 % 460);
                s.input(Input::Pointer { x: at.0, y: at.1, down: false });
            }
            3 => {
                // Press whatever is there, title bars included, so windows raise and drags start.
                let at = (r as i32 % 620, (r >> 9) as i32 % 460);
                s.input(Input::Pointer { x: at.0, y: at.1, down: true });
            }
            4 => {
                let at = ((r >> 3) as i32 % 620, (r >> 11) as i32 % 460);
                s.input(Input::Pointer { x: at.0, y: at.1, down: true });
            }
            _ => {
                s.input(Input::Pointer { x: (r >> 5) as i32 % 620, y: (r >> 13) as i32 % 460, down: false });
            }
        }
    }
    let build = || {
        let mut s = Server::new(640, 480).unwrap();
        let ids: Vec<u32> = [(300, 200), (200, 150), (120, 90), (260, 220)]
            .iter()
            .map(|&(width, height)| {
                let out = s.request(1, Packet::new(1, 0, Message::CreateShared { width, height, title: "Test".into() }));
                out[0].packet.window
            })
            .collect();
        // A popup too, painted without a frame.
        ask_popup(&mut s, 1, ids[3], Rect::new(10, 10, 20, 20), 90, 60);
        (s, ids)
    };
    let (mut damaged, ids) = build();
    let (mut full, _) = build();
    // Composing in memory it was given must give the same as in its own.
    let given: &'static mut [u32] = vec![0; 640 * 480].leak();
    unsafe { damaged.compose_in(given.as_mut_ptr()) };
    damaged.render_damage();
    for n in 0..4000 {
        step(&mut damaged, &ids, n);
        step(&mut full, &ids, n);
        let (screen, _) = damaged.render_damage();
        let mut whole = oscar_desktop::canvas::Canvas::new(640, 480).unwrap();
        full.paint(&mut whole).unwrap();
        assert!(screen.pixels() == whole.pixels(), "step {n} differs from a full repaint");
    }
}

/// Rectangles a client could say anything in, for a window of this size.
fn hostile_rectangles(width: u32, height: u32) -> Vec<Rect> {
    let (right, bottom) = (width as i32, height as i32);
    vec![
        // Past each side, by a little and by all there is.
        Rect::new(-50, -50, 60, 60),
        Rect::new(right - 1, bottom - 1, 100, 100),
        Rect::new(right, 0, 10, 10),
        Rect::new(0, bottom, 10, 10),
        Rect::new(-10, 5, 10, 5),
        Rect::new(5, -10, 5, 10),
        // Where adding the size overflows, or would if it were added in 32 bits.
        Rect::new(i32::MAX, i32::MAX, u32::MAX, u32::MAX),
        Rect::new(i32::MIN, i32::MIN, u32::MAX, u32::MAX),
        Rect::new(i32::MIN, i32::MIN, 1, 1),
        Rect::new(0, 0, u32::MAX, 1),
        Rect::new(0, 0, 1, u32::MAX),
        Rect::new(i32::MAX, 10, 1, 1),
        Rect::new(10, i32::MAX, 1, 1),
        Rect::new(-1, -1, u32::MAX, u32::MAX),
        // Nothing in them, at places that aren't in the window.
        Rect::new(0, 0, 0, 0),
        Rect::new(i32::MAX, 0, 0, 5),
        Rect::new(0, i32::MAX, 5, 0),
        Rect::new(i32::MIN, 3, 0, u32::MAX),
        Rect::new(right + 5, 3, 0, 5),
        // The same one again, and ones across each other.
        Rect::new(3, 3, 4, 4),
        Rect::new(3, 3, 4, 4),
        Rect::new(5, 5, 4, 4),
    ]
}

/// A packet with this present's rectangles, the way the wire would give them to a server.
fn present_packet(damage: Vec<Rect>) -> Packet {
    Packet::new(3, 9, Message::PresentShared { damage })
}

#[test]
fn a_presents_rectangles_round_trip_at_any_values() {
    let mut lists = vec![Vec::new(), vec![Rect::new(1, 2, 3, 4); MAX_PRESENT_DAMAGE]];
    lists.extend(hostile_rectangles(120, 80).chunks(MAX_PRESENT_DAMAGE).map(<[Rect]>::to_vec));
    for damage in lists {
        let packet = present_packet(damage);
        let bytes = packet.encode().unwrap();
        assert_eq!(Packet::decode(&bytes), Ok(packet));
        for len in 0..bytes.len() {
            assert!(Packet::decode(&bytes[..len]).is_err(), "cut to {len}");
        }
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(Packet::decode(&trailing).is_err());
    }
    // Nothing more goes in a packet than was named, and none means none.
    let bytes = present_packet(Vec::new()).encode().unwrap();
    assert_eq!(bytes.len(), HEADER);
    let bytes = present_packet(vec![Rect::new(-1, 2, 3, 4)]).encode().unwrap();
    assert_eq!(bytes[HEADER..], [255, 255, 255, 255, 2, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0]);
}

#[test]
fn a_present_that_is_too_long_or_cut_short_is_refused() {
    let too_many = present_packet(vec![Rect::default(); MAX_PRESENT_DAMAGE + 1]);
    assert_eq!(too_many.encode(), Err(Fault::Malformed));
    const RECT: usize = 16;
    for len in 0..=RECT * (MAX_PRESENT_DAMAGE + 2) {
        let decoded = Packet::decode(&forged(15, &vec![0xff; len]));
        if len % RECT == 0 && len / RECT <= MAX_PRESENT_DAMAGE {
            let Message::PresentShared { damage } = decoded.unwrap().message else {
                panic!("not a present");
            };
            assert_eq!(damage, vec![Rect::new(-1, -1, u32::MAX, u32::MAX); len / RECT]);
        } else {
            assert_eq!(decoded, Err(Fault::Malformed), "{len} bytes");
        }
    }
    // As many as a packet can hold is no more welcome.
    let most = (MAX_PACKET - HEADER) / RECT * RECT;
    assert_eq!(Packet::decode(&forged(15, &vec![0; most])), Err(Fault::Malformed));
    assert_eq!(Packet::decode(&forged(15, &vec![0; most + 1])), Err(Fault::Malformed));
    // What the header says has to be what's there.
    for claimed in [u32::MAX, 0x8000_0000, 32, 15, 0] {
        let mut bytes = forged(15, &[0; 16]);
        bytes[16..20].copy_from_slice(&claimed.to_le_bytes());
        assert_eq!(Packet::decode(&bytes), Err(Fault::Malformed), "said {claimed}");
    }
    // A frame on a new surface is always all of it.
    assert_eq!(Packet::decode(&forged(20, &[0; 20])), Err(Fault::Malformed));
    let mut n = 0x2545F4914F6CDD1Du64;
    for len in 0..600 {
        let bytes: Vec<u8> = (0..len)
            .map(|_| {
                n ^= n << 13;
                n ^= n >> 7;
                n ^= n << 17;
                n as u8
            })
            .collect();
        for op in [15, 20] {
            if let Ok(Packet { message: Message::PresentShared { damage }, .. }) = Packet::decode(&forged(op, &bytes)) {
                assert_eq!(damage.len() * RECT, len);
                assert!(damage.len() <= MAX_PRESENT_DAMAGE);
            }
        }
    }
}

/// Client 1's window of this size with client 2's child across it, each past its first frame, and the window's surface.
fn window_under_a_child(s: &mut Server, width: u32, height: u32) -> (u32, Vec<u32>) {
    let id = shared_window(s, 1, width, height);
    assert!(s.open_child(1, id, 2, false, true));
    let over = shared_window(s, 2, width / 2, height / 2);
    s.present_shared(2, over, 1, |pixels| pixels.fill(0x445566)).unwrap();
    let surface = vec![0x101010; width as usize * height as usize];
    s.present_shared(1, id, 1, |pixels| pixels.copy_from_slice(&surface)).unwrap();
    s.render();
    (id, surface)
}
/// What's on the screen outside this rectangle, in order.
fn screen_outside(s: &mut Server, rect: Rect) -> Vec<u32> {
    let (width, _) = s.dimensions();
    let pixels = s.render().pixels();
    let at = |i: usize| ((i as u32 % width) as i32, (i as u32 / width) as i32);
    pixels.iter().enumerate().filter(|(i, _)| !rect.contains(at(*i).0, at(*i).1)).map(|(_, p)| *p).collect()
}
fn content_of(s: &Server, id: u32, width: u32, height: u32) -> Rect {
    let (x, y, ..) = s.window_rect(id).unwrap();
    Rect::new(x + 3, y + 24, width, height)
}

#[test]
fn hostile_rectangles_read_and_show_only_their_own_window() {
    let (width, height) = (300u32, 200u32);
    let mut s = Server::new(800, 600).unwrap();
    let (id, mut surface) = window_under_a_child(&mut s, width, height);
    let content = content_of(&s, id, width, height);
    let outside = screen_outside(&mut s, content);
    let hostile = hostile_rectangles(width, height);
    let mut lists: Vec<Vec<Rect>> = hostile.iter().map(|rect| vec![*rect]).collect();
    lists.extend(hostile.chunks(MAX_PRESENT_DAMAGE).map(<[Rect]>::to_vec));
    lists.extend(hostile.chunks(3).map(<[Rect]>::to_vec));
    lists.push(vec![hostile[0]; MAX_PRESENT_DAMAGE]);
    for (round, damage) in lists.iter().enumerate() {
        // It writes all over its surface, whatever it says.
        surface.fill(0xff00_0000 | round as u32);
        let done = s
            .present_damage(1, id, round as u32, damage, |at, pixels| {
                assert!(at + pixels.len() <= surface.len());
                pixels.copy_from_slice(&surface[at..at + pixels.len()]);
            })
            .unwrap();
        assert_eq!(done.packet, Packet::new(round as u32, id, Message::FrameDone));
        let (_, shown) = s.render_damage();
        for rect in &shown {
            assert_eq!(rect.intersect(content), *rect, "{damage:?} repainted past its window");
        }
        check_matches(&mut s, &format!("{damage:?}"));
        assert!(
            screen_outside(&mut s, content) == outside,
            "{damage:?} changed something outside its window"
        );
    }
}

#[test]
fn more_rectangles_than_a_present_can_name_are_the_whole_window() {
    let (width, height) = (300, 200);
    let mut s = Server::new(800, 600).unwrap();
    let (id, _) = window_under_a_child(&mut s, width, height);
    let content = content_of(&s, id, width, height);
    let many = vec![Rect::new(1, 1, 1, 1); MAX_PRESENT_DAMAGE + 1];
    let mut read = 0;
    s.present_damage(1, id, 2, &many, |_, pixels| {
        read += pixels.len();
        pixels.fill(0x202020);
    })
    .unwrap();
    assert_eq!(read, (width * height) as usize);
    let (_, shown) = s.render_damage();
    assert!(shown.contains(&content), "{shown:?}");
}

#[test]
fn however_rectangles_overlap_a_present_reads_at_most_a_whole_frame() {
    let (width, height) = (300u32, 200u32);
    let pixels = (width * height) as usize;
    let mut s = Server::new(800, 600).unwrap();
    let (id, _) = window_under_a_child(&mut s, width, height);
    let mut read_for = |damage: &[Rect]| {
        let mut read = 0;
        s.present_damage(1, id, 2, damage, |_, row| {
            read += row.len();
            row.fill(0x202020);
        })
        .unwrap();
        read
    };
    let all = Rect::new(i32::MIN, i32::MIN, u32::MAX, u32::MAX);
    assert_eq!(read_for(&[all; MAX_PRESENT_DAMAGE]), pixels);
    let half = Rect::new(0, 0, width, height / 2 + 1);
    assert_eq!(read_for(&[half; 2]), pixels, "more named than there is");
    let eighth = Rect::new(0, 0, width, height / MAX_PRESENT_DAMAGE as u32);
    assert_eq!(read_for(&[eighth; MAX_PRESENT_DAMAGE]), pixels, "exactly as many");
    let less = Rect::new(0, 0, width - 1, height / MAX_PRESENT_DAMAGE as u32);
    let named = (width - 1) as usize * (height as usize / MAX_PRESENT_DAMAGE) * MAX_PRESENT_DAMAGE;
    assert!(named < pixels);
    assert_eq!(read_for(&[less; MAX_PRESENT_DAMAGE]), named, "overlaps are harmless");
}

#[test]
fn a_present_of_one_cell_reads_and_repaints_only_that_cell() {
    let (width, height) = (300, 200);
    let mut s = Server::new(800, 600).unwrap();
    let (id, _) = window_under_a_child(&mut s, width, height);
    let content = content_of(&s, id, width, height);
    let cell = Rect::new(16, 32, 8, 16);
    let mut runs = Vec::new();
    let done = s.present_damage(1, id, 7, &[cell], |at, pixels| {
        runs.push((at, pixels.len()));
        pixels.fill(0xff336699);
    });
    assert_eq!(done.unwrap().packet, Packet::new(7, id, Message::FrameDone));
    let start = (32 * width + 16) as usize;
    let want: Vec<_> = (0..16).map(|row| (start + row * width as usize, 8)).collect();
    assert_eq!(runs, want);
    let on_screen = Rect::new(content.x + 16, content.y + 32, 8, 16);
    let (screen, shown) = s.render_damage();
    assert_eq!(shown, [on_screen]);
    let at = on_screen.y as usize * 800 + on_screen.x as usize;
    assert_eq!(screen.pixels()[at] & 0xffffff, 0x336699, "the client's top byte means nothing");
    check_matches(&mut s, "one cell");
    assert!(!s.is_dirty());
}

#[test]
fn a_client_that_writes_outside_its_rectangles_goes_on_showing_what_it_did() {
    let (width, height) = (300, 200);
    let mut s = Server::new(800, 600).unwrap();
    let (id, mut surface) = window_under_a_child(&mut s, width, height);
    surface.fill(0xabcdef);
    s.present_damage(1, id, 2, &[Rect::new(0, 0, 2, 1)], |at, pixels| {
        pixels.copy_from_slice(&surface[at..at + pixels.len()]);
    })
    .unwrap();
    let content = content_of(&s, id, width, height);
    let on_screen = |x: i32, y: i32| (content.y + y) as usize * 800 + (content.x + x) as usize;
    let screen = s.render().pixels();
    assert_eq!(screen[on_screen(1, 0)], 0xabcdef);
    assert_eq!(screen[on_screen(2, 0)], 0x101010);
    assert_eq!(screen[on_screen(0, 1)], 0x101010);
    check_matches(&mut s, "after a lie");
}

#[test]
fn nobody_else_can_present_rectangles_and_nothing_named_needs_no_repaint() {
    let mut s = Server::new(800, 600).unwrap();
    let (id, _) = window_under_a_child(&mut s, 300, 200);
    let cell = [Rect::new(0, 0, 8, 16)];
    assert_eq!(s.present_damage(9, id, 1, &cell, |_, _| panic!("read")).err(), Some(Fault::Ownership));
    assert_eq!(s.present_damage(2, id, 1, &cell, |_, _| panic!("read")).err(), Some(Fault::Ownership));
    let legacy = create(&mut s, 3, 200, 100);
    assert_eq!(s.present_damage(3, legacy, 1, &cell, |_, _| panic!("read")).err(), Some(Fault::Geometry));
    s.render();
    let nothing = [Rect::new(0, 0, 0, 0), Rect::new(300, 200, 5, 5)];
    assert!(s.present_damage(1, id, 2, &nothing, |_, _| panic!("read")).is_ok());
    assert!(!s.is_dirty(), "the frame is taken, and nothing changed");
}

#[test]
fn a_windows_first_frame_is_all_of_it_whatever_it_says() {
    let mut s = Server::new(800, 600).unwrap();
    let cell = [Rect::new(0, 0, 8, 16)];
    let read_first = |s: &mut Server, client: u32, id: u32| {
        let mut read = 0;
        s.present_damage(client, id, 1, &cell, |_, pixels| {
            read += pixels.len();
            pixels.fill(0x777777);
        })
        .unwrap();
        check_matches(s, "first frame");
        read
    };
    let id = shared_window(&mut s, 1, 200, 100);
    assert_eq!(read_first(&mut s, 1, id), 200 * 100);
    assert_eq!(read_first(&mut s, 1, id), 8 * 16, "and only the first");
    // A child shows the window color until then, and a popup what it's replacing, which aren't the client's.
    assert!(s.open_child(1, id, 2, false, true));
    let over = shared_window(&mut s, 2, 150, 90);
    assert_eq!(read_first(&mut s, 2, over), 150 * 90);
    key_press(&mut s);
    let placed = ask_popup(&mut s, 2, over, Rect::new(4, 4, 20, 20), 60, 70);
    let popup = placed[0].packet.window;
    assert!(matches!(placed[0].packet.message, Message::PopupPlaced { .. }));
    assert_eq!(read_first(&mut s, 2, popup), 60 * 70);
    assert_eq!(read_first(&mut s, 2, popup), 8 * 16);
}

#[test]
fn the_frame_of_a_new_size_is_whole_and_the_next_can_be_a_rectangle() {
    let mut s = Server::new(1280, 800).unwrap();
    let id = resizable(&mut s);
    let (x, y, w, h) = s.window_rect(id).unwrap();
    let (edge, bottom) = (x + w as i32 - 1, y + h as i32 / 2);
    pointer(&mut s, edge, bottom, true);
    let offers = configures(&pointer(&mut s, edge + 20, bottom, true));
    pointer(&mut s, edge + 20, bottom, false);
    let (generation, width, height) = offers[0];
    let mut read = 0;
    s.present_configured(7, id, 2, generation, |pixels| {
        read += pixels.len();
        pixels.fill(0x555555);
    })
    .unwrap();
    assert_eq!(read, (width * height) as usize);
    check_matches(&mut s, "a new size");
    let cell = Rect::new(width as i32 - 8, height as i32 - 16, 8, 16);
    let mut read = 0;
    s.present_damage(7, id, 3, &[cell], |_, pixels| {
        read += pixels.len();
        pixels.fill(0x999999);
    })
    .unwrap();
    assert_eq!(read, 8 * 16, "in reach of the new size");
    check_matches(&mut s, "after a new size");
}

#[test]
fn a_rectangle_under_what_is_over_the_window_leaves_that_on_top() {
    let (width, height) = (400, 300);
    let mut s = Server::new(1280, 800).unwrap();
    let (id, _) = window_under_a_child(&mut s, width, height);
    let content = content_of(&s, id, width, height);
    let frame = s.window_rect(id).unwrap();
    let child = s.stacking()[1];
    let (cx, cy, cw, ch) = s.window_rect(child).unwrap();
    // A popup on the child, reaching out over the window, and the pointer on the window.
    key_press(&mut s);
    let placed = ask_popup(&mut s, 2, child, Rect::new(0, 140, 20, 10), 120, 40);
    let popup = placed[0].packet.window;
    s.present_shared(2, popup, 1, |pixels| pixels.fill(0x336699)).unwrap();
    let (px, py, pw, ph) = s.window_rect(popup).unwrap();
    let past_the_child = (px + pw as i32 - 2, py + ph as i32 - 2);
    assert!(past_the_child.1 >= cy + ch as i32 && content.contains(past_the_child.0, past_the_child.1));
    let tip = (content.x + 2, content.y + 2);
    s.input(Input::Pointer { x: tip.0, y: tip.1, down: false });
    check_matches(&mut s, "before");
    let own_title = pixel(&mut s, frame.0 + 5, frame.1 + 5);
    // All of the window but its last row, so that it isn't read whole.
    let most = Rect::new(0, 0, width, height - 1);
    s.present_damage(1, id, 2, &[most], |_, pixels| pixels.fill(0xc0c0c0)).unwrap();
    check_matches(&mut s, "after");
    assert_eq!(pixel(&mut s, content.x + 30, content.y + 30), 0xc0c0c0, "the frame arrived");
    assert_eq!(pixel(&mut s, content.x, content.y + height as i32 - 1), 0x101010, "and only as far as it said");
    assert_eq!(pixel(&mut s, tip.0, tip.1), 0x101010, "the pointer's tip");
    assert_eq!(pixel(&mut s, cx + cw as i32 + 2, cy + ch as i32 / 2), 0x24282a, "the child's shadow");
    assert_eq!(pixel(&mut s, cx + 10, cy + 40), 0x445566, "the child");
    assert_eq!(pixel(&mut s, past_the_child.0, past_the_child.1), 0x336699, "the popup");
    assert_eq!(pixel(&mut s, frame.0 + 5, frame.1 + 5), own_title, "its own title bar");
    assert_eq!(pixel(&mut s, frame.0 + frame.2 as i32 + 2, frame.1 + frame.3 as i32 / 2), 0x24282a, "its own shadow");
}

#[test]
fn moving_raising_or_uncovering_a_window_shows_all_of_it_after_a_rectangle() {
    let area_of = |s: &mut Server| -> u64 { s.render_damage().1.iter().map(|r| r.w as u64 * r.h as u64).sum() };
    let (width, height) = (300, 200);
    let mut s = Server::new(800, 600).unwrap();
    let a = shared_window(&mut s, 1, width, height);
    let b = shared_window(&mut s, 2, width, height);
    for (client, id) in [(1, a), (2, b)] {
        s.present_shared(client, id, 1, |pixels| pixels.fill(0x202020 * client)).unwrap();
    }
    s.render();
    let cell = [Rect::new(100, 100, 8, 16)];
    s.present_damage(1, a, 2, &cell, |_, pixels| pixels.fill(0xeeeeee)).unwrap();
    assert_eq!(area_of(&mut s), 8 * 16, "under the other or not, only the cell");
    // Dragging takes in where it was and where it is, all of each.
    let (x, y) = on_title(&s, a);
    s.input(Input::Pointer { x, y, down: true });
    s.render();
    s.present_damage(1, a, 3, &cell, |_, pixels| pixels.fill(0xdddddd)).unwrap();
    s.input(Input::Pointer { x: x + 40, y: y + 25, down: true });
    let moved = area_of(&mut s);
    assert!(moved >= (width * height) as u64, "{moved}");
    check_matches(&mut s, "moved, with a rectangle waiting");
    s.input(Input::Pointer { x: x + 40, y: y + 25, down: false });
    // Raising.
    s.present_damage(1, a, 4, &cell, |_, pixels| pixels.fill(0xcccccc)).unwrap();
    s.input(Input::press(Key::Tab, Mods(Mods::ALT)));
    check_matches(&mut s, "raised");
    s.present_damage(2, b, 2, &cell, |_, pixels| pixels.fill(0xbbbbbb)).unwrap();
    s.input(Input::press(Key::Tab, Mods(Mods::ALT)));
    check_matches(&mut s, "raised the other");
    // Uncovering what's under the one on top.
    let top = *s.stacking().last().unwrap();
    let client = if top == a { 1 } else { 2 };
    let under = if top == a { 2 } else { 1 };
    let other = if top == a { b } else { a };
    s.present_damage(under, other, 5, &cell, |_, pixels| pixels.fill(0xaaaaaa)).unwrap();
    s.request(client, Packet::new(5, top, Message::Close));
    check_matches(&mut s, "uncovered");
}

/// A client's windows, on a window server told what changed and on one that gets whole frames.
struct Twins {
    told: Server,
    whole: Server,
    /// Client, window and surface, with the surface's width.
    windows: Vec<(u32, u32, u32, Vec<u32>)>,
    /// Offers yet to be taken up: client, window, generation, size.
    offers: Vec<(u32, u32, u32, u32, u32)>,
    next_client: u32,
}
impl Twins {
    fn new(width: u32, height: u32) -> Self {
        Self {
            told: Server::new(width, height).unwrap(),
            whole: Server::new(width, height).unwrap(),
            windows: Vec::new(),
            offers: Vec::new(),
            next_client: 1,
        }
    }
    /// Does this to both, which must say the same, and keeps up with what they said. Returns that.
    fn both(&mut self, mut act: impl FnMut(&mut Server) -> Vec<Delivery>) -> Vec<Delivery> {
        let out = act(&mut self.told);
        let same = act(&mut self.whole);
        let said = |out: &[Delivery]| {
            out.iter()
                .map(|d| (d.client, d.packet.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(said(&out), said(&same));
        for d in &out {
            match d.packet.message {
                Message::Closed => self.windows.retain(|w| w.1 != d.packet.window),
                Message::Configure { generation, width, height } => {
                    self.offers.push((d.client, d.packet.window, generation, width, height));
                }
                _ => {}
            }
        }
        out
    }
    fn open(&mut self, width: u32, height: u32, parent: Option<(u32, u32, bool)>) -> u32 {
        let client = self.next_client;
        self.next_client += 1;
        if let Some((owner, id, modal)) = parent {
            assert!(self.told.open_child(owner, id, client, modal, true));
            assert!(self.whole.open_child(owner, id, client, modal, true));
        }
        let create = Message::CreateShared { width, height, title: "Twin".into() };
        let out = self.both(|s| s.request(client, Packet::new(1, 0, create.clone())));
        let created = out.iter().find(|d| matches!(d.packet.message, Message::CreatedShared { .. })).unwrap();
        let Message::CreatedShared { width, height } = created.packet.message else {
            unreachable!()
        };
        self.add(client, created.packet.window, width, height);
        created.packet.window
    }
    fn add(&mut self, client: u32, id: u32, width: u32, height: u32) {
        let surface = vec![0; width as usize * height as usize];
        self.windows.push((client, id, width, surface));
    }
    /// Shows a frame that differs from the last in these rectangles, as a client that says so truthfully.
    fn present(&mut self, index: usize, damage: &[Rect], color: u32) {
        let (client, id, width, surface) = &mut self.windows[index];
        let bounds = Rect::new(0, 0, *width, (surface.len() / *width as usize) as u32);
        for rect in damage {
            let rect = rect.intersect(bounds);
            if rect.w == 0 || rect.h == 0 {
                continue;
            }
            for y in rect.y..rect.y + rect.h as i32 {
                let start = y as usize * *width as usize + rect.x as usize;
                surface[start..start + rect.w as usize].fill(color);
            }
        }
        let surface = &*surface;
        let told = self.told.present_damage(*client, *id, 1, damage, |at, pixels| {
            pixels.copy_from_slice(&surface[at..at + pixels.len()]);
        });
        let whole = self.whole.present_shared(*client, *id, 1, |pixels| pixels.copy_from_slice(surface));
        assert_eq!(told.unwrap().packet, whole.unwrap().packet);
    }
    /// Takes up the sizes offered, each with a frame all over it.
    fn take_offers(&mut self, color: u32) {
        for (client, id, generation, width, height) in core::mem::take(&mut self.offers) {
            let Some(index) = self.windows.iter().position(|w| w.1 == id) else {
                continue;
            };
            self.windows[index] = (client, id, width, vec![color; width as usize * height as usize]);
            let surface = self.windows[index].3.clone();
            self.both(|s| {
                s.present_configured(client, id, 1, generation, |pixels| {
                    pixels.copy_from_slice(&surface)
                })
                .unwrap()
            });
        }
    }
    fn compare(&mut self, what: &str) {
        let (width, _) = self.told.dimensions();
        let told = self.told.render().pixels().to_vec();
        let whole = self.whole.render().pixels();
        if let Some(at) = told.iter().zip(whole).position(|(a, b)| a != b) {
            panic!("{what}: at {},{} {:06x} against {:06x}", at as u32 % width, at as u32 / width, told[at], whole[at]);
        }
        check_matches(&mut self.told, what);
        check_matches(&mut self.whole, what);
    }
}

fn run_twins(seed: u64, rounds: u32) {
    let mut state = seed;
    let mut next = move |limit: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % limit
    };
    let (screen_w, screen_h) = (640, 480);
    let mut t = Twins::new(screen_w, screen_h);
    let mut down = false;
    for round in 0..rounds {
        let what = next(16);
        match what {
            0 if t.windows.len() < 5 => {
                let (w, h) = (120 + next(200) as u32, 80 + next(150) as u32);
                let parent = (next(3) == 0 && !t.windows.is_empty()).then(|| {
                    let parent = &t.windows[next(t.windows.len() as u64) as usize];
                    (parent.0, parent.1, next(3) == 0)
                });
                let id = t.open(w, h, parent);
                if next(2) == 0 {
                    let client = t.next_client - 1;
                    let resizable = Message::SetResizable { min_width: 120, min_height: 80 };
                    t.both(|s| s.request(client, Packet::new(2, id, resizable.clone())));
                }
            }
            1 if !t.windows.is_empty() => {
                let (client, id, ..) = t.windows[next(t.windows.len() as u64) as usize];
                t.both(|s| s.request(client, Packet::new(2, id, Message::Close)));
            }
            // A popup on what has focus, which the user has just pressed.
            2 if !t.windows.is_empty() => {
                let (client, id, ..) = t.windows[next(t.windows.len() as u64) as usize];
                let Some((x, y, ..)) = t.told.window_rect(id) else {
                    continue;
                };
                let spot = (x + 10, y + 34);
                t.both(|s| press(s, spot));
                let (w, h) = (20 + next(120) as u32, 20 + next(120) as u32);
                let anchor = Rect::new(next(100) as i32, next(60) as i32, 10, 10);
                let out = t.both(|s| ask_popup(s, client, id, anchor, w, h));
                for d in out {
                    if let Message::PopupPlaced { width, height, .. } = d.packet.message {
                        t.add(client, d.packet.window, width, height);
                    }
                }
            }
            // Dragging a window by its title.
            3 if !t.windows.is_empty() => {
                let (_, id, ..) = t.windows[next(t.windows.len() as u64) as usize];
                let Some((x, y, ..)) = t.told.window_rect(id) else {
                    continue;
                };
                let (dx, dy) = (next(300) as i32 - 150, next(200) as i32 - 100);
                t.both(|s| {
                    s.input(Input::Pointer {
                        x: x + 40,
                        y: y + 8,
                        down: true,
                    })
                });
                t.both(|s| {
                    s.input(Input::Pointer {
                        x: x + 40 + dx,
                        y: y + 8 + dy,
                        down: true,
                    })
                });
                t.both(|s| {
                    s.input(Input::Pointer {
                        x: x + 40 + dx,
                        y: y + 8 + dy,
                        down: false,
                    })
                });
                down = false;
            }
            // Dragging its right edge, if it lets that.
            4 if !t.windows.is_empty() => {
                let (_, id, ..) = t.windows[next(t.windows.len() as u64) as usize];
                let Some((x, y, w, h)) = t.told.window_rect(id) else {
                    continue;
                };
                let (edge, middle) = (x + w as i32 - 1, y + h as i32 / 2);
                let by = next(60) as i32 - 30;
                t.both(|s| {
                    s.input(Input::Pointer {
                        x: edge,
                        y: middle,
                        down: true,
                    })
                });
                t.both(|s| {
                    s.input(Input::Pointer {
                        x: edge + by,
                        y: middle,
                        down: true,
                    })
                });
                t.both(|s| {
                    s.input(Input::Pointer {
                        x: edge + by,
                        y: middle,
                        down: false,
                    })
                });
                down = false;
            }
            5 => {
                t.both(|s| s.input(Input::press(Key::Tab, Mods(Mods::ALT))));
            }
            6 | 7 => {
                down = !down;
                let (x, y) = (next(640) as i32, next(480) as i32);
                t.both(|s| s.input(Input::Pointer { x, y, down }));
            }
            8 => {
                let (x, y) = (next(700) as i32 - 30, next(540) as i32 - 30);
                t.both(|s| s.input(Input::Pointer { x, y, down }));
            }
            // Mostly frames, of what a client says changed.
            _ if !t.windows.is_empty() => {
                let index = next(t.windows.len() as u64) as usize;
                let (_, _, width, surface) = &t.windows[index];
                let (width, height) = (*width as u64, surface.len() as u64 / *width as u64);
                let count = next(MAX_PRESENT_DAMAGE as u64 + 2);
                let damage: Vec<Rect> = (0..count)
                    .map(|_| match next(8) {
                        // Past the edges, as a control half out of its window is, and empty.
                        0 => Rect::new(next(width) as i32 - 10, next(height) as i32 - 10, next(40) as u32, next(40) as u32),
                        1 => Rect::new(next(width) as i32, next(height) as i32, next(width) as u32 + 1, 0),
                        // Whole rows, and large ones.
                        2 => Rect::new(0, next(height) as i32, width as u32, 1 + next(20) as u32),
                        3 => Rect::new(next(width / 2) as i32, next(height / 2) as i32, width as u32 / 2, height as u32 / 2),
                        // Mostly cells.
                        _ => Rect::new(next(width) as i32, next(height) as i32, 8, 16),
                    })
                    .collect();
                let color = next(0xff_ffff_ffff) as u32;
                t.present(index, &damage, color);
            }
            _ => {}
        }
        if !t.offers.is_empty() && next(2) == 0 {
            let color = next(0xffffff) as u32;
            t.take_offers(color);
        }
        // Comparing only sometimes lets damage from several frames and moves accumulate.
        if next(3) == 0 {
            t.compare(&format!("seed {seed:x} round {round} after {what}"));
        }
    }
    t.take_offers(0x123456);
    t.compare("the end");
}

#[test]
fn an_honest_clients_rectangles_show_exactly_what_whole_frames_show() {
    for seed in [0x2545F4914F6CDD1D, 0x9E3779B97F4A7C15, 0xD1B54A32D192ED03] {
        run_twins(seed, 700);
    }
}

/// A window of a client that reads `SecondaryRelease` if `reads`, with the pointer 20 right and 40 down in its frame.
fn window_under_pointer(s: &mut Server, client: u32, reads: bool) -> u32 {
    if reads {
        let features = UNDERSTANDS_SECONDARY;
        assert!(s.request(client, Packet::new(1, 0, Message::Understands { features })).is_empty());
    }
    let id = shared_window(s, client, 300, 200);
    let (x, y, ..) = s.window_rect(id).unwrap();
    s.input(Input::Pointer { x: x + 20, y: y + 40, down: false });
    id
}
const HOLD: Input = Input::SecondaryPress { x: SECONDARY_HELD, y: 0 };
const LET_GO: Input = Input::SecondaryRelease { x: 0, y: 0 };
fn inputs(out: &[Delivery], window: u32) -> Vec<Input> {
    out.iter()
        .filter(|d| d.packet.window == window)
        .filter_map(|d| match d.packet.message {
            Message::Input(input) => Some(input),
            _ => None,
        })
        .collect()
}

#[test]
fn the_other_button_is_held_until_it_is_let_go_wherever_that_is() {
    let mut s = Server::new(1280, 800).unwrap();
    let id = window_under_pointer(&mut s, 7, true);
    let [Input::SecondaryPress { x, y }] = inputs(&s.input(HOLD), id)[..] else { panic!("one press") };
    // Its window hears the moves and the release, though the pointer has left it, over the taskbar too.
    for (to, at) in [((1200, 700), None), ((1200, 799), None), ((1200, 700), Some(LET_GO))] {
        let moved = inputs(&s.input(Input::Pointer { x: to.0, y: to.1, down: false }), id);
        assert!(matches!(moved[..], [Input::Pointer { down: false, .. }]), "{to:?}: {moved:?}");
        if let Some(release) = at {
            let out = inputs(&s.input(release), id);
            assert!(matches!(out[..], [Input::SecondaryRelease { x: rx, y: ry }] if rx > x && ry > y), "{out:?}");
        }
    }
    // Nothing is held any more.
    assert!(s.input(Input::Pointer { x: 1190, y: 690, down: false }).is_empty());
    assert!(s.input(LET_GO).is_empty());
}

#[test]
fn the_other_button_is_a_click_where_either_end_knows_no_release() {
    // A driver that doesn't say when it's let go: the window hears that at once.
    let mut s = Server::new(1280, 800).unwrap();
    let id = window_under_pointer(&mut s, 7, true);
    let out = inputs(&s.input(Input::SecondaryPress { x: 0, y: 0 }), id);
    assert!(matches!(out[..], [Input::SecondaryPress { .. }, Input::SecondaryRelease { .. }]), "{out:?}");
    assert!(s.input(LET_GO).is_empty());
    // A client that doesn't read the release hears the press alone, and its window doesn't keep the pointer.
    let mut s = Server::new(1280, 800).unwrap();
    let id = window_under_pointer(&mut s, 7, false);
    assert!(matches!(inputs(&s.input(HOLD), id)[..], [Input::SecondaryPress { .. }]));
    assert!(s.input(Input::Pointer { x: 1200, y: 700, down: false }).is_empty());
    assert!(s.input(LET_GO).is_empty());
}

#[test]
fn a_held_other_button_ends_with_its_window_and_outlives_the_lock_screen() {
    let mut s = Server::new(1280, 800).unwrap();
    let id = window_under_pointer(&mut s, 7, true);
    s.input(HOLD);
    s.lock();
    assert!(matches!(inputs(&s.input(LET_GO), id)[..], [Input::SecondaryRelease { .. }]));
    let mut s = Server::new(1280, 800).unwrap();
    let id = window_under_pointer(&mut s, 7, true);
    s.input(HOLD);
    s.request(7, Packet::new(2, id, Message::Close));
    assert!(s.input(LET_GO).is_empty());
    // A second press without a release between, as one lost on the way leaves: the first is let go.
    let id = window_under_pointer(&mut s, 7, true);
    s.input(HOLD);
    let out = inputs(&s.input(HOLD), id);
    assert!(matches!(out[..], [Input::SecondaryRelease { .. }, Input::SecondaryPress { .. }]), "{out:?}");
}

#[test]
fn a_hidden_pointer_is_hidden_over_the_content_alone() {
    let hidden = CURSOR_SHAPES - 1;
    let mut s = Server::new(1280, 800).unwrap();
    let id = window_under_pointer(&mut s, 7, false);
    let (x, y, w, h) = s.window_rect(id).unwrap();
    let at = |s: &mut Server, x, y, down| {
        s.input(Input::Pointer { x, y, down });
        s.cursor_state().0
    };
    assert_eq!(s.cursor_state().0, 0);
    s.render();
    assert!(s.request(7, Packet::new(2, id, Message::SetCursor(Cursor::Hidden))).is_empty());
    assert_eq!(s.cursor_state().0, hidden);
    // What the arrow covered is drawn again without it.
    let mut bare = Canvas::new(1280, 800).unwrap();
    s.paint_reference(&mut bare);
    assert_eq!(s.render().pixels(), bare.pixels());
    // The title bar, the edge and the desktop have their own, and so does a drag that has left the content.
    assert_eq!(at(&mut s, x + 20, y + 8, false), 0);
    assert_ne!(at(&mut s, x + w as i32 + 60, y + h as i32 + 60, false), hidden);
    assert_eq!(at(&mut s, x + 20, y + 40, true), hidden);
    assert_eq!(at(&mut s, x + w as i32 + 60, y + h as i32 + 60, true), 0);
    assert_eq!(at(&mut s, x + 20, y + 40, false), hidden);
    s.request(7, Packet::new(3, id, Message::SetCursor(Cursor::Arrow)));
    assert_eq!(s.cursor_state().0, 0);
    // A display that draws it gets a clear image.
    let mut image = vec![1; 64 * 64];
    cursor_image(hidden, 64, &mut image);
    assert!(image.iter().all(|pixel| *pixel == 0));
}

#[test]
fn an_empty_app_name_is_never_registered_and_closes_or_activates_nothing() {
    let mut s = Server::new(320, 240).unwrap();
    create(&mut s, 1, 120, 80);
    s.name_app(1, "notepad");
    assert!(s.activate_app("notepad").is_some());
    // An invalid-UTF-8 launcher sync request decodes to the empty name in an older server.
    s.name_app(2, "");
    assert!(s.close_app("").is_none());
    assert!(s.activate_app("").is_none());
    assert!(s.close_app("notepad").is_some());
}
