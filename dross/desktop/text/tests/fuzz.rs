//! Random text must never panic, wedge or break a promise. Deterministic: a failure prints
//! its seed. `TEXT_FUZZ_ROUNDS` raises the count for a long run.
use oscar_text::{Align, Direction, Family, Span, Style, TextSystem, Truncate, clean};
use std::{
    env, fs,
    path::Path,
    time::{Duration, Instant},
};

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

// Ranges chosen for what they do to layout, not for coverage of Unicode.
const RANGES: &[(u32, u32)] = &[
    (0x20, 0x7E),       // Latin
    (0x00, 0x1F),       // Controls, line breaks
    (0x80, 0x9F),       // C1 controls, NEL
    (0x300, 0x36F),     // Combining marks
    (0x590, 0x5FF),     // Hebrew
    (0x600, 0x6FF),     // Arabic
    (0x900, 0x97F),     // Devanagari
    (0xE00, 0xE7F),     // Thai
    (0x200B, 0x200F),   // Zero width, joiners, marks
    (0x2028, 0x202E),   // Separators, bidi embedding
    (0x2066, 0x2069),   // Bidi isolates
    (0x3040, 0x30FF),   // Kana
    (0x4E00, 0x4F00),   // Han
    (0xE000, 0xE010),   // Private use
    (0xFE00, 0xFE0F),   // Variation selectors
    (0xFFF0, 0xFFFF),   // Specials, noncharacters
    (0x1F468, 0x1F469), // Emoji in ZWJ sequences
    (0x1F3FB, 0x1F3FF), // Skin tones
    (0x10FFF0, 0x10FFFF),
];

fn text(rng: &mut Rng, length: u64) -> String {
    let mut out = String::new();
    let mut range = RANGES[0];
    for _ in 0..length {
        if rng.below(6) == 0 {
            range = RANGES[rng.below(RANGES.len() as u64) as usize];
        }
        let code = range.0 + rng.below(u64::from(range.1 - range.0 + 1)) as u32;
        out.extend(char::from_u32(code));
    }
    out
}

fn system() -> TextSystem {
    let mut system = TextSystem::new(256 * 1024);
    let desktop = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    for font in [
        "fonts/NotoSans-Regular.ttf",
        "fonts/NotoSansMono-Regular.ttf",
        "fonts/NotoSansArabic-Regular.ttf",
        "fonts/NotoSansHebrew-Regular.ttf",
        "fonts/NotoSansDevanagari-Regular.ttf",
        "fonts/NotoSansThai-Regular.ttf",
    ] {
        system.register(Box::leak(
            fs::read(desktop.join(font)).unwrap().into_boxed_slice(),
        ));
    }
    system
}

