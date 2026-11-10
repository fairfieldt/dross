//! CPU-side typing diagnostic; excludes native IPC, compositor and display latency.
//! cargo run --release -p oscar-scrawl --example typing_cost
use oscar_intl::Intl;
use oscar_scrawl::{Scrawl, spell::Dictionary};
use oscar_text::TextSystem;
use oscar_ui::{Event, Headless, Input, Key, Mods, Ui, UiOptions, widgets::TextArea};
use std::{fs, path::Path, time::Instant};

fn opened() -> Ui<Headless> {
    let mut text = TextSystem::new(4 << 20);
    let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fonts");
    for name in [
        "NotoSans-Regular.ttf",
        "NotoSansMono-Regular.ttf",
        "texgyretermes-regular.otf",
    ] {
        text.register(Box::leak(
            fs::read(fonts.join(name)).unwrap().into_boxed_slice(),
        ));
    }
    Ui::open(
        Headless::default(),
        UiOptions {
            width: 800,
            height: 600,
            scale: 1,
            text,
            intl: Intl::new(&["en"]),
        },
    )
    .unwrap()
}

fn settle(ui: &mut Ui<Headless>, app: &mut Option<Scrawl>) {
    loop {
        match ui.wait(ui.backend().clock).unwrap() {
            Event::Timeout => break,
            event => {
                if let Some(app) = app {
                    app.handle(ui, event);
                }
            }
        }
    }
}

fn main() {
    println!(
        "800x600, alternating insert/backspace; median/p95 CPU ms, last submitted damage pixels"
    );
    for paragraphs in [1, 100, 1000] {
        let content = "The quick brown fox jumps over the lazy dog.\n\n".repeat(paragraphs);
        for kind in ["field", "document", "scrawl"] {
            let mut ui = opened();
            let mut app = None;
            let mut area = None;
            if kind == "scrawl" {
                let dictionary = Dictionary::new(Box::leak(
                    fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("data/en-words.txt"))
                        .unwrap()
                        .into_boxed_slice(),
                ));
                let mut scrawl = Scrawl::build(&mut ui, dictionary);
                scrawl.opened(&mut ui, "typing.md", &content, None);
                app = Some(scrawl);
            } else {
                let widget = if kind == "field" {
                    TextArea::lines(2, 10)
                } else {
                    TextArea::document()
                };
                let id = ui.add(ui.root(), widget);
                if kind == "document" {
                    ui.set_flex(id, 1);
                }
                ui.update(id, |area, cx| area.set_text(cx, &content));
                ui.focus(id);
                area = Some(id);
            }
            settle(&mut ui, &mut app);
            let mut times = Vec::new();
            for i in 0..60 {
                let start = Instant::now();
                if i % 2 == 0 {
                    ui.type_text("a");
                } else {
                    ui.input(Input::press(Key::Backspace, Mods::default()));
                }
                settle(&mut ui, &mut app);
                if i >= 10 {
                    times.push(start.elapsed().as_secs_f64() * 1000.0);
                }
            }
            if let Some(app) = app {
                assert_eq!(app.text(), content);
            }
            if let Some(id) = area {
                assert_eq!(ui.get(id).unwrap().text(), content);
            }
            times.sort_by(f64::total_cmp);
            let pixels: u64 = ui
                .backend()
                .last_damage
                .iter()
                .map(|r| r.w as u64 * r.h as u64)
                .sum();
            println!(
                "{kind:10} {paragraphs:4} paragraphs: {:8.3} / {:8.3} ms, {pixels} pixels",
                times[25], times[47]
            );
        }
    }
}
