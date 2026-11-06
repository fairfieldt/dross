use oscar_desktop::{
    canvas::{Canvas, Rect},
    protocol::*,
    server::{Client, Delivery, Server},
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
    for code in [0x110100u32, 0x110119, 0x11fffe, 0x110000 + 0x1c] {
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
            bytes[4] = 1;
            bytes[5] = 0;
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
    // One that wouldn't fit at all is made to, as other windows aren't.
    let huge = s.request(4, Packet::new(1, 0, Message::Create { width: 3000, height: 2000, title: "Big".into() }));
    assert_eq!(huge[0].packet.message, Message::Error(Fault::Geometry));
    assert!(s.open_child(1, page, 5, true, true));
    let fitted = s.request(5, Packet::new(1, 0, Message::CreateShared { width: 3000, height: 2000, title: "Big".into() }));
    assert_eq!(fitted[0].packet.message, Message::CreatedShared { width: 1914, height: 1053 });
    assert_eq!(s.window_rect(fitted[0].packet.window).unwrap(), (0, 0, 1920, 1080));
    // Too small is still too small.
    assert!(s.open_child(1, page, 6, true, true));
    let small = s.request(6, Packet::new(1, 0, Message::Create { width: 40, height: 40, title: "Small".into() }));
    assert_eq!(small[0].packet.message, Message::Error(Fault::Geometry));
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
    assert!(!server.render().pixels().contains(&0x123456));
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
    assert!(server.render().pixels().contains(&0x123456));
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
    // The pixel past the old right edge is the new frame, without the alpha it was given.
    assert_eq!(s.render().pixels()[(100 * 1280 + 78 + 3 + 450) as usize], 0x222222);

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

    // Nor can a client make its own window bigger, or ask for an impossible minimum.
    let mut s = Server::new(1280, 800).unwrap();
    let id = shared_window(&mut s, 7, 400, 300);
    for (min_width, min_height) in [(100, 150), (200, 50), (500, 150), (200, 400)] {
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
        assert_eq!(replies[0].packet.message, Message::Error(Fault::Geometry));
    }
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
    assert_eq!(configures(&moved), [(2, 1280 - 78 - 6, 800 - 42 - 24 - 3)]);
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
    use oscar_desktop::hid::{parse_mouse, MouseReport};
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
    heard.iter().filter_map(|m| if let Message::Text(text) = m { Some(text.as_str()) } else { None }).collect()
}

#[test]
fn a_seat_key_becomes_key_and_text_for_the_focused_window() {
    let mut s = Server::new(800, 600).unwrap();
    create(&mut s, 1, 200, 100);
    let heard = typed_on(&mut s, 0x04, 0x02);
    assert_eq!(heard, [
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
    ]);
    let repeat = s.input(Input::SeatKey { usage: 0x04, state: KeyState::Repeat, modifiers: 0 });
    assert!(matches!(repeat[0].packet.message, Message::Input(Input::Key { state: KeyState::Repeat, .. })));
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
        s.input(Input::SeatKey { usage, state: KeyState::Press, modifiers: 0 }).into_iter().map(|d| d.packet.message).collect()
    };
    let release = |s: &mut Server, usage| s.input(Input::SeatKey { usage, state: KeyState::Release, modifiers: 0 });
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
