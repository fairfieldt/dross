//! A test for each key that isn't Vim's, or that Vim's answer can't settle here: the desktop's Super keys, tabs, panes and files, and
//! what depends on the window's height. Vim's own keys are in `oracle/bindings.txt`.
mod common;
use common::World;
use oscar_six::vim::Mode;
use oscar_ui::{Input, Key, KeyState, Mods, Role};

fn many_lines(count: usize) -> String {
    (0..count).map(|n| format!("line {n}\n")).collect()
}

fn ctrl(world: &mut World, key: Key) {
    world.ui.input(Input::press(key, Mods(Mods::CTRL)));
    world.ui.input(Input::Key { usage: 0, logical: key, state: KeyState::Release, mods: Mods(Mods::CTRL) });
    world.settle();
}

fn rows(world: &World) -> usize {
    world.app.vim.window().rows
}

fn top(world: &World) -> usize {
    world.app.vim.window().top
}

#[test]
fn super_s_saves() {
    let mut world = World::new();
    world.open("a.txt", "one\n");
    world.keys("x");
    world.shortcut('s', false);
    assert_eq!(world.disk["a.txt"], b"ne\n");
    assert!(!world.app.vim.buffer().modified());
}

#[test]
fn super_shift_s_asks_for_a_name() {
    let mut world = World::new();
    world.open("a.txt", "one\n");
    world.shortcut('s', true);
    assert!(world.dialog.is_some());
}

#[test]
fn super_o_opens_the_file_window() {
    let mut world = World::new();
    world.shortcut('o', false);
    assert!(world.dialog.is_some());
}

#[test]
fn super_t_and_super_n_make_a_tab() {
    let mut world = World::new();
    world.shortcut('t', false);
    assert_eq!(world.app.vim.tabs.len(), 2);
    world.shortcut('n', false);
    assert_eq!(world.app.vim.tabs.len(), 3);
    assert_eq!(world.app.vim.tab, 2);
}

#[test]
fn super_w_closes_a_tab_and_super_q_quits() {
    let mut world = World::new();
    world.shortcut('t', false);
    world.shortcut('w', false);
    assert_eq!(world.app.vim.tabs.len(), 1);
    assert!(!world.app.closed);
    world.shortcut('q', false);
    assert!(world.app.closed);
}

#[test]
fn super_q_asks_about_unsaved_work() {
    let mut world = World::new();
    world.open("a.txt", "one\n");
    world.keys("x");
    world.shortcut('q', false);
    assert!(!world.app.closed);
    assert!(world.ui.dialog_window().is_some());
}

#[test]
fn super_c_x_and_v_work_in_every_mode() {
    let mut world = World::new();
    world.open("a.txt", "one two\nthree\n");
    // Nothing selected: the line.
    world.shortcut('c', false);
    assert_eq!(world.ui.clipboard(), "one two\n");
    world.keys("viw");
    world.shortcut('x', false);
    assert_eq!(world.ui.clipboard(), "one");
    assert_eq!(world.lines(), [" two", "three"]);
    assert_eq!(world.app.vim.mode, Mode::Normal);
    // In Insert mode, it stays there and goes in as typed.
    world.keys("A");
    world.shortcut('v', false);
    assert_eq!(world.lines(), [" twoone", "three"]);
    assert_eq!(world.app.vim.mode, Mode::Insert);
    world.keys("<Esc>");
}

#[test]
fn super_z_is_the_same_undo_as_u() {
    let mut world = World::new();
    world.open("a.txt", "one\n");
    world.keys("x");
    world.shortcut('z', false);
    assert_eq!(world.lines(), ["one"]);
    world.keys("<C-r>");
    assert_eq!(world.lines(), ["ne"]);
    world.keys("u");
    world.shortcut('z', true);
    assert_eq!(world.lines(), ["ne"]);
}

#[test]
fn super_f_and_g_search() {
    let mut world = World::new();
    world.open("a.txt", "one\nneedle\nother\nneedle\n");
    world.shortcut('f', false);
    assert_eq!(world.app.vim.mode, Mode::CmdLine);
    world.ui.type_text("needle");
    world.settle();
    world.keys("<CR>");
    assert_eq!(world.cursor(), (1, 0));
    world.shortcut('g', false);
    assert_eq!(world.cursor(), (3, 0));
}

#[test]
fn a_search_being_typed_shows_where_it_lands_and_escape_comes_back() {
    let mut world = World::new();
    let mut text = many_lines(200);
    text.push_str("needle\n");
    world.open("a.txt", &text);
    world.keys("/need");
    assert_eq!(world.cursor(), (200, 0));
    assert!(top(&world) > 150, "the view goes there");
    world.keys("<Esc>");
    assert_eq!(world.cursor(), (0, 0));
    assert_eq!(top(&world), 0);
    world.keys("/need<CR>");
    assert_eq!(world.cursor(), (200, 0));
}

