//! What reaches the backend through damage must be what a full repaint shows, and little must be damaged when little
//! changed. Deterministic: a failure says its seed and step. `TERM_FUZZ_ROUNDS` raises the count for a long run.
use oscar_desktop::protocol::{Input, Key, Mods};
use oscar_intl::Intl;
use oscar_term::{Request, Tabs};
use oscar_text::{Direction, Family, Style, TextSystem};
use oscar_ui::{BackendEvent, Event, Headless, Rect, Role, Ui, UiOptions};
use std::{env, fs, path::Path};

// One size for both scales, so that scale 2 is a real window and not the smallest one.
const WIDTH: u32 = 800;
const HEIGHT: u32 = 500;

fn text() -> TextSystem {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut text = TextSystem::new(1 << 20);
    // The emoji are a cell and a half wide, and the only fonts here with something that wide.
    for font in ["NotoSans-Regular", "NotoSansMono-Regular", "NotoEmoji-Regular"] {
        let bytes = fs::read(dir.join(format!("fonts/{font}.ttf"))).unwrap();
        text.register(Box::leak(bytes.into_boxed_slice()));
    }
    text
}
fn opened(scale: u32) -> (Ui<Headless>, Tabs) {
    let options = UiOptions { width: WIDTH, height: HEIGHT, scale: scale.into(), text: text(), intl: Intl::new(&["en"]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let mut tabs = Tabs::build(&mut ui);
    settle(&mut ui, &mut tabs);
    tabs.take_requests();
    (ui, tabs)
}
fn settle(ui: &mut Ui<Headless>, tabs: &mut Tabs) {
    let now = ui.backend().clock;
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => return,
            event => tabs.handle(ui, event),
        }
    }
}
/// Bytes from the shell of the first tab, shown.
fn output(ui: &mut Ui<Headless>, tabs: &mut Tabs, bytes: &str) {
    tabs.output(ui, 1, bytes.as_bytes());
    settle(ui, tabs);
}
/// Everything drawn again on a new canvas, from what the terminals hold now, against what the backend had.
fn matches_a_full_repaint(ui: &mut Ui<Headless>, tabs: &mut Tabs, at: &str) {
    settle(ui, tabs);
    let shown = ui.backend().pixels.clone();
    for number in 1..16 {
        tabs.output(ui, number, b"");
    }
    let (width, height) = (ui.canvas().width(), ui.canvas().height());
    ui.backend_mut().pending.push_back(BackendEvent::Resize { width, height });
    settle(ui, tabs);
    let full = &ui.backend().pixels;
    if let Some(wrong) = shown.iter().zip(full).position(|(a, b)| a != b) {
        let (x, y) = (wrong as u32 % width, wrong as u32 / width);
        panic!("{at}: pixel {x}, {y} shows {:06x}, and a full repaint shows {:06x}", shown[wrong], full[wrong]);
    }
}
fn area(rects: &[Rect]) -> u64 {
    rects.iter().map(|r| r.w as u64 * r.h as u64).sum()
}
/// A cell's size in physical pixels, as the terminal measures it.
fn cell(scale: u32) -> (u32, u32) {
    let style = Style { size: 13 * scale, family: Family::Mono, direction: Direction::Ltr, ..Style::default() };
    let probe = text().layout("M", &style, None);
    (probe.width(), probe.height())
}

#[test]
fn a_key_damages_nothing_until_it_is_echoed_and_then_two_cells() {
    for scale in [1, 2] {
        let (mut ui, mut tabs) = opened(scale);
        let (cell_w, cell_h) = cell(scale);
        output(&mut ui, &mut tabs, "$ ");
        let frames = ui.backend().frames;
        ui.type_text("a");
        settle(&mut ui, &mut tabs);
        assert_eq!(ui.backend().frames, frames, "a key with no echo yet");
        assert!(matches!(tabs.take_requests()[..], [Request::Write(1, _)]));
        output(&mut ui, &mut tabs, "a");
        assert_eq!(ui.backend().frames, frames + 1);
        let damage = ui.backend().last_damage.clone();
        assert_eq!(damage.len(), 1, "{damage:?}");
        assert_eq!((damage[0].w, damage[0].h), (2 * cell_w, cell_h), "the letter's cell and the next");
        matches_a_full_repaint(&mut ui, &mut tabs, "after a key");
    }
}

