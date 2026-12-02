//! What a program is offered when the layout isn't Latin. A key a program uses for a
//! command is the key rather than the letter (a newsreader's `j` is the key left of `k`
//! whatever the layout types with it), and a key held down is already matched that way;
//! these are the same path, taken through typing instead.

use oscar_ui::{
    Event, Headless, Input, Intl, Key, KeyState, Mods, Scale, TextSystem, Ui, UiOptions,
};

/// The USB HID usage of the key that types `j` on a Latin layout.
const J: u8 = 0x0d;

fn open() -> Ui<Headless> {
    let mut text = TextSystem::new(1 << 20);
    let font = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../fonts/NotoSans-Regular.ttf"
    ))
    .unwrap();
    text.register(Box::leak(font.into_boxed_slice()));
    Ui::open(
        Headless::default(),
        UiOptions {
            width: 300,
            height: 300,
            scale: Scale::ONE,
            text,
            intl: Intl::new(&["en"]),
        },
    )
    .unwrap()
}

/// One key, as the window server sends it: the press, then what it typed, then the
/// release. `logical` is what the layout says that key is.
fn typed(ui: &mut Ui<Headless>, usage: u8, logical: char) {
    let mods = Mods::default();
    ui.input(Input::Key {
        usage,
        logical: Key::Character(logical),
        state: KeyState::Press,
        mods,
    });
    ui.text(&logical.to_string());
    ui.input(Input::Key {
        usage,
        logical: Key::Character(logical),
        state: KeyState::Release,
        mods,
    });
}

/// The next key the program is offered.
fn offered(ui: &mut Ui<Headless>) -> Key {
    loop {
        match ui.wait(0).unwrap() {
            Event::UnhandledKey { key, .. } => return key,
            Event::Timeout => panic!("the program was offered nothing"),
            _ => {}
        }
    }
}

#[test]
fn a_command_key_is_the_key_and_not_the_letter_the_layout_types() {
    let mut ui = open();
    ui.frame().unwrap();
    // A Cyrillic layout, whose key left of `л` types `й`.
    typed(&mut ui, J, 'й');
    assert_eq!(offered(&mut ui), Key::Character('j'));
}

#[test]
fn a_key_the_layout_gives_a_latin_letter_for_is_what_it_types() {
    let mut ui = open();
    ui.frame().unwrap();
    // Nothing behind the press but what it typed: the letter is the letter.
    typed(&mut ui, 0, 'j');
    assert_eq!(offered(&mut ui), Key::Character('j'));
}

#[test]
fn a_letter_the_layout_has_no_other_meaning_for_is_left_as_it_is() {
    let mut ui = open();
    ui.frame().unwrap();
    // The same physical key with a Latin layout: the fallback finds the letter it
    // already is, and nothing changes.
    typed(&mut ui, J, 'j');
    assert_eq!(offered(&mut ui), Key::Character('j'));
}
