//! What typing and output cost on this machine in the windows that hold a terminal: pixels damaged, which `Backend::present`
//! is told and `Window::present_damage` copies, then the time in `Ui::frame` and for the whole change.
//! `cargo run --release -p oscar-trash --example typing_cost`. A build for another
//! machine takes the directory of its fonts as an argument. Each row is the median of many. A key alternates between a
//! letter and Backspace, at a prompt on an empty screen or one full of text. In a window with tabs, as with a real shell,
//! a key is a frame for the key and then a frame for its echo.
use oscar_desktop::{
    protocol::{Input, Key, Mods},
    shell::Environment,
};
use oscar_intl::Intl;
use oscar_term::{Request, Tabs};
use oscar_text::TextSystem;
use oscar_trash::Trash;
use oscar_ui::{Backend, Event, Headless, Scale, Ui, UiOptions};
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::Instant,
};

const FULL_SCREEN: (u32, u32) = (1920, 1080);
// The default font's cell is 8 by 18, and each window has this much around the grid.
const TRASH_80X24: (u32, u32) = (80 * 8 + 102, 24 * 18 + 68);
const TABS_80X24: (u32, u32) = (80 * 8 + 4, 24 * 18 + 40);
// What the RISC-V desktop gives Trash.
const TRASH_RV64: (u32, u32) = (1000, 700);

struct Files {
    lines: String,
    names: String,
}
impl Environment for Files {
    fn pwd(&self) -> String {
        "/".into()
    }
    fn cd(&mut self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn list(&mut self, _: &str) -> Result<String, String> {
        Ok(self.names.clone())
    }
    fn read(&mut self, _: &str) -> Result<String, String> {
        Ok(self.lines.clone())
    }
}

/// Lines of text, nearly as wide as the grid and each different, as many as it has rows.
fn text_for(cols: usize, rows: usize) -> String {
    let line = |row| -> String {
        (0..cols - 1).map(|i| if i % 8 == 7 { ' ' } else { (b'a' + ((i + row) % 26) as u8) as char }).collect()
    };
    (0..rows).map(line).collect::<Vec<_>>().join("\n")
}
fn opened(width: u32, height: u32) -> Ui<Headless> {
    let fonts = env::args().nth(1).map_or(Path::new(env!("CARGO_MANIFEST_DIR")).join("../fonts"), PathBuf::from);
    let mut text = TextSystem::new(1 << 20);
    for font in ["NotoSans-Regular", "NotoSansMono-Regular"] {
        let bytes = fs::read(fonts.join(format!("{font}.ttf"))).unwrap();
        text.register(Box::leak(bytes.into_boxed_slice()));
    }
    Ui::open(Headless::default(), UiOptions { width, height, scale: Scale::ONE, text, intl: Intl::new(&["en"]) }).unwrap()
}

#[derive(Default)]
struct Sample {
    pixels: u64,
    frame: f64,
    whole: f64,
}
fn ms(from: Instant) -> f64 {
    from.elapsed().as_secs_f64() * 1000.0
}
fn frame(ui: &mut Ui<Headless>, sample: &mut Sample) {
    let frames = ui.backend().frames;
    let start = Instant::now();
    ui.frame().unwrap();
    sample.frame += ms(start);
    if ui.backend().frames != frames {
        sample.pixels += ui.backend().last_damage.iter().map(|r| r.w as u64 * r.h as u64).sum::<u64>();
    }
}
fn report(what: &str, samples: &[Sample]) {
    fn median(mut values: Vec<f64>) -> f64 {
        values.sort_by(f64::total_cmp);
        values[values.len() / 2]
    }
    let pixels = median(samples.iter().map(|s| s.pixels as f64).collect());
    let frame = median(samples.iter().map(|s| s.frame).collect());
    let whole = median(samples.iter().map(|s| s.whole).collect());
    println!("{what:44} {pixels:>8} {frame:>9.3} {whole:>9.3}");
}
fn key(ui: &mut Ui<Headless>, letter: bool) {
    if letter {
        ui.type_text("a");
    } else {
        ui.input(Input::press(Key::Backspace, Mods::default()));
    }
}

/// A key in Trash, whose shell answers at once.
fn trash_key(ui: &mut Ui<Headless>, app: &mut Trash, files: &mut Files, letter: bool) -> Sample {
    let mut sample = Sample::default();
    let start = Instant::now();
    key(ui, letter);
    settle_trash(ui, app, files, &mut sample);
    sample.whole = ms(start);
    sample
}
fn settle_trash(ui: &mut Ui<Headless>, app: &mut Trash, files: &mut Files, sample: &mut Sample) {
    let now = ui.backend().now();
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => break,
            event => {
                app.handle(ui, event, files);
                frame(ui, sample);
            }
        }
    }
}
fn trash_rows(name: &str, size: (u32, u32), count: usize) {
    let mut ui = opened(size.0, size.1);
    let mut app = Trash::shell(&mut ui);
    let (cols, rows) = app.grid(&ui).unwrap();
    let names: Vec<String> = (0..12).map(|i| format!("file-{i}.txt")).collect();
    let mut files = Files { lines: text_for(cols, rows), names: names.join("\n") };
    settle_trash(&mut ui, &mut app, &mut files, &mut Sample::default());
    let name = format!("{name} {cols}x{rows}");
    let keys = |ui: &mut Ui<Headless>, app: &mut Trash, files: &mut Files| -> Vec<Sample> {
        (0..count).map(|i| trash_key(ui, app, files, i % 2 == 0)).collect()
    };
    report(&format!("{name}: key, empty screen"), &keys(&mut ui, &mut app, &mut files));
    let ls = |ui: &mut Ui<Headless>, app: &mut Trash, files: &mut Files, first: &str| -> Vec<Sample> {
        (0..count)
            .map(|_| {
                app.command(ui, first, files);
                settle_trash(ui, app, files, &mut Sample::default());
                let mut sample = Sample::default();
                let start = Instant::now();
                app.command(ui, "ls", files);
                frame(ui, &mut sample);
                sample.whole = ms(start);
                sample
            })
            .collect()
    };
    report(&format!("{name}: ls, empty screen"), &ls(&mut ui, &mut app, &mut files, "clear"));
    report(&format!("{name}: ls, full screen"), &ls(&mut ui, &mut app, &mut files, "cat lines"));
    app.command(&mut ui, "cat lines", &mut files);
    settle_trash(&mut ui, &mut app, &mut files, &mut Sample::default());
    report(&format!("{name}: key, full screen"), &keys(&mut ui, &mut app, &mut files));
}