#[test]
fn hiding_the_cursor_damages_only_its_cell() {
    let (mut ui, mut tabs) = opened(1);
    let (cell_w, cell_h) = cell(1);
    output(&mut ui, &mut tabs, "$ ");
    for bytes in ["\x1b[?25l", "\x1b[?25h"] {
        output(&mut ui, &mut tabs, bytes);
        assert_eq!(area(&ui.backend().last_damage), (cell_w * cell_h) as u64);
        matches_a_full_repaint(&mut ui, &mut tabs, bytes);
        output(&mut ui, &mut tabs, bytes);
    }
}

#[test]
fn the_window_losing_focus_damages_only_the_cursor() {
    let (mut ui, mut tabs) = opened(1);
    let (cell_w, cell_h) = cell(1);
    output(&mut ui, &mut tabs, "$ ");
    for focused in [false, true] {
        ui.backend_mut().pending.push_back(BackendEvent::Focus(focused));
        settle(&mut ui, &mut tabs);
        assert_eq!(area(&ui.backend().last_damage), (cell_w * cell_h) as u64);
        matches_a_full_repaint(&mut ui, &mut tabs, "focus");
    }
}

#[test]
fn a_plain_list_of_files_damages_one_rectangle_of_its_rows() {
    let (mut ui, mut tabs) = opened(1);
    let (cell_w, cell_h) = cell(1);
    output(&mut ui, &mut tabs, "$ ls\r\n");
    let list = (0..12).map(|i| format!("file-{i:02}.txt\r\n")).collect::<String>() + "$ ";
    output(&mut ui, &mut tabs, &list);
    let damage = ui.backend().last_damage.clone();
    assert_eq!(damage.len(), 1, "{damage:?}");
    assert_eq!(damage[0].h, 13 * cell_h);
    assert_eq!(damage[0].w, 11 * cell_w);
    matches_a_full_repaint(&mut ui, &mut tabs, "a plain ls");
}

#[test]
fn rewriting_the_same_text_presents_nothing() {
    let (mut ui, mut tabs) = opened(1);
    output(&mut ui, &mut tabs, "\x1b[Hone\r\ntwo\r\nthree");
    let frames = ui.backend().frames;
    output(&mut ui, &mut tabs, "\x1b[2J\x1b[Hone\r\ntwo\r\nthree");
    assert_eq!(ui.backend().frames, frames);
}

#[test]
fn scrolling_damages_the_whole_grid_and_cells_far_apart_damage_a_rectangle_each() {
    let (mut ui, mut tabs) = opened(1);
    let (cell_w, cell_h) = cell(1);
    let (cols, rows) = tabs.grid_of(&ui, 1).unwrap();
    let lines: String = (0..rows * 2).map(|i| format!("\r\nline {i}")).collect();
    output(&mut ui, &mut tabs, &lines);
    output(&mut ui, &mut tabs, "\r\nnext");
    let damage = ui.backend().last_damage.clone();
    assert_eq!(damage.len(), 1, "{damage:?}");
    assert_eq!(damage[0].h, rows as u32 * cell_h);
    assert!(damage[0].w < cols as u32 * cell_w, "lines reach only so far");

    output(&mut ui, &mut tabs, "\x1b[2J\x1b[1;1Ha\x1b[9;9Hb\x1b[18;18Hc\x1b[?25l");
    output(&mut ui, &mut tabs, "\x1b[1;1Hx\x1b[9;9Hy\x1b[18;18Hz");
    assert_eq!(ui.backend().last_damage.len(), 3);
    assert_eq!(area(&ui.backend().last_damage), 3 * (cell_w * cell_h) as u64);
    matches_a_full_repaint(&mut ui, &mut tabs, "scattered");

    // Too many for that: all of it.
    let every_other: String = (0..12).map(|row| format!("\x1b[{};3Hq", row * 2 + 1)).collect();
    output(&mut ui, &mut tabs, &every_other);
    assert_eq!(ui.backend().last_damage.len(), 1);
    assert!(ui.backend().last_damage[0].h >= rows as u32 * cell_h);
    matches_a_full_repaint(&mut ui, &mut tabs, "many places");
}

