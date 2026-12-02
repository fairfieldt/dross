//! What the behavior tests share: a window with fonts, and input as a user gives it.
#![allow(dead_code)]
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{Event, Headless, Input, Key, Mods, Scale, Ui, UiOptions};
use oscar_ui_gallery::{HEIGHT, WIDTH};
use std::{fs, path::Path, sync::OnceLock};

fn font(name: &str) -> &'static [u8] {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    Box::leak(fs::read(dir.join(name)).unwrap().into_boxed_slice())
}
pub fn text() -> TextSystem {
    static FONTS: OnceLock<Vec<&'static [u8]>> = OnceLock::new();
    let fonts = FONTS.get_or_init(|| {
        [
            "fonts/NotoSans-Regular.ttf",
            "fonts/NotoSans-Bold.ttf",
            "fonts/NotoSansArabic-Regular.ttf",
            "fonts/NotoSansHebrew-Regular.ttf",
        ]
        .into_iter()
        .map(font)
        .collect()
    });
    let mut system = TextSystem::new(1 << 20);
    for bytes in fonts {
        system.register(bytes);
    }
    system
}
pub fn open(locale: &str) -> Ui<Headless> {
    let options = UiOptions { width: WIDTH, height: HEIGHT, scale: Scale::ONE, text: text(), intl: Intl::new(&[locale]) };
    Ui::open(Headless::default(), options).unwrap()
}
pub fn key(ui: &mut Ui<Headless>, key: Key) {
    match key {
        Key::Character(c) => ui.type_text(c.encode_utf8(&mut [0; 4])),
        _ => ui.input(Input::press(key, Mods::default())),
    }
}
pub fn key_with(ui: &mut Ui<Headless>, key: Key, mods: Mods) {
    ui.input(Input::press(key, mods));
}
pub fn type_text(ui: &mut Ui<Headless>, text: &str) {
    ui.type_text(text);
}
/// Runs until idle and returns every event that came out.
pub fn drain(ui: &mut Ui<Headless>) -> Vec<Event> {
    let mut out = Vec::new();
    let now = ui.backend().clock;
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => return out,
            event => out.push(event),
        }
    }
}
/// A press and release, as a click is.
pub fn click(ui: &mut Ui<Headless>, x: i32, y: i32) {
    ui.input(Input::Pointer { x, y, down: true });
    ui.input(Input::Pointer { x, y, down: false });
}
pub fn center(rect: oscar_ui::Rect) -> (i32, i32) {
    (rect.x + rect.w as i32 / 2, rect.y + rect.h as i32 / 2)
}
/// Moves the clock on, as time passing does, so that the next press isn't part of a double click.
pub fn later(ui: &mut Ui<Headless>, by: u64) {
    ui.backend_mut().clock += by;
}
