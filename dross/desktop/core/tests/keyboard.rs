//! The layouts between the seats and the window server: physical keys in, logical keys and text out.
use oscar_desktop::{
    keyboard::{Keyboard, Layout, Level, Row, Typed, ascii_key, latin_fallback},
    protocol::{Key, KeyState, Mods},
};

const SHIFT: u8 = 0x02;
const LEFT_ALT: u8 = 0x04;
const RIGHT_ALT: u8 = 0x40;
const LEFT_CTRL: u8 = 0x01;
const LEFT_SUPER: u8 = 0x08;

fn on(layout: &str) -> Keyboard {
    let mut keyboard = Keyboard::default();
    keyboard.set_layouts(layout);
    keyboard
}
fn press(keyboard: &mut Keyboard, usage: u8, modifiers: u8) -> Typed {
    keyboard.key(usage, KeyState::Press, modifiers)
}
fn typed(keyboard: &mut Keyboard, usage: u8, modifiers: u8) -> Option<String> {
    press(keyboard, usage, modifiers).text
}
fn text(text: &str) -> Option<String> {
    Some(text.into())
}

#[test]
fn us_letters_digits_and_shift() {
    let mut k = Keyboard::default();
    assert_eq!(
        press(&mut k, 0x04, 0),
        Typed { key: Key::Character('a'), mods: Mods(0), text: text("a") }
    );
    assert_eq!(
        press(&mut k, 0x04, SHIFT),
        Typed { key: Key::Character('A'), mods: Mods(Mods::SHIFT), text: text("A") }
    );
    assert_eq!(typed(&mut k, 0x1e, 0), text("1"));
    assert_eq!(typed(&mut k, 0x1e, SHIFT), text("!"));
    assert_eq!(typed(&mut k, 0x2c, 0), text(" "));
    // The right Shift counts, and right Alt is Alt on a layout with no more levels.
    assert_eq!(typed(&mut k, 0x38, 0x20), text("?"));
    let alt = press(&mut k, 0x04, RIGHT_ALT);
    assert_eq!((alt.key, alt.mods, alt.text), (Key::Character('a'), Mods(Mods::ALT), None));
}

#[test]
fn keys_that_mean_the_same_on_every_layout() {
    for layout in ["us", "ar", "us-intl"] {
        let mut k = on(layout);
        for (usage, key) in [
            (0x28, Key::Enter),
            (0x58, Key::Enter),
            (0x29, Key::Escape),
            (0x2a, Key::Backspace),
            (0x2b, Key::Tab),
            (0x3a, Key::Function(1)),
            (0x45, Key::Function(12)),
            (0x68, Key::Function(13)),
            (0x73, Key::Function(24)),
            (0x46, Key::PrintScreen),
            (0x47, Key::ScrollLock),
            (0x48, Key::Pause),
            (0x49, Key::Insert),
            (0x4a, Key::Home),
            (0x4b, Key::PageUp),
            (0x4c, Key::Delete),
            (0x4d, Key::End),
            (0x4e, Key::PageDown),
            (0x4f, Key::Right),
            (0x50, Key::Left),
            (0x51, Key::Down),
            (0x52, Key::Up),
            (0x65, Key::Menu),
            (0xe0, Key::Control),
            (0xe4, Key::Control),
            (0xe1, Key::Shift),
            (0xe5, Key::Shift),
            (0xe2, Key::Alt),
            (0xe6, Key::Alt),
            (0xe3, Key::Super),
            (0xe7, Key::Super),
        ] {
            let got = press(&mut k, usage, 0);
            assert_eq!((got.key, got.text), (key, None), "{layout} {usage:#x}");
        }
        assert_eq!(press(&mut k, 0x87, 0).key, Key::Unidentified, "an international key no table has");
    }
}

#[test]
fn caps_lock_changes_letters_and_is_reported() {
    let mut k = Keyboard::default();
    let lock = press(&mut k, 0x39, 0);
    assert_eq!((lock.key, lock.mods), (Key::CapsLock, Mods(Mods::CAPS)));
    k.key(0x39, KeyState::Release, 0);
    assert_eq!(press(&mut k, 0x04, 0).mods, Mods(Mods::CAPS));
    assert_eq!(typed(&mut k, 0x04, 0), text("A"));
    assert_eq!(typed(&mut k, 0x04, SHIFT), text("a"));
    assert_eq!(typed(&mut k, 0x1e, 0), text("1"), "not a letter");
    // Held, it repeats, and doesn't flip back and forth.
    k.key(0x39, KeyState::Repeat, 0);
    assert_eq!(typed(&mut k, 0x04, 0), text("A"));
    press(&mut k, 0x39, 0);
    assert_eq!(typed(&mut k, 0x04, 0), text("a"));
}

