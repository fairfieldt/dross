//! Locale preferences and message formatting. Applications never hold user-visible strings:
//! they call a generated `m::name(args)` and the toolkit formats the result with an [`Intl`].
//! A value interpolated into a message is always isolated, so it can't reorder the sentence.
#![no_std]

extern crate alloc;

use alloc::{string::String, vec::Vec};
use core::{cell::OnceCell, cmp::Ordering};
use fixed_decimal::Decimal;
use icu_casemap::CaseMapperBorrowed;
use icu_collator::{CollatorBorrowed, options::CollatorOptions};
use icu_decimal::DecimalFormatter;
use icu_locale_core::{LanguageIdentifier, Locale};
use icu_plurals::{PluralCategory, PluralRules};
use writeable::Writeable;

/// A program's messages: the English source, and translations by BCP 47 tag.
pub struct Bundle {
    pub name: &'static str,
    pub source: &'static [u8],
    pub translations: &'static [(&'static str, &'static [u8])],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Arg {
    Text(String),
    Number(i64),
}

/// A message and its values, not yet in any language.
#[derive(Clone)]
pub struct Msg {
    bundle: &'static Bundle,
    id: u32,
    args: Vec<Arg>,
}
impl Msg {
    pub fn new(bundle: &'static Bundle, id: u32, args: Vec<Arg>) -> Self {
        Self { bundle, id, args }
    }
}

/// Reading direction of a locale's interface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dir {
    #[default]
    Ltr,
    Rtl,
}

struct Tongue {
    tag: String,
    plurals: Option<PluralRules>,
    numbers: Option<DecimalFormatter>,
}
impl Tongue {
    fn new(tag: &str) -> Self {
        let locale = Locale::try_from_str(tag).ok();
        Self {
            tag: String::from(tag),
            plurals: locale
                .as_ref()
                .and_then(|l| PluralRules::try_new_cardinal(l.into()).ok()),
            numbers: locale
                .as_ref()
                .and_then(|l| DecimalFormatter::try_new(l.into(), Default::default()).ok()),
        }
    }
}

/// The user's language preferences. Fixed for the life of the process.
pub struct Intl {
    tongues: Vec<Tongue>,
    english: Tongue,
    direction: Dir,
    /// Made when first asked for, so that a program that never sorts doesn't carry its data.
    collator: OnceCell<Option<CollatorBorrowed<'static>>>,
}

/// Each tag, then what remains as subtags are removed: `ar-EG` then `ar`.
fn fallback_chain(preferences: &[&str]) -> Vec<String> {
    let mut chain: Vec<String> = Vec::new();
    for preference in preferences {
        let mut tag = *preference;
        loop {
            if !tag.is_empty() && !chain.iter().any(|t| t == tag) {
                chain.push(String::from(tag));
            }
            match tag.rfind('-') {
                Some(cut) => tag = &tag[..cut],
                None => break,
            }
        }
    }
    chain
}

impl Intl {
    /// `preferences` are BCP 47 tags, most wanted first. An unusable tag is ignored.
    pub fn new(preferences: &[&str]) -> Self {
        let tongues: Vec<Tongue> = fallback_chain(preferences)
            .iter()
            .map(|t| Tongue::new(t))
            .collect();
        let first = preferences.first().copied().unwrap_or("en");
        Self {
            tongues,
            english: Tongue::new("en"),
            direction: direction_of(first),
            collator: OnceCell::new(),
        }
    }

    pub fn direction(&self) -> Dir {
        self.direction
    }

    /// The most wanted language, for shaping and line breaking of interface text.
    pub fn language(&self) -> &str {
        self.tongues.first().map_or("en", |t| &t.tag)
    }

    /// A number as this user's language writes it, for where a message would be too much.
    pub fn number(&self, value: i64) -> String {
        let mut out = String::new();
        write_number(&mut out, value, self.tongues.first().unwrap_or(&self.english));
        out
    }

