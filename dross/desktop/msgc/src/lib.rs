//! Message catalogs, a subset of Unicode MessageFormat 2. A build script calls [`build`] on a
//! `locale` directory holding `en.mf2`, the source, and a file per translation:
//!
//! ```text
//! # A comment for translators.
//! save_title = {{Save File}}
//! greeting = {{Hello, {$name}}}
//! delete_files = .input {$count :number}
//!   .match $count
//!   one {{Delete {$count} file?}}
//!   *   {{Delete {$count} files?}}
//! ```
//!
//! `{$x}` is text, `{$x :number}` a number, and `{$x :date}` and `{$x :datetime}` a moment shown with
//! or without its time, for which a program pays only if it has such a message. `.match` selects on a number by plural category
//! or exact value, or on text by exact value; `*` is required. English generates a typed function
//! per message, so a bad ID or argument doesn't compile, and a translation that uses variables
//! the source doesn't declare fails the build.
//!
//! Every build also gets two pseudo-locales made from English, which show what a translation would
//! do to the interface before there are translators: [`accented`] for `en-XA`, [`mirrored`] for `ar-XB`.
use std::{collections::BTreeMap, env, fmt, fs, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarKind {
    Text,
    Number,
    Date,
    DateTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    Text(String),
    Var(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variant {
    /// `None` is `*`.
    pub key: Option<String>,
    pub pattern: Vec<Part>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub id: String,
    pub vars: Vec<(String, VarKind)>,
    pub selector: Option<String>,
    pub variants: Vec<Variant>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Error {
    pub line: usize,
    pub message: String,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

struct Cursor<'a> {
    text: &'a str,
    at: usize,
    line: usize,
}
impl Cursor<'_> {
    fn error<T>(&self, message: impl Into<String>) -> Result<T, Error> {
        Err(Error {
            line: self.line,
            message: message.into(),
        })
    }
    fn rest(&self) -> &str {
        &self.text[self.at..]
    }
    fn eat(&mut self, token: &str) -> bool {
        if self.rest().starts_with(token) {
            self.line += token.matches('\n').count();
            self.at += token.len();
            true
        } else {
            false
        }
    }
    fn skip_space(&mut self) {
        loop {
            let c = self.rest().chars().next();
            if c.is_some_and(char::is_whitespace) {
                self.eat(&c.unwrap().to_string());
            } else if c == Some('#') {
                let end = self.rest().find('\n').unwrap_or(self.rest().len());
                self.at += end;
            } else {
                return;
            }
        }
    }
    fn name(&mut self) -> String {
        let end = self
            .rest()
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
            .unwrap_or(self.rest().len());
        let name = self.rest()[..end].to_string();
        self.at += end;
        name
    }
    /// `{$name}` or `{$name :number}`, with the opening brace already eaten.
    fn variable(&mut self) -> Result<(String, Option<VarKind>), Error> {
        self.skip_space();
        if !self.eat("$") {
            return self.error("a placeholder must be a variable, {$name}");
        }
        let name = self.name();
        if name.is_empty() {
            return self.error("a variable needs a name");
        }
        self.skip_space();
        let kind = if self.eat(":") {
            match self.name().as_str() {
                "number" => Some(VarKind::Number),
                "string" => Some(VarKind::Text),
                "date" => Some(VarKind::Date),
                "datetime" => Some(VarKind::DateTime),
                other => return self.error(format!("unknown function :{other}")),
            }
        } else {
            None
        };
        self.skip_space();
        if !self.eat("}") {
            return self.error(format!("expected }} after ${name}"));
        }
        Ok((name, kind))
    }
    /// `{{...}}`, with its variables recorded.
    fn pattern(&mut self, vars: &mut Vec<(String, VarKind)>) -> Result<Vec<Part>, Error> {
        if !self.eat("{{") {
            return self.error("expected a {{pattern}}");
        }
        let mut parts = Vec::new();
        let mut text = String::new();
        loop {
            let Some(c) = self.rest().chars().next() else {
                return self.error("unterminated pattern");
            };
            if self.eat("}}") {
                break;
            }
            if c == '\\' {
                self.at += 1;
                let Some(escaped) = self.rest().chars().next().filter(|c| "\\{}|".contains(*c))
                else {
                    return self.error("only \\\\, \\{, \\} and \\| are escapes");
                };
                text.push(escaped);
                self.at += escaped.len_utf8();
            } else if c == '{' {
                self.at += 1;
                let (name, kind) = self.variable()?;
                if !text.is_empty() {
                    parts.push(Part::Text(std::mem::take(&mut text)));
                }
                match vars.iter_mut().find(|v| v.0 == name) {
                    Some(known) => {
                        if kind.is_some_and(|k| k != known.1) {
                            return self.error(format!("${name} used as two types"));
                        }
                    }
                    None => vars.push((name.clone(), kind.unwrap_or(VarKind::Text))),
                }
                parts.push(Part::Var(name));
            } else if c == '}' {
                return self.error("a lone } must be escaped");
            } else {
                text.push(c);
                self.eat(&c.to_string());
            }
        }
        if !text.is_empty() {
            parts.push(Part::Text(text));
        }
        Ok(parts)
    }
    fn message(&mut self, id: String) -> Result<Message, Error> {
        let start = self.line;
        let mut vars = Vec::new();
        if !self.rest().starts_with('.') {
            let pattern = self.pattern(&mut vars)?;
            return Ok(Message {
                id,
                vars,
                selector: None,
                variants: vec![Variant { key: None, pattern }],
            });
        }
        while self.eat(".input") {
            self.skip_space();
            if !self.eat("{") {
                return self.error("expected {$name :function} after .input");
            }
            let (name, kind) = self.variable()?;
            if vars.iter().any(|v: &(String, VarKind)| v.0 == name) {
                return self.error(format!("${name} declared twice"));
            }
            vars.push((name, kind.unwrap_or(VarKind::Text)));
            self.skip_space();
        }
        if !self.eat(".match") {
            return self.error("expected .match");
        }
        self.skip_space();
        if !self.eat("$") {
            return self.error("expected .match $name");
        }
        let selector = self.name();
        if !vars.iter().any(|v| v.0 == selector) {
            vars.push((selector.clone(), VarKind::Text));
        }
        self.skip_space();
        let mut variants = Vec::new();
        loop {
            let key = if self.eat("*") {
                None
            } else {
                let key = self.name();
                if key.is_empty() {
                    break;
                }
                Some(key)
            };
            self.skip_space();
            let pattern = self.pattern(&mut vars)?;
            variants.push(Variant { key, pattern });
            self.skip_space();
            // The next message's `id =` isn't a variant.
            let save = (self.at, self.line);
            let name = self.name();
            let next = !name.is_empty() && {
                self.skip_space();
                self.rest().starts_with('=')
            };
            (self.at, self.line) = save;
            if next || self.rest().is_empty() {
                break;
            }
        }
        if !variants.iter().any(|v| v.key.is_none()) {
            return Err(Error {
                line: start,
                message: format!("{id}: .match needs a * variant"),
            });
        }
        Ok(Message {
            id,
            vars,
            selector: Some(selector),
            variants,
        })
    }
}

/// Parses one catalog file.
pub fn parse(text: &str) -> Result<Vec<Message>, Error> {
    let mut cursor = Cursor {
        text,
        at: 0,
        line: 1,
    };
    let mut out: Vec<Message> = Vec::new();
    loop {
        cursor.skip_space();
        if cursor.rest().is_empty() {
            return Ok(out);
        }
        let id = cursor.name();
        if id.is_empty() {
            return cursor.error("expected a message ID");
        }
        if out.iter().any(|m| m.id == id) {
            return cursor.error(format!("{id} defined twice"));
        }
        cursor.skip_space();
        if !cursor.eat("=") {
            return cursor.error(format!("expected = after {id}"));
        }
        cursor.skip_space();
        out.push(cursor.message(id)?);
    }
}

/// Checks a translation against the source. Unknown IDs and new variables are errors; missing
/// messages are not, and fall back at run time.
pub fn check(source: &[Message], translation: &[Message]) -> Result<(), String> {
    for message in translation {
        let Some(original) = source.iter().find(|m| m.id == message.id) else {
            return Err(format!("{} isn't in the source catalog", message.id));
        };
        for (name, kind) in &message.vars {
            match original.vars.iter().find(|v| v.0 == *name) {
                None => return Err(format!("{}: ${name} isn't in the source", message.id)),
                Some(known) if known.1 != *kind => {
                    return Err(format!(
                        "{}: ${name} has a different type in the source",
                        message.id
                    ));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// A letter with accents on it, still readable. Each is in Noto Sans, so none draws as a box.
fn with_accent(c: char) -> char {
    const LOWER: &[char; 26] = &[
        'å', 'ƀ', 'ç', 'ð', 'é', 'ƒ', 'ĝ', 'ĥ', 'î', 'ĵ', 'ķ', 'ļ', 'ɱ', 'ñ', 'ö', 'þ', 'ǫ', 'ŕ', 'š', 'ţ', 'û', 'ṽ', 'ŵ', 'ẋ', 'ý', 'ž',
    ];
    const UPPER: &[char; 26] = &[
        'Å', 'Ɓ', 'Ç', 'Ð', 'É', 'Ƒ', 'Ĝ', 'Ĥ', 'Î', 'Ĵ', 'Ķ', 'Ļ', 'Ṁ', 'Ñ', 'Ö', 'Þ', 'Ǫ', 'Ŕ', 'Š', 'Ţ', 'Û', 'Ṽ', 'Ŵ', 'Ẋ', 'Ý', 'Ž',
    ];
    match c {
        'a'..='z' => LOWER[c as usize - 'a' as usize],
        'A'..='Z' => UPPER[c as usize - 'A' as usize],
        _ => c,
    }
}

/// Text with its letters accented, and how many scalars it shows. What follows an `&` stays as it
/// is: either the access letter, which a key must still type, or the second of `&&`.
fn accent(text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len() * 2);
    let mut shown = 0;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        shown += 1;
        if c == '&' {
            out.push('&');
            out.extend(chars.next());
        } else {
            out.push(with_accent(c));
        }
    }
    (out, shown)
}

/// Runs a change over every pattern, keeping each message's ID, variables and variant keys.
fn each_pattern(source: &[Message], change: impl Fn(&[Part]) -> Vec<Part>) -> Vec<Message> {
    let mut out = source.to_vec();
    for variant in out.iter_mut().flat_map(|m| &mut m.variants) {
        variant.pattern = change(&variant.pattern);
    }
    out
}

fn add_text(parts: &mut Vec<Part>, text: &str) {
    match parts.last_mut() {
        Some(Part::Text(last)) => last.push_str(text),
        _ => parts.push(Part::Text(text.to_string())),
    }
}

/// `en-XA`: `[Šåṽé Ƒîļé öñé]`, at least 40% longer than the English, with words a line can break at.
/// Text that isn't like this is hardcoded, and a missing bracket means something was cut off.
pub fn accented(source: &[Message]) -> Vec<Message> {
    each_pattern(source, |pattern| {
        if pattern.is_empty() {
            return Vec::new();
        }
        let mut parts = vec![Part::Text("[".to_string())];
        let mut shown = 0;
        for part in pattern {
            match part {
                Part::Text(text) => {
                    let (text, count) = accent(text);
                    shown += count;
                    add_text(&mut parts, &text);
                }
                Part::Var(_) => parts.push(part.clone()),
            }
        }
        // The brackets count, so a short word only gets those, which is already more than 40%.
        let filler = (shown * 2).div_ceil(5).saturating_sub(2);
        let words = " one two three four five six seven eight nine ten";
        let filler: String = words.chars().cycle().take(filler).collect();
        add_text(&mut parts, &accent(&filler).0);
        add_text(&mut parts, "]");
        parts
    })
}

const RIGHT_TO_LEFT_MARK: char = '\u{200F}';
const RIGHT_TO_LEFT_OVERRIDE: char = '\u{202E}';
const POP_DIRECTIONAL: char = '\u{202C}';

/// `ar-XB`: the English with its letters forced to run right to left, in right-to-left marks, so that
/// it reads backwards where an Arabic translation would sit. A value keeps its own direction. The
/// text underneath is unchanged, so `&` still comes before its access letter.
pub fn mirrored(source: &[Message]) -> Vec<Message> {
    each_pattern(source, |pattern| {
        if pattern.is_empty() {
            return Vec::new();
        }
        let mark = RIGHT_TO_LEFT_MARK.to_string();
        let mut parts = vec![Part::Text(mark.clone())];
        for part in pattern {
            match part {
                Part::Text(text) => add_text(&mut parts, &format!("{RIGHT_TO_LEFT_OVERRIDE}{text}{POP_DIRECTIONAL}")),
                Part::Var(_) => parts.push(part.clone()),
            }
        }
        add_text(&mut parts, &mark);
        parts
    })
}

/// The table `oscar-intl` reads. All integers are little endian.
///
/// ```text
/// "OCAT" u32 message-count, then u32 offset per source message (0: not translated), then per message:
/// u8 selector (variable index, 255: none), u8 variant-count, then per variant:
/// u8 key-length (255: *), key, u16 part-count, then per part: u16 text-length then text, or 0xFFFF then u8 variable index
/// ```
pub fn compile(source: &[Message], catalog: &[Message]) -> Vec<u8> {
    let mut out = b"OCAT".to_vec();
    out.extend((source.len() as u32).to_le_bytes());
    let table = out.len();
    out.resize(table + source.len() * 4, 0);
    for (index, original) in source.iter().enumerate() {
        let Some(message) = catalog.iter().find(|m| m.id == original.id) else {
            continue;
        };
        let offset = out.len() as u32;
        out[table + index * 4..table + index * 4 + 4].copy_from_slice(&offset.to_le_bytes());
        let var = |name: &str| original.vars.iter().position(|v| v.0 == name).unwrap() as u8;
        out.push(message.selector.as_deref().map_or(255, var));
        out.push(message.variants.len() as u8);
        for variant in &message.variants {
            match &variant.key {
                Some(key) => {
                    out.push(key.len() as u8);
                    out.extend(key.as_bytes());
                }
                None => out.push(255),
            }
            out.extend((variant.pattern.len() as u16).to_le_bytes());
            for part in &variant.pattern {
                match part {
                    Part::Text(text) => {
                        assert!(text.len() < 0xFFFF);
                        out.extend((text.len() as u16).to_le_bytes());
                        out.extend(text.as_bytes());
                    }
                    Part::Var(name) => {
                        out.extend(0xFFFFu16.to_le_bytes());
                        out.push(var(name));
                    }
                }
            }
        }
    }
    out
}

/// The typed `m` module for a source catalog.
pub fn generate(bundle: &str, source: &[Message], translations: &[String]) -> String {
    let mut out = String::from(
        "pub mod m {\n    #![allow(dead_code, unused_imports, clippy::all)]\n    use oscar_intl::{Arg, Bundle, Msg};\n",
    );
    out.push_str("    extern crate alloc;\n    use alloc::string::String;\n");
    out.push_str(&format!(
        "    pub static BUNDLE: Bundle = Bundle {{ name: {bundle:?}, source: include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{bundle}.en.cat\")), translations: &[\n"
    ));
    for locale in translations {
        out.push_str(&format!(
            "        ({locale:?}, include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{bundle}.{locale}.cat\"))),\n"
        ));
    }
    out.push_str("    ] };\n");
    for (index, message) in source.iter().enumerate() {
        let params: Vec<String> = message
            .vars
            .iter()
            .map(|(name, kind)| match kind {
                VarKind::Text => format!("{}: impl Into<String>", rust_name(name)),
                VarKind::Number => format!("{}: i64", rust_name(name)),
                VarKind::Date | VarKind::DateTime => format!("{}: oscar_intl::Moment", rust_name(name)),
            })
            .collect();
        let args: Vec<String> = message
            .vars
            .iter()
            .map(|(name, kind)| match kind {
                VarKind::Text => format!("Arg::Text({}.into())", rust_name(name)),
                VarKind::Number => format!("Arg::Number({})", rust_name(name)),
                VarKind::Date => format!("Arg::date({})", rust_name(name)),
                VarKind::DateTime => format!("Arg::datetime({})", rust_name(name)),
            })
            .collect();
        out.push_str(&format!(
            "    pub fn {}({}) -> Msg {{ Msg::new(&BUNDLE, {index}, alloc::vec![{}]) }}\n",
            rust_name(&message.id),
            params.join(", "),
            args.join(", ")
        ));
    }
    out.push_str("}\n");
    out
}

fn rust_name(name: &str) -> String {
    name.replace('-', "_")
}

/// For a build script: compiles `DIR/*.mf2` into `OUT_DIR/messages.rs` and the catalogs.
/// The program then writes `include!(concat!(env!("OUT_DIR"), "/messages.rs"));`.
pub fn build(bundle: &str, dir: impl AsRef<Path>) {
    let dir = dir.as_ref();
    let out_dir = env::var("OUT_DIR").expect("OUT_DIR: call this from a build script");
    println!("cargo:rerun-if-changed={}", dir.display());
    let read = |path: &Path| -> Vec<Message> {
        println!("cargo:rerun-if-changed={}", path.display());
        let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        parse(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    };
    let source = read(&dir.join("en.mf2"));
    let mut catalogs = BTreeMap::new();
    catalogs.insert(String::from("en"), source.clone());
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.unwrap().path();
        let locale = path.file_stem().unwrap().to_string_lossy().into_owned();
        if path.extension().is_some_and(|e| e == "mf2") && locale != "en" {
            let messages = read(&path);
            check(&source, &messages).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            catalogs.insert(locale, messages);
        }
    }
    catalogs.insert(String::from("en-XA"), accented(&source));
    catalogs.insert(String::from("ar-XB"), mirrored(&source));
    for (locale, messages) in &catalogs {
        fs::write(
            Path::new(&out_dir).join(format!("{bundle}.{locale}.cat")),
            compile(&source, messages),
        )
        .unwrap();
    }
    let translations: Vec<String> = catalogs.keys().filter(|l| *l != "en").cloned().collect();
    fs::write(
        Path::new(&out_dir).join("messages.rs"),
        generate(bundle, &source, &translations),
    )
    .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_message() {
        let m = parse("# note\nsave = {{Save File}}\n").unwrap();
        assert_eq!(m[0].id, "save");
        assert_eq!(
            m[0].variants[0].pattern,
            vec![Part::Text("Save File".into())]
        );
        assert!(m[0].vars.is_empty());
    }

    #[test]
    fn placeholders_and_escapes() {
        let m = parse(r"hello = {{Hi \{{$name}\} {$n :number}!}}").unwrap();
        assert_eq!(
            m[0].vars,
            vec![
                ("name".to_string(), VarKind::Text),
                ("n".to_string(), VarKind::Number)
            ]
        );
        assert_eq!(
            m[0].variants[0].pattern,
            vec![
                Part::Text("Hi {".into()),
                Part::Var("name".into()),
                Part::Text("} ".into()),
                Part::Var("n".into()),
                Part::Text("!".into())
            ]
        );
    }

    #[test]
    fn moments() {
        let m = parse("a = {{{$x :date}}}\nb = {{{$x :datetime} and {$x}}}").unwrap();
        assert_eq!(m[0].vars[0], ("x".to_string(), VarKind::Date));
        assert_eq!(m[1].vars[0], ("x".to_string(), VarKind::DateTime));
        let source = parse("a = {{{$x :date}}}").unwrap();
        assert!(check(&source, &parse("a = {{{$x :datetime}}}").unwrap()).is_err());
        assert!(generate("t", &source, &[]).contains("x: oscar_intl::Moment"));
    }

    #[test]
    fn plural_then_another_message() {
        let text = "files = .input {$count :number}\n  .match $count\n  0 {{None}}\n  one {{One}}\n  * {{{$count} files}}\nnext = {{After}}\n";
        let m = parse(text).unwrap();
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].selector.as_deref(), Some("count"));
        assert_eq!(m[0].variants.len(), 3);
        assert_eq!(m[0].variants[2].key, None);
        assert_eq!(m[0].vars[0], ("count".to_string(), VarKind::Number));
        assert_eq!(m[1].id, "next");
    }

    #[test]
    fn text_selector() {
        let m = parse(
            ".x".replace(".x", "pick = .match $kind\n file {{File}}\n * {{Item}}")
                .as_str(),
        )
        .unwrap();
        assert_eq!(m[0].vars[0], ("kind".to_string(), VarKind::Text));
    }

    #[test]
    fn errors_name_the_line() {
        let bad = [
            ("a = {{ok}}\nb = {{no end", 2),
            ("a = {{ok}}\n\nb {{missing equals}}", 3),
            ("a = {{ok}}\na = {{twice}}", 2),
            ("a = {{bad {literal}}}", 1),
            ("a = {{bad } alone}}", 1),
            ("a = {{bad \\q}}", 1),
            ("a = {{{$x :duration}}}", 1),
            ("a = {{ok}}\nb = .match $x\n one {{no star}}\n", 2),
            ("a = {{{$x} {$x :number}}}", 1),
        ];
        for (text, line) in bad {
            let error = parse(text).expect_err(text);
            assert_eq!(error.line, line, "{text}: {error}");
        }
    }

    #[test]
    fn check_rejects_what_the_source_cannot_supply() {
        let source = parse("a = {{{$x}}}\nb = {{{$n :number}}}").unwrap();
        assert!(check(&source, &parse("a = {{{$x} translated}}").unwrap()).is_ok());
        assert!(
            check(&source, &[]).is_ok(),
            "missing translations are allowed"
        );
        assert!(check(&source, &parse("zzz = {{no}}").unwrap()).is_err());
        assert!(check(&source, &parse("a = {{{$y}}}").unwrap()).is_err());
        assert!(check(&source, &parse("b = {{{$n}}}").unwrap()).is_err());
    }

    /// How many scalars a pattern shows: `&` and what it marks are one.
    fn scalars(pattern: &[Part]) -> usize {
        pattern
            .iter()
            .map(|part| match part {
                Part::Text(text) => accent(text).1,
                Part::Var(_) => 0,
            })
            .sum()
    }

    const CATALOG: &str = "save = {{Save File}}\n\
        ok = {{OK}}\n\
        menu = {{&Edit}}\n\
        both = {{Fish && &Chips}}\n\
        hello = {{Hello, {$name}, you have {$count :number}.}}\n\
        alone = {{{$name}}}\n\
        none = {{}}\n\
        files = .input {$count :number}\n  .match $count\n  0 {{No files}}\n  one {{{$count} file}}\n  * {{{$count} files}}\n\
        pick = .match $kind\n file {{File}}\n * {{Item}}\n";

    #[test]
    fn accented_text_has_no_plain_letters_except_access_letters() {
        let source = parse(CATALOG).unwrap();
        let pseudo = accented(&source);
        assert_eq!(pseudo[0].variants[0].pattern, vec![Part::Text("[Šåṽé Ƒîļé ö]".into())]);
        assert_eq!(pseudo[1].variants[0].pattern, vec![Part::Text("[ÖĶ]".into())]);
        for message in pseudo.iter().filter(|m| !["menu", "both"].contains(&m.id.as_str())) {
            for part in message.variants.iter().flat_map(|v| &v.pattern) {
                if let Part::Text(text) = part {
                    assert!(!text.contains(|c: char| c.is_ascii_alphabetic()), "{text}");
                }
            }
        }
    }

    #[test]
    fn accented_text_is_at_least_40_percent_longer() {
        let source = parse(CATALOG).unwrap();
        let long = parse("a = {{Save a Copy to Another Folder and go on for quite a bit longer than that}}").unwrap();
        for (message, pseudo) in source.iter().chain(&long).zip(accented(&source).iter().chain(&accented(&long))) {
            for (variant, longer) in message.variants.iter().zip(&pseudo.variants) {
                let (before, after) = (scalars(&variant.pattern), scalars(&longer.pattern));
                assert!(after * 5 >= before * 7, "{}: {before} to {after}", message.id);
                // No more than the brackets beyond that, or it tests a layout no translation needs.
                assert!(after * 5 <= before * 7 + 15, "{}: {before} to {after}", message.id);
            }
        }
    }

    #[test]
    fn pseudo_locales_keep_access_letters() {
        let source = parse(CATALOG).unwrap();
        let (accent, mirror) = (accented(&source), mirrored(&source));
        assert_eq!(accent[2].variants[0].pattern, vec![Part::Text("[&Eðîţ]".into())]);
        assert_eq!(accent[3].variants[0].pattern, vec![Part::Text("[Ƒîšĥ && &Cĥîþš öñ]".into())]);
        assert_eq!(
            mirror[2].variants[0].pattern,
            vec![Part::Text("\u{200F}\u{202E}&Edit\u{202C}\u{200F}".into())]
        );
    }

    #[test]
    fn pseudo_locales_keep_variables_and_structure() {
        let source = parse(CATALOG).unwrap();
        for pseudo in [accented(&source), mirrored(&source)] {
            assert!(check(&source, &pseudo).is_ok());
            for (message, made) in source.iter().zip(&pseudo) {
                assert_eq!(message.id, made.id);
                assert_eq!(message.vars, made.vars);
                assert_eq!(message.selector, made.selector);
                assert_eq!(message.variants.len(), made.variants.len());
                for (variant, longer) in message.variants.iter().zip(&made.variants) {
                    assert_eq!(variant.key, longer.key);
                    let vars = |pattern: &[Part]| -> Vec<Part> {
                        pattern.iter().filter(|p| matches!(p, Part::Var(_))).cloned().collect()
                    };
                    assert_eq!(vars(&variant.pattern), vars(&longer.pattern));
                }
            }
            // Compiling reads every variable against the source, and panics on one it doesn't know.
            assert!(compile(&source, &pseudo).len() > 8);
        }
        assert!(accented(&source)[6].variants[0].pattern.is_empty(), "nothing to lengthen");
        assert!(mirrored(&source)[6].variants[0].pattern.is_empty(), "nothing to wrap");
    }

    #[test]
    fn mirrored_values_stay_outside_the_override() {
        let source = parse("hello = {{Hello, {$name}!}}").unwrap();
        assert_eq!(
            mirrored(&source)[0].variants[0].pattern,
            vec![
                Part::Text("\u{200F}\u{202E}Hello, \u{202C}".into()),
                Part::Var("name".into()),
                Part::Text("\u{202E}!\u{202C}\u{200F}".into()),
            ]
        );
    }

    #[test]
    fn unicode_passes_through() {
        let m = parse("a = {{مرحبا {$name} 日本語}}").unwrap();
        assert_eq!(m[0].variants[0].pattern[0], Part::Text("مرحبا ".into()));
    }
}
