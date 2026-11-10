//! What the text rules promise, independent of pixels.
use oscar_text::{Direction, Mark, Span, Style, TextSystem, Truncate, clean};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn desktop() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}
fn load(path: &str) -> &'static [u8] {
    let file = desktop().join(path);
    let bytes = fs::read(&file)
        .unwrap_or_else(|_| panic!("{} missing; run fonts/fetch.sh", file.display()));
    Box::leak(bytes.into_boxed_slice())
}
fn latin() -> TextSystem {
    let mut system = TextSystem::new(1 << 20);
    system.register(load("fonts/NotoSans-Regular.ttf"));
    system
}

#[test]
fn a_selection_can_cross_any_kind_of_line_break() {
    let mut system = latin();
    for text in ["a\u{2029}b", "a\u{2028}b", "a\u{85}b", "a\u{b}b", "a\u{c}b", "a\r\nb", "a\nb", "\u{5b9}\n\u{30f}"] {
        let layout = system.layout_rich(text, &Style::default(), &[], Some(200));
        assert!(!layout.rects(0..text.len()).is_empty(), "{text:?}");
    }
}

#[test]
fn a_caret_moves_through_styled_text_and_stays_in_it() {
    let mut system = latin();
    let text = "one two three";
    let spans = [Span { range: 4..7, bold: true, size: Some(30), family: Some("No Such Font".into()), ..Span::default() }];
    let layout = system.layout_rich(text, &Style::default(), &spans, None);
    let mut caret = oscar_text::Caret::at(0);
    let mut stops = Vec::new();
    for _ in 0..text.len() {
        caret = layout.caret_right(caret);
        stops.push(caret.byte);
    }
    assert_eq!(*stops.last().unwrap(), text.len());
    assert!(stops.windows(2).all(|w| w[0] <= w[1]));
    assert_eq!(layout.caret_word_right(oscar_text::Caret::at(0)).byte, 4);
    assert_eq!(layout.caret_word_left(oscar_text::Caret::at(6)).byte, 4);
    assert_eq!(layout.caret_line_end(oscar_text::Caret::at(0)).byte, text.len());
    assert_eq!(layout.caret_line_start(oscar_text::Caret::at(9)).byte, 0);
    // The bigger size makes the line taller than the same text without it.
    let plain = system.layout_rich(text, &Style::default(), &[], None);
    assert!(layout.height() > plain.height());
}

#[test]
fn words_are_what_the_segmenter_says_they_are() {
    let words = |text: &str| -> Vec<String> { clean::words(text).into_iter().map(|r| text[r].to_string()).collect() };
    assert_eq!(words("one two, three."), ["one", "two", "three"]);
    assert_eq!(words("don't stop"), ["don't", "stop"]);
    assert_eq!(words("  ...  "), Vec::<String>::new());
    assert_eq!(words("1999 was"), ["1999", "was"]);
    assert_eq!(words(""), Vec::<String>::new());
}

#[test]
fn language_selects_the_regional_han_face() {
    let mut system = TextSystem::new(1 << 20);
    system.register(load("fonts/NotoSans-Regular.ttf"));
    let jp = system.register(load("fonts/cjk/NotoSansCJKjp-Regular.otf"))[0];
    let sc = system.register(load("fonts/cjk/NotoSansCJKsc-Regular.otf"))[0];
    // 直 and 骨 are drawn differently in Japan and China.
    let font = |system: &mut TextSystem, locale| {
        let style = Style {
            locale,
            ..Style::default()
        };
        let runs = system.layout("直骨", &style, None).runs();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].missing, 0);
        runs[0].font
    };
    assert_eq!(font(&mut system, Some("ja")), jp);
    assert_eq!(font(&mut system, Some("zh-Hans")), sc);
    assert_eq!(font(&mut system, None), sc);
    // Kana is Japanese whatever the language tag says.
    let kana = system.layout("ひらがな", &Style::default(), None).runs();
    assert_eq!(kana[0].font, jp);
}

