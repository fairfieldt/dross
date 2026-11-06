use oscar_intl::{Dir, Intl, Moment};
include!(concat!(env!("OUT_DIR"), "/messages.rs"));

const FSI: char = '\u{2068}';
const PDI: char = '\u{2069}';

fn iso(value: &str) -> String {
    format!("{FSI}{value}{PDI}")
}

#[test]
fn english_source() {
    let intl = Intl::new(&["en"]);
    assert_eq!(intl.format(&m::save()), "Save");
    assert_eq!(
        intl.format(&m::hello("Oscar")),
        format!("Hello, {}.", iso("Oscar"))
    );
}

#[test]
fn values_are_isolated_so_they_cannot_reorder_the_sentence() {
    let intl = Intl::new(&["en"]);
    let hostile = "\u{202E}gpj.exe";
    let text = intl.format(&m::hello(hostile));
    assert!(text.contains(&format!("{FSI}{hostile}{PDI}")));
}

#[test]
fn plural_exact_then_category_then_star() {
    let intl = Intl::new(&["en"]);
    assert_eq!(intl.format(&m::files(0)), "No files");
    assert_eq!(intl.format(&m::files(1)), iso("1") + " file");
    assert_eq!(intl.format(&m::files(2)), iso("2") + " files");
    assert_eq!(intl.format(&m::files(1234)), iso("1,234") + " files");
    assert_eq!(
        intl.format(&m::files(-1)),
        iso("-1") + " file",
        "CLDR rules use the absolute value"
    );
}

#[test]
fn arabic_has_six_plural_forms_and_its_own_digits_grouping() {
    let intl = Intl::new(&["ar"]);
    assert_eq!(intl.format(&m::files(0)), "لا ملفات");
    assert_eq!(intl.format(&m::files(1)), "ملف واحد");
    assert_eq!(intl.format(&m::files(2)), "ملفان");
    assert!(intl.format(&m::files(3)).ends_with(" ملفات"), "few");
    assert!(intl.format(&m::files(11)).ends_with(" ملفا"), "many");
    assert!(intl.format(&m::files(100)).ends_with(" ملف"), "other");
}

#[test]
fn japanese_has_one_form() {
    let intl = Intl::new(&["ja"]);
    for n in [1, 2, 3] {
        assert!(intl.format(&m::files(n)).ends_with(" 個のファイル"));
    }
}

#[test]
fn text_selector() {
    let intl = Intl::new(&["en"]);
    assert_eq!(intl.format(&m::kind("folder")), "Folder");
    assert_eq!(intl.format(&m::kind("anything")), "Item");
}

#[test]
fn missing_translation_falls_back_to_english() {
    let intl = Intl::new(&["ar"]);
    assert_eq!(intl.format(&m::only_english()), "Only English");
}

#[test]
fn preferences_fall_back_through_subtags_then_the_next_language() {
    assert_eq!(Intl::new(&["ar-EG"]).format(&m::save()), "حفظ");
    assert_eq!(Intl::new(&["de", "ja"]).format(&m::save()), "保存");
    assert_eq!(Intl::new(&["de"]).format(&m::save()), "Save");
    assert_eq!(Intl::new(&[]).format(&m::save()), "Save");
    assert_eq!(Intl::new(&["not a locale!"]).format(&m::save()), "Save");
}

#[test]
fn direction_follows_the_first_language() {
    assert_eq!(Intl::new(&["ar"]).direction(), Dir::Rtl);
    assert_eq!(Intl::new(&["ar-XB"]).direction(), Dir::Rtl);
    assert_eq!(Intl::new(&["he-IL"]).direction(), Dir::Rtl);
    assert_eq!(Intl::new(&["az-Arab"]).direction(), Dir::Rtl);
    assert_eq!(Intl::new(&["ja"]).direction(), Dir::Ltr);
    assert_eq!(Intl::new(&["en", "ar"]).direction(), Dir::Ltr);
    assert_eq!(Intl::new(&[]).direction(), Dir::Ltr);
}

#[test]
fn damaged_catalog_never_panics() {
    static DAMAGED: oscar_intl::Bundle = oscar_intl::Bundle {
        name: "bad",
        source: b"OCAT\xff\xff\xff\xff\x09\x00\x00\x00trunc",
        translations: &[("ar", b"nope"), ("ja", b"OCAT")],
    };
    let msg = oscar_intl::Msg::new(&DAMAGED, 0, vec![]);
    for prefs in [["en"], ["ar"], ["ja"]] {
        assert_eq!(Intl::new(&prefs).format(&msg), "");
    }
    let msg = oscar_intl::Msg::new(&DAMAGED, u32::MAX, vec![]);
    assert_eq!(Intl::new(&["en"]).format(&msg), "");
}

#[test]
fn accented_pseudo_locale_keeps_plurals_and_values() {
    let intl = Intl::new(&["en-XA"]);
    assert_eq!(intl.language(), "en-XA");
    assert_eq!(intl.direction(), Dir::Ltr);
    assert_eq!(intl.format(&m::save()), "[Šåṽé]");
    assert_eq!(intl.format(&m::files(0)), "[Ñö ƒîļéš ö]");
    assert_eq!(intl.format(&m::files(1)), "[".to_string() + &iso("1") + " ƒîļé]");
    assert_eq!(intl.format(&m::files(1234)), "[".to_string() + &iso("1,234") + " ƒîļéš ]");
    assert_eq!(intl.format(&m::kind("folder")), "[Ƒöļðéŕ ]");
    assert_eq!(intl.format(&m::kind("anything")), "[Îţéɱ]");
}

