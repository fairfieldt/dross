use oscar_desktop::{canvas::Canvas, protocol::*, server::Server};
fn create(s: &mut Server, client: u32, title: &str) -> u32 {
    s.request(
        client,
        Packet::new(
            1,
            0,
            Message::Create {
                width: 160,
                height: 100,
                title: title.into(),
            },
        ),
    )
    .iter()
    .find(|d| matches!(d.packet.message, Message::Created { .. }))
    .unwrap()
    .packet
    .window
}
fn key(s: &mut Server, logical: Key, mods: u8) {
    s.input(Input::press(logical, Mods(mods)));
}
fn release(s: &mut Server) {
    s.input(Input::KeyboardState {
        modifiers: 0,
        keys: [0; 6],
    });
}
fn consistent(s: &mut Server) {
    let (w, h) = s.dimensions();
    let mut expected = Canvas::new(w, h).unwrap();
    s.paint_reference(&mut expected);
    assert_eq!(s.render().pixels(), expected.pixels());
}
#[test]
fn launcher_shutdown_requests_close_without_removing_windows_and_covers_late_creation() {
    let mut s = Server::new(640, 480).unwrap();
    s.name_app(1, "renderer");
    s.name_app(3, "starting-renderer");
    let renderer = create(&mut s, 1, "Renderer");
    let other = create(&mut s, 2, "Session client");
    let out = s.request_close_apps();
    assert_eq!(out.len(), 1);
    assert_eq!((out[0].client, out[0].packet.window), (1, renderer));
    assert_eq!(out[0].packet.message, Message::CloseRequested);
    assert_eq!(s.stacking().len(), 2);
    assert!(s.window_rect(other).is_some());
    let out = s.request(3, Packet::new(1, 0, Message::CreateShared {
        width: 160, height: 100, title: "Late renderer".into(),
    }));
    assert!(matches!(out[0].packet.message, Message::CreatedShared { .. }));
    assert!(out.iter().any(|d| d.client == 3 && d.packet.window == out[0].packet.window
        && d.packet.message == Message::CloseRequested));
    assert_eq!(s.stacking().len(), 3);
    // A launcher started again (a shipped build replacing a stopped one) starts apps that stay open.
    s.resume_apps();
    s.name_app(4, "next-run-app");
    let out = s.request(4, Packet::new(1, 0, Message::Create { width: 160, height: 100, title: "Next".into() }));
    assert!(matches!(out[0].packet.message, Message::Created { .. }));
    assert!(!out.iter().any(|d| d.client == 4 && d.packet.message == Message::CloseRequested));
}
#[test]
fn meta_tab_previews_cycles_backwards_and_commits_on_release() {
    let mut s = Server::new(640, 480).unwrap();
    let a = create(&mut s, 1, "One");
    let b = create(&mut s, 2, "Two");
    let c = create(&mut s, 3, "Three");
    key(&mut s, Key::Tab, Mods::SUPER);
    assert_eq!(s.focused(), Some(c));
    consistent(&mut s);
    release(&mut s);
    assert_eq!(s.focused(), Some(b));
    consistent(&mut s);
    key(&mut s, Key::Tab, Mods::SUPER);
    key(&mut s, Key::Tab, Mods::SUPER);
    assert_eq!(s.focused(), Some(b));
    release(&mut s);
    assert_eq!(s.focused(), Some(a));
    key(&mut s, Key::Tab, Mods::SUPER | Mods::SHIFT);
    release(&mut s);
    assert_eq!(s.focused(), Some(c));
    key(&mut s, Key::Tab, Mods::SUPER);
    key(&mut s, Key::Escape, Mods::SUPER);
    release(&mut s);
    assert_eq!(s.focused(), Some(c));
    consistent(&mut s);
}
#[test]
fn closed_apps_leave_the_switcher_and_taskbar_and_empty_switching_is_safe() {
    let mut s = Server::new(640, 480).unwrap();
    key(&mut s, Key::Tab, Mods::SUPER);
    release(&mut s);
    create(&mut s, 1, "One");
    let b = create(&mut s, 2, "Two");
    create(&mut s, 3, "Three");
    key(&mut s, Key::Tab, Mods::SUPER);
    s.disconnect(2);
    consistent(&mut s);
    release(&mut s);
    assert_ne!(s.focused(), Some(b));
    s.disconnect(1);
    s.disconnect(3);
    consistent(&mut s);
    key(&mut s, Key::Tab, Mods::SUPER);
    release(&mut s);
    assert_eq!(s.focused(), None);
}
#[test]
fn buttons_activate_apps_and_route_to_modal_children() {
    let mut s = Server::new(640, 480).unwrap();
    let a = create(&mut s, 1, "One");
    create(&mut s, 2, "Two");
    assert!(s.open_child(1, a, 3, true, true));
    let child = create(&mut s, 3, "Dialog");
    let last = create(&mut s, 4, "Other");
    s.input(Input::Pointer {
        x: 70,
        y: 460,
        down: true,
    });
    assert_eq!(s.focused(), Some(child));
    s.input(Input::Pointer {
        x: 70,
        y: 460,
        down: false,
    });
    consistent(&mut s);
    // A click on the last app's button changes actual keyboard focus.
    s.input(Input::Pointer {
        x: 400,
        y: 460,
        down: true,
    });
    assert_eq!(s.focused(), Some(last));
    consistent(&mut s);
}
#[test]
fn clock_title_changes_and_many_apps_repaint_without_stale_pixels() {
    let mut s = Server::new(640, 480).unwrap();
    let a = create(&mut s, 1, "One");
    s.render();
    s.set_wall_time(Some(23 * 3600 + 59 * 60));
    consistent(&mut s);
    s.set_wall_time(Some(24 * 3600));
    consistent(&mut s);
    s.request(1, Packet::new(2, a, Message::SetTitle("Renamed".into())));
    consistent(&mut s);
    for client in 2..=16 {
        create(&mut s, client, "App");
    }
    key(&mut s, Key::Tab, Mods::SUPER);
    consistent(&mut s);
    release(&mut s);
    consistent(&mut s);
}
#[test]
fn full_size_shared_window_respects_taskbar_and_mobile_keeps_its_navigation() {
    let mut s = Server::new(640, 480).unwrap();
    assert_eq!(s.work_size(), (634, 421));
    let out = s.request(
        1,
        Packet::new(
            1,
            0,
            Message::CreateShared {
                width: 640,
                height: 480,
                title: "Full".into(),
            },
        ),
    );
    assert!(out.iter().any(|d| matches!(
        d.packet.message,
        Message::CreatedShared {
            width: 634,
            height: 421,
            ..
        }
    )));
    consistent(&mut s);
    let mut mobile = Server::new(360, 780).unwrap();
    mobile.set_input_service(99, true);
    assert_eq!(mobile.work_size(), (354, 673));
}

