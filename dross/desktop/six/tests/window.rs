//! The window, driven as a user would, with a pretend disk.
mod common;
use common::World;
use oscar_six::vim::Mode;
use oscar_ui::{Headless, Input, Key, Mods, Role, Ui};

#[test]
fn opens_edits_and_saves() {
    let mut world = World::new();
    world.open("a.txt", "hello world\nsecond\n");
    assert_eq!(world.lines(), ["hello world", "second"]);
    world.keys("wiNEW <Esc>");
    assert_eq!(world.lines(), ["hello NEW world", "second"]);
    assert_eq!(world.app.vim.mode, Mode::Normal);
    world.keys(":w<CR>");
    assert_eq!(world.disk["a.txt"], b"hello NEW world\nsecond\n");
    assert!(world.status_says("Saved a.txt"));
    world.keys("u");
    assert_eq!(world.lines(), ["hello world", "second"]);
    world.keys("<C-r>");
    assert_eq!(world.lines(), ["hello NEW world", "second"]);
}

#[test]
fn the_view_says_what_the_buffer_holds() {
    let mut world = World::new();
    world.open("b.txt", "one\ntwo\n");
    world.keys("dd");
    assert_eq!(world.view_text(), "two\n");
}

#[test]
fn save_keeps_line_endings_and_a_missing_last_one() {
    let mut world = World::new();
    world.open("dos.txt", "a\r\nb\r\nc");
    assert_eq!(world.lines(), ["a", "b", "c"]);
    world.keys("jAx<Esc>:w<CR>");
    assert_eq!(world.disk["dos.txt"], b"a\r\nbx\r\nc");
    world.open("mixed.txt", "a\r\nb\nc\n");
    assert_eq!(world.lines(), ["a\r", "b", "c"]);
    world.keys(":w<CR>");
    assert_eq!(world.disk["mixed.txt"], b"a\r\nb\nc\n");
    world.open("empty.txt", "");
    world.keys(":w<CR>");
    assert_eq!(world.disk["empty.txt"], b"");
    world.keys("ix<Esc>:w<CR>");
    assert_eq!(world.disk["empty.txt"], b"x\n");
    world.keys("dd:w<CR>");
    assert_eq!(world.disk["empty.txt"], b"");
}

#[test]
fn a_file_that_is_not_text_is_refused() {
    let mut world = World::new();
    world.disk.insert(String::from("binary"), vec![0xff, 0xfe, 0x00, 0x41]);
    world.keys(":e binary<CR>");
    assert!(world.status_says("not a text file"));
    assert_eq!(world.lines(), [""]);
    // Its name doesn't stick, so saving can't take the empty buffer for it.
    assert!(world.app.vim.buffer().path.is_none());
}

#[test]
fn tabs_go_by_key_and_by_the_bar() {
    let mut world = World::new();
    world.open("a.txt", "A\n");
    world.keys(":tabnew b.txt<CR>");
    world.disk.insert(String::from("b.txt"), b"B\n".to_vec());
    assert_eq!(world.app.vim.tabs.len(), 2);
    assert_eq!(world.app.vim.tab, 1);
    world.keys("gt");
    assert_eq!(world.app.vim.tab, 0);
    assert_eq!(world.lines(), ["A"]);
    world.keys("gT");
    assert_eq!(world.app.vim.tab, 1);
    world.ui.input(Input::press(Key::PageUp, Mods(Mods::CTRL)));
    world.settle();
    assert_eq!(world.app.vim.tab, 0);
    world.ui.input(Input::press(Key::PageDown, Mods(Mods::CTRL)));
    world.settle();
    assert_eq!(world.app.vim.tab, 1);
    world.shortcut('t', false);
    assert_eq!(world.app.vim.tabs.len(), 3);
    assert_eq!(world.app.vim.tab, 2);
    world.shortcut('w', false);
    assert_eq!(world.app.vim.tabs.len(), 2);
}

#[test]
fn closing_unsaved_work_asks_first() {
    let mut world = World::new();
    world.open("a.txt", "A\n");
    world.keys("x");
    world.keys(":tabnew<CR>gt");
    world.shortcut('w', false);
    assert_eq!(world.app.vim.tabs.len(), 2, "not without asking");
    let discard = world.ui.dialog_window().unwrap().find(Role::Button, "Discard").unwrap();
    world.ui.dialog_window().unwrap().invoke(discard.id, oscar_ui::Action::Activate);
    world.settle();
    assert_eq!(world.app.vim.tabs.len(), 1);
}

#[test]
fn q_refuses_unsaved_work_in_plain_words() {
    let mut world = World::new();
    world.open("a.txt", "A\n");
    world.keys("x:q<CR>");
    assert!(!world.app.closed);
    assert!(world.status_says("Unsaved changes. Use :q! to discard."));
    world.keys(":q!<CR>");
    assert!(world.app.closed);
}