#[test]
fn caps_lock_leaves_arabic_alone() {
    let mut k = on("ar");
    press(&mut k, 0x39, 0);
    assert_eq!(typed(&mut k, 0x14, 0), text("ض"));
    assert_eq!(typed(&mut k, 0x14, SHIFT), text("\u{64e}"));
}

#[test]
fn the_keypad_follows_num_lock() {
    let mut k = Keyboard::default();
    assert_eq!(typed(&mut k, 0x59, 0), text("1"));
    assert_eq!(typed(&mut k, 0x62, 0), text("0"));
    assert_eq!(typed(&mut k, 0x63, 0), text("."));
    assert_eq!(typed(&mut k, 0x54, 0), text("/"));
    assert_eq!(typed(&mut k, 0x55, 0), text("*"));
    assert_eq!(typed(&mut k, 0x56, 0), text("-"));
    assert_eq!(typed(&mut k, 0x57, 0), text("+"));
    let lock = press(&mut k, 0x53, 0);
    assert_eq!(lock.key, Key::NumLock);
    for (usage, key) in [
        (0x59, Key::End),
        (0x5a, Key::Down),
        (0x5b, Key::PageDown),
        (0x5c, Key::Left),
        (0x5e, Key::Right),
        (0x5f, Key::Home),
        (0x60, Key::Up),
        (0x61, Key::PageUp),
        (0x62, Key::Insert),
        (0x63, Key::Delete),
    ] {
        let got = press(&mut k, usage, 0);
        assert_eq!((got.key, got.text), (key, None), "{usage:#x}");
    }
    assert_eq!(typed(&mut k, 0x54, 0), text("/"), "still types");
}

#[test]
fn dead_keys_compose_on_us_international() {
    let mut k = on("us-intl");
    let quote = press(&mut k, 0x34, 0);
    assert_eq!((quote.key, quote.text), (Key::Dead, None), "types nothing yet");
    k.key(0x34, KeyState::Release, 0);
    let e = press(&mut k, 0x08, 0);
    assert_eq!((e.key, e.text), (Key::Character('e'), text("é")));
    assert_eq!(typed(&mut k, 0x08, 0), text("e"), "only the next key");
    // Each dead key, with a capital, through Shift pressed in between.
    typed(&mut k, 0x35, 0);
    press(&mut k, 0xe1, SHIFT);
    k.key(0xe1, KeyState::Release, 0);
    assert_eq!(typed(&mut k, 0x04, SHIFT), text("À"));
    typed(&mut k, 0x34, SHIFT);
    assert_eq!(typed(&mut k, 0x18, 0), text("ü"));
    typed(&mut k, 0x35, SHIFT);
    assert_eq!(typed(&mut k, 0x11, 0), text("ñ"));
    typed(&mut k, 0x23, SHIFT);
    assert_eq!(typed(&mut k, 0x12, 0), text("ô"));
    typed(&mut k, 0x34, 0);
    assert_eq!(typed(&mut k, 0x06, 0), text("ç"));
}

#[test]
fn a_dead_key_that_doesnt_compose_types_both() {
    let mut k = on("us-intl");
    typed(&mut k, 0x34, 0);
    assert_eq!(typed(&mut k, 0x05, 0), text("'b"), "several scalars from one key");
    // By itself, with Space.
    typed(&mut k, 0x34, 0);
    assert_eq!(typed(&mut k, 0x2c, 0), text("'"));
    // Twice types it once.
    typed(&mut k, 0x34, 0);
    assert_eq!(typed(&mut k, 0x34, 0), text("'"));
    // Another dead key types the first, and waits.
    typed(&mut k, 0x34, 0);
    assert_eq!(typed(&mut k, 0x35, 0), text("'"));
    assert_eq!(typed(&mut k, 0x04, 0), text("à"));
}

#[test]
fn a_dead_key_is_forgotten_by_a_key_that_doesnt_type() {
    let mut k = on("us-intl");
    typed(&mut k, 0x34, 0);
    assert_eq!(press(&mut k, 0x29, 0).key, Key::Escape);
    assert_eq!(typed(&mut k, 0x08, 0), text("e"));
    // Nor with a command.
    typed(&mut k, 0x34, 0);
    let command = press(&mut k, 0x06, LEFT_SUPER);
    assert_eq!((command.key, command.text), (Key::Character('c'), None));
    assert_eq!(typed(&mut k, 0x08, 0), text("e"));
    // A repeat doesn't start one, and a release doesn't end one.
    k.key(0x34, KeyState::Repeat, 0);
    assert_eq!(typed(&mut k, 0x08, 0), text("e"));
    typed(&mut k, 0x34, 0);
    k.key(0x04, KeyState::Release, 0);
    assert_eq!(typed(&mut k, 0x08, 0), text("é"));
    typed(&mut k, 0x34, 0);
    k.forget_dead();
    assert_eq!(typed(&mut k, 0x08, 0), text("e"));
}

