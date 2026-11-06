//! The keyboard layouts. To add one, add its table here and to `ALL`.
use crate::keyboard::{Layout, Level, Row};
use Level::{Dead as D, None as N, Text as T};

const fn two(usage: u8, plain: &'static str, shifted: &'static str) -> Row {
    Row {
        usage,
        levels: [T(plain), T(shifted), N, N],
    }
}
const fn four(usage: u8, plain: &'static str, shifted: &'static str, third: Level, fourth: Level) -> Row {
    Row {
        usage,
        levels: [T(plain), T(shifted), third, fourth],
    }
}

/// Every layout starts from this one, and it's the Latin layer shortcuts fall back to.
pub static US: Layout = Layout {
    name: "us",
    altgr: false,
    rows: &[
        two(0x04, "a", "A"),
        two(0x05, "b", "B"),
        two(0x06, "c", "C"),
        two(0x07, "d", "D"),
        two(0x08, "e", "E"),
        two(0x09, "f", "F"),
        two(0x0a, "g", "G"),
        two(0x0b, "h", "H"),
        two(0x0c, "i", "I"),
        two(0x0d, "j", "J"),
        two(0x0e, "k", "K"),
        two(0x0f, "l", "L"),
        two(0x10, "m", "M"),
        two(0x11, "n", "N"),
        two(0x12, "o", "O"),
        two(0x13, "p", "P"),
        two(0x14, "q", "Q"),
        two(0x15, "r", "R"),
        two(0x16, "s", "S"),
        two(0x17, "t", "T"),
        two(0x18, "u", "U"),
        two(0x19, "v", "V"),
        two(0x1a, "w", "W"),
        two(0x1b, "x", "X"),
        two(0x1c, "y", "Y"),
        two(0x1d, "z", "Z"),
        two(0x1e, "1", "!"),
        two(0x1f, "2", "@"),
        two(0x20, "3", "#"),
        two(0x21, "4", "$"),
        two(0x22, "5", "%"),
        two(0x23, "6", "^"),
        two(0x24, "7", "&"),
        two(0x25, "8", "*"),
        two(0x26, "9", "("),
        two(0x27, "0", ")"),
        two(0x2c, " ", " "),
        two(0x2d, "-", "_"),
        two(0x2e, "=", "+"),
        two(0x2f, "[", "{"),
        two(0x30, "]", "}"),
        two(0x31, "\\", "|"),
        // The key beside Enter that some keyboards report instead.
        two(0x32, "\\", "|"),
        two(0x33, ";", ":"),
        two(0x34, "'", "\""),
        two(0x35, "`", "~"),
        two(0x36, ",", "<"),
        two(0x37, ".", ">"),
        two(0x38, "/", "?"),
        // The extra key beside left Shift.
        two(0x64, "\\", "|"),
    ],
    dead: &[],
    composes: false,
};