/// Bytes from the shell, then a frame.
fn tabs_output(ui: &mut Ui<Headless>, tabs: &mut Tabs, bytes: &[u8], sample: &mut Sample) {
    tabs.output(ui, 1, bytes);
    frame(ui, sample);
}
/// A key in a window with tabs: a frame, then the shell's echo and another.
fn tabs_key(ui: &mut Ui<Headless>, tabs: &mut Tabs, letter: bool) -> Sample {
    let mut sample = Sample::default();
    let start = Instant::now();
    key(ui, letter);
    let now = ui.backend().now();
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => break,
            event => {
                tabs.handle(ui, event);
                frame(ui, &mut sample);
            }
        }
    }
    assert!(matches!(tabs.take_requests().last(), Some(Request::Write(1, _))));
    tabs_output(ui, tabs, if letter { b"a" } else { b"\x08\x1b[K" }, &mut sample);
    sample.whole = ms(start);
    sample
}
fn tabs_rows(name: &str, size: (u32, u32), count: usize) {
    let mut ui = opened(size.0, size.1);
    let mut tabs = Tabs::build(&mut ui);
    ui.frame().unwrap();
    let (cols, rows) = tabs.grid_of(&ui, 1).unwrap();
    tabs.take_requests();
    let name = format!("{name} {cols}x{rows}");
    tabs.output(&mut ui, 1, b"$ ");
    ui.frame().unwrap();
    let keys = |ui: &mut Ui<Headless>, tabs: &mut Tabs| -> Vec<Sample> {
        (0..count).map(|i| tabs_key(ui, tabs, i % 2 == 0)).collect()
    };
    report(&format!("{name}: key, empty screen"), &keys(&mut ui, &mut tabs));
    let lines = text_for(cols, rows).replace('\n', "\r\n") + "\r\n$ ";
    tabs.output(&mut ui, 1, lines.as_bytes());
    ui.frame().unwrap();
    report(&format!("{name}: key, full screen"), &keys(&mut ui, &mut tabs));

    let output = |ui: &mut Ui<Headless>, tabs: &mut Tabs, bytes: &dyn Fn(usize) -> Vec<u8>| -> Vec<Sample> {
        (0..count)
            .map(|i| {
                let mut sample = Sample::default();
                let start = Instant::now();
                tabs_output(ui, tabs, &bytes(i), &mut sample);
                sample.whole = ms(start);
                sample
            })
            .collect()
    };
    report(
        &format!("{name}: cursor hides and shows"),
        &output(&mut ui, &mut tabs, &|i| if i % 2 == 0 { b"\x1b[?25l".to_vec() } else { b"\x1b[?25h".to_vec() }),
    );
    report(
        &format!("{name}: same text written again"),
        &output(&mut ui, &mut tabs, &|_| format!("\x1b[H{}", text_for(cols, rows - 1).replace('\n', "\r\n")).into_bytes()),
    );
    report(
        &format!("{name}: 40 cells here and there"),
        &output(&mut ui, &mut tabs, &|i| {
            let mut bytes = Vec::new();
            for at in 0..40 {
                let (row, col) = ((at * 7 + i) % rows + 1, (at * 31 + i * 3) % cols + 1);
                bytes.extend(format!("\x1b[{row};{col}H{}", (b'a' + (i % 26) as u8) as char).into_bytes());
            }
            bytes
        }),
    );
}

fn main() {
    println!("{:44} {:>8} {:>9} {:>9}", "", "pixels", "frame ms", "whole ms");
    trash_rows("Trash", TRASH_80X24, 400);
    trash_rows("Trash", TRASH_RV64, 400);
    trash_rows("Trash", FULL_SCREEN, 200);
    tabs_rows("Tabs", TABS_80X24, 400);
    tabs_rows("Tabs", FULL_SCREEN, 200);
}
