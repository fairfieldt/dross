//! The power button's dialog (oscar_launcher::PowerDialog): its default, its keys, touch and pointer, and what each
//! choice sends powerd.
use oscar_intl::Intl;
use oscar_launcher::{POWER_HEIGHT, POWER_TOUCH_HEIGHT, POWER_WIDTH, PowerChoice, PowerDialog, power_step};
use oscar_text::TextSystem;
use oscar_ui::{Event, Headless, Input, Key, Mods, Role, Ui, UiOptions};
use std::{fs, path::Path};

fn opened(scale: u32) -> (Ui<Headless>, PowerDialog) {
    opened_at(POWER_WIDTH * scale, POWER_HEIGHT * scale, scale)
}
/// At a size in physical pixels, as a phone's launcher fits its windows to what's beside the cutout.
fn opened_at(width: u32, height: u32, scale: u32) -> (Ui<Headless>, PowerDialog) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut text = TextSystem::new(1 << 20);
    text.register(Box::leak(fs::read(dir.join("fonts/NotoSans-Regular.ttf")).unwrap().into_boxed_slice()));
    let options = UiOptions { width, height, scale: scale.into(), text, intl: Intl::new(&["en"]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let dialog = PowerDialog::build(&mut ui);
    ui.frame().unwrap();
    (ui, dialog)
}
fn press(ui: &mut Ui<Headless>, key: Key, mods: Mods) {
    ui.input(Input::press(key, mods));
}
/// Runs until idle: the first choice made, if any.
fn settle(ui: &mut Ui<Headless>, dialog: &PowerDialog) -> Option<PowerChoice> {
    let now = ui.backend().clock;
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => return None,
            event => {
                if let Some(choice) = dialog.handle(ui, &event) {
                    return Some(choice);
                }
            }
        }
    }
}

#[test]
fn shut_down_has_focus_and_enter_chooses_it() {
    let (mut ui, dialog) = opened(1);
    assert_eq!(dialog.focused(&ui), Some(PowerChoice::ShutDown));
    press(&mut ui, Key::Enter, Mods::default());
    assert_eq!(settle(&mut ui, &dialog), Some(PowerChoice::ShutDown));
}

#[test]
fn escape_and_the_close_box_cancel() {
    let (mut ui, dialog) = opened(1);
    press(&mut ui, Key::Escape, Mods::default());
    assert_eq!(settle(&mut ui, &dialog), Some(PowerChoice::Cancel));
    let (mut ui, dialog) = opened(1);
    assert_eq!(dialog.handle(&mut ui, &Event::CloseRequested), Some(PowerChoice::Cancel));
}

#[test]
fn arrows_move_between_the_buttons_and_go_round() {
    let (mut ui, dialog) = opened(1);
    press(&mut ui, Key::Right, Mods::default());
    assert_eq!(settle(&mut ui, &dialog), None);
    assert_eq!(dialog.focused(&ui), Some(PowerChoice::Restart));
    press(&mut ui, Key::Down, Mods::default());
    settle(&mut ui, &dialog);
    assert_eq!(dialog.focused(&ui), Some(PowerChoice::Cancel));
    press(&mut ui, Key::Right, Mods::default());
    settle(&mut ui, &dialog);
    assert_eq!(dialog.focused(&ui), Some(PowerChoice::ShutDown));
    press(&mut ui, Key::Left, Mods::default());
    settle(&mut ui, &dialog);
    assert_eq!(dialog.focused(&ui), Some(PowerChoice::Cancel));
    press(&mut ui, Key::Up, Mods::default());
    settle(&mut ui, &dialog);
    assert_eq!(dialog.focused(&ui), Some(PowerChoice::Restart));
    // Enter takes the button with focus, not the default.
    press(&mut ui, Key::Enter, Mods::default());
    assert_eq!(settle(&mut ui, &dialog), Some(PowerChoice::Restart));
}

#[test]
fn tab_moves_too() {
    let (mut ui, dialog) = opened(1);
    press(&mut ui, Key::Tab, Mods::default());
    press(&mut ui, Key::Tab, Mods::default());
    assert_eq!(settle(&mut ui, &dialog), None);
    assert_eq!(dialog.focused(&ui), Some(PowerChoice::Cancel));
    press(&mut ui, Key::Enter, Mods::default());
    assert_eq!(settle(&mut ui, &dialog), Some(PowerChoice::Cancel));
}