#[test]
fn without_a_font_layout_is_correct_and_glyphs_are_notdef() {
    let mut system = latin();
    let layout = system.layout("a日本b", &Style::default(), None);
    assert_eq!(layout.lines(), 1);
    assert!(layout.runs().iter().map(|r| r.missing).sum::<usize>() >= 2);
    let mut masks = 0;
    system.paint(&layout, 0, 0, |_| masks += 1);
    assert_eq!(masks, 4, ".notdef draws");
}

#[test]
fn no_font_at_all_does_not_panic() {
    let mut system = TextSystem::new(1 << 16);
    let layout = system.layout("anything", &Style::default(), Some(10));
    system.paint(&layout, 0, 0, |_| {});
}

#[test]
fn a_file_that_is_not_a_font_adds_nothing() {
    let mut system = latin();
    assert!(system.register(b"not a font at all").is_empty());
    assert!(system.register(&[]).is_empty());
    assert_eq!(
        system
            .layout("still works", &Style::default(), None)
            .lines(),
        1
    );
}

#[test]
fn glyph_cache_stays_within_budget_and_hits_on_repeat() {
    let mut system = TextSystem::new(32 * 1024);
    system.register(load("fonts/NotoSans-Regular.ttf"));
    let text: String = ('A'..='z').chain('À'..='ÿ').collect();
    for size in 10..64 {
        let layout = system.layout(
            &text,
            &Style {
                size,
                ..Style::default()
            },
            None,
        );
        system.paint(&layout, 0, 0, |_| {});
        assert!(
            system.cache_stats().bytes <= 32 * 1024,
            "{:?}",
            system.cache_stats()
        );
    }
    assert!(system.cache_stats().evictions > 0);
    let layout = system.layout("repeat", &Style::default(), None);
    system.paint(&layout, 0, 0, |_| {});
    let before = system.cache_stats();
    system.paint(&layout, 0, 0, |_| {});
    let after = system.cache_stats();
    assert_eq!(after.misses, before.misses);
    assert_eq!(after.hits, before.hits + 6);
}

#[test]
fn glyphs_at_different_quarter_pixels_are_distinct_and_cached() {
    let mut system = latin();
    let layout = system.layout("iiiiiiii", &Style::default(), None);
    system.paint(&layout, 0, 0, |_| {});
    let stats = system.cache_stats();
    assert!(stats.misses >= 2 && stats.misses <= 4, "{stats:?}");
}

#[test]
fn truncation_fits_and_keeps_graphemes_whole() {
    let mut system = latin();
    let style = Style::default();
    let text = "e\u{301}".repeat(30);
    let (fit, cut) = system.layout_truncated("ok", &style, 500, Truncate::End);
    assert!(!cut);
    assert_eq!(fit.lines(), 1);
    for mode in [Truncate::End, Truncate::Middle, Truncate::Start] {
        let (layout, cut) = system.layout_truncated(&text, &style, 40, mode);
        assert!(cut);
        assert!(layout.width() <= 40, "{mode:?} {}", layout.width());
        assert_eq!(layout.lines(), 1);
    }
    let (layout, _) = system.layout_truncated("two\nlines", &style, 500, Truncate::End);
    assert_eq!(layout.lines(), 1);
}

#[test]
fn truncated_direction_comes_from_the_whole_text() {
    let mut system = TextSystem::new(1 << 20);
    system.register(load("fonts/NotoSans-Regular.ttf"));
    system.register(load("fonts/NotoSansHebrew-Regular.ttf"));
    let (layout, cut) = system.layout_truncated(
        "שלום abcdefghijklmnopqrstuvwxyz",
        &Style::default(),
        30,
        Truncate::Start,
    );
    assert!(cut);
    assert!(layout.is_rtl(), "kept only Latin, still an RTL paragraph");
}

#[test]
fn forced_direction_overrides_detection() {
    let mut system = latin();
    let style = Style {
        direction: Direction::Rtl,
        ..Style::default()
    };
    assert!(system.layout("Latin", &style, None).is_rtl());
    assert!(!system.layout("Latin", &Style::default(), None).is_rtl());
}