#[test]
fn switcher_click_activates_the_entry_without_clicking_through() {
    let mut s = Server::new(640, 480).unwrap();
    let a = create(&mut s, 1, "One");
    create(&mut s, 2, "Two");
    key(&mut s, Key::Tab, Mods::SUPER);
    // Two entries in MRU order, centered: the second belongs to One.
    let out = s.input(Input::Pointer {
        x: 350,
        y: 220,
        down: true,
    });
    assert_eq!(s.focused(), Some(a));
    assert!(
        !out.iter()
            .any(|d| matches!(d.packet.message, Message::Input(Input::Pointer { .. })))
    );
    release(&mut s);
    consistent(&mut s);
}

#[test]
fn right_meta_release_uses_the_trusted_seat_modifiers() {
    let mut s = Server::new(640, 480).unwrap();
    let a = create(&mut s, 1, "One");
    let b = create(&mut s, 2, "Two");
    s.input(Input::SeatKey {
        usage: 0x2b,
        state: KeyState::Press,
        modifiers: 0x80,
    });
    s.input(Input::SeatKey {
        usage: 0x2b,
        state: KeyState::Release,
        modifiers: 0x80,
    });
    assert_eq!(s.focused(), Some(b));
    s.input(Input::SeatKey {
        usage: 0xe7,
        state: KeyState::Release,
        modifiers: 0,
    });
    assert_eq!(s.focused(), Some(a));
}

#[test]
fn activation_restores_the_apps_modeless_child() {
    let mut s = Server::new(640, 480).unwrap();
    let parent = create(&mut s, 1, "App");
    assert!(s.open_child(1, parent, 2, false, true));
    let child = create(&mut s, 2, "Dialog");
    create(&mut s, 3, "Other");
    key(&mut s, Key::Tab, Mods::SUPER);
    release(&mut s);
    assert_eq!(s.focused(), Some(child));
    consistent(&mut s);
}

#[test]
fn closing_one_top_level_window_keeps_its_app_in_the_switcher() {
    let mut s = Server::new(640, 480).unwrap();
    let first = create(&mut s, 1, "First");
    let second = create(&mut s, 1, "Second");
    create(&mut s, 2, "Other");
    key(&mut s, Key::Tab, Mods::SUPER);
    s.request(1, Packet::new(2, second, Message::Close));
    release(&mut s);
    assert_eq!(s.focused(), Some(first));
    consistent(&mut s);
}