#[test]
fn super_p_finds_a_file_and_super_shift_f_finds_in_the_project() {
    let mut world = World::new();
    world.disk.insert(String::from("a.txt"), b"needle\n".to_vec());
    world.shortcut('p', false);
    assert!(world.ui.find(Role::List, "Results").is_some());
    world.keys("<Esc>");
    world.shortcut('f', true);
    world.ui.type_text("needle");
    world.settle();
    world.ui.input(Input::press(Key::Enter, Mods::default()));
    world.settle();
    assert_eq!(world.ui.find(Role::List, "Results").unwrap().items.len(), 1);
}

#[test]
fn super_b_shows_the_files_and_super_shift_b_builds() {
    let mut world = World::new();
    world.disk.insert(String::from("a.txt"), b"x\n".to_vec());
    world.shortcut('b', false);
    assert_eq!(world.ui.find(Role::List, "Files").unwrap().items.len(), 1);
    world.shortcut('b', true);
    assert!(world.asked.iter().any(|ask| matches!(ask, six_run::Ask::Start { terminal: Some(_), .. })));
}

#[test]
fn tabs_go_by_every_key() {
    let mut world = World::new();
    world.keys(":tabnew<CR>:tabnew<CR>");
    assert_eq!(world.app.vim.tab, 2);
    world.keys("gt");
    assert_eq!(world.app.vim.tab, 0);
    world.keys("gT");
    assert_eq!(world.app.vim.tab, 2);
    world.keys("2gt");
    assert_eq!(world.app.vim.tab, 1);
    ctrl(&mut world, Key::PageDown);
    assert_eq!(world.app.vim.tab, 2);
    ctrl(&mut world, Key::PageUp);
    assert_eq!(world.app.vim.tab, 1);
    world.keys(":tabn<CR>");
    assert_eq!(world.app.vim.tab, 2);
    world.keys(":tabp<CR>");
    assert_eq!(world.app.vim.tab, 1);
    world.keys(":tabfirst<CR>");
    assert_eq!(world.app.vim.tab, 0);
    world.keys(":tablast<CR>");
    assert_eq!(world.app.vim.tab, 2);
    world.keys(":tabclose<CR>");
    assert_eq!(world.app.vim.tabs.len(), 2);
    world.keys(":tabonly<CR>");
    assert_eq!(world.app.vim.tabs.len(), 1);
    world.keys(":tabe b.txt<CR>");
    assert_eq!(world.app.vim.tabs.len(), 2);
    assert_eq!(world.app.vim.buffer().path.as_deref(), Some("b.txt"));
}

#[test]
fn ctrl_tab_leaves_the_code_view_and_tab_stays_in_it() {
    let mut world = World::new();
    world.open("a.txt", "one\n");
    world.keys("i<Tab><Esc>");
    assert_eq!(world.lines(), ["    one"], "Tab belongs to the text");
    assert!(world.ui.find(Role::TextField, "Code").unwrap().focused);
    // Somewhere to go.
    world.shortcut('b', false);
    ctrl(&mut world, Key::Tab);
    assert!(!world.ui.find(Role::TextField, "Code").unwrap().focused);
}

#[test]
fn ctrl_w_goes_between_panes_by_where_they_are() {
    let mut world = World::new();
    world.open("a.txt", "one\n");
    // Side by side, with the left one split.
    world.keys(":vs<CR>");
    let right = {
        let mut panes = Vec::new();
        world.app.vim.tabs[0].layout.panes(&mut panes);
        panes[1]
    };
    world.keys(":sp<CR>");
    let (top_left, bottom_left) = {
        let mut panes = Vec::new();
        world.app.vim.tabs[0].layout.panes(&mut panes);
        (panes[0], panes[1])
    };
    let now = |world: &World| world.app.vim.window_id();
    assert_eq!(now(&world), top_left);
    world.keys("<C-w>j");
    assert_eq!(now(&world), bottom_left);
    world.keys("<C-w>k");
    assert_eq!(now(&world), top_left);
    world.keys("<C-w>k");
    assert_eq!(now(&world), top_left, "nothing above");
    world.keys("<C-w>l");
    assert_eq!(now(&world), right);
    world.keys("<C-w>h");
    assert_eq!(now(&world), top_left, "the first of the two beside it");
    world.keys("<C-w>t");
    assert_eq!(now(&world), top_left);
    world.keys("<C-w>b");
    assert_eq!(now(&world), right);
    world.keys("<C-w>p");
    assert_eq!(now(&world), top_left, "where it was before");
    world.keys("<C-w>w");
    assert_eq!(now(&world), bottom_left);
    world.keys("<C-w>W");
    assert_eq!(now(&world), top_left);
    world.keys("3<C-w>w");
    assert_eq!(now(&world), right);
}