#[test]
fn rewrap_changes_lines_without_new_layout() {
    let mut system = latin();
    let mut layout = system.layout("several words that can wrap", &Style::default(), None);
    assert_eq!(layout.lines(), 1);
    layout.rewrap(Some(60));
    assert!(layout.lines() > 1);
    layout.rewrap(None);
    assert_eq!(layout.lines(), 1);
}

#[test]
fn display_shows_controls_and_keeps_layout_characters() {
    assert_eq!(clean::display("plain"), "plain");
    assert!(matches!(
        clean::display("plain"),
        std::borrow::Cow::Borrowed(_)
    ));
    assert_eq!(
        clean::display("a\u{7}b\tc\nd\u{1b}e"),
        "a\u{FFFD}b\tc\nd\u{FFFD}e"
    );
    assert_eq!(clean::display("\u{202E}kept"), "\u{202E}kept");
}

#[test]
fn identifier_defeats_the_extension_spoof() {
    assert_eq!(clean::identifier("photo\u{202E}gpj.exe"), "photogpj.exe");
    for c in [
        '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202E}', '\u{2066}', '\u{2069}',
    ] {
        assert_eq!(clean::identifier(&format!("a{c}b")), "ab");
    }
    assert_eq!(clean::identifier("line\nbreak"), "line\u{FFFD}break");
    // Joiners change how Persian and Indic text renders, so they stay.
    assert_eq!(clean::identifier("می\u{200C}خواهم"), "می\u{200C}خواهم");
    assert!(matches!(
        clean::identifier("report.txt"),
        std::borrow::Cow::Borrowed(_)
    ));
}

#[test]
fn isolate_wraps_values() {
    assert_eq!(clean::isolate("שלום"), "\u{2068}שלום\u{2069}");
}

#[test]
fn file_name_bytes_display_lossily_without_changing_the_source() {
    let bytes = b"caf\xC3\xA9-\xFF.txt";
    assert_eq!(clean::from_bytes(bytes), "café-\u{FFFD}.txt");
    assert_eq!(bytes[6], 0xFF);
}

#[test]
fn offsets_snap_to_graphemes_from_anywhere() {
    let text = "e\u{301}x\u{1F468}\u{200D}\u{1F469}y";
    let boundaries = [0, 3, 4, 15, 16];
    for offset in 0..=text.len() + 3 {
        let snapped = clean::snap_to_grapheme(text, offset);
        assert!(text.is_char_boundary(snapped));
        assert!(boundaries.contains(&snapped), "{offset} -> {snapped}");
        assert!(snapped <= offset || offset > text.len());
    }
    assert_eq!(clean::snap_to_grapheme("", 5), 0);
}

fn rtl_system() -> TextSystem {
    let mut system = TextSystem::new(1 << 20);
    system.register(load("fonts/NotoSans-Regular.ttf"));
    system.register(load("fonts/NotoSansHebrew-Regular.ttf"));
    system.register(load("fonts/NotoSansDevanagari-Regular.ttf"));
    system
}

#[test]
fn editing_keeps_graphemes_whole() {
    use oscar_text::EditOp::*;
    let mut system = rtl_system();
    let mut editor = system.editor(&Style::default());
    editor.set_text("e\u{301}x");
    editor.refresh(&mut system);
    editor.apply(&mut system, TextEnd { extend: false });
    editor.apply(&mut system, Backspace);
    assert_eq!(editor.text(), "e\u{301}");
    editor.apply(&mut system, Left { extend: false });
    assert_eq!(
        editor.selection(),
        0..0,
        "one press crosses the whole grapheme"
    );
    editor.apply(&mut system, Right { extend: true });
    assert_eq!(editor.selected_text(), Some("e\u{301}"));
}

