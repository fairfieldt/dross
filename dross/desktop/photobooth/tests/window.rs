use oscar_intl::Intl;
use oscar_photobooth::{Booth, Camera, Effect, HEIGHT, PREVIEW, Request, Strip, THUMBNAIL, WIDTH, Why};
use oscar_text::TextSystem;
use oscar_ui::{Action, BackendEvent, Event, Headless, Input, Key, KeyState, Mods, Role, Scale, Ui, UiOptions, widgets::Picture};
use std::{fs, path::Path};

fn opened() -> (Ui<Headless>, Booth) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut text = TextSystem::new(1 << 20);
    text.register(Box::leak(fs::read(dir.join("fonts/NotoSans-Regular.ttf")).unwrap().into_boxed_slice()));
    let options = UiOptions { width: WIDTH, height: HEIGHT, scale: Scale::ONE, text, intl: Intl::new(&["en"]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let booth = Booth::build(&mut ui);
    ui.frame().unwrap();
    (ui, booth)
}
fn settle(ui: &mut Ui<Headless>, booth: &mut Booth) {
    let now = ui.backend().clock;
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => return,
            event => booth.handle(ui, event),
        }
    }
}
fn says(ui: &mut Ui<Headless>, text: &str) -> bool {
    ui.find(Role::Label, text).is_some()
}
/// A key pressed and released, as the window server sends it: with the text it types, if any.
fn key(ui: &mut Ui<Headless>, booth: &mut Booth, logical: Key) {
    let usage = match logical {
        Key::Character(' ') => 0x2c,
        Key::Enter => 0x28,
        Key::Escape => 0x29,
        _ => 0,
    };
    let pending = &mut ui.backend_mut().pending;
    pending.push_back(BackendEvent::Input(Input::Key { usage, logical, state: KeyState::Press, mods: Mods::default() }));
    if logical == Key::Character(' ') {
        pending.push_back(BackendEvent::Text(" ".into()));
    }
    pending.push_back(BackendEvent::Input(Input::Key { usage, logical, state: KeyState::Release, mods: Mods::default() }));
    settle(ui, booth);
}

#[test]
fn without_a_camera_it_says_so_and_takes_nothing() {
    let (mut ui, mut booth) = opened();
    assert!(says(&mut ui, "Starting the camera..."));
    booth.camera(&mut ui, Camera::None);
    settle(&mut ui, &mut booth);
    assert!(says(&mut ui, "No camera"));
    let button = ui.find(Role::Button, "Take photos").unwrap();
    assert!(!button.enabled);
    ui.invoke(button.id, Action::Activate);
    key(&mut ui, &mut booth, Key::Character(' '));
    key(&mut ui, &mut booth, Key::Enter);
    assert!(booth.take_requests().is_empty());
    booth.camera(&mut ui, Camera::Busy);
    assert!(says(&mut ui, "Another program is using the camera"));
}

#[test]
fn the_button_space_and_enter_start_a_strip_and_escape_stops_it() {
    let (mut ui, mut booth) = opened();
    booth.camera(&mut ui, Camera::Streaming);
    settle(&mut ui, &mut booth);
    assert!(says(&mut ui, "Press Space or Take photos: four pictures, a few seconds apart."));
    let button = ui.find(Role::Button, "Take photos").unwrap();
    assert!(button.enabled);
    ui.invoke(button.id, Action::Activate);
    settle(&mut ui, &mut booth);
    assert_eq!(booth.take_requests(), [Request::Start]);
    // Space on the focused button, then Enter for the default button.
    key(&mut ui, &mut booth, Key::Character(' '));
    assert_eq!(booth.take_requests(), [Request::Start]);
    key(&mut ui, &mut booth, Key::Enter);
    assert_eq!(booth.take_requests(), [Request::Start]);

    booth.started(&mut ui);
    booth.counting(&mut ui, 3);
    assert!(says(&mut ui, "Get ready: 3"));
    assert!(!ui.find(Role::Button, "Take photos").unwrap().enabled);
    // Once under way, nothing starts another.
    key(&mut ui, &mut booth, Key::Character(' '));
    assert!(booth.take_requests().is_empty());
    booth.photo(&mut ui, 2);
    assert!(says(&mut ui, "Photo 2 of 4"));
    key(&mut ui, &mut booth, Key::Escape);
    assert_eq!(booth.take_requests(), [Request::Cancel]);
    booth.cancelled(&mut ui);
    assert!(says(&mut ui, "Cancelled") && !booth.is_shooting());
    assert!(ui.find(Role::Button, "Take photos").unwrap().enabled);
}

