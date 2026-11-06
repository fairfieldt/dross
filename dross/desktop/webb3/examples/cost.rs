//! What a transcript costs on this machine, with a synthetic one shaped like real ones (about three
//! tool rows to a message, with short messages): `cargo run --release -p oscar-webb3 --example cost`.
//! Fonts are the regular, bold, italic and fixed-width faces the client loads.
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{Headless, Ui, UiOptions, widgets::{Document, Picture}};
use oscar_webb3::{App, HEIGHT, News, WIDTH, api::{Item, Page, Session}};
use serde_json::{Value, json};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    fs,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::Instant,
};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size(), Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(at, layout) }
    }
}
#[global_allocator]
static COUNTING: Counting = Counting;

const SHORT: &str = "Checked the `Scroll` arrange path and it **holds** the anchor.";
const LONG: &str = "The change splits layout from painting:\n\n- `measure` shapes each block once\n- `arrange` rewraps only when the width changed\n- `paint` skips what's out of view\n\nThat keeps a long task cheap to reopen, because **nothing** is shaped twice. See `ui/src/widgets/document.rs` for where it happens, and the [design](https://example.com/design) for why.";

fn item(run: i64, n: i64) -> Value {
    match n % 4 {
        3 => json!({"id": format!("i{run}.{n}"), "ord": n, "seq": n, "kind": "agentMessage",
                    "content": [{"type": "text", "text": if n % 12 == 3 { LONG } else { SHORT }}]}),
        _ => json!({"id": format!("i{run}.{n}"), "ord": n, "seq": n, "kind": "toolCall", "status": "completed",
                    "call": {"tool": {"kind": "exec", "name": "Bash"}, "title": format!("grep -rn 'fn lay_out' ui/src/widgets --include='*.rs' # {run} {n}"),
                             "input": {"command": "grep"}, "exitCode": 0, "output": {"parts": [{"type": "text", "text": "ok"}]}}}),
    }
}
fn ms(from: Instant) -> f64 {
    from.elapsed().as_secs_f64() * 1000.0
}
fn median(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

/// A screenshot's worth of pixels: flat areas, edges and a gradient.
fn screenshot(width: u32, height: u32) -> Vec<u8> {
    let mut data = Vec::with_capacity((width * height * 3) as usize);
    for y in 0..height {
        for x in 0..width {
            let cell = (x / 40 + y / 24) % 5 == 0;
            let value = if cell { [255, 255, 255] } else { [(x * 255 / width) as u8, (y * 255 / height) as u8, 200] };
            data.extend_from_slice(&value);
        }
    }
    data
}

fn pictures() {
    println!("{:<44}{:>10}{:>10}", "picture", "ms", "file KiB");
    for (width, height) in [(1568u32, 1000u32), (3840, 2160)] {
        let data = screenshot(width, height);
        let mut file = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut file, width, height);
            encoder.set_color(png::ColorType::Rgb);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&data).unwrap();
        }
        let start = Instant::now();
        std::hint::black_box(oscar_webb3::image::decode(&file).unwrap());
        println!("{:<44}{:>10.2}{:>10}", format!("png {width}x{height} to kept size"), ms(start), file.len() >> 10);
        let mut file = Vec::new();
        jpeg_encoder::Encoder::new(&mut file, 85).encode(&data, width as u16, height as u16, jpeg_encoder::ColorType::Rgb).unwrap();
        let start = Instant::now();
        let kept = oscar_webb3::image::decode(&file).unwrap();
        println!("{:<44}{:>10.2}{:>10}", format!("jpeg {width}x{height} to kept size"), ms(start), file.len() >> 10);
        let line = kept.width() as usize;
        let start = Instant::now();
        std::hint::black_box(Picture::from_scaled(kept.width(), kept.height(), 320, 200, |x, y| kept.pixels()[y as usize * line + x as usize]));
        println!("{:<44}{:>10.2}", "kept to thumbnail, as a new width does", ms(start));
    }
}