#[test]
fn arrows_move_visually_and_deletion_is_logical_in_mixed_text() {
    use oscar_text::EditOp::*;
    let mut system = rtl_system();
    let mut editor = system.editor(&Style::default());
    editor.set_text("ab שלום cd");
    editor.refresh(&mut system);
    editor.apply(&mut system, TextStart { extend: false });
    let mut offsets = vec![editor.selection().start];
    for _ in 0..10 {
        editor.apply(&mut system, Right { extend: false });
        offsets.push(editor.selection().start);
    }
    assert_eq!(
        offsets,
        [0, 1, 2, 3, 9, 7, 5, 3, 12, 13, 14],
        "the caret crosses the Hebrew visually"
    );
    editor.apply(&mut system, TextEnd { extend: false });
    for _ in 0..3 {
        editor.apply(&mut system, Backspace);
    }
    assert_eq!(editor.text(), "ab שלום");
    editor.apply(&mut system, Backspace);
    assert_eq!(
        editor.text(),
        "ab שלו",
        "the last logical letter goes, on the visual left"
    );
}

#[test]
fn composition_is_separate_until_committed() {
    use oscar_text::EditOp::*;
    let mut system = rtl_system();
    let mut editor = system.editor(&Style::default());
    editor.set_text("ab");
    editor.refresh(&mut system);
    editor.apply(&mut system, TextEnd { extend: false });
    editor.apply(
        &mut system,
        Compose {
            text: "に",
            cursor: None,
        },
    );
    assert!(editor.is_composing());
    assert_eq!(editor.text(), "ab");
    assert_eq!(editor.raw_text(), "abに");
    editor.apply(
        &mut system,
        Compose {
            text: "日本",
            cursor: None,
        },
    );
    assert_eq!(editor.composition(), Some(2..8));
    editor.apply(&mut system, CancelCompose);
    assert_eq!(editor.raw_text(), "ab");
    editor.apply(
        &mut system,
        Compose {
            text: "日本",
            cursor: None,
        },
    );
    editor.apply(&mut system, FinishCompose);
    assert!(!editor.is_composing());
    assert_eq!(editor.text(), "ab日本");
}

#[test]
fn any_other_operation_commits_a_composition() {
    use oscar_text::EditOp::*;
    let mut system = rtl_system();
    let mut editor = system.editor(&Style::default());
    editor.set_text("ab");
    editor.refresh(&mut system);
    editor.apply(&mut system, TextEnd { extend: false });
    editor.apply(
        &mut system,
        Compose {
            text: "に",
            cursor: None,
        },
    );
    editor.apply(&mut system, Insert("x"));
    assert!(!editor.is_composing());
    assert_eq!(editor.text(), "abにx");
}

#[test]
fn typing_after_a_commit_goes_after_the_committed_text() {
    use oscar_text::EditOp::*;
    let mut system = rtl_system();
    let mut editor = system.editor(&Style::default());
    editor.set_text("ab");
    editor.refresh(&mut system);
    editor.apply(&mut system, TextEnd { extend: false });
    editor.apply(
        &mut system,
        Compose {
            text: "日本",
            cursor: None,
        },
    );
    editor.apply(&mut system, FinishCompose);
    editor.apply(&mut system, Insert("x"));
    assert_eq!(editor.text(), "ab日本x");
}

#[test]
fn editor_geometry_follows_the_text() {
    use oscar_text::EditOp::*;
    let mut system = rtl_system();
    let mut editor = system.editor(&Style::default());
    editor.set_text("hello world");
    editor.set_width(Some(40));
    editor.refresh(&mut system);
    assert!(editor.lines() >= 2);
    assert!(editor.height() > 0);
    editor.apply(&mut system, TextStart { extend: false });
    editor.refresh(&mut system);
    let start = editor.caret().unwrap();
    assert_eq!(start.x, 0);
    editor.apply(&mut system, TextEnd { extend: false });
    editor.refresh(&mut system);
    let end = editor.caret().unwrap();
    assert!(end.y > start.y, "{start:?} {end:?}");
    editor.apply(&mut system, SelectAll);
    editor.refresh(&mut system);
    assert!(editor.selection_rects().len() >= 2);
    let mut drawn = 0;
    editor.paint(&mut system, 0, 0, |_| drawn += 1);
    assert_eq!(drawn, 10);
}