#[test]
fn mirrored_pseudo_locale_runs_right_to_left_with_values_their_own_way() {
    let intl = Intl::new(&["ar-XB"]);
    assert_eq!(intl.direction(), Dir::Rtl);
    assert_eq!(intl.format(&m::save()), "\u{200F}\u{202E}Save\u{202C}\u{200F}");
    assert_eq!(intl.format(&m::kind("folder")), "\u{200F}\u{202E}Folder\u{202C}\u{200F}");
    assert!(intl.format(&m::files(2)).starts_with("\u{200F}\u{2068}"));
}

#[test]
fn a_pseudo_locale_wanted_second_is_still_found() {
    assert_eq!(Intl::new(&["de", "en-XA"]).format(&m::save()), "[Šåṽé]");
}

#[test]
fn sorting_follows_the_language_not_the_bytes() {
    use std::cmp::Ordering::{Equal, Greater, Less};
    let en = Intl::new(&["en"]);
    assert_eq!(en.compare("apple", "Banana"), Less, "bytes put capitals first");
    assert_eq!(en.compare("résumé", "rosé"), Less, "bytes put accents last");
    assert_eq!(en.compare("same", "same"), Equal);
    assert_eq!(en.compare("z", "ä"), Greater);
    // In Swedish, ä is a letter after z.
    assert_eq!(Intl::new(&["sv"]).compare("z", "ä"), Less);
    assert_eq!(Intl::new(&["de"]).compare("z", "ä"), Greater);
    // The next language is used if the first can't be read, and root sorting if none can.
    assert_eq!(Intl::new(&["not a locale!", "sv"]).compare("z", "ä"), Less);
    assert_eq!(Intl::new(&[]).compare("apple", "Banana"), Less);
    assert_eq!(Intl::new(&["en-XA"]).compare("apple", "Banana"), Less);
}

#[test]
fn case_follows_the_language() {
    let en = Intl::new(&["en"]);
    assert_eq!(en.uppercase("file"), "FILE");
    assert_eq!(en.lowercase("FILE"), "file");
    assert_eq!(en.uppercase("Straße"), "STRASSE", "one scalar can become two");
    let tr = Intl::new(&["tr"]);
    assert_eq!(tr.uppercase("file"), "FİLE");
    assert_eq!(tr.lowercase("FILE"), "fıle");
    assert_eq!(Intl::new(&["el"]).uppercase("άμα"), "ΑΜΑ", "Greek drops the accent");
    assert_eq!(Intl::new(&[]).uppercase("file"), "FILE");
}

#[test]
fn numbers_on_their_own_follow_the_language() {
    assert_eq!(Intl::new(&["en"]).number(1234), "1,234");
    assert_eq!(Intl::new(&["fa"]).number(12), "۱۲");
    assert_eq!(Intl::new(&[]).number(7), "7");
}

/// 2026-11-06 09:02 UTC.
const WHEN: i64 = 1793955720;

#[test]
fn moments_are_written_as_the_language_writes_them() {
    let when = Moment::from_unix(WHEN, 0);
    let en = Intl::new(&["en"]);
    assert_eq!(en.format(&m::due(when)), format!("Due {}", iso("Nov 6, 2026")));
    assert!(en.format(&m::sent(when)).contains("Nov 6, 2026"));
    assert!(en.format(&m::sent(when)).contains("9:02"));
    assert_eq!(Intl::new(&["ja"]).format(&m::due(when)), format!("期限 {}", iso("2026/11/06")));
    let xa = Intl::new(&["en-XA"]);
    assert_eq!(xa.format(&m::due(when)), format!("[Ðûé {}]", iso("Nov 6, 2026")));
    let mirrored = Intl::new(&["ar-XB"]).format(&m::due(when));
    assert!(mirrored.contains("06\u{200f}/11\u{200f}/2026"), "as Arabic writes it: {mirrored}");
}

#[test]
fn a_moment_comes_from_unix_time_on_the_right_day() {
    let on = |seconds, zone| {
        let text = Intl::new(&["en"]).format(&m::sent(Moment::from_unix(seconds, zone)));
        text.replace(['\u{2068}', '\u{2069}', '\u{202f}'], " ")
    };
    assert!(on(0, 0).contains("Jan 1, 1970"));
    assert!(on(0, 0).contains("12:00"));
    assert!(on(-1, 0).contains("Dec 31, 1969"));
    assert!(on(-1, 0).contains("11:59"));
    assert!(on(1709208000, 0).contains("Feb 29, 2024"), "a leap day");
    assert!(on(WHEN, 60).contains("10:02"), "an hour ahead");
    assert!(on(WHEN, -600).contains("Nov 5, 2026"), "ten hours behind is yesterday");
    assert!(on(951782400, 0).contains("Feb 29, 2000"), "a leap century");
    assert!(on(4107542400, 0).contains("Mar 1, 2100"), "not a leap century");
}

#[test]
fn a_moment_too_far_off_says_nothing_rather_than_failing() {
    let intl = Intl::new(&["en"]);
    for seconds in [i64::MAX, i64::MIN] {
        assert_eq!(intl.format(&m::due(Moment::from_unix(seconds, 0))), format!("Due {}", iso("")));
    }
}
