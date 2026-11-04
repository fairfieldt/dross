//! What shaping costs on this machine, with the strings `oscar-textcheck` times on dross:
//! `cargo run --release -p oscar-text --example shaping`. Median microseconds; `cold` is a fresh
//! text system's first layout. CJK comes from `target/fonts` if `fonts/fetch.sh` has run.
use oscar_text::{Span, Style, TextSystem};
use std::{fs, hint::black_box, path::Path, time::Instant};

const FONTS: &[&str] = &[
    "fonts/NotoSans-Regular.ttf",
    "fonts/NotoSans-Bold.ttf",
    "fonts/NotoSans-Italic.ttf",
    "fonts/NotoSans-BoldItalic.ttf",
    "fonts/NotoSansMono-Regular.ttf",
    "fonts/NotoSansMono-Bold.ttf",
    "fonts/NotoEmoji-Regular.ttf",
    "fonts/NotoSansSymbols2-Regular.ttf",
    "fonts/NotoSansArabic-Regular.ttf",
    "fonts/NotoSansHebrew-Regular.ttf",
    "fonts/NotoSansDevanagari-Regular.ttf",
    "fonts/NotoSansThai-Regular.ttf",
    "target/fonts/NotoSansCJKjp-Regular.otf",
    "target/fonts/NotoSansCJKsc-Regular.otf",
];

fn median(mut samples: Vec<u128>) -> f64 {
    samples.sort_unstable();
    samples[samples.len() / 2] as f64 / 1000.0
}
fn timed(rounds: usize, mut work: impl FnMut()) -> f64 {
    median(
        (0..rounds)
            .map(|_| {
                let start = Instant::now();
                work();
                start.elapsed().as_nanos()
            })
            .collect(),
    )
}
fn main() {
    let desktop = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let fonts: Vec<&'static [u8]> = FONTS
        .iter()
        .filter_map(|f| fs::read(desktop.join(f)).ok())
        .map(|b| &*Box::leak(b.into_boxed_slice()))
        .collect();
    let system = || {
        let mut system = TextSystem::new(4 << 20);
        for font in &fonts {
            system.register(font);
        }
        system
    };
    let mixed = "Hello, Oscar. Café naïve مرحبا بالعالم שלום Oscar 123 עולם नमस्ते दुनिया สวัสดีชาวโลก 你好,世界。";
    let paragraph = mixed.repeat(10);
    let english = "The quick brown fox jumps over the lazy dog, and then it runs along the river. ".repeat(22);
    let style = Style::default();
    let mut s = system();
    println!("{:<36}{:>10}", "case", "us");
    let row = |name: &str, us: f64| println!("{name:<36}{us:>10.1}");
    row("label \"Save\"", timed(200, || { black_box(s.layout("Save", &style, None)); }));
    row("short line (39 bytes)", timed(200, || { black_box(s.layout("The quick brown fox jumps over the dog.", &style, None)); }));
    row(&format!("mixed paragraph ({} bytes)", paragraph.len()), timed(50, || { black_box(s.layout(&paragraph, &style, Some(600))); }));
    row(&format!("english paragraph ({} bytes)", english.len()), timed(50, || { black_box(s.layout(&english, &style, Some(600))); }));
    let spans: Vec<Span> = (0..40)
        .map(|i| Span { range: i * 40..i * 40 + 12, bold: i % 2 == 0, mono: i % 2 == 1, ..Span::default() })
        .collect();
    row("english, plain, rich path", timed(50, || { black_box(s.layout_rich(&english, &style, &[], Some(600))); }));
    row("english, 40 spans, rich path", timed(50, || { black_box(s.layout_rich(&english, &style, &spans, Some(600))); }));
    let mut layout = s.layout(&paragraph, &style, Some(600));
    let mut width = 400;
    row("mixed paragraph, rewrap", timed(200, || { width = 400 + (width + 1) % 200; layout.rewrap(Some(width)); }));
    let mut cold = Vec::new();
    for _ in 0..20 {
        let mut fresh = system();
        let start = Instant::now();
        black_box(fresh.layout(&paragraph, &style, Some(600)));
        cold.push(start.elapsed().as_nanos());
    }
    row("mixed paragraph, cold", median(cold));
    let mut cold = Vec::new();
    for _ in 0..20 {
        let mut fresh = system();
        let start = Instant::now();
        black_box(fresh.layout("Save", &style, None));
        cold.push(start.elapsed().as_nanos());
    }
    row("label, cold", median(cold));
}
