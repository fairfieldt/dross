//! What a key costs, through the real toolkit on a window with no screen: the same code whether it's run by `examples/six_cost.rs` on
//! a host or by `oscar-six-cost` on dross, where it's the native build with its soft float and heap. Each key goes from input
//! to the frame presented, as a program's loop takes it, and the pixels it damaged are counted.
use crate::Six;
use alloc::{format, string::String, vec::Vec};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{Event, Headless, Input, Key, KeyState, Mods, Scale, Ui, UiOptions};

/// Real code, over and over, for 100,000 lines: what a large file on this project is made of.
const SAMPLE: &str = include_str!("../../ui/src/ui.rs");
pub const LINES: usize = 100_000;
const WIDTH: u32 = 1600;
const HEIGHT: u32 = 1000;

fn settle(ui: &mut Ui<Headless>, app: &mut Six) {
    loop {
        let now = ui.backend().clock;
        match ui.wait(now) {
            Ok(Event::Timeout) | Err(_) => break,
            Ok(event) => app.handle(ui, event),
        }
    }
    let _ = ui.frame();
}

fn press(ui: &mut Ui<Headless>, logical: Key, mods: u8) {
    ui.input(Input::Key { usage: 0, logical, state: KeyState::Press, mods: Mods(mods) });
    if mods == 0
        && let Key::Character(c) = logical
    {
        let mut one = [0; 4];
        ui.text(c.encode_utf8(&mut one));
    }
    ui.input(Input::Key { usage: 0, logical, state: KeyState::Release, mods: Mods(mods) });
}

fn median(times: &mut [u64]) -> u64 {
    times.sort_unstable();
    times[times.len() / 2]
}

fn percentile(times: &mut [u64], percent: usize) -> u64 {
    times.sort_unstable();
    times[(times.len() - 1) * percent / 100]
}

struct Sample {
    times: Vec<u64>,
    pixels: Vec<u64>,
    rects: Vec<u64>,
}

/// One kind of key, this many times.
fn measure(ui: &mut Ui<Headless>, app: &mut Six, now: fn() -> u64, count: usize, key: &mut dyn FnMut(usize) -> (Key, u8)) -> Sample {
    let mut sample = Sample { times: Vec::with_capacity(count), pixels: Vec::with_capacity(count), rects: Vec::with_capacity(count) };
    for at in 0..count {
        let (logical, mods) = key(at);
        let frames = ui.backend().frames;
        let start = now();
        press(ui, logical, mods);
        settle(ui, app);
        sample.times.push(now() - start);
        let drawn = ui.backend().frames != frames;
        let damage = &ui.backend().last_damage;
        sample.pixels.push(if drawn { damage.iter().map(|rect| rect.w as u64 * rect.h as u64).sum() } else { 0 });
        sample.rects.push(if drawn { damage.len() as u64 } else { 0 });
    }
    sample
}

fn report(out: &mut dyn FnMut(&str), name: &str, sample: &mut Sample) {
    let median_time = median(&mut sample.times);
    let p99 = percentile(&mut sample.times, 99);
    let pixels = median(&mut sample.pixels);
    let rects = median(&mut sample.rects);
    out(&format!("{name:<44} median {:>8.3} ms  p99 {:>8.3} ms  {pixels:>8} px in {rects} rects\n", median_time as f64 / 1e6, p99 as f64 / 1e6));
}

/// The text the window opens, of about this many lines.
pub fn big_text(lines: usize) -> String {
    let in_sample = SAMPLE.bytes().filter(|byte| *byte == b'\n').count().max(1);
    let mut text = String::with_capacity(SAMPLE.len() * (lines / in_sample + 1));
    while text.bytes().filter(|byte| *byte == b'\n').count() < lines && text.len() < 64 << 20 {
        text.push_str(SAMPLE);
        if text.len() > SAMPLE.len() * (lines / in_sample) {
            break;
        }
    }
    text
}

/// Runs everything, saying what it found as it goes.
pub fn run(system: TextSystem, now: fn() -> u64, out: &mut dyn FnMut(&str)) {
    let source = big_text(LINES);
    let start = now();
    let options = UiOptions { width: WIDTH, height: HEIGHT, scale: Scale::ONE, text: system, intl: Intl::new(&["en"]) };
    let Ok(mut ui) = Ui::open(Headless::default(), options) else {
        out("no window\n");
        return;
    };
    let mut app = Six::build(&mut ui, WIDTH, HEIGHT);
    let window_done = now();
    let Ok(read) = crate::buffer::Buffer::from_bytes(source.as_bytes()) else {
        out("not text\n");
        return;
    };
    let rope_done = now();
    let id = app.vim.buffer_id();
    if let Some(buffer) = app.vim.buffer_at_mut(id) {
        buffer.path = Some(String::from("big.rs"));
        buffer.set_language(crate::lex::Language::Rust);
    }
    app.read_done_buffer(&mut ui, id, read);
    settle(&mut ui, &mut app);
    let first_frame = now();
    let lines = app.vim.buffer().line_count();
    out(&format!("{lines} lines, {} KiB\n", source.len() / 1024));
    out(&format!("window, before any text: {:.3} ms\n", (window_done - start) as f64 / 1e6));
    out(&format!("rope from the file's bytes: {:.3} ms\n", (rope_done - window_done) as f64 / 1e6));
    out(&format!("to the first frame with text: {:.3} ms\n", (first_frame - rope_done) as f64 / 1e6));

    // Into the middle of a long file, on a line of code.
    app.vim.feed_all("50000G");
    settle(&mut ui, &mut app);

    let mut moves = measure(&mut ui, &mut app, now, 400, &mut |at| (Key::Character(if at % 2 == 0 { 'l' } else { 'h' }), 0));
    report(out, "l and h, one cell", &mut moves);
    let mut lines_moved = measure(&mut ui, &mut app, now, 400, &mut |at| (Key::Character(if at % 2 == 0 { 'j' } else { 'k' }), 0));
    report(out, "j and k, staying on screen", &mut lines_moved);

    app.vim.feed_all("A");
    settle(&mut ui, &mut app);
    let mut typing = measure(&mut ui, &mut app, now, 400, &mut |at| if at % 2 == 0 { (Key::Character('x'), 0) } else { (Key::Backspace, 0) });
    report(out, "typing and Backspace at a line's end", &mut typing);
    app.vim.feed_all("<Esc>I");
    settle(&mut ui, &mut app);
    let mut typing_start = measure(&mut ui, &mut app, now, 400, &mut |at| if at % 2 == 0 { (Key::Character('x'), 0) } else { (Key::Backspace, 0) });
    report(out, "typing and Backspace at a line's start", &mut typing_start);
    app.vim.feed_all("<Esc>");
    settle(&mut ui, &mut app);

    let mut pages = measure(&mut ui, &mut app, now, 200, &mut |_| (Key::PageDown, 0));
    report(out, "Page Down, all new lines", &mut pages);
    let mut back = measure(&mut ui, &mut app, now, 200, &mut |_| (Key::PageUp, 0));
    report(out, "Page Up, lines it may have seen", &mut back);
    let mut delete_line = measure(&mut ui, &mut app, now, 100, &mut |at| if at % 2 == 0 { (Key::Character('x'), 0) } else { (Key::Character('u'), 0) });
    report(out, "x and u", &mut delete_line);
    out(&format!("frames presented: {}\n", ui.backend().frames));
}
