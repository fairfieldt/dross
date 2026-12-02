//! The input stack end to end on the host: physical keys from a seat, through the window server's layout and composer
//! and over the wire, into real controls, as `ui-native/test-qemu.py` does in QEMU.
use oscar_desktop::{
    protocol::{Input, KeyState, Message, Packet},
    server::{Delivery, Server},
};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{
    Action, AnyId, BackendEvent, ContentType, Event, Headless, Id, Key, Mods, Preedit, PreeditSegment, Rect,
    Role, Scale, Ui, UiOptions,
    widgets::{Button, Column, NumberField, Place, RichBlock, RichEdit, RichEditor, TextArea},
};
use oscar_ui_gallery::{HEIGHT, WIDTH, m};
use std::{fs, path::Path, sync::OnceLock};

const SHIFT: u8 = 0x02;
const LEFT_CTRL: u8 = 0x01;
const LEFT_ALT: u8 = 0x04;
const LEFT_SUPER: u8 = 0x08;

const A: u8 = 0x04;
const B: u8 = 0x05;
const C: u8 = 0x06;
const E: u8 = 0x08;
const K: u8 = 0x0e;
const L: u8 = 0x0f;
const N: u8 = 0x11;
const O: u8 = 0x12;
const S: u8 = 0x16;
const T: u8 = 0x17;
const V: u8 = 0x19;
const Z: u8 = 0x1d;
const ENTER: u8 = 0x28;
const ESCAPE: u8 = 0x29;
const BACKSPACE: u8 = 0x2a;
const TAB: u8 = 0x2b;
const SPACE: u8 = 0x2c;
const QUOTE: u8 = 0x34;
const F1: u8 = 0x3a;
const RIGHT: u8 = 0x4f;
const LEFT: u8 = 0x50;
const MENU_KEY: u8 = 0x65;