#[test]
fn physical_meta_tab_also_previews_on_a_scaled_mobile_seat() {
    let mut s = Server::new(360, 780).unwrap();
    s.set_input_service(99, true);
    let a = create(&mut s, 1, "One");
    let b = create(&mut s, 2, "Two");
    let before = s.render().pixels().to_vec();
    key(&mut s, Key::Tab, Mods::SUPER);
    assert_eq!(s.focused(), Some(b));
    assert_ne!(s.render().pixels(), before);
    consistent(&mut s);
    release(&mut s);
    assert_eq!(s.focused(), Some(a));
    consistent(&mut s);
}

#[test]
fn switching_from_the_desktop_starts_with_the_most_recent_app() {
    let mut s = Server::new(640, 480).unwrap();
    create(&mut s, 1, "One");
    let b = create(&mut s, 2, "Two");
    s.input(Input::Pointer {
        x: 630,
        y: 420,
        down: true,
    });
    s.input(Input::Pointer {
        x: 630,
        y: 420,
        down: false,
    });
    assert_eq!(s.focused(), None);
    key(&mut s, Key::Tab, Mods::SUPER);
    release(&mut s);
    assert_eq!(s.focused(), Some(b));
}

#[test]
fn releasing_meta_before_tab_does_not_send_repeats_to_the_new_app() {
    let mut s = Server::new(640, 480).unwrap();
    create(&mut s, 1, "One");
    create(&mut s, 2, "Two");
    s.input(Input::SeatKey {
        usage: 0x2b,
        state: KeyState::Press,
        modifiers: 8,
    });
    s.input(Input::SeatKey {
        usage: 0xe3,
        state: KeyState::Release,
        modifiers: 0,
    });
    let out = s.input(Input::SeatKey {
        usage: 0x2b,
        state: KeyState::Repeat,
        modifiers: 0,
    });
    assert!(
        !out.iter()
            .any(|d| matches!(d.packet.message, Message::Input(Input::Key { .. })))
    );
    s.input(Input::SeatKey {
        usage: 0x2b,
        state: KeyState::Release,
        modifiers: 0,
    });
    let out = s.input(Input::SeatKey {
        usage: 0x2b,
        state: KeyState::Press,
        modifiers: 0,
    });
    assert!(
        out.iter()
            .any(|d| matches!(d.packet.message, Message::Input(Input::Key { .. })))
    );
}