    /// The first language with a usable tag, for what depends on the language itself.
    fn locale(&self) -> Option<Locale> {
        self.tongues.iter().find_map(|t| Locale::try_from_str(&t.tag).ok())
    }

    /// How two strings sort for this user, never by bytes. A program that doesn't call this doesn't
    /// pay for the collator's data, about 1.2 MiB. Strings that differ can compare equal, so a list
    /// that must keep one order breaks the tie itself.
    pub fn compare(&self, a: &str, b: &str) -> Ordering {
        let collator = self.collator.get_or_init(|| {
            let wanted = self.locale().as_ref().map_or(Default::default(), Into::into);
            CollatorBorrowed::try_new(wanted, CollatorOptions::default()).ok()
        });
        // Compiled data has an answer for every locale, if only the root's.
        collator.as_ref().map_or_else(|| a.cmp(b), |c| c.compare(a, b))
    }

    fn language_id(&self) -> LanguageIdentifier {
        self.locale().map_or(LanguageIdentifier::UNKNOWN, |l| l.id)
    }

    /// In capitals, as this user's language writes them: Turkish `i` becomes `İ`.
    pub fn uppercase(&self, text: &str) -> String {
        CaseMapperBorrowed::new().uppercase_to_string(text, &self.language_id()).into_owned()
    }

    /// Without capitals, as this user's language writes it: Turkish `I` becomes `ı`.
    pub fn lowercase(&self, text: &str) -> String {
        CaseMapperBorrowed::new().lowercase_to_string(text, &self.language_id()).into_owned()
    }

    /// The message in the first preferred language that has it, else English. A damaged catalog
    /// counts as not having it. A message that can't be read at all formats as empty.
    pub fn format(&self, message: &Msg) -> String {
        for tongue in &self.tongues {
            let catalog = if tongue.tag == "en" {
                Some(message.bundle.source)
            } else {
                message
                    .bundle
                    .translations
                    .iter()
                    .find(|(t, _)| *t == tongue.tag)
                    .map(|(_, c)| *c)
            };
            if let Some(text) = catalog.and_then(|c| render(c, message, tongue)) {
                return text;
            }
        }
        render(message.bundle.source, message, &self.english).unwrap_or_default()
    }
}

fn direction_of(tag: &str) -> Dir {
    let locale = Locale::try_from_str(tag).ok();
    let script = locale
        .as_ref()
        .and_then(|l| l.id.script)
        .map(|s| String::from(s.as_str()));
    if let Some(script) = script {
        return if matches!(
            script.as_str(),
            "Arab" | "Hebr" | "Syrc" | "Thaa" | "Nkoo" | "Adlm" | "Rohg"
        ) {
            Dir::Rtl
        } else {
            Dir::Ltr
        };
    }
    // Pseudo-locale ar-XB is laid out like Arabic too.
    let language = tag.split('-').next().unwrap_or("");
    if matches!(
        language,
        "ar" | "he" | "fa" | "ur" | "ps" | "sd" | "ug" | "yi" | "dv" | "ckb"
    ) {
        Dir::Rtl
    } else {
        Dir::Ltr
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let slice = self.bytes.get(self.at..self.at.checked_add(count)?)?;
        self.at += count;
        Some(slice)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

const FSI: char = '\u{2068}';
const PDI: char = '\u{2069}';

fn category_key(category: PluralCategory) -> &'static [u8] {
    match category {
        PluralCategory::Zero => b"zero",
        PluralCategory::One => b"one",
        PluralCategory::Two => b"two",
        PluralCategory::Few => b"few",
        PluralCategory::Many => b"many",
        PluralCategory::Other => b"other",
    }
}

/// Decodes one message. Catalogs are checked at build time, but every read is bounded anyway.
fn render(catalog: &[u8], message: &Msg, tongue: &Tongue) -> Option<String> {
    let mut reader = Reader {
        bytes: catalog,
        at: 0,
    };
    if reader.take(4)? != b"OCAT" {
        return None;
    }
    let count = reader.u32()?;
    if message.id >= count {
        return None;
    }
    reader.at = reader.at.checked_add(message.id as usize * 4)?;
    let offset = reader.u32()? as usize;
    if offset == 0 {
        return None;
    }
    reader.at = offset;
    let selector = reader.u8()?;
    let variants = reader.u8()?;
    let selected = chosen_variant(&mut reader.clone_at(), selector, variants, message, tongue)?;
    for index in 0..variants {
        let key_length = reader.u8()?;
        if key_length != 255 {
            reader.take(key_length as usize)?;
        }
        let parts = reader.u16()?;
        if index == selected {
            return pattern(&mut reader, parts, message, tongue);
        }
        skip_pattern(&mut reader, parts)?;
    }
    None
}

impl<'a> Reader<'a> {
    fn clone_at(&self) -> Reader<'a> {
        Reader {
            bytes: self.bytes,
            at: self.at,
        }
    }
}

