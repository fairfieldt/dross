//! The text every platform must render identically. Shared by the host golden test and
//! the native check, so both exercise the same code on the same strings.
use crate::{Align, Direction, Family, Style, TextSystem, Truncate};
use alloc::{string::String, vec, vec::Vec};

pub struct Case {
    pub name: &'static str,
    pub text: &'static str,
    pub size: u32,
    pub locale: Option<&'static str>,
    pub direction: Direction,
    pub width: Option<u32>,
    pub truncate: Option<Truncate>,
    pub family: Family,
    pub align: Align,
    /// Its lines break by dictionary: a build without them (`COMPLEX_SCRIPTS`) draws it otherwise.
    pub dictionary: bool,
}
const BASE: Case = Case {
    name: "",
    text: "",
    size: 13,
    locale: None,
    direction: Direction::Auto,
    width: None,
    truncate: None,
    family: Family::Sans,
    align: Align::Start,
    dictionary: false,
};

pub const CASES: &[Case] = &[
    Case {
        name: "latin-13",
        text: "The quick brown fox jumps over the lazy dog. 0123456789",
        ..BASE
    },
    Case {
        name: "latin-11",
        text: "File  Edit  View  Window  Help  Save As…",
        size: 11,
        ..BASE
    },
    Case {
        name: "latin-16",
        text: "Hamburgefonstiv office ffi AVAWA Té",
        size: 16,
        ..BASE
    },
    Case {
        name: "latin-32",
        text: "Oscar",
        size: 32,
        ..BASE
    },
    Case {
        name: "accents",
        text: "Ünïcödé Çà và Łódź Őrült Ñandú Þór Ελληνικά Русский",
        ..BASE
    },
    Case {
        name: "nfc",
        text: "Caf\u{E9} \u{E9}\u{E9}",
        ..BASE
    },
    Case {
        name: "nfd",
        text: "Cafe\u{301} e\u{301}e\u{301}",
        ..BASE
    },
    Case {
        name: "marks-stacked",
        text: "a\u{301}\u{302}\u{303}\u{304}\u{305}\u{306}\u{307}\u{308}\u{309}b",
        size: 16,
        ..BASE
    },
    Case {
        name: "arabic",
        text: "مرحبا بالعالم",
        locale: Some("ar"),
        ..BASE
    },
    Case {
        name: "arabic-wrap",
        text: "هذا نص عربي طويل يجب أن يلتف على عدة أسطر ويبقى صحيحا",
        locale: Some("ar"),
        width: Some(140),
        ..BASE
    },
    Case {
        name: "arabic-numbers",
        text: "السعر 1234 دولار (تقريبا)",
        locale: Some("ar"),
        ..BASE
    },
    Case {
        name: "hebrew-latin",
        text: "שלום Oscar 123 עולם",
        locale: Some("he"),
        ..BASE
    },
    Case {
        name: "latin-hebrew",
        text: "Open שלום.txt now",
        ..BASE
    },
    Case {
        name: "rtl-forced",
        text: "Save",
        direction: Direction::Rtl,
        width: Some(100),
        ..BASE
    },
    Case {
        name: "devanagari",
        text: "नमस्ते दुनिया क्षि त्र",
        locale: Some("hi"),
        ..BASE
    },
    Case {
        name: "thai-wrap",
        text: "สวัสดีชาวโลกนี่คือการทดสอบการตัดคำภาษาไทย",
        locale: Some("th"),
        width: Some(120),
        dictionary: true,
        ..BASE
    },
    Case {
        name: "japanese",
        text: "ファイルを保存しますか?今日は直骨",
        locale: Some("ja"),
        ..BASE
    },
    Case {
        name: "japanese-wrap",
        text: "吾輩は猫である。名前はまだ無い。どこで生れたかとんと見当がつかぬ。",
        locale: Some("ja"),
        width: Some(120),
        ..BASE
    },
    Case {
        name: "japanese-16",
        text: "ひらがなカタカナ漢字",
        size: 16,
        locale: Some("ja"),
        ..BASE
    },
    Case {
        name: "missing",
        text: "x\u{E000}y\u{1F600}z\u{D7A3}",
        ..BASE
    },
    Case {
        name: "emoji-zwj",
        text: "a\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}b",
        ..BASE
    },
    Case {
        name: "mono",
        text: "fn main() { println!(\"oscar\"); }",
        family: Family::Mono,
        ..BASE
    },
    Case {
        name: "newlines",
        text: "first\nsecond\n\nfourth",
        ..BASE
    },
    Case {
        name: "center",
        text: "Center",
        width: Some(100),
        align: Align::Center,
        ..BASE
    },
    Case {
        name: "end",
        text: "End",
        width: Some(100),
        align: Align::End,
        ..BASE
    },
    Case {
        name: "trunc-end",
        text: "A long label that does not fit in its control",
        width: Some(120),
        truncate: Some(Truncate::End),
        ..BASE
    },
    Case {
        name: "trunc-middle",
        text: "/storage/documents/reports/2026/summary.txt",
        width: Some(140),
        truncate: Some(Truncate::Middle),
        ..BASE
    },
    Case {
        name: "trunc-start",
        text: "/storage/documents/reports/2026/summary.txt",
        width: Some(140),
        truncate: Some(Truncate::Start),
        ..BASE
    },
    Case {
        name: "trunc-arabic",
        text: "هذا نص عربي طويل لا يتسع في عنصر التحكم",
        locale: Some("ar"),
        width: Some(90),
        truncate: Some(Truncate::End),
        ..BASE
    },
    Case {
        name: "trunc-nfd",
        text: "e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}",
        width: Some(40),
        truncate: Some(Truncate::End),
        ..BASE
    },
    Case {
        name: "trunc-narrow",
        text: "Nothing fits",
        width: Some(2),
        truncate: Some(Truncate::End),
        ..BASE
    },
];