#[test]
fn ctrl_w_splits_and_closes() {
    let mut world = World::new();
    let panes = |world: &World| {
        let mut panes = Vec::new();
        world.app.vim.tabs[world.app.vim.tab].layout.panes(&mut panes);
        panes.len()
    };
    world.open("a.txt", "one\n");
    world.keys("<C-w>s");
    assert_eq!(panes(&world), 2);
    world.keys("<C-w>v");
    assert_eq!(panes(&world), 3);
    world.keys("<C-w>n");
    assert_eq!(panes(&world), 4);
    assert!(world.app.vim.buffer().path.is_none());
    world.keys("<C-w>c");
    assert_eq!(panes(&world), 3);
    world.keys("<C-w>q");
    assert_eq!(panes(&world), 2);
    world.keys("<C-w>o");
    assert_eq!(panes(&world), 1);
    world.keys(":sp<CR>:vs<CR>:new<CR>:vnew<CR>");
    assert_eq!(panes(&world), 5);
    world.keys(":close<CR>");
    assert_eq!(panes(&world), 4);
    world.keys(":only<CR>");
    assert_eq!(panes(&world), 1);
}

#[test]
fn files_and_buffers_go_by_ex() {
    let mut world = World::new();
    world.open("a.txt", "A\n");
    world.open("b.txt", "B\n");
    world.keys(":bp<CR>");
    assert_eq!(world.lines(), ["A"]);
    world.keys(":bn<CR>");
    assert_eq!(world.lines(), ["B"]);
    world.keys(":b a.txt<CR>");
    assert_eq!(world.lines(), ["A"]);
    world.keys("<C-^>");
    assert_eq!(world.lines(), ["B"]);
    world.keys("x:e!<CR>");
    assert_eq!(world.lines(), ["B"], "back to what's on the disk");
    world.keys(":enew<CR>");
    assert!(world.app.vim.buffer().path.is_none());
    world.keys("<C-^>");
    world.keys(":bd<CR>");
    assert_ne!(world.app.vim.buffer().path.as_deref(), Some("b.txt"));
}

#[test]
fn an_ex_count_past_the_last_line_stops_there() {
    let most = usize::MAX;
    let mut world = World::new();
    world.open("a.txt", "one\ntwo\nthree\n");
    world.keys(&format!(":2y {most}<CR>Gp"));
    assert_eq!(world.lines(), ["one", "two", "three", "two", "three"]);
    world.keys(&format!(":2s/two/2/ {most}<CR>"));
    assert_eq!(world.lines(), ["one", "2", "three", "2", "three"]);
    world.keys(&format!(":1j {most}<CR>"));
    assert_eq!(world.lines(), ["one 2 three 2 three"]);
}

#[test]
fn saving_and_quitting_go_by_ex_and_by_zz() {
    let write_and_close = |keys: &str| {
        let mut world = World::new();
        world.open("a.txt", "one\n");
        world.keys("x");
        world.keys(keys);
        assert_eq!(world.disk["a.txt"], b"ne\n", "{keys}");
        assert!(world.app.closed, "{keys}");
    };
    for keys in [":wq<CR>", ":x<CR>", "ZZ", ":wqa<CR>"] {
        write_and_close(keys);
    }
    let mut world = World::new();
    world.open("a.txt", "one\n");
    world.keys("xZQ");
    assert_eq!(world.disk["a.txt"], b"one\n");
    assert!(world.app.closed);
    let mut world = World::new();
    world.open("a.txt", "one\n");
    world.open("b.txt", "two\n");
    world.keys(":tabnew a.txt<CR>x:wa<CR>");
    assert_eq!(world.disk["a.txt"], b"ne\n");
    world.keys(":qa<CR>");
    assert!(world.app.closed);
}