#[test]
fn editor_offsets_snap() {
    let mut system = rtl_system();
    let mut editor = system.editor(&Style::default());
    editor.set_text("e\u{301}x");
    editor.refresh(&mut system);
    editor.select_bytes(&mut system, 1, 100);
    assert_eq!(editor.selection(), 0..4);
}

#[test]
fn word_movement_returns_on_text_where_visual_steps_cycle() {
    use oscar_text::EditOp::*;
    // Found by fuzzing: Parley's own word movement never returns on this.
    let text =
        "A\u{2068}\u{2067}\u{2068}\u{2068}\u{1F3FF}\u{1F3FC}\u{1F3FE}\u{1F3FC}\u{1F3FF}\u{1F3FD}";
    let mut system = rtl_system();
    let mut editor = system.editor(&Style::default());
    editor.set_text(text);
    editor.refresh(&mut system);
    for op in [
        TextStart { extend: false },
        WordRight { extend: false },
        WordRight { extend: true },
        TextEnd { extend: false },
        WordLeft { extend: false },
        WordLeft { extend: true },
    ] {
        editor.apply(&mut system, op);
    }
    assert!(editor.raw_text().is_char_boundary(editor.selection().start));
}

#[test]
fn word_movement_stops_at_words() {
    use oscar_text::EditOp::*;
    let mut system = rtl_system();
    let mut editor = system.editor(&Style::default());
    editor.set_text("one two three");
    editor.refresh(&mut system);
    editor.apply(&mut system, TextStart { extend: false });
    editor.apply(&mut system, WordRight { extend: false });
    assert_eq!(editor.selection(), 3..3);
    editor.apply(&mut system, WordRight { extend: true });
    assert_eq!(editor.selected_text(), Some(" two"));
    editor.apply(&mut system, TextEnd { extend: false });
    editor.apply(&mut system, WordLeft { extend: false });
    assert_eq!(editor.selection(), 8..8);
}

fn faces() -> TextSystem {
    let mut system = TextSystem::new(1 << 20);
    for font in [
        "fonts/NotoSans-Regular.ttf",
        "fonts/NotoSans-Bold.ttf",
        "fonts/NotoSans-Italic.ttf",
        "fonts/NotoSans-BoldItalic.ttf",
        "fonts/NotoSansMono-Regular.ttf",
        "fonts/NotoSansMono-Bold.ttf",
        "fonts/NotoSansArabic-Regular.ttf",
    ] {
        system.register(load(font));
    }
    system
}

#[test]
fn spans_select_the_faces_they_ask_for() {
    let mut system = faces();
    let text = "plain bold italic both code codebold";
    let span = |word: &str, bold, italic, mono| {
        let start = text.find(word).unwrap();
        Span {
            range: start..start + word.len(),
            bold,
            italic,
            mono,
            ..Span::default()
        }
    };
    let spans = [
        span("bold", true, false, false),
        span("italic", false, true, false),
        span("both", true, true, false),
        span("code", false, false, true),
        span("codebold", true, false, true),
    ];
    let layout = system.layout_rich(text, &Style::default(), &spans, None);
    let fonts: Vec<_> = layout.runs().iter().map(|r| r.font).collect();
    let mut distinct = fonts.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(distinct.len(), 6, "{fonts:?}");
    assert!(layout.runs().iter().all(|r| r.missing == 0));
}

#[test]
fn a_missing_face_costs_only_emphasis() {
    let mut system = latin();
    let spans = [Span {
        range: 0..4,
        bold: true,
        italic: true,
        ..Span::default()
    }];
    let layout = system.layout_rich("bold text", &Style::default(), &spans, None);
    assert!(layout.runs().iter().all(|r| r.missing == 0));
    let plain = system.layout("bold text", &Style::default(), None);
    assert_eq!(layout.runs()[0].font, plain.runs()[0].font);
}