/// The variant to use: an exact value first, then the plural category, then `*`.
fn chosen_variant(
    reader: &mut Reader,
    selector: u8,
    variants: u8,
    message: &Msg,
    tongue: &Tongue,
) -> Option<u8> {
    let value = (selector != 255)
        .then(|| message.args.get(selector as usize))
        .flatten();
    let mut exact = None;
    let mut category = None;
    let mut otherwise = None;
    let mut digits = [0u8; 20];
    let number = match value {
        Some(Arg::Number(n)) => Some(decimal_digits(*n, &mut digits)),
        _ => None,
    };
    let plural = match value {
        Some(Arg::Number(n)) => tongue
            .plurals
            .as_ref()
            .map(|rules| category_key(rules.category_for(&Decimal::from(*n)))),
        _ => None,
    };
    for index in 0..variants {
        let key_length = reader.u8()?;
        if key_length == 255 {
            otherwise = Some(index);
        } else {
            let key = reader.take(key_length as usize)?;
            let matches_value = match value {
                Some(Arg::Text(text)) => text.as_bytes() == key,
                Some(Arg::Number(_)) => number == Some(key),
                _ => false,
            };
            if matches_value && exact.is_none() {
                exact = Some(index);
            }
            if plural == Some(key) && category.is_none() {
                category = Some(index);
            }
        }
        let parts = reader.u16()?;
        skip_pattern(reader, parts)?;
    }
    exact.or(category).or(otherwise)
}

fn decimal_digits(mut value: i64, digits: &mut [u8; 20]) -> &[u8] {
    let negative = value < 0;
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (value % 10).unsigned_abs() as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    if negative {
        at -= 1;
        digits[at] = b'-';
    }
    &digits[at..]
}

fn skip_pattern(reader: &mut Reader, parts: u16) -> Option<()> {
    for _ in 0..parts {
        let length = reader.u16()?;
        if length == 0xFFFF {
            reader.u8()?;
        } else {
            reader.take(length as usize)?;
        }
    }
    Some(())
}

fn pattern(reader: &mut Reader, parts: u16, message: &Msg, tongue: &Tongue) -> Option<String> {
    let mut out = String::new();
    for _ in 0..parts {
        let length = reader.u16()?;
        if length == 0xFFFF {
            let arg = message.args.get(reader.u8()? as usize)?;
            out.push(FSI);
            match arg {
                Arg::Text(text) => out.push_str(text),
                Arg::Number(number) => write_number(&mut out, *number, tongue),
            }
            out.push(PDI);
        } else {
            out.push_str(core::str::from_utf8(reader.take(length as usize)?).ok()?);
        }
    }
    Some(out)
}

fn write_number(out: &mut String, number: i64, tongue: &Tongue) {
    let decimal = Decimal::from(number);
    match &tongue.numbers {
        Some(formatter) => {
            let _ = formatter.format(&decimal).write_to(out);
        }
        None => {
            let _ = decimal.write_to(out);
        }
    }
}
