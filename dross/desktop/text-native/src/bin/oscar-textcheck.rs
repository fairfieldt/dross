//! Renders the text corpus under native conditions (soft float, the runtime's fixed heap, fonts
//! from memory objects) and compares it with the goldens from the host. With `display`, it also
//! puts the corpus on screen so that text can be judged on real scanout.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec, vec::Vec};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use oscar_text::{Span, Style, TextSystem, corpus};

const MANIFEST: &str = include_str!("../../../text/golden/manifest.txt");

fn median(mut samples: Vec<u64>) -> u64 {
    samples.sort_unstable();
    samples[samples.len() / 2]
}

fn time_layout(system: &mut TextSystem, name: &str, text: &str, width: Option<u32>, rounds: usize) {
    let mut samples = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        let start = sys::clock();
        core::hint::black_box(system.layout(text, &Style::default(), width));
        samples.push(sys::clock() - start);
    }
    println!(
        "textcheck: layout {name} ({} bytes): {} us median",
        text.len(),
        median(samples) / 1000
    );
}

/// The same paragraph through the styled path: plain, then a span every 40 bytes.
fn time_rich(system: &mut TextSystem, text: &str) {
    let spans: Vec<Span> = (0..text.len() / 40)
        .map(|i| Span { range: i * 40..i * 40 + 12, bold: i % 2 == 0, mono: i % 2 == 1, ..Span::default() })
        .collect();
    for (name, spans) in [("rich", &[][..]), ("rich with spans", &spans[..])] {
        let mut samples = Vec::new();
        for _ in 0..30 {
            let start = sys::clock();
            core::hint::black_box(system.layout_rich(text, &Style::default(), spans, Some(600)));
            samples.push(sys::clock() - start);
        }
        println!("textcheck: layout {name} ({} bytes): {} us median", text.len(), median(samples) / 1000);
    }
}

fn measure(system: &mut TextSystem) {
    time_layout(system, "label", "Save", None, 200);
    time_layout(
        system,
        "latin",
        "The quick brown fox jumps over the dog.",
        None,
        200,
    );
    time_layout(system, "arabic", "مرحبا بالعالم", None, 200);
    time_layout(system, "hebrew+latin", "שלום Oscar 123 עולם", None, 200);
    time_layout(system, "devanagari", "नमस्ते दुनिया क्षि", None, 200);
    time_layout(system, "japanese", "ファイルを保存しますか?", None, 200);
    let mixed = "Hello, Oscar. Café naïve مرحبا بالعالم שלום Oscar 123 עולם नमस्ते दुनिया สวัสดีชาวโลก 你好,世界。";
    let paragraph: String = mixed.repeat(10);
    time_layout(system, "paragraph", &paragraph, Some(600), 30);

    time_rich(system, &paragraph);

    let mut layout = system.layout(&paragraph, &Style::default(), Some(600));
    let mut samples = Vec::new();
    for round in 0..200 {
        let start = sys::clock();
        layout.rewrap(Some(400 + round));
        samples.push(sys::clock() - start);
    }
    println!("textcheck: rewrap: {} us median", median(samples) / 1000);

    // Fresh systems miss every glyph; then the same line hits the cache.
    let line = "The quick brown fox jumps over the lazy dog 0123456789";
    let style = Style::default();
    let layout = system.layout(line, &style, None);
    let glyphs = line.chars().filter(|c| *c != ' ').count() as u64;
    let misses = system.cache_stats().misses;
    let start = sys::clock();
    system.paint(&layout, 0, 0, |mask| {
        core::hint::black_box(mask.coverage);
    });
    let cold = sys::clock() - start;
    let rendered = (system.cache_stats().misses - misses).max(1);
    let mut samples = Vec::new();
    for _ in 0..200 {
        let start = sys::clock();
        system.paint(&layout, 0, 0, |mask| {
            core::hint::black_box(mask.coverage);
        });
        samples.push(sys::clock() - start);
    }
    println!(
        "textcheck: raster: {} ns/glyph over {rendered} misses; cached paint {} ns/glyph",
        cold / rendered,
        median(samples) / glyphs
    );
}

fn check(system: &mut TextSystem) -> usize {
    let mut failed = 0;
    for pass in ["cold", "cached"] {
        let start = sys::clock();
        for case in corpus::CASES {
            if case.dictionary && !oscar_text::COMPLEX_SCRIPTS {
                if pass == "cold" {
                    println!("textcheck: {}: this build breaks no lines by dictionary", case.name);
                }
                continue;
            }
            let image = corpus::render(system, case);
            let line = corpus::manifest_line(case.name, &image);
            if !MANIFEST.lines().any(|l| l == line.trim_end()) {
                println!("textcheck: MISMATCH {pass} {}", line.trim_end());
                failed += 1;
            }
        }
        println!(
            "textcheck: corpus {pass}: {} cases, {} us",
            corpus::CASES.len(),
            (sys::clock() - start) / 1000
        );
    }
    failed
}