/// Spans anywhere, then every question a reader's pointer can ask.
fn exercise_rich(system: &mut TextSystem, rng: &mut Rng, sample: &str, style: &Style, width: Option<u32>) {
    let reach = sample.len() as u64 + 8;
    let spans: Vec<Span> = (0..rng.below(6))
        .map(|_| Span {
            range: rng.below(reach) as usize..rng.below(reach) as usize,
            bold: rng.below(2) == 0,
            italic: rng.below(2) == 0,
            mono: rng.below(3) == 0,
            underline: rng.below(3) == 0,
            strike: rng.below(5) == 0,
            color: (rng.below(2) == 0).then_some(0xff),
            family: (rng.below(4) == 0).then(|| String::from(if rng.below(2) == 0 { "Noto Sans" } else { "No Such Font" })),
            size: (rng.below(4) == 0).then(|| rng.below(600) as u32),
        })
        .collect();
    let mut layout = system.layout_rich(sample, style, &spans, width);
    system.paint_rich(&layout, 0, 0, Some(1 + rng.below(3) as usize), |_| {});
    layout.rewrap((rng.below(2) == 0).then(|| rng.below(300) as u32));
    // A caret goes anywhere from anywhere, and stays in the text. Each call returns: word movement
    // on bidi text is where visual steps can cycle.
    let mut caret = oscar_text::Caret::at(rng.below(reach) as usize);
    for _ in 0..12 {
        caret = match rng.below(8) {
            0 => layout.caret_left(caret),
            1 => layout.caret_right(caret),
            2 => layout.caret_word_left(caret),
            3 => layout.caret_word_right(caret),
            4 => layout.caret_line_start(caret),
            5 => layout.caret_line_end(caret),
            6 => layout.caret_on_line(rng.below(layout.lines() as u64 + 2) as usize, rng.below(400) as i32 - 50),
            _ => layout.caret_at(rng.below(400) as i32 - 50, rng.below(200) as i32 - 50),
        };
        assert!(caret.byte <= sample.len());
        let _ = (layout.caret_bounds(caret), layout.caret_line(caret));
    }
    let _ = layout.line_extents();
    let (w, h) = (layout.width() as i32 + 20, layout.height() as i32 + 20);
    for _ in 0..4 {
        let (x, y) = (rng.below(w as u64) as i32 - 10, rng.below(h as u64) as i32 - 10);
        let byte = layout.hit(x, y);
        assert!(sample.is_char_boundary(byte));
        let word = layout.word_at(x, y);
        assert!(word.start <= word.end && word.end <= sample.len());
        let line = layout.line_at(x, y);
        assert!(line.start <= line.end && line.end <= sample.len());
        let _ = layout.rects(word);
        let _ = layout.line_top(byte);
        let _ = layout.line_start_at(y.max(0) as u32);
    }
    system.paint_rich(&layout, 0, 0, None, |_| {});
}

fn exercise(system: &mut TextSystem, rng: &mut Rng, sample: &str) {
    let largest = if rng.below(20) == 0 { 400 } else { 40 };
    let style = Style {
        size: 1 + rng.below(largest) as u32,
        family: if rng.below(4) == 0 {
            Family::Mono
        } else {
            Family::Sans
        },
        locale: [
            None,
            Some("ar"),
            Some("ja"),
            Some("th"),
            Some("tr"),
            Some("not a locale!"),
        ][rng.below(6) as usize],
        direction: [Direction::Auto, Direction::Ltr, Direction::Rtl][rng.below(3) as usize],
        align: [Align::Start, Align::Center, Align::End][rng.below(3) as usize],
    };
    let width = (rng.below(4) != 0).then(|| rng.below(800) as u32);
    exercise_rich(system, rng, sample, &style, width);
    let mut layout = system.layout(sample, &style, width);
    {
        system.paint(&layout, rng.below(100) as i32 - 50, 0, |m| {
            assert_eq!(m.coverage.len(), m.width as usize * m.height as usize);
        });
    }
    layout.rewrap((rng.below(2) == 0).then(|| rng.below(300) as u32));
    let _ = (
        layout.width(),
        layout.height(),
        layout.baseline(),
        layout.runs(),
    );
    system.paint(&layout, 0, 0, |_| {});

    let limit = rng.below(200) as u32;
    let mode = [Truncate::End, Truncate::Middle, Truncate::Start][rng.below(3) as usize];
    let (short, _) = system.layout_truncated(sample, &style, limit, mode);
    assert!(short.lines() <= 1, "{} lines", short.lines());
    system.paint(&short, 0, 0, |_| {});

    let offset = rng.below(sample.len() as u64 + 8) as usize;
    assert!(sample.is_char_boundary(clean::snap_to_grapheme(sample, offset)));
    assert!(!clean::identifier(sample).chars().any(char::is_control));
    assert!(
        !clean::display(sample)
            .chars()
            .any(|c| c.is_control() && c != '\t' && c != '\n')
    );
    assert!(system.cache_stats().bytes <= 256 * 1024);
}