/// US-International: the quotes, the backquote, the tilde and the caret are dead keys, and right Alt reaches more
/// letters.
pub static US_INTERNATIONAL: Layout = Layout {
    name: "us-intl",
    altgr: true,
    rows: &[
        four(0x04, "a", "A", T("á"), T("Á")),
        four(0x06, "c", "C", T("©"), T("¢")),
        four(0x07, "d", "D", T("ð"), T("Ð")),
        four(0x08, "e", "E", T("é"), T("É")),
        four(0x0c, "i", "I", T("í"), T("Í")),
        four(0x0f, "l", "L", T("ø"), T("Ø")),
        four(0x10, "m", "M", T("µ"), N),
        four(0x11, "n", "N", T("ñ"), T("Ñ")),
        four(0x12, "o", "O", T("ó"), T("Ó")),
        four(0x13, "p", "P", T("ö"), T("Ö")),
        four(0x14, "q", "Q", T("ä"), T("Ä")),
        four(0x15, "r", "R", T("®"), N),
        four(0x16, "s", "S", T("ß"), T("§")),
        four(0x17, "t", "T", T("þ"), T("Þ")),
        four(0x18, "u", "U", T("ú"), T("Ú")),
        four(0x1a, "w", "W", T("å"), T("Å")),
        four(0x1c, "y", "Y", T("ü"), T("Ü")),
        four(0x1d, "z", "Z", T("æ"), T("Æ")),
        four(0x1e, "1", "!", T("¡"), T("¹")),
        four(0x1f, "2", "@", T("²"), N),
        four(0x20, "3", "#", T("³"), N),
        four(0x21, "4", "$", T("¤"), T("£")),
        four(0x22, "5", "%", T("€"), N),
        Row {
            usage: 0x23,
            levels: [T("6"), D('^'), T("¼"), N],
        },
        four(0x24, "7", "&", T("½"), N),
        four(0x25, "8", "*", T("¾"), N),
        four(0x26, "9", "(", T("‘"), N),
        four(0x27, "0", ")", T("’"), N),
        four(0x2c, " ", " ", T("\u{a0}"), T("\u{a0}")),
        four(0x2d, "-", "_", T("¥"), N),
        four(0x2e, "=", "+", T("×"), T("÷")),
        four(0x2f, "[", "{", T("«"), N),
        four(0x30, "]", "}", T("»"), N),
        four(0x31, "\\", "|", T("¬"), T("¦")),
        four(0x33, ";", ":", T("¶"), T("°")),
        Row {
            usage: 0x34,
            levels: [D('\''), D('"'), T("´"), T("¨")],
        },
        Row {
            usage: 0x35,
            levels: [D('`'), D('~'), N, N],
        },
        four(0x36, ",", "<", T("ç"), T("Ç")),
        four(0x38, "/", "?", T("¿"), N),
    ],
    dead: &[
        ('\'', "aáeéiíoóuúyýcçAÁEÉIÍOÓUÚYÝCÇ"),
        ('"', "aäeëiïoöuüyÿAÄEËIÏOÖUÜ"),
        ('`', "aàeèiìoòuùAÀEÈIÌOÒUÙ"),
        ('~', "aãnñoõAÃNÑOÕ"),
        ('^', "aâeêiîoôuûAÂEÊIÎOÔUÛ"),
    ],
    composes: false,
};

/// The usual PC layout for Arabic, with marks on the shifted letters. One key types lam and alef together, and digits
/// and the other symbols stay as they are on the US layout.
pub static ARABIC: Layout = Layout {
    name: "ar",
    altgr: false,
    rows: &[
        two(0x04, "ش", "\u{650}"),
        two(0x05, "لا", "لآ"),
        two(0x06, "ؤ", "}"),
        two(0x07, "ي", "]"),
        two(0x08, "ث", "\u{64f}"),
        two(0x09, "ب", "["),
        two(0x0a, "ل", "لأ"),
        two(0x0b, "ا", "أ"),
        two(0x0c, "ه", "÷"),
        two(0x0d, "ت", "ـ"),
        two(0x0e, "ن", "،"),
        two(0x0f, "م", "/"),
        two(0x10, "ة", "'"),
        two(0x11, "ى", "آ"),
        two(0x12, "خ", "×"),
        two(0x13, "ح", "؛"),
        two(0x14, "ض", "\u{64e}"),
        two(0x15, "ق", "\u{64c}"),
        two(0x16, "س", "\u{64d}"),
        two(0x17, "ف", "لإ"),
        two(0x18, "ع", "‘"),
        two(0x19, "ر", "{"),
        two(0x1a, "ص", "\u{64b}"),
        two(0x1b, "ء", "\u{652}"),
        two(0x1c, "غ", "إ"),
        two(0x1d, "ئ", "~"),
        two(0x2f, "ج", "<"),
        two(0x30, "د", ">"),
        two(0x33, "ك", ":"),
        two(0x34, "ط", "\""),
        two(0x35, "ذ", "\u{651}"),
        two(0x36, "و", ","),
        two(0x37, "ز", "."),
        two(0x38, "ظ", "؟"),
    ],
    dead: &[],
    composes: false,
};

/// The US layout, with the test composer turning what's typed in a text control into kana.
pub static TEST_COMPOSER: Layout = Layout {
    name: "test-composer",
    altgr: false,
    rows: &[],
    dead: &[],
    composes: true,
};

static ALL: [&Layout; 4] = [&US, &US_INTERNATIONAL, &ARABIC, &TEST_COMPOSER];

pub fn find(name: &str) -> Option<&'static Layout> {
    ALL.iter().find(|layout| layout.name == name).copied()
}