#[test]
fn every_switcher_entry_shows_its_name() {
    use oscar_desktop::canvas::{Painter, Rect};
    #[derive(Default)]
    struct Names(Vec<String>);
    impl Painter for Names {
        fn bounds(&self) -> Rect {
            Rect::new(0, 0, 640, 480)
        }
        fn fill(&mut self, _: Rect, _: u32) {}
        fn blit(&mut self, _: &Canvas, _: i32, _: i32) {}
        fn text(&mut self, _: i32, y: i32, text: &str, _: u32, _: Rect) {
            if (200..280).contains(&y) && text.starts_with("App") {
                self.0.push(text.into());
            }
        }
        fn mask(&mut self, _: i32, _: i32, _: u32, _: u32, _: &[u8], _: u32, _: Rect) {}
    }
    let mut s = Server::new(640, 480).unwrap();
    for (client, name) in [(1, "App One"), (2, "App Two"), (3, "App Three")] {
        create(&mut s, client, name);
    }
    key(&mut s, Key::Tab, Mods::SUPER);
    let mut names = Names::default();
    s.paint(&mut names).unwrap();
    assert_eq!(names.0.len(), 3);
    for name in ["App One", "App Two", "App Three"] {
        assert!(names.0.iter().any(|n| n == name));
    }
}
fn tray_icon(color: u32) -> Canvas {
    let mut icon = Canvas::new(16, 16).unwrap();
    icon.pixels_mut().fill(color);
    icon
}
fn at(s: &mut Server, x: usize, y: usize) -> u32 {
    // The pointer is drawn into the scene, so it moves out of the way first.
    s.input(Input::Pointer { x: 320, y: 8, down: false });
    s.render().pixels()[y * 640 + x]
}
fn press(s: &mut Server, x: i32, y: i32) {
    s.input(Input::Pointer { x, y, down: true });
    s.input(Input::Pointer { x, y, down: false });
}
#[test]
fn tray_icons_sit_in_order_report_presses_and_leave_without_stale_pixels() {
    let mut s = Server::new(640, 480).unwrap();
    create(&mut s, 1, "One");
    s.render();
    // No icon, no press: the empty tray is inert.
    press(&mut s, 14, 464);
    assert_eq!(s.take_tray_press(), None);
    s.set_tray_icon(7, Some(tray_icon(0x00ff00))).unwrap();
    s.set_tray_icon(2, Some(tray_icon(0xff0000))).unwrap();
    consistent(&mut s);
    assert_eq!(at(&mut s, 14, 464), 0xff0000, "lower numbers come first");
    assert_eq!(at(&mut s, 36, 464), 0x00ff00);
    press(&mut s, 36, 464);
    press(&mut s, 14, 464);
    assert_eq!(s.take_tray_press(), Some(7));
    assert_eq!(s.take_tray_press(), Some(2));
    assert_eq!(s.take_tray_press(), None);
    // Replacing an icon keeps its place; removing one closes the gap.
    s.set_tray_icon(2, Some(tray_icon(0x0000ff))).unwrap();
    consistent(&mut s);
    assert_eq!(at(&mut s, 14, 464), 0x0000ff);
    s.set_tray_icon(2, None).unwrap();
    consistent(&mut s);
    assert_eq!(at(&mut s, 14, 464), 0x00ff00);
    assert!(s.set_tray_icon(3, Some(Canvas::new(8, 8).unwrap())).is_err());
    for id in 10..17 {
        s.set_tray_icon(id, Some(tray_icon(0))).unwrap();
    }
    assert!(s.set_tray_icon(99, Some(tray_icon(0))).is_err(), "bounded");
    consistent(&mut s);
    s.clear_tray();
    consistent(&mut s);
    press(&mut s, 14, 464);
    assert_eq!(s.take_tray_press(), None);
}
#[test]
fn tray_panels_open_above_the_tray_without_a_taskbar_button() {
    let mut s = Server::new(640, 480).unwrap();
    let app = create(&mut s, 1, "One");
    s.set_tray_icon(1, Some(tray_icon(0xff0000))).unwrap();
    s.set_tray_client(2);
    let panel = create(&mut s, 2, "Panel");
    let (x, y, _, h) = s.window_rect(panel).unwrap();
    assert_eq!((x, y + h as i32), (4, 480 - 32 - 4));
    consistent(&mut s);
    // The first taskbar button is still the app's: a press there leaves the panel.
    press(&mut s, 60, 464);
    assert_eq!(s.focused(), Some(app));
    // The app switcher offers only the app.
    key(&mut s, Key::Tab, Mods::SUPER);
    release(&mut s);
    assert_eq!(s.focused(), Some(app));
    s.disconnect(2);
    consistent(&mut s);
    // The number means nothing once that program is gone.
    let later = create(&mut s, 2, "Later");
    assert_ne!(s.window_rect(later).unwrap().0, 4);
}

#[test]
fn the_clock_shows_local_time_with_summer_time() {
    let mut s = Server::new(640, 480).unwrap();
    let clock = |s: &mut Server| {
        let mut canvas = Canvas::new(640, 480).unwrap();
        s.paint_reference(&mut canvas);
        canvas.pixels()[(480 - 27) * 640 + 572..(480 - 3) * 640].to_vec()
    };
    // 2026-11-13 01:59 UTC, the moment a run on hallow showed 01:59 at 17:59 in California.
    let moment = 1_794_535_140;
    s.set_wall_time(Some(moment));
    let utc = clock(&mut s);
    assert!(s.set_time_zone("America/Los_Angeles"));
    let pacific = clock(&mut s);
    assert_ne!(utc, pacific);
    consistent(&mut s);
    // 17:59 Pacific standard time is the same reading as 17:59 UTC.
    let mut other = Server::new(640, 480).unwrap();
    other.set_wall_time(Some(moment - 8 * 3600));
    assert_eq!(clock(&mut other), pacific);
    // In July the same zone is seven hours behind.
    let july = 1_782_907_140; // 2026-07-01 11:59 UTC
    s.set_wall_time(Some(july));
    other.set_wall_time(Some(july - 7 * 3600));
    assert_eq!(clock(&mut s), clock(&mut other));
    // A name that isn't a zone changes nothing; a new zone applies at once, without waiting for the next minute.
    assert!(!s.set_time_zone("Mars/Olympus"));
    assert_eq!(clock(&mut s), clock(&mut other));
    assert!(s.set_time_zone("Asia/Kolkata"));
    other.set_wall_time(Some(july + 5 * 3600 + 1800));
    assert_eq!(clock(&mut s), clock(&mut other));
    consistent(&mut s);
    // No wall clock, no time, whatever the zone.
    s.set_wall_time(None);
    other.set_wall_time(None);
    assert_eq!(clock(&mut s), clock(&mut other));
}