#[test]
fn with_a_shortcut_modifier_a_dead_key_is_just_its_character() {
    let mut k = on("us-intl");
    let quote = press(&mut k, 0x34, LEFT_CTRL);
    assert_eq!((quote.key, quote.text), (Key::Character('\''), None));
    assert_eq!(typed(&mut k, 0x08, 0), text("e"));
}

#[test]
fn right_alt_reaches_the_other_levels_where_a_layout_has_them() {
    let mut k = on("us-intl");
    let e = press(&mut k, 0x08, RIGHT_ALT);
    assert_eq!((e.key, e.mods, e.text), (Key::Character('é'), Mods(0), text("é")));
    assert_eq!(typed(&mut k, 0x08, RIGHT_ALT | SHIFT), text("É"));
    // The left one is still Alt.
    let alt = press(&mut k, 0x08, LEFT_ALT);
    assert_eq!((alt.key, alt.mods, alt.text), (Key::Character('e'), Mods(Mods::ALT), None));
    // Nothing there types nothing.
    let none = press(&mut k, 0x1b, RIGHT_ALT);
    assert_eq!((none.key, none.text), (Key::Unidentified, None));
    // Caps Lock works on this level too.
    press(&mut k, 0x39, 0);
    assert_eq!(typed(&mut k, 0x08, RIGHT_ALT), text("É"));
}

#[test]
fn arabic_types_arabic() {
    let mut k = on("ar");
    let sheen = press(&mut k, 0x04, 0);
    assert_eq!((sheen.key, sheen.text), (Key::Character('ش'), text("ش")));
    assert_eq!(typed(&mut k, 0x34, 0), text("ط"));
    // One key, two scalars.
    let lam_alef = press(&mut k, 0x05, 0);
    assert_eq!((lam_alef.key, lam_alef.text), (Key::Character('ل'), text("لا")));
    assert_eq!(typed(&mut k, 0x05, SHIFT), text("لآ"));
    // A mark on Shift.
    assert_eq!(typed(&mut k, 0x14, SHIFT), text("\u{64e}"));
    // What it doesn't change, it has from the US layout.
    assert_eq!(typed(&mut k, 0x1e, 0), text("1"));
    assert_eq!(typed(&mut k, 0x2c, 0), text(" "));
    // Right Alt is Alt: this layout has no more levels.
    assert_eq!(press(&mut k, 0x04, RIGHT_ALT).mods, Mods(Mods::ALT));
}

#[test]
fn a_shortcut_falls_back_to_the_latin_key_on_the_same_physical_key() {
    let mut k = on("ar");
    let c = press(&mut k, 0x06, LEFT_SUPER);
    assert_eq!((c.key, c.text), (Key::Character('ؤ'), None));
    assert_eq!(latin_fallback(0x06, c.key, c.mods), Some(Key::Character('c')));
    let shifted = press(&mut k, 0x1d, LEFT_SUPER | SHIFT);
    assert_eq!(latin_fallback(0x1d, Key::Character('ئ'), shifted.mods), Some(Key::Character('Z')));
    // Where Shift gives a Latin symbol on a key that's a letter on the US layout.
    let tilde = press(&mut k, 0x1d, LEFT_SUPER | SHIFT);
    assert_eq!(tilde.key, Key::Character('~'));
    assert_eq!(latin_fallback(0x1d, tilde.key, tilde.mods), Some(Key::Character('Z')));
    // A symbol on the same symbol's key is that symbol.
    let colon = press(&mut k, 0x33, LEFT_SUPER | SHIFT);
    assert_eq!(colon.key, Key::Character(':'));
    assert_eq!(latin_fallback(0x33, colon.key, colon.mods), None);
    // Nothing to fall back to from what's Latin already, a named key, or no physical key.
    assert_eq!(latin_fallback(0x06, Key::Character('c'), Mods(0)), None);
    assert_eq!(latin_fallback(0x3a, Key::Function(1), Mods(0)), None);
    assert_eq!(latin_fallback(0, Key::Character('ؤ'), Mods(0)), None);
}