fn tables(ui: &mut Ui<Headless>, app: &mut App) {
    let mut table = String::from("| a | b | c | d |\n|---|---|---|---|\n");
    for n in 0..100 {
        table.push_str(&format!("| row {n} | some words here | `code` | more words that wrap around in the cell |\n"));
    }
    app.open_task(ui, "t");
    let item = Item::parse(&json!({"id": "t", "ord": 1, "seq": 1, "kind": "agentMessage", "content": [{"type": "text", "text": table}]})).unwrap();
    let start = Instant::now();
    app.news(ui, News::Page { session: "t".into(), page: Page { epoch: 1, head_seq: 1, has_more: false, items: vec![item], ..Page::default() }, older: false });
    ui.frame().unwrap();
    println!("{:<44}{:>10.2}", "a table of 100 rows, parsed, shaped, drawn", ms(start));
}

fn main() {
    let desktop = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut text = TextSystem::new(4 << 20);
    for font in ["NotoSans-Regular", "NotoSans-Bold", "NotoSans-Italic", "NotoSans-BoldItalic", "NotoSansMono-Regular", "NotoSansMono-Bold", "NotoEmoji-Regular", "NotoSansSymbols2-Regular"] {
        let bytes = fs::read(desktop.join(format!("fonts/{font}.ttf"))).unwrap();
        text.register(Box::leak(bytes.into_boxed_slice()));
    }
    let options = UiOptions { width: WIDTH, height: HEIGHT, scale: 1, text, intl: Intl::new(&["en"]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let mut app = App::build(&mut ui, || [7; 16]);
    let session = Session::parse(&json!({"id": "a", "number": 1, "title": "Cost", "lifecycle": "working", "epoch": 1})).unwrap();
    app.news(&mut ui, News::Session(session));
    ui.frame().unwrap();
    pictures();
    tables(&mut ui, &mut app);
    println!("{:<44}{:>10}{:>10}", "case", "ms", "live MiB");
    for count in [50, 200, 400] {
        app.open_task(&mut ui, "a");
        ui.focus(app.transcript());
        // Different words each time, so that nothing is already shaped.
        let items: Vec<Item> = (0..count).map(|n| Item::parse(&item(count, n)).unwrap()).collect();
        let before = LIVE.load(Relaxed);
        let start = Instant::now();
        app.news(&mut ui, News::Page { session: "a".into(), page: Page { epoch: 1, head_seq: count, has_more: false, items, ..Page::default() }, older: false });
        ui.frame().unwrap();
        let after = LIVE.load(Relaxed).max(before);
        println!("{:<44}{:>10.2}{:>10.2}", format!("open {count} items, first frame"), ms(start), (after - before) as f64 / (1 << 20) as f64);
    }
    // What the toolkit does for one more arriving message at the end, 400 items in.
    let mut samples = Vec::new();
    let mut text = String::from("Working through it");
    for n in 0..200 {
        text.push_str(" and then some more words");
        let item = Item::parse(&json!({"id": "live", "ord": 1000, "seq": 1000 + n, "kind": "agentMessage",
                                       "content": [{"type": "text", "text": text}]})).unwrap();
        let start = Instant::now();
        app.news(&mut ui, News::Item("a".into(), item));
        ui.frame().unwrap();
        samples.push(ms(start));
    }
    println!("{:<44}{:>10.2}", "one message growing, per update", median(samples));
    let document = app.transcript();
    let mut samples = Vec::new();
    for n in 0..40 {
        ui.update(document, |_, _| ());
        let start = Instant::now();
        ui.input(oscar_ui::Input::Key { key: if n % 2 == 0 { oscar_ui::Key::PageUp } else { oscar_ui::Key::PageDown }, mods: Default::default() });
        ui.frame().unwrap();
        samples.push(ms(start));
    }
    println!("{:<44}{:>10.2}", "a frame after the view moves", median(samples));
    let mut samples = Vec::new();
    for n in 0..40 {
        let start = Instant::now();
        // What a new width does: everything rewraps.
        ui.update(document, |d: &mut Document, cx| {
            use oscar_ui::{Proposal, Widget};
            d.measure(cx, Proposal { width: Some(300 + n * 7), height: None });
        });
        samples.push(ms(start));
        ui.frame().unwrap();
    }
    println!("{:<44}{:>10.2}", "new width, 400 items, rewrap only", median(samples));
}