#[test]
fn a_click_or_a_tap_chooses_that_button() {
    for (name, choice) in [("Restart", PowerChoice::Restart), ("Cancel", PowerChoice::Cancel), ("Shut Down", PowerChoice::ShutDown)] {
        let (mut ui, dialog) = opened_at(POWER_WIDTH, POWER_TOUCH_HEIGHT, 1);
        dialog.finger_sized(&mut ui);
        ui.frame().unwrap();
        let button = ui.find(Role::Button, name).unwrap();
        let (x, y) = (button.rect.x + button.rect.w as i32 / 2, button.rect.y + button.rect.h as i32 / 2);
        ui.input(Input::Pointer { x, y, down: true });
        ui.input(Input::Pointer { x, y, down: false });
        assert_eq!(settle(&mut ui, &dialog), Some(choice), "{name}");
    }
}

#[test]
fn finger_sized_buttons_are_tall_enough_for_a_finger() {
    let (mut ui, dialog) = opened_at(POWER_WIDTH, POWER_TOUCH_HEIGHT, 1);
    dialog.finger_sized(&mut ui);
    ui.frame().unwrap();
    for name in ["Shut Down", "Restart", "Cancel"] {
        let button = ui.find(Role::Button, name).unwrap();
        assert!(button.rect.h >= oscar_launcher::TOUCH_ROW, "{name}");
        assert!(button.rect.y + button.rect.h as i32 <= POWER_TOUCH_HEIGHT as i32, "{name}: {:?}", button.rect);
    }
}

#[test]
fn it_says_what_it_asks_and_fits_its_window() {
    for scale in [1, 2, 3] {
        let (mut ui, _) = opened(scale);
        let described = ui.describe();
        assert!(described.iter().any(|i| i.name == "What do you want the computer to do?"), "{scale}");
        assert!(described.iter().any(|i| i.name == "Dross"), "{scale}");
        for name in ["Shut Down", "Restart", "Cancel"] {
            let button = described.iter().find(|i| i.role == Role::Button && i.name == name).unwrap();
            assert!(button.shown && button.rect.y + button.rect.h as i32 <= (POWER_HEIGHT * scale) as i32, "{name} at {scale}");
            assert!(button.rect.x + button.rect.w as i32 <= (POWER_WIDTH * scale) as i32, "{name} at {scale}");
        }
    }
}

#[test]
fn a_narrow_phone_window_still_shows_every_button() {
    // The phones' launcher windows are at most about 340 wide (phone.toml's max-width).
    let (mut ui, dialog) = opened_at(300, POWER_TOUCH_HEIGHT, 1);
    dialog.finger_sized(&mut ui);
    ui.frame().unwrap();
    for name in ["Shut Down", "Restart", "Cancel"] {
        let button = ui.find(Role::Button, name).unwrap();
        assert!(button.shown && button.rect.x >= 0 && button.rect.x + button.rect.w as i32 <= 300, "{name}: {:?}", button.rect);
        assert!(button.rect.y + button.rect.h as i32 <= POWER_TOUCH_HEIGHT as i32, "{name}: {:?}", button.rect);
    }
    let question = ui.find(Role::Label, "What do you want the computer to do?").unwrap();
    assert!(question.rect.x + question.rect.w as i32 <= 300, "the question wraps: {:?}", question.rect);
    if let Some(dir) = std::env::var_os("POWER_DIALOG_PNG") {
        save(&ui, &Path::new(&dir).join("power-dialog-narrow.png"));
    }
}

fn save(ui: &Ui<Headless>, path: &Path) {
    let canvas = ui.canvas();
    let file = fs::File::create(path).unwrap();
    let mut encoder = png::Encoder::new(file, canvas.width(), canvas.height());
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().unwrap();
    let bytes: Vec<u8> = canvas.pixels().iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    writer.write_image_data(&bytes).unwrap();
}

#[test]
fn each_choice_sends_its_word_to_powerd() {
    assert_eq!(PowerChoice::ShutDown.request(), b"poff");
    assert_eq!(PowerChoice::Restart.request(), b"rest");
    assert_eq!(PowerChoice::Cancel.request(), b"cncl");
}

#[test]
fn stepping_goes_round_both_ways() {
    assert_eq!(power_step(0, 3, true), 1);
    assert_eq!(power_step(2, 3, true), 0);
    assert_eq!(power_step(0, 3, false), 2);
    assert_eq!(power_step(0, 0, true), 0);
}

/// `POWER_DIALOG_PNG=DIR cargo test -p oscar-launcher --test power` leaves what the dialog draws, at scales 1 and 2.
#[test]
fn draws_the_dialog() {
    for scale in [1, 2] {
        let (ui, _) = opened(scale);
        let canvas = ui.canvas();
        let pixels = canvas.pixels();
        // The banner's charcoal across the top, and something other than the face below it.
        let theme = oscar_ui::Theme::default();
        assert_eq!(pixels[(4 * scale * canvas.width() + 4 * scale) as usize] & 0xffffff, theme.title);
        if let Some(dir) = std::env::var_os("POWER_DIALOG_PNG") {
            save(&ui, &Path::new(&dir).join(format!("power-dialog-{scale}x.png")));
        }
    }
}