#[test]
fn unstyled_rich_text_measures_as_plain_text_does() {
    let mut system = latin();
    let text = "The quick brown fox jumps over the lazy dog.\nAnd again.";
    let plain = system.layout(text, &Style::default(), Some(120));
    let rich = system.layout_rich(text, &Style::default(), &[], Some(120));
    assert_eq!((plain.width(), plain.height(), plain.lines()), (rich.width(), rich.height(), rich.lines()));
}

#[test]
fn colors_and_lines_come_with_their_runs() {
    let mut system = faces();
    let spans = [
        Span { range: 0..4, color: Some(0xff0000), underline: true, ..Span::default() },
        Span { range: 10..14, strike: true, ..Span::default() },
    ];
    let layout = system.layout_rich("link text gone here", &Style::default(), &spans, None);
    let (mut red, mut own, mut lines) = (0, 0, Vec::new());
    system.paint_rich(&layout, 0, 0, None, |mark| match mark {
        Mark::Glyph { color: Some(0xff0000), .. } => red += 1,
        Mark::Glyph { color: None, .. } => own += 1,
        Mark::Glyph { .. } => panic!("a color nobody set"),
        Mark::Line { bounds, color } => lines.push((bounds, color)),
    });
    assert_eq!(red, 4);
    assert!(own > 4);
    assert_eq!(lines.len(), 2);
    let baseline = layout.baseline();
    let (under, strike) = (lines[0].0, lines[1].0);
    assert_eq!(lines[0].1, Some(0xff0000));
    assert!(under.y >= baseline, "an underline sits below the baseline");
    assert!(strike.y < baseline, "a strikethrough sits above it");
    assert!(under.width > 0 && under.height > 0);
}

#[test]
fn points_and_ranges_find_each_other() {
    let mut system = faces();
    let text = "first line of words\nsecond مرحبا line";
    let layout = system.layout_rich(text, &Style::default(), &[], Some(400));
    assert_eq!(layout.hit(-50, 2), 0);
    let start = text.find("words").unwrap();
    let rects = layout.rects(start..start + 5);
    assert_eq!(rects.len(), 1);
    let (x, y) = (rects[0].x + 2, rects[0].y + 2);
    assert_eq!(layout.hit(x, y), start);
    assert_eq!(layout.word_at(x, y), start..start + 5);
    assert_eq!(layout.line_at(x, y).start, 0);
    assert!(layout.line_at(x, y).end <= text.find("second").unwrap());
    // The second line is below the first, and part of a mixed-direction line can be in two pieces.
    let second = text.find("second").unwrap();
    assert!(layout.rects(second..text.len())[0].y > rects[0].y);
    let arabic = text.find('م').unwrap();
    assert!(layout.rects(second..arabic + 4).len() >= 2);
}

#[test]
fn lines_can_be_counted_and_limited() {
    let mut system = faces();
    let text = "one two three four five six seven eight nine ten eleven twelve";
    let mut layout = system.layout_rich(text, &Style::default(), &[], Some(100));
    assert!(layout.lines() > 2);
    assert!(layout.height_of(1) < layout.height());
    assert!(layout.end_of_lines(1) < text.len());
    assert!(layout.width_of(1) <= 100);
    let mut all = 0;
    system.paint_rich(&layout, 0, 0, None, |_| all += 1);
    let mut one = 0;
    system.paint_rich(&layout, 0, 0, Some(1), |_| one += 1);
    assert!(0 < one && one < all);
    let middle = text.find("seven").unwrap();
    let top = layout.line_top(middle);
    assert!(top > 0);
    assert_eq!(layout.line_top(0), 0);
    assert_eq!(layout.line_top(layout.line_start_at(top + 1)), top);
    layout.rewrap(Some(4000));
    assert_eq!(layout.lines(), 1);
    assert_eq!(layout.line_top(middle), 0);
}