/// 8-bit coverage, drawn with "over" so overlapping marks don't exceed full coverage.
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub coverage: Vec<u8>,
}

const PAD: u32 = 4;

pub fn render(system: &mut TextSystem, case: &Case) -> Image {
    let style = Style {
        size: case.size,
        family: case.family,
        locale: case.locale,
        direction: case.direction,
        align: case.align,
    };
    let layout = match case.truncate {
        Some(mode) => {
            system
                .layout_truncated(case.text, &style, case.width.unwrap_or(0), mode)
                .0
        }
        None => system.layout(case.text, &style, case.width),
    };
    let width = layout.width().max(case.width.unwrap_or(0)) + PAD * 2;
    let height = layout.height() + PAD * 2;
    let mut coverage = vec![0u8; width as usize * height as usize];
    system.paint(&layout, PAD as i32, PAD as i32, |mask| {
        for row in 0..mask.height as i32 {
            for column in 0..mask.width as i32 {
                let (x, y) = (mask.x + column, mask.y + row);
                if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
                    continue;
                }
                let source =
                    mask.coverage[row as usize * mask.width as usize + column as usize] as u32;
                let pixel = &mut coverage[y as usize * width as usize + x as usize];
                *pixel = (source + *pixel as u32 * (255 - source) / 255) as u8;
            }
        }
    });
    Image {
        width,
        height,
        coverage,
    }
}

pub fn hash(image: &Image) -> u64 {
    let mut value = 0xcbf29ce484222325u64;
    let mut feed = |byte: u8| {
        value ^= byte as u64;
        value = value.wrapping_mul(0x100000001b3);
    };
    for byte in image
        .width
        .to_le_bytes()
        .into_iter()
        .chain(image.height.to_le_bytes())
    {
        feed(byte);
    }
    for &byte in &image.coverage {
        feed(byte);
    }
    value
}

/// `name width height hash` per case, the format of `golden/manifest.txt`.
pub fn manifest_line(name: &str, image: &Image) -> String {
    alloc::format!(
        "{name} {} {} {:016x}\n",
        image.width,
        image.height,
        hash(image)
    )
}
