//! The configured path and how a name on disk is compared with one of its parts.
//!
//! Both filesystems compare names without case. NTFS does it through the volume's `$UpCase` table and FAT through
//! Windows' own; for ASCII both are the same as folding a-z to A-Z, so the path is ASCII and is compared that way. A
//! name on disk with any other character never matches: at worst a file is not found, never a wrong one taken.
use crate::Refusal;
use alloc::vec::Vec;

/// At most this many names in a path.
pub const DEPTH: usize = 16;
/// The longest name either filesystem stores.
pub const LONGEST: usize = 255;

/// The names of `path`, from the partition's root: separated by `/` or `\`, ASCII, none empty, `.` or `..`.
pub fn parse(path: &str) -> Result<Vec<&str>, Refusal> {
    let names: Vec<&str> = path.split(['/', '\\']).filter(|name| !name.is_empty()).collect();
    if names.is_empty() {
        return Err(Refusal::BadPath("names no file"));
    }
    if names.len() > DEPTH {
        return Err(Refusal::BadPath("has too many folders"));
    }
    for name in &names {
        if *name == "." || *name == ".." {
            return Err(Refusal::BadPath("has . or .. in it"));
        }
        if name.len() > LONGEST {
            return Err(Refusal::BadPath("has a name longer than 255 characters"));
        }
        if !name.bytes().all(|b| (0x20..0x7f).contains(&b) && !b"\"*:<>?|".contains(&b)) {
            return Err(Refusal::BadPath("has a character other than printable ASCII, or one Windows forbids in names"));
        }
    }
    Ok(names)
}

/// Whether a name stored as UTF-16 code units is `want`, without case.
pub fn matches_utf16<I: IntoIterator<Item = u16>>(want: &str, name: I) -> bool {
    let mut name = name.into_iter();
    for &w in want.as_bytes() {
        match name.next() {
            Some(c) if c < 0x80 && (c as u8).eq_ignore_ascii_case(&w) => {}
            _ => return false,
        }
    }
    name.next().is_none()
}

/// Whether a name stored as single bytes (a FAT short name, made into `NAME.EXT`) is `want`, without case. Bytes
/// above 0x7f are the OEM code page's and never match.
pub fn matches_bytes(want: &str, name: &[u8]) -> bool {
    want.len() == name.len() && want.bytes().zip(name).all(|(w, &n)| n < 0x80 && n.eq_ignore_ascii_case(&w))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn utf16(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    #[test]
    fn paths_split_on_either_slash_and_refuse_what_names_nothing() {
        assert_eq!(parse("/dross/data.img").unwrap(), ["dross", "data.img"]);
        assert_eq!(parse("\\Dross\\Data.IMG").unwrap(), ["Dross", "Data.IMG"]);
        assert_eq!(parse("dross//data.img/").unwrap(), ["dross", "data.img"]);
        for bad in ["", "/", "/dross/../x", "/./x", "/dross/da\u{e9}ta.img", "/a:b", "/a\tb"] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        assert!(parse(&"/a".repeat(DEPTH + 1)).is_err());
        assert!(parse(&alloc::format!("/{}", "x".repeat(256))).is_err());
    }
    #[test]
    fn names_match_without_case_and_only_in_ascii() {
        assert!(matches_utf16("data.img", utf16("DATA.IMG")));
        assert!(matches_utf16("Data.Img", utf16("data.img")));
        assert!(!matches_utf16("data.img", utf16("data.im")));
        assert!(!matches_utf16("data.im", utf16("data.img")));
        // U+0131 (dotless i) is I in some case tables: never taken for one here.
        assert!(!matches_utf16("data.img", utf16("data.\u{131}mg")));
        // U+212A (Kelvin sign) folds to k in Unicode.
        assert!(!matches_utf16("k", utf16("\u{212a}")));
        assert!(matches_bytes("DATA.IMG", b"data.img"));
        assert!(!matches_bytes("DATA.IMG", b"DATA\xe9IMG"));
    }
}