#[test]
fn emoji_and_symbols_come_from_whichever_face_has_them() {
    let mut system = faces();
    let emoji = system.register(load("fonts/NotoEmoji-Regular.ttf"))[0];
    let style = Style::default();
    for text in ["😀", "✅", "❌", "🚀", "⚠\u{fe0f}", "❤\u{fe0f}", "👍🏽", "👨\u{200d}👩\u{200d}👧", "🇺🇸", "1\u{fe0f}\u{20e3}"] {
        let runs = system.layout(text, &style, None).runs();
        assert!(runs.iter().all(|r| r.missing == 0 && r.font == emoji), "{text} {runs:?}");
        assert_eq!(runs.iter().map(|r| r.glyphs).sum::<usize>().min(1), 1);
    }
    // A sequence that makes one picture draws one glyph, not one for each person.
    assert_eq!(system.layout("👨\u{200d}👩\u{200d}👧", &style, None).runs()[0].glyphs, 1);
    // Text keeps its own face, around an emoji and in digits and marks that emoji fonts also have.
    let sans = system.layout("a", &style, None).runs()[0].font;
    let runs = system.layout("1#* 😀 a", &style, None).runs();
    assert_eq!(runs.first().unwrap().font, sans);
    assert_eq!(runs.last().unwrap().font, sans);
    assert!(runs.iter().any(|r| r.font == emoji));
    assert!(runs.iter().all(|r| r.missing == 0));
    // Fixed-width text and styled text get them too, and they make it to pixels.
    let mono = Style { family: oscar_text::Family::Mono, ..Style::default() };
    assert!(system.layout("x 😀", &mono, None).runs().iter().all(|r| r.missing == 0));
    let spans = [Span { range: 0..4, bold: true, ..Span::default() }];
    let rich = system.layout_rich("😀 a", &style, &spans, None);
    assert!(rich.runs().iter().all(|r| r.missing == 0));
    let mut drawn = 0;
    system.paint_rich(&rich, 0, 0, None, |mark| {
        if let Mark::Glyph { mask, .. } = mark {
            drawn += mask.coverage.iter().filter(|c| **c > 128).count();
        }
    });
    assert!(drawn > 20);
    // What Noto Sans lacks and the fixed-width face has.
    for text in ["→", "←", "≈", "≤", "─", "├", "▸"] {
        let runs = system.layout(text, &style, None).runs();
        assert!(runs.iter().all(|r| r.missing == 0), "{text}");
        assert_ne!(runs[0].font, sans);
    }
}

#[test]
fn check_marks_and_keyboard_keys_come_from_the_symbols_face() {
    let mut system = faces();
    let emoji = system.register(load("fonts/NotoEmoji-Regular.ttf"))[0];
    let symbols = system.register(load("fonts/NotoSansSymbols2-Regular.ttf"))[0];
    let style = Style::default();
    let mono = Style { family: oscar_text::Family::Mono, ..Style::default() };
    for text in ["⌘", "✓", "✗", "⇧", "⌥", "✦", "☒"] {
        for style in [&style, &mono] {
            let runs = system.layout(text, style, None).runs();
            assert!(runs.iter().all(|r| r.missing == 0 && r.font == symbols), "{text} {runs:?}");
        }
    }
    // Emoji stay with the emoji face, arrows with the text faces, and words with their own.
    assert_eq!(system.layout("✅", &style, None).runs()[0].font, emoji);
    assert_ne!(system.layout("→", &style, None).runs()[0].font, symbols);
    let sans = system.layout("a", &style, None).runs()[0].font;
    let runs = system.layout("⌘K saves", &style, None).runs();
    assert_eq!(runs.first().unwrap().font, symbols);
    assert_eq!(runs.last().unwrap().font, sans);
    let mut drawn = 0;
    let layout = system.layout("⌘✓", &style, None);
    system.paint(&layout, 0, 0, |mask| {
        drawn += mask.coverage.iter().filter(|c| **c > 128).count()
    });
    assert!(drawn > 10);
}