/// Draws the corpus dark on light into the firmware framebuffer, in two columns.
fn show(system: &mut TextSystem, b: &Bootstrap, display: Handle) -> Option<()> {
    let width = b.value_u64("width")? as usize;
    let height = b.value_u64("height")? as usize;
    let stride = b.value_u64("stride")? as usize;
    let bytes = stride * height * 4;
    let at = sys::vm_map(
        display,
        0,
        bytes as u64,
        0,
        dross_abi::vm::READ | dross_abi::vm::WRITE,
    )
    .ok()?;
    let mut canvas = vec![0xee_ee_eau32; stride * height];
    let (mut x, mut y) = (16, 16);
    for case in corpus::CASES {
        let image = corpus::render(system, case);
        if y + image.height as usize > height {
            y = 16;
            x += width / 2;
        }
        for row in 0..(image.height as usize).min(height - y) {
            for column in 0..(image.width as usize).min(width.saturating_sub(x)) {
                let a = image.coverage[row * image.width as usize + column] as u32;
                let mix = |channel: u32| (channel * (255 - a) + 0x10 * a) / 255;
                let pixel = (mix(0xee) << 16) | (mix(0xee) << 8) | mix(0xea);
                canvas[(y + row) * stride + x + column] = pixel;
            }
        }
        y += image.height as usize;
    }
    for (index, pixel) in canvas.iter().enumerate() {
        // SAFETY: inside the framebuffer mapping checked against its geometry above.
        unsafe { core::ptr::write_volatile((at as *mut u32).add(index), *pixel) };
    }
    Some(())
}

/// Emoji and symbols under native conditions, apart from the corpus, whose goldens have none. The
/// files come as `emoji` and `symbols` so that the corpus doesn't get them.
fn check_emoji(b: &Bootstrap) -> usize {
    let fonts = (b.handle("file/NotoSans-Regular.ttf"), b.handle("emoji"), b.handle("symbols"));
    let (Some(sans), Some(emoji), Some(symbols)) = fonts else {
        println!("textcheck: emoji FAILED: no font");
        return 1;
    };
    let mut system = TextSystem::new(1 << 20);
    for handle in [sans, emoji, symbols] {
        if let Ok(bytes) = oscar_text_native::map_font(handle) {
            system.register(bytes);
        }
    }
    let start = sys::clock();
    let layout = system.layout("Done ✅ 🚀 ✓ ⌘ 👨\u{200d}👩\u{200d}👧", &Style::default(), None);
    let took = (sys::clock() - start) / 1000;
    let missing: usize = layout.runs().iter().map(|r| r.missing).sum();
    let mut covered = 0usize;
    system.paint(&layout, 0, 0, |mask| covered += mask.coverage.iter().filter(|c| **c > 128).count());
    println!("textcheck: emoji layout {took} us, missing {missing}, covered {covered}");
    usize::from(missing != 0 || covered < 100)
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let start = sys::clock();
    let mut system = TextSystem::new(4 << 20);
    let rejected = oscar_text_native::register_fonts(&mut system, &b);
    println!(
        "textcheck: {} faces in {} us; rejected {rejected:?}",
        system.families().len(),
        (sys::clock() - start) / 1000
    );
    let start = sys::clock();
    let first = system.layout("Save", &Style::default(), None);
    println!(
        "textcheck: first layout {} us, heap {} KiB",
        (sys::clock() - start) / 1000,
        dross_rt::heap_used() / 1024
    );
    drop(first);

    let failed = check(&mut system);
    println!(
        "textcheck: heap {} KiB, cache {:?}",
        dross_rt::heap_used() / 1024,
        system.cache_stats()
    );
    measure(&mut system);

    // Many live layouts, as a window full of controls has.
    let mut layouts = Vec::new();
    for index in 0..200 {
        let text = format!("Label number {index} مرحبا");
        layouts.push(system.layout(&text, &Style::default(), None));
    }
    println!(
        "textcheck: 200 live layouts: heap {} KiB",
        dross_rt::heap_used() / 1024
    );
    drop(layouts);

    let failed = failed + check_emoji(&b);

    if let Some(display) = b.handle("display") {
        let shown = show(&mut system, &b, display).is_some();
        println!(
            "textcheck: display {}",
            if shown { "drawn" } else { "failed" }
        );
        let hold = b.value_u64("hold-ms").unwrap_or(0);
        let _ = sys::notify_wait(
            sys::notify_create().expect("notification"),
            sys::after_ms(hold),
        );
    }
    println!("textcheck: {}", if failed == 0 { "ok" } else { "FAILED" });
    i32::from(failed != 0)
}
