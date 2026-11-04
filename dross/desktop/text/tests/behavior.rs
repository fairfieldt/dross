//! What the text rules promise, independent of pixels.
use oscar_text::{Direction, Style, TextSystem, Truncate, clean};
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
fn language_selects_the_regional_han_face() {
    let mut system = TextSystem::new(1 << 20);
    system.register(load("fonts/NotoSans-Regular.ttf"));
    let jp = system.register(load("target/fonts/NotoSansCJKjp-Regular.otf"))[0];
    let sc = system.register(load("target/fonts/NotoSansCJKsc-Regular.otf"))[0];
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