#[test]
fn with_no_emoji_face_an_emoji_is_a_box_with_the_right_layout() {
    let mut system = latin();
    let runs = system.layout("a😀", &Style::default(), None).runs();
    assert_eq!(runs.iter().map(|r| r.missing).sum::<usize>(), 1);
}

#[test]
fn text_set_in_blocks_has_no_tab_to_miss_a_glyph() {
    let mut system = faces();
    assert_eq!(clean::block("a\tb\u{7}"), "a    b\u{fffd}");
    assert_eq!(clean::block("plain"), "plain");
    let layout = system.layout_rich(&clean::block("a\tb"), &Style::default(), &[], None);
    assert!(layout.runs().iter().all(|r| r.missing == 0));
}

#[test]
fn a_word_too_long_for_the_line_breaks_anywhere() {
    let mut system = faces();
    let text = "x".repeat(400);
    let layout = system.layout_rich(&text, &Style::default(), &[], Some(200));
    assert!(layout.lines() > 2);
    assert!(layout.width() <= 200, "{}", layout.width());
}

#[test]
fn offsets_outside_the_text_or_inside_a_character_are_harmless() {
    let mut system = faces();
    let text = "é日本語";
    let spans = [
        Span { range: 1..2, bold: true, ..Span::default() },
        Span { range: 3..100, mono: true, ..Span::default() },
        Span { range: 200..300, italic: true, ..Span::default() },
        #[allow(clippy::reversed_empty_ranges)]
        Span { range: 5..1, italic: true, ..Span::default() },
    ];
    let layout = system.layout_rich(text, &Style::default(), &spans, None);
    let _ = layout.rects(0..text.len());
    let _ = layout.line_top(1000);
    system.paint_rich(&layout, 0, 0, None, |_| {});
    let empty = system.layout_rich("", &Style::default(), &[], Some(10));
    assert_eq!(empty.hit(5, 5), 0);
    let _ = (empty.rects(0..0), empty.word_at(0, 0), empty.line_at(0, 0));
}

#[test]
fn deletion_after_preedit_uses_the_committed_caret_and_whole_graphemes() {
    use oscar_text::EditOp::*;
    let mut system = latin();
    let mut editor = system.editor(&Style::default());
    editor.set_text("old!");
    editor.refresh(&mut system);
    editor.select_bytes(&mut system, 0, 3);
    editor.apply(
        &mut system,
        Compose {
            text: "e\u{301}",
            cursor: None,
        },
    );
    editor.apply(&mut system, Backspace);
    assert_eq!(editor.text(), "!");
    assert!(!editor.is_composing());
    editor.apply(
        &mut system,
        Compose {
            text: "é",
            cursor: None,
        },
    );
    editor.apply(&mut system, Delete);
    assert_eq!(editor.text(), "é");
}

#[test]
fn editor_repeated_width_preserves_edits_selection_and_composition() {
    use oscar_text::EditOp;
    let mut system = latin();
    let mut editor = system.editor(&Style::default());
    editor.set_text("one two three four five");
    editor.set_width(Some(70));
    editor.refresh(&mut system);
    let narrow = editor.height();
    editor.select_bytes(&mut system, 4, 7);
    editor.set_width(Some(70));
    editor.refresh(&mut system);
    assert_eq!(editor.selection(), 4..7);
    editor.apply(&mut system, EditOp::Insert("e\u{301}"));
    editor.set_width(Some(70));
    editor.refresh(&mut system);
    assert_eq!(editor.text(), "one e\u{301} three four five");
    editor.apply(&mut system, EditOp::Compose { text: "abc", cursor: Some((1, 1)) });
    editor.set_width(Some(70));
    editor.refresh(&mut system);
    assert!(editor.is_composing());
    editor.set_width(None);
    editor.refresh(&mut system);
    assert!(editor.height() < narrow);
    assert!(editor.is_composing());
    editor.apply(&mut system, EditOp::CancelCompose);
    editor.set_width(Some(70));
    editor.refresh(&mut system);
    assert!(editor.height() > 0);
    assert_eq!(editor.text(), "one e\u{301} three four five");
}