#[test]
fn the_history_view_shows_and_typing_returns_from_it() {
    for scale in [1, 2] {
        let (mut ui, mut tabs) = opened(scale);
        let (_, rows) = tabs.grid_of(&ui, 1).unwrap();
        let lines: String = (0..rows * 3).map(|i| format!("line {i}\r\n")).collect();
        output(&mut ui, &mut tabs, &lines);
        ui.input(Input::press(Key::PageUp, Mods(Mods::SHIFT)));
        matches_a_full_repaint(&mut ui, &mut tabs, "into the history");
        let row: Vec<String> = screen_lines(&mut ui);
        assert_ne!(row.last().unwrap(), "", "history fills the screen");
        // All the way back, and then a key that can't go further has nothing to redraw.
        for _ in 0..30 {
            ui.input(Input::press(Key::PageUp, Mods(Mods::SHIFT)));
            settle(&mut ui, &mut tabs);
        }
        let frames = ui.backend().frames;
        ui.input(Input::press(Key::PageUp, Mods(Mods::SHIFT)));
        settle(&mut ui, &mut tabs);
        assert_eq!(ui.backend().frames, frames);
        ui.input(Input::Wheel { x: 100, y: 100, delta: -1 });
        matches_a_full_repaint(&mut ui, &mut tabs, "the wheel");
        ui.type_text("a");
        matches_a_full_repaint(&mut ui, &mut tabs, "back to the end");
    }
}
fn screen_lines(ui: &mut Ui<Headless>) -> Vec<String> {
    let info = ui.describe().into_iter().find(|i| i.role == Role::Terminal && i.rect.w != 0).unwrap();
    info.value.lines().map(String::from).collect()
}

#[test]
fn the_alternate_screen_comes_and_goes() {
    for scale in [1, 2] {
        let (mut ui, mut tabs) = opened(scale);
        output(&mut ui, &mut tabs, "before\r\n$ ");
        output(&mut ui, &mut tabs, "\x1b[?1049h\x1b[H\x1b[44mfull screen\x1b[0m\x1b[5;5Hprogram");
        matches_a_full_repaint(&mut ui, &mut tabs, "on the alternate screen");
        output(&mut ui, &mut tabs, "\x1b[?1049l");
        matches_a_full_repaint(&mut ui, &mut tabs, "off the alternate screen");
        assert_eq!(screen_lines(&mut ui)[0], "before");
    }
}

#[test]
fn a_resize_shows_the_new_grid() {
    for scale in [1, 2] {
        let (mut ui, mut tabs) = opened(scale);
        output(&mut ui, &mut tabs, "some text\r\nand more\r\n$ ");
        for (width, height) in [(1000, 700), (500, 400), (800, 500)] {
            ui.backend_mut().pending.push_back(BackendEvent::Resize { width, height });
            settle(&mut ui, &mut tabs);
            matches_a_full_repaint(&mut ui, &mut tabs, "a resize");
            output(&mut ui, &mut tabs, "a");
            matches_a_full_repaint(&mut ui, &mut tabs, "a key after a resize");
        }
    }
}