#[test]
fn a_press_on_the_clock_is_reported_only_when_asked_and_its_panel_opens_under_it() {
    use oscar_desktop::server::CLOCK_PRESS;
    let mut s = Server::new(640, 480).unwrap();
    press(&mut s, 600, 464);
    assert_eq!(s.take_tray_press(), None, "nothing listens");
    s.set_clock_pressable(true);
    press(&mut s, 600, 464);
    assert_eq!(s.take_tray_press(), Some(CLOCK_PRESS));
    s.set_tray_client(2);
    let panel = create(&mut s, 2, "Panel");
    let (x, y, w, h) = s.window_rect(panel).unwrap();
    assert_eq!((x + w as i32, y + h as i32), (640 - 4, 480 - 32 - 4), "against the right edge, above the taskbar");
    // A press on an icon at the left moves the next panel back there.
    s.set_tray_icon(1, Some(tray_icon(0xff0000))).unwrap();
    press(&mut s, 14, 464);
    assert_eq!(s.take_tray_press(), Some(1));
    s.set_tray_client(3);
    let panel = create(&mut s, 3, "Panel");
    assert_eq!(s.window_rect(panel).unwrap().0, 4);
    s.set_clock_pressable(false);
    press(&mut s, 600, 464);
    assert_eq!(s.take_tray_press(), None);
    consistent(&mut s);
}

#[test]
fn the_shell_closes_a_busy_tray_panel_without_waiting_for_its_client() {
    let mut s = Server::new(640, 480).unwrap();
    let app = create(&mut s, 1, "One");
    s.set_launcher();
    press(&mut s, 545, 464);
    assert!(s.take_launcher_request());
    s.enable_tray_panels();
    s.set_tray_icon(1, Some(tray_icon(0xff0000))).unwrap();
    for (client, dismissal) in [(2, "escape"), (3, "same icon"), (4, "outside")] {
        press(&mut s, 14, 464);
        assert_eq!(s.take_tray_press(), Some(1));
        s.connect_tray_panel(client, 1);
        let panel = create(&mut s, client, "Wi-Fi");
        let rect = s.window_rect(panel).unwrap();
        let (x, y) = (rect.0 + 10, rect.1 + 8);
        for (x, down) in [(x, true), (x + 40, true), (x + 40, false)] {
            s.input(Input::Pointer { x, y, down });
        }
        assert_eq!(s.window_rect(panel), Some(rect), "the top of a panel cannot drag it");
        match dismissal {
            "escape" => key(&mut s, Key::Escape, 0),
            "same icon" => press(&mut s, 14, 464),
            _ => { let (x, y, _, _) = s.window_rect(app).unwrap(); press(&mut s, x + 25, y + 40); }
        }
        assert_eq!(s.window_rect(panel), None);
        assert_eq!(s.focused(), Some(app));
        assert_eq!(s.take_tray_press(), None);
        consistent(&mut s);
    }
    // The radio was busy before it even created its window: don't open it after a second click.
    press(&mut s, 14, 464);
    assert_eq!(s.take_tray_press(), Some(1));
    press(&mut s, 14, 464);
    s.connect_tray_panel(5, 1);
    let out = s.request(5, Packet::new(1, 0, Message::Create { width: 160, height: 100, title: "Wi-Fi".into() }));
    assert!(!out.iter().any(|d| matches!(d.packet.message, Message::Created { .. })));
}

#[test]
fn mobile_status_taps_close_a_busy_panel_and_cancel_a_late_open() {
    let mut s = Server::new(360, 760).unwrap();
    s.set_input_service(42, true);
    s.enable_tray_panels();
    s.set_tray_icon(1, Some(tray_icon(0xff0000))).unwrap();
    let icon = s.status_layout().tray_icon(0).unwrap();
    let (x, y) = (icon.x + 8, icon.y + 8);
    press(&mut s, x, y);
    assert_eq!(s.take_tray_press(), Some(1));
    s.connect_tray_panel(2, 1);
    let panel = create(&mut s, 2, "Wi-Fi");
    press(&mut s, x, y);
    assert_eq!(s.window_rect(panel), None);
    assert_eq!(s.take_tray_press(), None);

    press(&mut s, x, y);
    assert_eq!(s.take_tray_press(), Some(1));
    press(&mut s, 100, 400);
    s.connect_tray_panel(3, 1);
    let out = s.request(3, Packet::new(1, 0, Message::Create { width: 160, height: 100, title: "Wi-Fi".into() }));
    assert!(!out.iter().any(|d| matches!(d.packet.message, Message::Created { .. })));
}