fn font(name: &str) -> &'static [u8] {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    Box::leak(fs::read(dir.join(name)).unwrap().into_boxed_slice())
}
fn text() -> TextSystem {
    static FONTS: OnceLock<Vec<&'static [u8]>> = OnceLock::new();
    let fonts = FONTS.get_or_init(|| {
        [
            "fonts/NotoSans-Regular.ttf",
            "fonts/NotoSansArabic-Regular.ttf",
            "fonts/cjk/NotoSansCJKjp-Regular.otf",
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

const CLIENT: u32 = 1;

/// A window server, a seat and a window with a toolkit in it, all connected as they are on dross.
struct World {
    server: Server,
    ui: Ui<Headless>,
    window: u32,
    events: Vec<Event>,
}
impl World {
    fn new(layouts: &str) -> Self {
        let mut server = Server::new(1024, 768).unwrap();
        server.set_layouts(layouts);
        let create = Message::Create { width: WIDTH, height: HEIGHT, title: "Test".into() };
        let window = server.request(CLIENT, Packet::new(1, 0, create))[0].packet.window;
        let options = UiOptions {
            width: WIDTH,
            height: HEIGHT,
            scale: Scale::ONE,
            text: text(),
            intl: Intl::new(&["en"]),
        };
        let ui = Ui::open(Headless::default(), options).unwrap();
        Self { server, ui, window, events: Vec::new() }
    }
    fn field(&mut self) -> Id<TextArea> {
        let root = self.ui.root();
        let field = self.ui.add(root, TextArea::lines(1, 4).label(m::name()));
        self.ui.focus(field);
        self.settle();
        field
    }
    /// What the window server said goes over the wire to the window.
    fn deliver(&mut self, out: Vec<Delivery>) {
        for delivery in out {
            assert_eq!(delivery.client, CLIENT);
            let wire = delivery.packet.encode().unwrap();
            let event = match Packet::decode(&wire).unwrap().message {
                Message::Input(input) => BackendEvent::Input(input),
                Message::Text(text) => BackendEvent::Text(text),
                Message::Preedit(preedit) => BackendEvent::Preedit(preedit),
                Message::Focus(focused) => BackendEvent::Focus(focused),
                Message::Error(fault) => panic!("{fault:?}"),
                _ => continue,
            };
            self.ui.backend_mut().pending.push_back(event);
        }
    }
    /// Runs until nothing's left to do: the window hears what's pending, and tells the server what it wants.
    fn settle(&mut self) {
        loop {
            let now = self.ui.backend().clock;
            loop {
                match self.ui.wait(now).unwrap() {
                    Event::Timeout => break,
                    event => self.events.push(event),
                }
            }
            let states = core::mem::take(&mut self.ui.backend_mut().text_states);
            if states.is_empty() {
                return;
            }
            for state in states {
                let wire = Packet::new(0, self.window, Message::TextState(state)).encode().unwrap();
                let out = self.server.request(CLIENT, Packet::decode(&wire).unwrap());
                self.deliver(out);
            }
        }
    }
    fn seat(&mut self, usage: u8, state: KeyState, modifiers: u8) {
        let wire = Packet::new(0, 0, Message::Input(Input::SeatKey { usage, state, modifiers })).encode().unwrap();
        let Message::Input(input) = Packet::decode(&wire).unwrap().message else {
            unreachable!();
        };
        let out = self.server.input(input);
        self.deliver(out);
    }
    fn press(&mut self, usage: u8, modifiers: u8) {
        self.seat(usage, KeyState::Press, modifiers);
        self.settle();
    }
    /// A key pressed and let go. The modifiers are held throughout.
    fn tap(&mut self, usage: u8, modifiers: u8) {
        self.press(usage, modifiers);
        self.seat(usage, KeyState::Release, modifiers);
        self.settle();
    }
    fn tap_all(&mut self, usages: &[u8]) {
        for usage in usages {
            self.tap(*usage, 0);
        }
    }
    fn take_events(&mut self) -> Vec<Event> {
        self.settle();
        core::mem::take(&mut self.events)
    }
}

fn text_of(world: &World, field: Id<TextArea>) -> String {
    world.ui.get(field).unwrap().text()
}
fn composing_in(world: &World, field: Id<TextArea>) -> Option<String> {
    world.ui.get(field).unwrap().composing().map(String::from)
}
fn changes(events: &[Event]) -> usize {
    events.iter().filter(|e| matches!(e, Event::Changed(_))).count()
}
fn unhandled(events: &[Event]) -> Vec<(Key, Mods)> {
    events
        .iter()
        .filter_map(|e| if let Event::UnhandledKey { key, mods } = e { Some((*key, *mods)) } else { None })
        .collect()
}

#[test]
fn typing_is_one_character_for_one_key_however_it_travels() {
    let mut world = World::new("us");
    let field = world.field();
    world.tap_all(&[A, B]);
    world.tap(C, SHIFT);
    assert_eq!(text_of(&world, field), "abC");
    assert_eq!(changes(&world.take_events()), 3, "a release changes nothing");
    assert!(unhandled(&world.take_events()).is_empty());
    // A repeat types again.
    world.press(E, 0);
    world.seat(E, KeyState::Repeat, 0);
    world.seat(E, KeyState::Repeat, 0);
    world.seat(E, KeyState::Release, 0);
    world.settle();
    assert_eq!(text_of(&world, field), "abCeee");
}

#[test]
fn enter_and_tab_are_keys_not_text() {
    let mut world = World::new("us");
    let field = world.field();
    world.tap(A, 0);
    world.tap(ENTER, 0);
    world.tap(B, 0);
    assert_eq!(text_of(&world, field), "a\nb");
    // Tab moves focus from a text control.
    let root = world.ui.root();
    let other = world.ui.add(root, Button::new(m::save()));
    world.settle();
    world.tap(TAB, 0);
    let focused = world.ui.describe().into_iter().find(|i| i.focused).unwrap().id;
    assert_eq!(focused, AnyId::from(other));
}

#[test]
fn arabic_types_in_a_field_with_one_key_making_two_scalars() {
    let mut world = World::new("ar");
    let field = world.field();
    // Sheen, seen, then lam and alef from one key.
    world.tap_all(&[A, S, B]);
    assert_eq!(text_of(&world, field), "شسلا");
    assert_eq!(changes(&world.take_events()), 3);
    // A mark on Shift, then what it doesn't change.
    world.tap(0x14, SHIFT);
    world.tap(0x1e, 0);
    assert_eq!(text_of(&world, field), "شسلا\u{64e}1");
}

#[test]
fn shortcuts_work_on_the_physical_keys_of_a_layout_that_isnt_latin() {
    let mut world = World::new("ar");
    let field = world.field();
    world.tap_all(&[A, S]);
    // Super-A and Super-C by where those letters are.
    world.tap(A, LEFT_SUPER);
    world.tap(C, LEFT_SUPER);
    assert_eq!(world.ui.clipboard(), "شس");
    // Super-X cuts, Ctrl-V (with Ctrl, as PC keyboards teach) pastes, Super-Z undoes and Super-Shift-Z redoes.
    world.tap(0x1b, LEFT_SUPER);
    assert_eq!(text_of(&world, field), "");
    world.tap(V, LEFT_CTRL);
    assert_eq!(text_of(&world, field), "شس");
    world.tap(Z, LEFT_SUPER);
    assert_eq!(text_of(&world, field), "");
    world.tap(Z, LEFT_SUPER | SHIFT);
    assert_eq!(text_of(&world, field), "شس");
    // A shortcut no control has reaches the program as its Latin key, whatever the layout.
    world.take_events();
    world.tap(S, LEFT_SUPER);
    let got = unhandled(&world.take_events());
    assert_eq!(got.iter().filter(|(k, _)| *k == Key::Character('s')).count(), 1, "{got:?}");
    assert!(got.iter().all(|(k, _)| !matches!(k, Key::Character('س'))));
    // Without a modifier it's the letter.
    world.tap(S, 0);
    assert_eq!(text_of(&world, field), "شسس");
}

#[test]
fn a_shortcut_finds_a_control_that_wants_the_logical_key_first() {
    // Latin layouts have nothing to fall back to.
    let mut world = World::new("us-intl");
    let field = world.field();
    world.tap(A, 0);
    world.tap(A, LEFT_SUPER);
    world.tap(C, LEFT_SUPER);
    assert_eq!(world.ui.clipboard(), "a");
    assert_eq!(text_of(&world, field), "a");
}

#[test]
fn dead_keys_type_composed_letters_in_a_field() {
    let mut world = World::new("us-intl");
    let field = world.field();
    world.tap(QUOTE, 0);
    assert_eq!(text_of(&world, field), "", "nothing yet");
    world.take_events();
    world.tap(E, 0);
    assert_eq!(text_of(&world, field), "é");
    assert_eq!(changes(&world.take_events()), 1);
    world.tap(QUOTE, 0);
    world.tap(B, 0);
    assert_eq!(text_of(&world, field), "é'b");
    world.tap(QUOTE, SHIFT);
    world.tap(A, SHIFT);
    assert_eq!(text_of(&world, field), "é'bÄ");
    // AltGr reaches a letter directly, not as Alt.
    world.tap(O, 0x40);
    assert_eq!(text_of(&world, field), "é'bÄó");
}

#[test]
fn a_dead_key_is_forgotten_when_focus_moves_to_another_window() {
    let mut world = World::new("us-intl");
    let field = world.field();
    world.tap(QUOTE, 0);
    let create = Message::Create { width: 200, height: 100, title: "Other".into() };
    let other = world.server.request(2, Packet::new(1, 0, create))[0].packet.window;
    world.server.request(2, Packet::new(0, other, Message::Close));
    world.tap(E, 0);
    assert_eq!(text_of(&world, field), "e");
}

#[test]
fn the_layout_doesnt_get_in_the_way_of_mixed_directions() {
    let mut world = World::new("us,ar");
    let field = world.field();
    world.tap_all(&[A, B]);
    world.tap(SPACE, LEFT_SUPER | SHIFT);
    world.tap(SPACE, 0);
    world.tap_all(&[A, S]);
    assert_eq!(text_of(&world, field), "ab شس");
    // Backspace is logical: the last letter typed goes, whichever way it's drawn.
    world.tap(BACKSPACE, 0);
    assert_eq!(text_of(&world, field), "ab ش");
    world.tap(S, 0);
    // Arrows go across the screen and don't change the text. In mixed text the caret ends up somewhere in it.
    world.tap(LEFT, 0);
    world.tap(RIGHT, 0);
    assert_eq!(text_of(&world, field), "ab شس");
}

#[test]
fn function_keys_and_the_menu_key_reach_the_program_past_a_text_field() {
    let mut world = World::new("us");
    world.field();
    world.take_events();
    for n in 0..12 {
        world.tap(F1 + n, 0);
        let got = unhandled(&world.take_events());
        assert!(got.contains(&(Key::Function(n + 1), Mods(0))), "F{}: {got:?}", n + 1);
    }
    world.tap(MENU_KEY, 0);
    let got = unhandled(&world.take_events());
    assert!(got.contains(&(Key::Menu, Mods(0))), "{got:?}");
    // F5 once, with modifiers.
    world.tap(F1 + 4, LEFT_CTRL);
    let got = unhandled(&world.take_events());
    assert_eq!(got.iter().filter(|(k, _)| *k == Key::Function(5)).count(), 1, "{got:?}");
    assert!(got.contains(&(Key::Function(5), Mods(Mods::CTRL))));
}

#[test]
fn shortcut_letters_a_field_doesnt_use_reach_the_program() {
    let mut world = World::new("us");
    let field = world.field();
    world.tap(A, 0);
    world.take_events();
    for (usage, letter) in [(L, 'l'), (T, 't'), (K, 'k'), (N, 'n')] {
        for modifiers in [LEFT_SUPER, LEFT_CTRL] {
            world.tap(usage, modifiers);
            let got = unhandled(&world.take_events());
            let mods = if modifiers == LEFT_SUPER { Mods(Mods::SUPER) } else { Mods(Mods::CTRL) };
            assert!(got.contains(&(Key::Character(letter), mods)), "{letter}: {got:?}");
        }
        // Alt-letter too.
        world.tap(usage, LEFT_ALT);
        assert!(unhandled(&world.take_events()).contains(&(Key::Character(letter), Mods(Mods::ALT))));
    }
    assert_eq!(text_of(&world, field), "a", "and none of them typed");
    // What it does use stops with it.
    world.tap(A, LEFT_CTRL);
    assert!(unhandled(&world.take_events()).iter().all(|(k, _)| *k != Key::Character('a')));
}

#[test]
fn alt_with_an_arrow_is_the_programs_and_ctrl_moves_by_words() {
    let mut world = World::new("us");
    let field = world.field();
    world.tap_all(&[A, SPACE, B]);
    world.take_events();
    // Back and Forward in a browser.
    world.tap(LEFT, LEFT_ALT);
    assert!(unhandled(&world.take_events()).contains(&(Key::Left, Mods(Mods::ALT))));
    world.tap(RIGHT, LEFT_ALT);
    assert!(unhandled(&world.take_events()).contains(&(Key::Right, Mods(Mods::ALT))));
    // The caret didn't move: this lands at the end.
    world.tap(C, 0);
    assert_eq!(text_of(&world, field), "a bc");
    // Ctrl-Left takes the caret back a word.
    world.tap(LEFT, LEFT_CTRL);
    world.tap(O, 0);
    assert_eq!(text_of(&world, field), "a obc");
    // Alt-Backspace still takes a word.
    world.tap(BACKSPACE, LEFT_ALT);
    assert_eq!(text_of(&world, field), "a bc");
}

#[test]
fn a_held_enter_submits_once() {
    let mut world = World::new("us");
    let root = world.ui.root();
    let field = world.ui.add(root, TextArea::field().label(m::name()).submit_on_enter());
    world.ui.focus(field);
    world.settle();
    world.tap(A, 0);
    world.take_events();
    world.press(ENTER, 0);
    for _ in 0..5 {
        world.seat(ENTER, KeyState::Repeat, 0);
        world.settle();
    }
    world.seat(ENTER, KeyState::Release, 0);
    let submitted = world.take_events().iter().filter(|e| matches!(e, Event::Submitted(_))).count();
    assert_eq!(submitted, 1);
    assert!(unhandled(&world.take_events()).is_empty());
    // Pressed again, it submits again.
    world.tap(ENTER, 0);
    let submitted = world.take_events().iter().filter(|e| matches!(e, Event::Submitted(_))).count();
    assert_eq!(submitted, 1);
}

#[test]
fn a_held_enter_submits_once_from_every_kind_of_field() {
    let hold = |field: TextArea| {
        let mut world = World::new("us");
        let root = world.ui.root();
        let field = world.ui.add(root, field.submit_on_enter());
        world.ui.focus(field);
        world.settle();
        world.take_events();
        world.press(ENTER, 0);
        for _ in 0..5 {
            world.seat(ENTER, KeyState::Repeat, 0);
            world.settle();
        }
        world.seat(ENTER, KeyState::Release, 0);
        world.take_events().iter().filter(|e| matches!(e, Event::Submitted(_))).count()
    };
    assert_eq!(hold(TextArea::field().label(m::name()).placeholder(m::notes())), 1);
    assert_eq!(hold(TextArea::field().label(m::name()).paste_to_program()), 1);
    assert_eq!(hold(TextArea::secret().label(m::name())), 1);
    assert_eq!(hold(TextArea::lines(1, 3).label(m::name()).paste_to_program().placeholder(m::notes())), 1);
}

#[test]
fn a_held_enter_makes_lines_where_it_makes_lines() {
    let mut world = World::new("us");
    let field = world.field();
    world.press(ENTER, 0);
    world.seat(ENTER, KeyState::Repeat, 0);
    world.seat(ENTER, KeyState::Repeat, 0);
    world.settle();
    assert_eq!(text_of(&world, field), "\n\n\n");
}

#[test]
fn held_keys_activate_a_button_once() {
    let mut world = World::new("us");
    let root = world.ui.root();
    let plain = world.ui.add(root, Button::new(m::cancel()));
    let default = world.ui.add(root, Button::new(m::save()).default());
    world.ui.focus(plain);
    world.settle();
    let activated = |events: &[Event], id: AnyId| events.iter().filter(|e| matches!(e, Event::Activated(at) if *at == id)).count();
    for key in [ENTER, SPACE] {
        world.press(key, 0);
        world.seat(key, KeyState::Repeat, 0);
        world.seat(key, KeyState::Repeat, 0);
        world.seat(key, KeyState::Release, 0);
        assert_eq!(activated(&world.take_events(), plain.into()), 1);
    }
    // Nothing focused wants Enter, so it's the default's, once.
    let field = world.ui.add(root, TextArea::field().label(m::name()));
    world.ui.focus(field);
    world.settle();
    world.press(ENTER, 0);
    world.seat(ENTER, KeyState::Repeat, 0);
    world.seat(ENTER, KeyState::Release, 0);
    assert_eq!(activated(&world.take_events(), default.into()), 1);
}

#[test]
fn typing_with_nothing_wanting_it_reaches_the_program_once_and_can_be_redirected() {
    let mut world = World::new("us-intl");
    let root = world.ui.root();
    let field = world.ui.add(root, TextArea::field().label(m::name()));
    let button = world.ui.add(root, Button::new(m::save()));
    world.ui.focus(button);
    world.settle();
    world.tap(QUOTE, 0);
    world.take_events();
    world.tap(E, 0);
    let got = unhandled(&world.take_events());
    assert_eq!(got, [(Key::Character('e'), Mods(0))], "one key, one event");
    // What it typed, not what the key is, goes to the control the program picks.
    world.ui.retype_in(field);
    assert_eq!(text_of(&world, field), "é");
    world.ui.retype_in(field);
    assert_eq!(text_of(&world, field), "é", "once");
    // A control with focus that didn't want a key doesn't get asked again.
    world.tap(L, LEFT_CTRL);
    assert!(unhandled(&world.take_events()).contains(&(Key::Character('l'), Mods(Mods::CTRL))));
    world.ui.retype_in(field);
    assert!(unhandled(&world.take_events()).is_empty());
}

#[test]
fn modifier_keys_alone_do_nothing_to_a_field() {
    let mut world = World::new("us");
    let field = world.field();
    world.tap(A, 0);
    world.take_events();
    for (usage, modifiers) in [(0xe1, SHIFT), (0xe0, LEFT_CTRL), (0xe2, LEFT_ALT), (0xe3, LEFT_SUPER)] {
        world.seat(usage, KeyState::Press, modifiers);
        world.seat(usage, KeyState::Release, 0);
    }
    world.tap(0x39, 0);
    world.tap(0x39, 0);
    let events = world.take_events();
    assert_eq!(changes(&events), 0);
    assert_eq!(text_of(&world, field), "a");
}

mod composing {
    use super::*;

    #[test]
    fn a_field_shows_what_is_composed_and_only_a_commit_changes_its_text() {
        let mut world = World::new("test-composer");
        let field = world.field();
        world.tap(A, 0);
        assert_eq!(text_of(&world, field), "");
        assert_eq!(composing_in(&world, field).as_deref(), Some("あ"));
        world.tap_all(&[N]);
        assert_eq!(composing_in(&world, field).as_deref(), Some("あn"));
        world.tap_all(&[O]);
        assert_eq!(composing_in(&world, field).as_deref(), Some("あの"));
        assert_eq!(changes(&world.take_events()), 0, "nothing's been typed yet");
        // Space commits, as one change, and is gone.
        world.tap(SPACE, 0);
        assert_eq!(text_of(&world, field), "あの");
        assert_eq!(composing_in(&world, field), None);
        assert_eq!(changes(&world.take_events()), 1);
        // The next word goes after it, and Enter commits too, without a new line.
        world.tap_all(&[K, A]);
        world.tap(ENTER, 0);
        assert_eq!(text_of(&world, field), "あのか");
        // Then Enter is Enter.
        world.tap(ENTER, 0);
        assert_eq!(text_of(&world, field), "あのか\n");
    }

    #[test]
    fn a_cancel_leaves_the_field_as_it_was() {
        let mut world = World::new("test-composer");
        let field = world.field();
        world.tap(SPACE, 0);
        world.tap_all(&[K, A]);
        world.tap(ESCAPE, 0);
        assert_eq!(composing_in(&world, field), None);
        assert_eq!(text_of(&world, field), " ");
        assert_eq!(changes(&world.take_events()), 1, "the space");
        // Escape with nothing being composed is just Escape.
        world.tap(ESCAPE, 0);
        assert!(unhandled(&world.take_events()).contains(&(Key::Escape, Mods(0))));
        // Backspaced away, it's cancelled too.
        world.tap(K, 0);
        world.tap(BACKSPACE, 0);
        assert_eq!(composing_in(&world, field), None);
        assert_eq!(text_of(&world, field), " ");
        // Backspace goes on to the text only when pressed again.
        world.tap(BACKSPACE, 0);
        assert_eq!(text_of(&world, field), "");
    }

    #[test]
    fn composing_takes_over_a_selection_and_a_cancel_gives_it_back() {
        let mut world = World::new("test-composer");
        let field = world.field();
        world.ui.update(field, |f, cx| f.set_text(cx, "abc"));
        world.ui.update(field, |f, cx| f.select(cx, 1..2));
        world.settle();
        world.tap(O, 0);
        assert_eq!(composing_in(&world, field).as_deref(), Some("お"));
        assert_eq!(text_of(&world, field), "abc", "nothing's changed until it's committed");
        world.tap(ESCAPE, 0);
        assert_eq!(text_of(&world, field), "abc");
        world.settle();
        // It's still selected, so a commit replaces it.
        world.tap(O, 0);
        world.tap(SPACE, 0);
        assert_eq!(text_of(&world, field), "aおc");
        // One step of undo takes back the commit, selection included.
        world.tap(Z, LEFT_SUPER);
        assert_eq!(text_of(&world, field), "abc");
        assert_eq!(world.ui.update(field, |f, cx| f.copy(cx)), Some(()));
        assert_eq!(world.ui.clipboard(), "b", "selected again");
    }

    #[test]
    fn the_input_method_hears_where_the_caret_is_and_when_a_control_stops_wanting_text() {
        let mut world = World::new("test-composer");
        let root = world.ui.root();
        let label = world.ui.add(root, Button::new(m::save()));
        let field = world.field();
        let state = |world: &World| world.server.text_state(world.window).unwrap();
        assert!(state(&world).enabled);
        assert_eq!(state(&world).content_type, ContentType::Text);
        let rect = world.ui.describe().into_iter().find(|i| i.id == AnyId::from(field)).unwrap().rect;
        let first = state(&world).caret_rect;
        assert!(rect.contains(first.x, first.y), "{first:?} in {rect:?}");
        assert!(first.h > 8, "{first:?}");
        world.tap(SPACE, 0);
        world.tap(SPACE, 0);
        assert!(state(&world).caret_rect.x > first.x, "the caret moved");
        // Composing moves it too.
        world.tap(K, 0);
        let composing = state(&world).caret_rect;
        assert!(composing.x > first.x);
        // Focus elsewhere: nothing composes. What was composed is kept in the field.
        world.ui.focus(label);
        world.settle();
        assert!(!state(&world).enabled);
        assert_eq!(text_of(&world, field), "  k");
        assert_eq!(composing_in(&world, field), None);
        // The window server's copy is gone too: typing here isn't composed and doesn't show up there.
        world.tap(A, 0);
        assert_eq!(text_of(&world, field), "  k");
    }

    #[test]
    fn a_press_in_the_field_keeps_what_is_composed() {
        let mut world = World::new("test-composer");
        let field = world.field();
        world.tap_all(&[K, A]);
        let rect = world.ui.describe().into_iter().find(|i| i.id == AnyId::from(field)).unwrap().rect;
        world.ui.input(Input::Pointer { x: rect.x + 2, y: rect.y + 2, down: true });
        world.ui.input(Input::Pointer { x: rect.x + 2, y: rect.y + 2, down: false });
        world.settle();
        assert_eq!(text_of(&world, field), "か");
        assert_eq!(composing_in(&world, field), None);
        // Next it starts over, from the composer too.
        world.tap(O, 0);
        assert_eq!(composing_in(&world, field).as_deref(), Some("お"));
    }

    #[test]
    fn another_window_taking_focus_commits() {
        let mut world = World::new("test-composer");
        let field = world.field();
        world.tap_all(&[K, A]);
        let create = Message::Create { width: 200, height: 100, title: "Other".into() };
        let out = world.server.request(2, Packet::new(1, 0, create));
        let ours = out.into_iter().filter(|d| d.client == CLIENT).collect();
        world.deliver(ours);
        world.settle();
        assert_eq!(text_of(&world, field), "か");
        assert_eq!(composing_in(&world, field), None);
    }

    #[test]
    fn a_password_or_a_number_is_typed_as_it_is() {
        for content_type in [ContentType::Password, ContentType::Number] {
            let mut world = World::new("test-composer");
            let root = world.ui.root();
            let field = world.ui.add(root, TextArea::field().label(m::name()).content_type(content_type));
            world.ui.focus(field);
            world.settle();
            assert_eq!(world.server.text_state(world.window).unwrap().content_type, content_type);
            world.tap_all(&[K, A]);
            assert_eq!(text_of(&world, field), "ka");
            assert_eq!(composing_in(&world, field), None);
        }
    }

    fn preedit(text: &str) -> Preedit {
        Preedit {
            utf8: text.into(),
            cursor: Some(text.len() as u32),
            segments: vec![PreeditSegment { len: text.len() as u32, emphasis: false }],
        }
    }

    #[test]
    fn a_secret_field_says_password_and_takes_no_composition() {
        let mut world = World::new("test-composer");
        let root = world.ui.root();
        let field = world.ui.add(root, TextArea::secret().label(m::name()));
        world.ui.focus(field);
        world.settle();
        assert_eq!(world.server.text_state(world.window).unwrap().content_type, ContentType::Password);
        // The composer leaves it alone.
        world.tap_all(&[K, A]);
        assert_eq!(text_of(&world, field), "ka");
        // And what any input method sends is ignored.
        world.ui.preedit(&preedit("か"));
        world.settle();
        assert_eq!(composing_in(&world, field), None);
        assert_eq!(text_of(&world, field), "ka");
        assert_eq!(world.ui.find(Role::TextField, "File name").unwrap().value.chars().count(), 2);
        // Text still goes in, as it comes.
        world.ui.text("か");
        assert_eq!(text_of(&world, field), "kaか");
    }

    #[test]
    fn a_read_only_field_takes_no_text_or_composition() {
        let mut world = World::new("test-composer");
        let root = world.ui.root();
        let field = world.ui.add(root, TextArea::field().label(m::name()).read_only());
        world.ui.update(field, |f, cx| f.set_text(cx, "kept"));
        world.ui.focus(field);
        world.settle();
        assert!(!world.server.text_state(world.window).unwrap().enabled, "the composer isn't asked");
        world.take_events();
        world.tap_all(&[K, A]);
        assert_eq!(text_of(&world, field), "kept");
        assert_eq!(composing_in(&world, field), None);
        // What it doesn't take reaches the program, as with any control that doesn't.
        assert_eq!(unhandled(&world.take_events()).len(), 2);
        world.ui.preedit(&preedit("か"));
        world.ui.text("か");
        world.settle();
        assert_eq!(composing_in(&world, field), None);
        assert_eq!(text_of(&world, field), "kept");
        // Made so during a composition, it goes away when the server says so.
        let mut world = World::new("test-composer");
        let field = world.field();
        world.tap(K, 0);
        assert_eq!(composing_in(&world, field).as_deref(), Some("k"));
        world.ui.update(field, |f, _| f.set_read_only(true));
        world.settle();
        assert_eq!(composing_in(&world, field), None);
        assert_eq!(text_of(&world, field), "");
    }

    #[test]
    fn a_placeholder_goes_while_composing_and_comes_back_on_a_cancel() {
        let mut world = World::new("test-composer");
        let root = world.ui.root();
        let field = world.ui.add(root, TextArea::field().label(m::name()).placeholder(m::notes()));
        world.ui.focus(field);
        world.settle();
        let frame = |world: &mut World| {
            world.ui.frame().unwrap();
            world.ui.backend_mut().acknowledge();
            world.ui.canvas().pixels().to_vec()
        };
        let empty = frame(&mut world);
        world.tap(O, 0);
        assert_ne!(frame(&mut world), empty);
        assert_eq!(composing_in(&world, field).as_deref(), Some("お"));
        world.tap(ESCAPE, 0);
        assert_eq!(frame(&mut world), empty);
        assert_eq!(text_of(&world, field), "");
    }

    #[test]
    fn a_number_field_says_number_and_isnt_composed() {
        let mut world = World::new("test-composer");
        let root = world.ui.root();
        let field = world.ui.add(root, NumberField::new(m::name()));
        world.ui.focus(field);
        world.settle();
        let state = world.server.text_state(world.window).unwrap();
        assert!(state.enabled);
        assert_eq!(state.content_type, ContentType::Number);
        world.tap(0x1e, 0);
        world.tap(0x1f, 0);
        assert_eq!(world.ui.get(field).unwrap().value(), Some(12));
    }

    #[test]
    fn it_doesnt_touch_a_control_that_takes_no_text() {
        let mut world = World::new("test-composer");
        let root = world.ui.root();
        let button = world.ui.add(root, Button::new(m::save()));
        world.ui.focus(button);
        world.settle();
        assert!(!world.server.text_state(world.window).unwrap().enabled);
        world.tap(K, 0);
        assert!(unhandled(&world.take_events()).contains(&(Key::Character('k'), Mods(0))));
    }

    #[test]
    fn it_draws_underlined_with_a_caret_and_goes_away_when_cancelled() {
        let mut world = World::new("test-composer");
        world.field();
        let frame = |world: &mut World| {
            world.ui.frame().unwrap();
            world.ui.backend_mut().acknowledge();
            world.ui.canvas().pixels().to_vec()
        };
        world.tap(SPACE, 0);
        let before = frame(&mut world);
        world.tap_all(&[N, A]);
        let composed = frame(&mut world);
        assert_ne!(before, composed);
        // A second piece, and a line under each.
        let ink = world.ui.theme().ink;
        let rect = world.server.text_state(world.window).unwrap().caret_rect;
        let row = (rect.y + rect.h as i32 - 1) as usize;
        let underlined = composed[row * WIDTH as usize..(row + 1) * WIDTH as usize].iter().filter(|p| **p == ink).count();
        assert!(underlined >= 8, "{underlined} pixels of underline on row {row}");
        world.tap(ESCAPE, 0);
        let after = frame(&mut world);
        assert_eq!(before, after, "as if it never happened");
    }

    #[test]
    fn a_window_of_scale_two_hears_physical_pixels() {
        let mut world = World::new("us");
        world.field();
        let single = world.server.text_state(world.window).unwrap().caret_rect;
        let options = UiOptions {
            width: WIDTH * 2,
            height: HEIGHT * 2,
            scale: Scale::whole(2),
            text: text(),
            intl: Intl::new(&["en"]),
        };
        let mut ui = Ui::open(Headless::default(), options).unwrap();
        let root = ui.root();
        let field = ui.add(root, TextArea::lines(1, 4).label(m::name()));
        ui.focus(field);
        ui.frame().unwrap();
        let double = ui.backend().text_states.last().unwrap().caret_rect;
        assert_eq!((double.x, double.y), (single.x * 2, single.y * 2));
    }

    // The rich editor: the program owns the text, so all it hears is the commit.
    fn editor(world: &mut World) -> Id<RichEditor> {
        let root = world.ui.root();
        let column = world.ui.add(root, Column::new());
        let editor = world.ui.add(column, RichEditor::new(m::notes()));
        world.ui.set_flex(column, 1);
        world.ui.update(editor, |e, _| e.set_blocks(vec![RichBlock::text("héllo", 14)]));
        world.ui.update(editor, |e, _| e.set_selection(Place { block: 0, byte: 1 }, Place { block: 0, byte: 1 }));
        world.ui.focus(editor);
        world.settle();
        editor
    }
    fn caret(world: &mut World) -> Rect {
        world.settle();
        world.server.text_state(world.window).unwrap().caret_rect
    }

    #[test]
    fn a_rich_editor_shows_what_is_composed_and_hears_only_the_commit() {
        let mut world = World::new("test-composer");
        let editor = editor(&mut world);
        world.take_events();
        let before = caret(&mut world);
        world.tap_all(&[K, A]);
        assert_eq!(world.ui.get(editor).unwrap().composing(), Some("か"));
        assert!(caret(&mut world).x > before.x, "the caret is after what's composed");
        assert_eq!(changes(&world.take_events()), 0);
        assert!(world.ui.update(editor, |e, _| e.take_edits()).unwrap().is_empty());
        world.tap(SPACE, 0);
        assert_eq!(world.ui.get(editor).unwrap().composing(), None);
        let edits = world.ui.update(editor, |e, _| e.take_edits()).unwrap();
        let at = Place { block: 0, byte: 1 };
        assert_eq!(edits, [RichEdit::Replace { from: at, to: at, text: "か".into() }]);
        assert_eq!(changes(&world.take_events()), 1);
    }

    #[test]
    fn a_rich_editor_cancels_with_nothing_to_hear() {
        let mut world = World::new("test-composer");
        let editor = editor(&mut world);
        let before = caret(&mut world);
        world.tap(O, 0);
        world.tap(ESCAPE, 0);
        assert_eq!(world.ui.get(editor).unwrap().composing(), None);
        assert_eq!(caret(&mut world), before);
        assert!(world.ui.update(editor, |e, _| e.take_edits()).unwrap().is_empty());
        assert_eq!(changes(&world.take_events()), 0);
    }

    #[test]
    fn a_rich_editor_keeps_what_is_composed_when_it_loses_focus() {
        let mut world = World::new("test-composer");
        let editor = editor(&mut world);
        let root = world.ui.root();
        let button = world.ui.add(root, Button::new(m::save()));
        world.tap(O, 0);
        world.ui.focus(button);
        world.settle();
        let edits = world.ui.update(editor, |e, _| e.take_edits()).unwrap();
        let at = Place { block: 0, byte: 1 };
        assert_eq!(edits, [RichEdit::Replace { from: at, to: at, text: "お".into() }]);
        assert_eq!(world.ui.get(editor).unwrap().composing(), None);
    }

    #[test]
    fn a_rich_editor_composes_over_a_selection_without_losing_it_on_cancel() {
        let mut world = World::new("test-composer");
        let editor = editor(&mut world);
        let (from, to) = (Place { block: 0, byte: 0 }, Place { block: 0, byte: 1 });
        world.ui.update(editor, |e, _| e.set_selection(to, from));
        world.settle();
        world.tap(O, 0);
        world.tap(ESCAPE, 0);
        assert_eq!(world.ui.get(editor).unwrap().selection(), (to, from));
        world.tap(O, 0);
        world.tap(SPACE, 0);
        let edits = world.ui.update(editor, |e, _| e.take_edits()).unwrap();
        assert_eq!(edits, [RichEdit::Replace { from, to, text: "お".into() }]);
    }
}

#[test]
fn semantics_still_work_for_a_control_being_used_by_a_test() {
    let mut world = World::new("us");
    let field = world.field();
    world.ui.invoke(field.into(), Action::SetValue("x".into()));
    let info = world.ui.find(Role::TextField, "File name").unwrap();
    assert_eq!(info.value, "x");
}

#[test]
fn the_mouses_back_and_forward_buttons_reach_the_program_past_a_field() {
    let mut world = World::new("us");
    world.field();
    world.take_events();
    for logical in [Key::Back, Key::Forward] {
        let input = Input::Key { usage: 0, logical, state: KeyState::Press, mods: Mods::default() };
        let out = world.server.input(input);
        world.deliver(out);
        let got = unhandled(&world.take_events());
        assert_eq!(got, [(logical, Mods(0))]);
    }
}