#[test]
fn a_hidden_tab_changes_nothing_until_it_shows() {
    let (mut ui, mut tabs) = opened(1);
    output(&mut ui, &mut tabs, "first");
    ui.input(Input::press(Key::Character('t'), Mods(Mods::CTRL | Mods::SHIFT)));
    settle(&mut ui, &mut tabs);
    tabs.output(&mut ui, 2, b"second");
    settle(&mut ui, &mut tabs);
    let frames = ui.backend().frames;
    tabs.output(&mut ui, 1, b" and more");
    settle(&mut ui, &mut tabs);
    assert_eq!(ui.backend().frames, frames, "the first tab is hidden");
    ui.input(Input::press(Key::PageUp, Mods(Mods::CTRL)));
    matches_a_full_repaint(&mut ui, &mut tabs, "the first tab again");
    assert!(screen_lines(&mut ui)[0].starts_with("first and more"));
}

#[test]
fn what_draws_past_its_cell_goes_when_the_cell_changes() {
    for scale in [1, 2] {
        let (mut ui, mut tabs) = opened(scale);
        let (cell_w, cell_h) = cell(scale);
        let writes = [
            // An emoji is wider than its cell, and its neighbor is drawn over the part that's past it.
            "\x1b[3;5H\u{1F600}x\x1b[3;5H",
            "\x1b[3;5H \x1b[3;5H\u{1F680}",
            "\x1b[3;6H \x1b[3;5H ",
            // A combining mark in a cell of its own draws back over the cell before.
            "\x1b[5;5He\u{301}",
            "\x1b[5;6H ",
            "\x1b[5;6H\u{323}\x1b[5;5Ha",
            // A letter with marks above it is taller than a row of this font, over the row above.
            "\x1b[6;5Hq\x1b[7;5H\u{1EA4}\x1b[6;6Hq",
            "\x1b[7;5H ",
            "\x1b[6;5H\x1b[44m \x1b[0m\x1b[7;5H\u{1EA4}",
            // The cursor draws a glyph on top of itself, past the cell.
            "\x1b[9;5H\u{1F600}\x1b[9;5H",
            "\x1b[9;9H",
            "\x1b[9;5H",
            "\x1b[?25l",
            "\x1b[?25h",
        ];
        for bytes in writes {
            output(&mut ui, &mut tabs, bytes);
            matches_a_full_repaint(&mut ui, &mut tabs, &format!("scale {scale}: {bytes:?}"));
        }
        // These prove the cases above were what they say: an emoji now damages more than its cell.
        output(&mut ui, &mut tabs, "\x1b[12;5H\u{1F600}\x1b[?25l");
        assert!(area(&ui.backend().last_damage) > (2 * cell_w * cell_h) as u64, "{:?}", ui.backend().last_damage);
    }
}

// A glyph that draws one way past its cell, alone in a new window so that nothing else has made damage bigger: when only
// the cell it draws over changes, that glyph must be drawn again.
#[test]
fn a_cell_changing_draws_again_the_glyph_that_draws_over_it() {
    for scale in [1, 2] {
        for (glyph, neighbor, wider) in [
            ("\x1b[3;5H\u{1F600}", "\x1b[3;6Hx", true),
            ("\x1b[3;6H\u{301}", "\x1b[3;5Hx", true),
            ("\x1b[7;5H\u{1EA4}", "\x1b[6;5Hx", false),
            ("\x1b[6;5H\u{2E10}", "\x1b[7;5Hx", false),
        ] {
            let (mut ui, mut tabs) = opened(scale);
            let (cell_w, cell_h) = cell(scale);
            output(&mut ui, &mut tabs, "\x1b[?25l");
            output(&mut ui, &mut tabs, glyph);
            matches_a_full_repaint(&mut ui, &mut tabs, &format!("scale {scale}: {glyph:?}"));
            output(&mut ui, &mut tabs, neighbor);
            let damage = ui.backend().last_damage.clone();
            assert_eq!(damage.len(), 1, "{damage:?}");
            let (w, h) = (damage[0].w, damage[0].h);
            assert!(if wider { w > cell_w && h == cell_h } else { w == cell_w && h > cell_h }, "{glyph:?}: {damage:?}");
            matches_a_full_repaint(&mut ui, &mut tabs, &format!("scale {scale}: {neighbor:?} by {glyph:?}"));
        }
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }
}
/// Characters that draw past their cells, and ordinary ones.
const CHARACTERS: &[&str] = &["\u{1F600}", "\u{1F680}", "\u{301}", "\u{323}", "\u{1EA4}", "\u{2E10}", "\u{FB03}", "é", "g", "W", "_", "|", " "];