#[test]
fn counts_of_lines_on_the_window() {
    let mut world = World::new();
    world.open("a.txt", &many_lines(1000));
    let shown = rows(&world);
    assert!(shown > 10);
    let half = shown / 2;
    world.keys("L");
    assert_eq!(world.cursor().0, shown - 1);
    world.keys("M");
    assert_eq!(world.cursor().0, (shown - 1) / 2);
    world.keys("H");
    assert_eq!(world.cursor().0, 0);
    world.keys("<C-d>");
    assert_eq!(world.cursor().0, half);
    assert_eq!(top(&world), half);
    world.keys("<C-u>");
    assert_eq!(world.cursor().0, 0);
    assert_eq!(top(&world), 0);
    world.keys("<C-f>");
    assert_eq!(top(&world), shown - 2, "keeps two lines");
    world.keys("<C-b>");
    assert_eq!(top(&world), 0);
    world.keys("gg<C-e>");
    assert_eq!(top(&world), 1);
    assert_eq!(world.cursor().0, 1, "keeps the cursor on the window");
    world.keys("<C-y>");
    assert_eq!(top(&world), 0);
}

#[test]
fn z_puts_the_cursor_where_it_says() {
    let mut world = World::new();
    world.open("a.txt", &many_lines(1000));
    let shown = rows(&world);
    world.keys("500Gzt");
    assert_eq!(top(&world), 499);
    world.keys("zb");
    assert_eq!(top(&world), 499 + 1 - shown);
    world.keys("zz");
    assert_eq!(top(&world), 499 - (shown - 1) / 2);
    world.keys("z<CR>");
    assert_eq!(top(&world), 499);
    world.keys("z-");
    assert_eq!(top(&world), 499 + 1 - shown);
    world.keys("z.");
    assert_eq!(top(&world), 499 - (shown - 1) / 2);
}

#[test]
fn page_keys_move_a_view_and_keep_one_cell_one_cell() {
    let mut world = World::new();
    world.open("a.txt", &many_lines(1000));
    world.ui.frame().unwrap();
    world.keys("l");
    let damage: u64 = world.ui.backend().last_damage.iter().map(|rect| rect.w as u64 * rect.h as u64).sum();
    assert!(damage < 1000, "moving one cell repainted {damage} pixels");
    world.press(oscar_six::vim::Key::PageDown);
    assert!(top(&world) > 0);
    world.press(oscar_six::vim::Key::PageUp);
    assert_eq!(top(&world), 0);
}

#[test]
fn the_menus_hold_what_the_keys_do() {
    let mut world = World::new();
    world.open("a.txt", "one\n");
    world.keys("x");
    let click = |world: &mut World, x: i32, y: i32| {
        world.ui.input(Input::Pointer { x, y, down: false });
        world.ui.input(Input::Pointer { x, y, down: true });
        world.ui.input(Input::Pointer { x, y, down: false });
        world.settle();
    };
    let bar = world.ui.describe().into_iter().find(|info| info.role == Role::MenuBar).unwrap().rect;
    click(&mut world, bar.x + 8, bar.y + 8);
    let menu = world.ui.describe().into_iter().find(|info| info.role == Role::Menu).expect("File");
    let names: Vec<&str> = menu.items.iter().map(|item| item.name.as_str()).collect();
    for name in ["New Tab", "Open...", "Save", "Save As...", "Close Tab", "Quit"] {
        assert!(names.contains(&name), "{name} in {names:?}");
    }
    // Quit is at the bottom, and it asks as Super-Q does.
    click(&mut world, menu.rect.x + 8, menu.rect.y + menu.rect.h as i32 - 8);
    assert!(!world.app.closed);
    assert!(world.ui.dialog_window().is_some());
}

#[test]
fn the_title_comes_from_the_catalog() {
    let mut world = World::sized(900, 640, "en-XA");
    world.keys("ix<Esc>");
    let title = world.app.title(world.ui.intl());
    let title = world.ui.intl().format(&title);
    assert!(!title.contains("Untitled"), "{title}");
    assert!(title.contains('*'), "{title}");
}

#[test]
fn in_a_right_to_left_language_the_code_still_runs_left_to_right() {
    let mut world = World::sized(900, 640, "ar-XB");
    world.open("a.txt", "hello world\nsecond line\n");
    let view = world.ui.describe().into_iter().find(|info| info.role == Role::TextField).unwrap();
    // Going right along the view is going along the line, whichever way the window around it runs.
    let click = |world: &mut World, x: i32| {
        world.ui.input(Input::Pointer { x, y: view.rect.y + 5, down: false });
        world.ui.input(Input::Pointer { x, y: view.rect.y + 5, down: true });
        world.ui.input(Input::Pointer { x, y: view.rect.y + 5, down: false });
        world.settle();
        world.cursor().1
    };
    let left = click(&mut world, view.rect.x + 60);
    let right = click(&mut world, view.rect.x + 90);
    assert!(right > left, "{left} and {right}");
    world.keys("0l");
    assert_eq!(world.cursor(), (0, 1));
    world.keys("wdw");
    assert_eq!(world.lines()[0], "hello ");
}