#[test]
fn a_finished_strip_shows_beside_the_preview_with_what_became_of_it() {
    let (mut ui, mut booth) = opened();
    booth.camera(&mut ui, Camera::Streaming);
    booth.started(&mut ui);
    booth.saving(&mut ui);
    assert!(says(&mut ui, "Saving..."));
    booth.show_strip(&mut ui, Strip::new().thumbnail().unwrap());
    booth.finished(&mut ui, Ok(Some("Strip 3.jpg")));
    settle(&mut ui, &mut booth);
    assert!(says(&mut ui, "Saved Strip 3.jpg in Photobooth"));
    let another = ui.find(Role::Button, "Take another").unwrap();
    assert!(another.enabled);
    booth.finished(&mut ui, Ok(None));
    assert!(says(&mut ui, "This strip isn't kept: there is no Photobooth folder here."));
    booth.finished(&mut ui, Err(&Why::DiskFull));
    assert!(says(&mut ui, "Can't save: the disk is full"));
    booth.finished(&mut ui, Err(&Why::Other("Failed".into())));
    assert!(says(&mut ui, "Can't save: it failed (Failed)"));
}

#[test]
fn the_effect_and_keeping_each_photo_are_the_users_choice() {
    let (mut ui, mut booth) = opened();
    assert_eq!(booth.effect(&ui), Effect::Color);
    assert!(!booth.keep_photos(&ui));
    let select = ui.find(Role::Select, "Effect").expect("the effect control");
    ui.invoke(select.id, Action::Choose(2));
    settle(&mut ui, &mut booth);
    assert_eq!(booth.effect(&ui), Effect::Sepia);
    let keep = ui.find(Role::Checkbox, "Keep each photo").unwrap();
    ui.invoke(keep.id, Action::Activate);
    settle(&mut ui, &mut booth);
    assert!(booth.keep_photos(&ui));
}

#[test]
fn the_window_holds_its_parts_and_a_preview_draws() {
    let (mut ui, mut booth) = opened();
    booth.camera(&mut ui, Camera::Streaming);
    let pixels = vec![0x3366cc; (PREVIEW.0 * PREVIEW.1) as usize];
    booth.show_preview(&mut ui, Picture::new(PREVIEW.0, PREVIEW.1, pixels).unwrap());
    booth.show_strip(&mut ui, Picture::new(THUMBNAIL.0, THUMBNAIL.1, vec![0xfbf8f1; (THUMBNAIL.0 * THUMBNAIL.1) as usize]).unwrap());
    settle(&mut ui, &mut booth);
    ui.frame().unwrap();
    let screen = &ui.backend().pixels;
    // The preview's colour fills its place, 12 pixels in from the window's corner.
    let at = |x: u32, y: u32| screen[(y * WIDTH + x) as usize] & 0xffffff;
    assert_eq!(at(12 + PREVIEW.0 / 2, 12 + PREVIEW.1 / 2), 0x3366cc);
    assert_eq!(at(12 + PREVIEW.0 + 12 + THUMBNAIL.0 / 2, 12 + THUMBNAIL.1 / 2), 0xfbf8f1);
    // Everything fits the window: the status line's last row is inside it.
    let status = ui.find(Role::Label, "Press Space or Take photos: four pictures, a few seconds apart.").unwrap();
    assert!(status.rect.y + status.rect.h as i32 <= HEIGHT as i32, "{:?}", status.rect);
    ui.backend_mut().pending.push_back(BackendEvent::CloseRequested);
    settle(&mut ui, &mut booth);
    assert!(booth.closed);
}