#[test]
fn random_text() {
    let rounds = env::var("TEXT_FUZZ_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(400u64);
    let mut system = system();
    for seed in 1..=rounds {
        let mut rng = Rng(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1);
        let length = rng.below(120);
        let sample = text(&mut rng, length);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            exercise(&mut system, &mut rng, &sample);
        }));
        if result.is_err() {
            panic!("seed {seed} text {sample:?}");
        }
    }
}

// Adversarial shapes have to stay bounded, not just not crash. The limits are generous
// because debug builds are slow; what they catch is quadratic behavior.
fn bounded(name: &str, sample: &str) {
    let mut system = system();
    let start = Instant::now();
    let layout = system.layout(sample, &Style::default(), Some(300));
    system.paint(&layout, 0, 0, |_| {});
    let (short, _) = system.layout_truncated(sample, &Style::default(), 100, Truncate::End);
    system.paint(&short, 0, 0, |_| {});
    let spent = start.elapsed();
    assert!(spent < Duration::from_secs(60), "{name} took {spent:?}");
}

#[test]
fn stacked_marks() {
    bounded("marks", &format!("a{}", "\u{301}".repeat(4096)));
}
#[test]
fn long_unbroken_run() {
    bounded("run", &"x".repeat(32 * 1024));
}
#[test]
fn deep_bidi_nesting() {
    bounded("bidi", &"\u{202E}\u{2067}a\u{5D0}".repeat(1024));
}
#[test]
fn many_lines() {
    bounded("lines", &"a\n".repeat(16 * 1024));
}
#[test]
fn many_zero_width_joiners() {
    bounded("joiners", &"\u{1F468}\u{200D}".repeat(2048));
}

#[test]
fn random_edits() {
    use oscar_text::EditOp::*;
    let rounds = env::var("TEXT_FUZZ_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200u64);
    let trace = env::var_os("TEXT_FUZZ_TRACE").is_some();
    let mut system = system();
    for seed in 1..=rounds {
        let mut rng = Rng(seed.wrapping_mul(0xD1342543DE82EF95) | 1);
        let length = rng.below(40);
        let start = text(&mut rng, length);
        let mut editor = system.editor(&Style::default());
        editor.set_text(&start);
        editor.set_width((rng.below(2) == 0).then(|| rng.below(200) as u32));
        for _ in 0..40 {
            let extend = rng.below(3) == 0;
            let (x, y) = (rng.below(300) as f32, rng.below(100) as f32);
            let insert = text(&mut rng, 6);
            let op = match rng.below(22) {
                0 => Insert(&insert),
                1 => Backspace,
                2 => Delete,
                3 => BackspaceWord,
                4 => DeleteWord,
                5 => Left { extend },
                6 => Right { extend },
                7 => WordLeft { extend },
                8 => WordRight { extend },
                9 => Up { extend },
                10 => Down { extend },
                11 => LineStart { extend },
                12 => LineEnd { extend },
                13 => TextStart { extend },
                14 => TextEnd { extend },
                15 => SelectAll,
                16 => PointTo { x, y, extend },
                17 => SelectWordAt { x, y },
                18 => Compose {
                    text: &insert,
                    cursor: None,
                },
                19 => CancelCompose,
                20 => FinishCompose,
                _ => SelectLineAt { x, y },
            };
            if trace {
                eprintln!("seed {seed} text {:?} op {op:?}", editor.raw_text());
            }
            editor.apply(&mut system, op);
            editor.refresh(&mut system);
            let raw = editor.raw_text();
            let selection = editor.selection();
            assert!(
                selection.start <= selection.end && selection.end <= raw.len(),
                "seed {seed}"
            );
            assert!(
                raw.is_char_boundary(selection.start) && raw.is_char_boundary(selection.end),
                "seed {seed}"
            );
            let _ = (
                editor.caret(),
                editor.selection_rects(),
                editor.width(),
                editor.height(),
            );
            editor.paint(&mut system, 0, 0, |_| {});
        }
    }
}