// Adding a layout is adding data, as a Russian one would be.
const fn row(usage: u8, plain: &'static str, shifted: &'static str) -> Row {
    Row {
        usage,
        levels: [Level::Text(plain), Level::Text(shifted), Level::None, Level::None],
    }
}
static RUSSIAN: Layout = Layout {
    name: "ru",
    altgr: false,
    rows: &[row(0x06, "с", "С"), row(0x19, "м", "М")],
    dead: &[],
    composes: false,
};

#[test]
fn a_layout_is_only_data() {
    let mut k = Keyboard::default();
    k.set_layout(&RUSSIAN);
    assert_eq!(typed(&mut k, 0x06, 0), text("с"));
    assert_eq!(typed(&mut k, 0x06, SHIFT), text("С"));
    assert_eq!(typed(&mut k, 0x05, 0), text("b"), "a key it doesn't have is the US one");
    let copy = press(&mut k, 0x06, LEFT_SUPER);
    assert_eq!(latin_fallback(0x06, copy.key, copy.mods), Some(Key::Character('c')));
    // Case on a Cyrillic letter, from the table alone.
    press(&mut k, 0x39, 0);
    assert_eq!(typed(&mut k, 0x06, 0), text("С"));
}

#[test]
fn layouts_are_chosen_by_name_and_taken_in_turn() {
    let mut k = on("ar,nonsense,us-intl");
    assert_eq!(k.layout().name, "ar");
    k.next_layout();
    assert_eq!(k.layout().name, "us-intl");
    k.next_layout();
    assert_eq!(k.layout().name, "ar");
    assert_eq!(on("nonsense").layout().name, "us");
    assert_eq!(on("").layout().name, "us");
    assert_eq!(Keyboard::default().layout().name, "us");
    // Moving on forgets a dead key.
    let mut k = on("us-intl,us");
    typed(&mut k, 0x34, 0);
    k.next_layout();
    assert_eq!(typed(&mut k, 0x08, 0), text("e"));
}

#[test]
fn a_release_changes_nothing() {
    let mut k = on("us-intl");
    let release = k.key(0x34, KeyState::Release, 0);
    assert_eq!((release.key, release.text), (Key::Dead, None));
    assert_eq!(typed(&mut k, 0x08, 0), text("e"));
    assert_eq!(k.key(0x39, KeyState::Release, 0).mods, Mods(0));
    assert_eq!(k.key(0x08, KeyState::Release, 0).text, None);
}

#[test]
fn a_serial_line_presses_the_keys_of_the_us_layout() {
    assert_eq!(ascii_key(b'a'), Some((0x04, false)));
    assert_eq!(ascii_key(b'A'), Some((0x04, true)));
    assert_eq!(ascii_key(b'1'), Some((0x1e, false)));
    assert_eq!(ascii_key(b'!'), Some((0x1e, true)));
    assert_eq!(ascii_key(b' '), Some((0x2c, false)));
    assert_eq!(ascii_key(b'\\'), Some((0x31, false)));
    assert_eq!(ascii_key(b'|'), Some((0x31, true)));
    assert_eq!(ascii_key(b'\r'), Some((0x28, false)));
    assert_eq!(ascii_key(b'\n'), Some((0x28, false)));
    assert_eq!(ascii_key(8), Some((0x2a, false)));
    assert_eq!(ascii_key(127), Some((0x2a, false)));
    assert_eq!(ascii_key(b'\t'), Some((0x2b, false)));
    assert_eq!(ascii_key(27), Some((0x29, false)));
    assert_eq!(ascii_key(1), None);
    assert_eq!(ascii_key(0x80), None);
    // Every printable character comes back the same through the layout.
    for byte in 32..=126u8 {
        let (usage, shift) = ascii_key(byte).unwrap();
        let mut k = Keyboard::default();
        let typed = typed(&mut k, usage, if shift { SHIFT } else { 0 });
        assert_eq!(typed.as_deref(), Some((byte as char).to_string().as_str()));
    }
}

#[test]
fn the_phones_volume_and_power_keys_are_named_on_every_layout() {
    // Keyboard page usages 0x80 and 0x81 (Volume Up and Down) and 0x66 (Power), as the phone's key worker sends them.
    for layout in ["us", "de", "fr"] {
        let mut k = on(layout);
        for (usage, key) in [(0x80u8, Key::VolumeUp), (0x81, Key::VolumeDown), (0x66, Key::Power)] {
            assert_eq!(press(&mut k, usage, 0), Typed { key, mods: Mods(0), text: None }, "{layout} {usage:02x}");
            assert_eq!(k.key(usage, KeyState::Release, 0).key, key);
        }
    }
    // The phone's keys type nothing and do not disturb a following letter.
    let mut k = Keyboard::default();
    press(&mut k, 0x80, 0);
    assert_eq!(typed(&mut k, 0x04, 0), text("a"));
}