#[test]
fn clipboard_goes_by_super() {
    let mut world = World::new();
    world.open("a.txt", "one two\nthree\n");
    world.keys("viw");
    world.shortcut('c', false);
    assert_eq!(world.ui.clipboard(), "one");
    assert_eq!(world.app.vim.mode, Mode::Normal);
    world.keys("j0");
    world.shortcut('v', false);
    assert_eq!(world.lines(), ["one two", "onethree"]);
    world.keys("Ax<Esc>");
    world.shortcut('z', false);
    assert_eq!(world.lines(), ["one two", "onethree"]);
    world.shortcut('z', true);
    assert_eq!(world.lines(), ["one two", "onethreex"]);
    // Plain Ctrl-C and Ctrl-V are Vim's.
    world.keys("<C-c>");
    assert_eq!(world.ui.clipboard(), "one");
    world.keys("<C-v>");
    assert_eq!(world.app.vim.mode, Mode::Visual(oscar_six::vim::VisualKind::Block));
    world.keys("<Esc>\"+yy");
    assert_eq!(world.ui.clipboard(), "onethreex\n");
    world.keys("gg\"+P");
    assert_eq!(world.lines(), ["onethreex", "one two", "onethreex"]);
}

#[test]
fn a_drag_selects_and_a_click_moves() {
    let mut world = World::new();
    world.open("a.txt", "hello world\nsecond line\nthird\n");
    let view = world.ui.find(Role::TextField, "Code").unwrap();
    let (left, top) = (view.rect.x, view.rect.y);
    let row = 19;
    // The gutter is four cells of the view, then text.
    let cell = |column: i32| left + 32 + column * 8 + 4;
    world.ui.input(Input::Pointer { x: cell(2), y: top + row + 4, down: true });
    world.ui.input(Input::Pointer { x: cell(2), y: top + row + 4, down: false });
    world.settle();
    assert_eq!(world.cursor().0, 1);
    world.ui.input(Input::Pointer { x: cell(1), y: top + 4, down: true });
    world.settle();
    world.ui.input(Input::Pointer { x: cell(4), y: top + 4, down: true });
    world.settle();
    assert_eq!(world.app.vim.mode, Mode::Visual(oscar_six::vim::VisualKind::Char));
    world.ui.input(Input::Pointer { x: cell(4), y: top + 4, down: false });
    world.settle();
    world.keys("y");
    assert_eq!(world.app.vim.mode, Mode::Normal);
    assert_eq!(world.app.vim.register('"').unwrap().text().chars().count(), 4);
}

#[test]
fn composition_follows_the_mode() {
    let mut world = World::new();
    world.open("a.txt", "x\n");
    let enabled = |ui: &Ui<Headless>| ui.backend().text_states.last().map(|state| state.enabled);
    assert_eq!(enabled(&world.ui), Some(false));
    world.keys("i");
    assert_eq!(enabled(&world.ui), Some(true));
    let preedit = oscar_ui::Preedit { utf8: String::from("か"), cursor: Some(3), segments: vec![oscar_ui::PreeditSegment { len: 3, emphasis: false }] };
    world.ui.preedit(&preedit);
    world.settle();
    // Nothing goes in until it's committed.
    assert_eq!(world.lines(), ["x"]);
    world.ui.text("か");
    world.settle();
    assert_eq!(world.lines(), ["かx"]);
    world.keys("<Esc>");
    assert_eq!(enabled(&world.ui), Some(false));
    assert_eq!(world.lines(), ["かx"]);
}

#[test]
fn plain_keys_are_latin_in_normal_mode_and_what_they_type_in_insert() {
    let mut world = World::new();
    world.open("a.txt", "one two three\n");
    // Russian: ц is on W's key, usage 0x1a, and ш on I's, 0x0c.
    world.press_on_layout(0x1a, 'ц');
    assert_eq!(world.cursor(), (0, 4));
    world.press_on_layout(0x0c, 'ш');
    assert_eq!(world.app.vim.mode, Mode::Insert);
    world.press_on_layout(0x1a, 'ц');
    assert_eq!(world.lines(), ["one цtwo three"]);
}

#[test]
fn random_keys_cant_break_it() {
    let mut world = World::new();
    world.open("a.rs", "fn main() {\n    let x = 1; // one\n}\n\n/* more\n text */\nstruct S<T> { a: T }\n");
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move |limit: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % limit
    };
    use oscar_six::vim::Key as K;
    let special = [K::Esc, K::Enter, K::Tab, K::Backspace, K::Delete, K::Left, K::Right, K::Up, K::Down, K::Home, K::End, K::PageUp, K::PageDown];
    let controls = "rwvcaxdueyfbogl[";
    let plain: Vec<char> = "aAbBcCdDeEfFgGhHiIjJkKlLmMnNoOpPqQrRsStTuUvVwWxXyYzZ0123456789 ~!@#$%^&*()-_=+[]{}\\|;:'\",<.>/?`é日本\u{301}".chars().collect();
    for round in 0..4000 {
        match next(14) {
            0..=8 => world.press(K::Char(plain[next(plain.len() as u64) as usize])),
            9 | 10 => world.press(special[next(special.len() as u64) as usize]),
            11 => {
                let c = controls.as_bytes()[next(controls.len() as u64) as usize] as char;
                world.press(K::Ctrl(c));
            }
            12 => world.ui.input(Input::Wheel { x: 200, y: 200, delta: next(5) as i32 - 2 }),
            _ => {
                let (x, y) = (next(900) as i32, next(640) as i32);
                world.ui.input(Input::Pointer { x, y, down: true });
                world.ui.input(Input::Pointer { x, y, down: false });
                world.settle();
            }
        }
        // Don't let it close the window, or spend its time in one tab with nothing in it.
        if world.app.closed {
            world.app.closed = false;
        }
        if round % 200 == 0 {
            world.keys("<Esc><Esc>");
        }
    }
    world.ui.frame().unwrap();
}