/// One thing a program prints.
fn sequence(rng: &mut Rng) -> String {
    let (a, b) = (rng.below(30) + 1, rng.below(100) + 1);
    match rng.below(18) {
        0 => format!("\x1b[{a};{b}H"),
        1 => format!("\x1b[{}m", [0, 1, 7, 27, 31, 42, 39, 49, 95, 104][rng.below(10) as usize]),
        2 => format!("\x1b[48;5;{b}m"),
        3 => format!("\x1b[{}J", rng.below(4)),
        4 => format!("\x1b[{}K", rng.below(3)),
        5 => format!("\x1b[{}X", rng.below(12)),
        6 => format!("\x1b[{}{}", rng.below(4), ["S", "T"][rng.below(2) as usize]),
        7 => format!("\x1b[{a};{b}r"),
        8 => String::from(["\x1bM", "\x1bD", "\x1bE", "\x1b7", "\x1b8"][rng.below(5) as usize]),
        9 => String::from(["\x1b[?25l", "\x1b[?25h"][rng.below(2) as usize]),
        10 => String::from(["\x1b[?1049h", "\x1b[?1049l"][rng.below(2) as usize]),
        11 => String::from(if rng.below(20) == 0 { "\x1bc" } else { "\r\n" }),
        12 | 13 => (0..rng.below(4)).map(|_| CHARACTERS[rng.below(CHARACTERS.len() as u64) as usize]).collect(),
        14 => format!("\x1b[{}{}", rng.below(6), ["A", "B", "C", "D"][rng.below(4) as usize]),
        // Too many places for a rectangle each.
        15 => (0..14).map(|row| format!("\x1b[{};{}H{}", row * 2 + 1, rng.below(50) + 1, (b'a' + rng.below(26) as u8) as char)).collect(),
        _ => (0..rng.below(40)).map(|_| (b' ' + rng.below(95) as u8) as char).collect(),
    }
}

/// The number of the tab showing.
fn showing(ui: &mut Ui<Headless>, tabs: &Tabs) -> u32 {
    let shown = ui.describe().into_iter().find(|i| i.role == Role::Terminal && i.rect.w != 0).unwrap().id;
    (1..16).find(|&number| tabs.view_of(number).is_some_and(|view| shown == view)).unwrap()
}

/// One thing that happens to the window. Says what it was, for a failure.
fn step(ui: &mut Ui<Headless>, tabs: &mut Tabs, rng: &mut Rng) -> String {
    let (physical_w, physical_h) = (ui.canvas().width(), ui.canvas().height());
    let number = showing(ui, tabs);
    match rng.below(40) {
        0..=17 => {
            let bytes: String = (0..rng.below(5) + 1).map(|_| sequence(rng)).collect();
            tabs.output(ui, number, bytes.as_bytes());
            format!("{bytes:?}")
        }
        18..=20 => {
            let mut bytes: Vec<u8> = (0..rng.below(200))
                .map(|_| match rng.below(4) {
                    0 => 0x1b,
                    1 => b"[;?0123456789mHJKABCDfrlh"[rng.below(25) as usize],
                    2 => rng.below(256) as u8,
                    _ => b' ' + rng.below(90) as u8,
                })
                .collect();
            // Out of a string or sequence these may have started, which would swallow what comes next.
            bytes.extend([0x07, 0x18]);
            tabs.output(ui, number, &bytes);
            format!("{bytes:?}")
        }
        // Typing, as a shell echoes it.
        21..=26 => {
            let (key, echo) = match rng.below(5) {
                0 => (Key::Enter, "\r\n$ "),
                1 => (Key::Backspace, "\x08\x1b[K"),
                2 => (Key::Left, "\x1b[D"),
                3 => (Key::Right, "\x1b[C"),
                _ => (Key::Character('a'), "a"),
            };
            match key {
                Key::Character(c) => ui.type_text(c.encode_utf8(&mut [0; 4])),
                _ => ui.input(Input::press(key, Mods::default())),
            }
            settle(ui, tabs);
            tabs.output(ui, number, echo.as_bytes());
            format!("{key:?}")
        }
        27 | 28 => {
            ui.input(Input::press(Key::PageUp, Mods(Mods::SHIFT)));
            String::from("older")
        }
        29 => {
            ui.input(Input::press(Key::PageDown, Mods(Mods::SHIFT)));
            String::from("newer")
        }
        30 => {
            ui.input(Input::Wheel { x: 100, y: 100, delta: rng.below(5) as i32 - 2 });
            String::from("wheel")
        }
        31 | 32 => {
            let focused = rng.below(2) == 0;
            ui.backend_mut().pending.push_back(BackendEvent::Focus(focused));
            format!("window focus {focused}")
        }
        33 => {
            let (width, height) = (400 + rng.below(800) as u32, 300 + rng.below(500) as u32);
            ui.backend_mut().pending.push_back(BackendEvent::Resize { width, height });
            format!("resize to {width} {height}")
        }
        34 => {
            ui.backend_mut().pending.push_back(BackendEvent::Resize { width: physical_w, height: physical_h });
            String::from("the same size")
        }
        35 => {
            if tabs.tab_count() < 3 {
                ui.input(Input::press(Key::Character('t'), Mods(Mods::CTRL | Mods::SHIFT)));
            }
            String::from("new tab")
        }
        36 => {
            ui.input(Input::press(Key::PageDown, Mods(Mods::CTRL)));
            String::from("next tab")
        }
        37 => {
            let bytes: String = (0..3).map(|_| sequence(rng)).collect();
            for other in (1..16).filter(|&other| other != number) {
                tabs.output(ui, other, bytes.as_bytes());
            }
            format!("to the other tabs: {bytes:?}")
        }
        // Frames not taken: changes pile up, then show together.
        _ => {
            ui.backend_mut().hold_frames = true;
            for _ in 0..rng.below(4) + 2 {
                let bytes = sequence(rng);
                tabs.output(ui, number, bytes.as_bytes());
                settle(ui, tabs);
            }
            ui.backend_mut().hold_frames = false;
            ui.backend_mut().acknowledge();
            String::from("frames held")
        }
    }
}

#[test]
fn random_programs_and_keys_show_what_a_full_repaint_shows() {
    let rounds = env::var("TERM_FUZZ_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(150);
    for scale in [1, 2] {
        for seed in [0x9E3779B97F4A7C15u64, 0x243F6A8885A308D3] {
            let (mut ui, mut tabs) = opened(scale);
            let mut rng = Rng(seed);
            let (mut small, mut large) = (0, 0);
            for round in 0..rounds {
                let frames = ui.backend().frames;
                let what = step(&mut ui, &mut tabs, &mut rng);
                settle(&mut ui, &mut tabs);
                tabs.take_requests();
                if ui.backend().frames != frames {
                    let whole = ui.canvas().width() as u64 * ui.canvas().height() as u64;
                    if area(&ui.backend().last_damage) < whole / 4 {
                        small += 1;
                    } else {
                        large += 1;
                    }
                }
                matches_a_full_repaint(&mut ui, &mut tabs, &format!("scale {scale}, seed {seed:x}, round {round}: {what}"));
            }
            // The comparison means little if everything was damaged anyway.
            println!("scale {scale}, seed {seed:x}: {small} small frames, {large} large");
            assert!(small > rounds / 4, "only {small} of {rounds} frames were small");
        }
    }
}
