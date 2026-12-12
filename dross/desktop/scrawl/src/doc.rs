//! A Markdown file as blocks of styled runs, each run knowing which bytes of the file it came from.
//! CommonMark with footnotes and strikethrough, from `pulldown-cmark`, and from Pandoc's Markdown:
//! bracketed spans, image attributes, fenced divs and a metadata block. The text is never changed
//! here; `write` turns runs back into Markdown when a paragraph's formatting changes.
use alloc::{format, string::String, vec::Vec};
use core::ops::Range;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

/// How much of a page something takes: thousandths of an inch, or a share of the text's width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Length {
    Mils(u32),
    Percent(u32),
}
impl Length {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Some(percent) = text.strip_suffix('%') {
            return whole(percent).map(Self::Percent);
        }
        const UNITS: [(&str, f32); 5] = [
            ("in", 1000.0),
            ("cm", 393.7),
            ("mm", 39.37),
            ("pt", 1000.0 / 72.0),
            ("px", 1000.0 / 96.0),
        ];
        let (number, per_inch) = UNITS
            .iter()
            .find_map(|(unit, per_inch)| text.strip_suffix(unit).map(|number| (number, *per_inch)))?;
        let number: f32 = number.trim().parse().ok()?;
        (0.0..1000.0).contains(&number).then_some(Self::Mils(whole_part(number * per_inch)))
    }
    pub fn write(self) -> String {
        match self {
            Self::Mils(mils) => format!("{}in", inches(mils)),
            Self::Percent(percent) => format!("{percent}%"),
        }
    }
}

fn whole(text: &str) -> Option<u32> {
    text.trim().parse().ok()
}

/// The integer part of a non-negative f32 below 2^32, read from its bits, which are the rounded f32 on every target.
/// An x87 holds a product at extended precision until it is stored, and `as u32` would cut that instead: 0.7 * 1000
/// is 700 as an f32 but 699.99998... unrounded.
fn whole_part(value: f32) -> u32 {
    let bits = value.to_bits();
    let mantissa = bits & 0x7f_ffff | 0x80_0000;
    // The value is the mantissa times 2 to this.
    match (bits >> 23 & 0xff) as i32 - 150 {
        ..=-24 => 0,
        shift @ ..=-1 => mantissa >> -shift,
        shift => mantissa << shift,
    }
}

/// Thousandths of an inch as the shortest decimal.
pub fn inches(mils: u32) -> String {
    let (whole, part) = (mils / 1000, mils % 1000);
    if part == 0 {
        return format!("{whole}");
    }
    let part = format!("{part:03}");
    format!("{whole}.{}", part.trim_end_matches('0'))
}

/// A page, in thousandths of an inch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Page {
    pub width: u32,
    pub height: u32,
    pub left: u32,
    pub right: u32,
    pub top: u32,
    pub bottom: u32,
}
impl Default for Page {
    fn default() -> Self {
        Self {
            width: 8500,
            height: 11000,
            left: 1000,
            right: 1000,
            top: 1000,
            bottom: 1000,
        }
    }
}

/// What the metadata block at the top of the file says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Front {
    /// The whole block, delimiters and all.
    pub range: Range<usize>,
    pub font: Option<(String, u32)>,
    pub page: Page,
}

/// Where the text of a block sits between the margins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Alignment {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub code: bool,
    pub font: Option<String>,
    /// In points.
    pub size: Option<u32>,
    /// Where it goes, and the title, as the file says them.
    pub link: Option<(String, String)>,
    /// Attributes on a span that mean nothing here, kept as they were.
    pub other: Vec<String>,
}
impl Style {
    fn span_key(&self) -> (bool, &Option<String>, Option<u32>, &[String]) {
        (self.underline, &self.font, self.size, &self.other)
    }
    fn has_span(&self) -> bool {
        self.underline || self.font.is_some() || self.size.is_some() || !self.other.is_empty()
    }
}

/// Something the user can set on a stretch of text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Attr {
    Bold,
    Italic,
    Underline,
    Strike,
    Font(String),
    Size(u32),
}
impl Attr {
    /// Whether doing it again undoes it.
    pub fn toggles(&self) -> bool {
        !matches!(self, Self::Font(_) | Self::Size(_))
    }
    pub fn is_on(&self, style: &Style) -> bool {
        match self {
            Self::Bold => style.bold,
            Self::Italic => style.italic,
            Self::Underline => style.underline,
            Self::Strike => style.strike,
            Self::Font(font) => style.font.as_ref() == Some(font),
            Self::Size(size) => style.size == Some(*size),
        }
    }
    pub fn apply(&self, style: &mut Style, on: bool) {
        match self {
            Self::Bold => style.bold = on,
            Self::Italic => style.italic = on,
            Self::Underline => style.underline = on,
            Self::Strike => style.strike = on,
            Self::Font(font) => style.font = Some(font.clone()),
            Self::Size(size) => style.size = Some(*size),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunKind {
    /// Shown exactly as the file has it.
    Text,
    /// A line break in the file that shows as a space.
    Soft,
    /// A forced line break.
    Hard,
    /// Shown differently from the file, such as `&amp;`, kept as this Markdown.
    Atom(String),
}

/// Text in one style.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub style: Style,
    pub kind: RunKind,
    /// The bytes it came from. Empty for a run that isn't in the file yet.
    pub source: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Paragraph,
    Heading(u8),
    /// Literal text.
    Code,
    /// HTML, shown as it is.
    Raw,
    Picture {
        dest: String,
        alt: String,
        width: Option<Length>,
    },
    Rule,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub kind: Kind,
    pub runs: Vec<Run>,
    /// All of it in the file, including what marks it as a heading or a list item.
    pub source: Range<usize>,
    /// The part that `runs` came from, markup and all. Where typing goes in an empty block.
    pub inline: Range<usize>,
    /// How deep in lists it is.
    pub depth: u32,
    pub quote: u32,
    /// The bullet or number it has, if it's the first paragraph of a list item.
    pub marker: Option<Marker>,
    /// A footnote's number, on the first block of the footnote, and on the rest `Some(0)`.
    pub footnote: Option<u32>,
    pub align: Alignment,
}
impl Block {
    /// What's shown.
    pub fn text(&self) -> String {
        self.runs.iter().map(|r| r.text.as_str()).collect()
    }
    /// How long it is, as a place counts it. A picture or a line counts as one.
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        match self.kind {
            Kind::Picture { .. } | Kind::Rule => 1,
            _ => self.runs.iter().map(|r| r.text.len()).sum(),
        }
    }
    pub fn is_inline(&self) -> bool {
        matches!(self.kind, Kind::Paragraph | Kind::Heading(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Marker {
    Bullet,
    Number(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Div {
    pub open: Range<usize>,
    pub close: Option<Range<usize>>,
    pub align: Alignment,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Doc {
    pub front: Option<Front>,
    /// In reading order: the body as the file has it, then the footnotes by number.
    pub blocks: Vec<Block>,
    pub divs: Vec<Div>,
}

/// Replaces the parts of the file CommonMark doesn't know with spaces, keeping every offset: the
/// metadata block and the lines that fence divs. Code fences hide what looks like a div inside them.
fn scan(source: &str) -> (String, Option<Front>, Vec<Div>) {
    let mut masked = String::from(source);
    let mut front = None;
    let mut start = 0;
    if source.starts_with("---\n")
        && let Some(close) = source[3..].find("\n---")
    {
        let end = 3 + close + 4;
        let line_end = source[end..].find('\n').map_or(source.len(), |n| end + n);
        if source[end..line_end].trim().is_empty() {
            let range = 0..line_end;
            front = Some(parse_front(&source[..line_end], range.clone()));
            blank(&mut masked, range);
            start = line_end;
        }
    }
    let mut divs: Vec<Div> = Vec::new();
    let mut open: Option<usize> = None;
    let mut fence: Option<(char, usize)> = None;
    let mut at = start;
    while at < source.len() {
        let end = source[at..].find('\n').map_or(source.len(), |n| at + n);
        let line = &source[at..end];
        let trimmed = line.trim_start_matches(' ');
        let inset = line.len() - trimmed.len();
        if inset < 4 {
            let tick = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'));
            let run = tick.map_or(0, |c| trimmed.chars().take_while(|d| *d == c).count());
            match (fence, tick) {
                (None, Some(c)) if run >= 3 => fence = Some((c, run)),
                (Some((c, least)), Some(d))
                    if c == d && run >= least && trimmed[run..].trim().is_empty() =>
                {
                    fence = None;
                }
                _ => {}
            }
            if fence.is_none() && trimmed.starts_with(":::") {
                let rest = trimmed.trim_start_matches(':').trim();
                match (rest.is_empty(), open) {
                    (true, Some(index)) => {
                        divs[index].close = Some(at..end);
                        open = None;
                        blank(&mut masked, at..end);
                    }
                    (false, None) => {
                        let attrs = rest.trim_start_matches('{').trim_end_matches('}');
                        let (attributes, _) = parse_attributes(attrs);
                        let align = attributes
                            .iter()
                            .find_map(|(k, v)| (k == "align").then(|| parse_align(v)))
                            .unwrap_or_default();
                        divs.push(Div {
                            open: at..end,
                            close: None,
                            align,
                        });
                        open = Some(divs.len() - 1);
                        blank(&mut masked, at..end);
                    }
                    _ => {}
                }
            }
        }
        at = end + 1;
    }
    (masked, front, divs)
}

fn blank(text: &mut String, range: Range<usize>) {
    let spaces: String = text[range.clone()]
        .bytes()
        .map(|b| if b == b'\n' { '\n' } else { ' ' })
        .collect();
    text.replace_range(range, &spaces);
}

fn parse_align(value: &str) -> Alignment {
    match value {
        "center" => Alignment::Center,
        "right" => Alignment::Right,
        _ => Alignment::Left,
    }
}

/// `{ a: 1, b: 2 }` as pairs. Only this flat form of YAML's flow mapping.
fn flow_map(text: &str) -> Vec<(&str, &str)> {
    let inner = text.trim().trim_start_matches('{').trim_end_matches('}');
    inner
        .split(',')
        .filter_map(|pair| {
            let (key, value) = pair.split_once(':')?;
            Some((key.trim(), value.trim()))
        })
        .collect()
}

fn parse_front(block: &str, range: Range<usize>) -> Front {
    let mut front = Front {
        range,
        ..Front::default()
    };
    for line in block.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match key.trim() {
            "font" => {
                let value = value.trim().trim_matches('"');
                if let Some((name, size)) = value.rsplit_once(' ')
                    && let Ok(size) = size.parse()
                {
                    front.font = Some((String::from(name), size));
                } else if !value.is_empty() {
                    front.font = Some((String::from(value), 12));
                }
            }
            "page" => {
                let mils = |text: &str| match Length::parse(text) {
                    Some(Length::Mils(mils)) => Some(mils),
                    _ => None,
                };
                for (name, value) in flow_map(value) {
                    let page = &mut front.page;
                    match name {
                        "size" => match value {
                            "a4" | "A4" => (page.width, page.height) = (8268, 11693),
                            "legal" => (page.width, page.height) = (8500, 14000),
                            _ => (page.width, page.height) = (8500, 11000),
                        },
                        "margins" => {
                            if let Some(m) = mils(value) {
                                (page.left, page.right, page.top, page.bottom) = (m, m, m, m);
                            }
                        }
                        "left" => page.left = mils(value).unwrap_or(page.left),
                        "right" => page.right = mils(value).unwrap_or(page.right),
                        "top" => page.top = mils(value).unwrap_or(page.top),
                        "bottom" => page.bottom = mils(value).unwrap_or(page.bottom),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    front
}

/// `.class key=value key="value"` as pairs, classes with the key `.`. False if it isn't that form.
fn parse_attributes(text: &str) -> (Vec<(String, String)>, bool) {
    let mut out = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('.') {
            let end = after.find(char::is_whitespace).unwrap_or(after.len());
            if end == 0 {
                return (out, false);
            }
            out.push((String::from("."), String::from(&after[..end])));
            rest = after[end..].trim_start();
            continue;
        }
        let Some(equals) = rest.find('=') else {
            return (out, false);
        };
        let key = &rest[..equals];
        if key.is_empty() || key.contains(char::is_whitespace) {
            return (out, false);
        }
        let after = &rest[equals + 1..];
        let (value, next) = if let Some(quoted) = after.strip_prefix('"') {
            let Some(end) = quoted.find('"') else {
                return (out, false);
            };
            (&quoted[..end], &quoted[end + 1..])
        } else {
            let end = after.find(char::is_whitespace).unwrap_or(after.len());
            (&after[..end], &after[end..])
        };
        out.push((String::from(key), String::from(value)));
        rest = next.trim_start();
    }
    (out, true)
}

fn plain_run(text: &str, style: &Style, source: Range<usize>) -> Run {
    Run {
        text: String::from(text),
        style: style.clone(),
        kind: RunKind::Text,
        source,
    }
}

/// The digits as superscripts, as footnote marks show.
fn superscript(number: u32) -> String {
    format!("{number}")
        .chars()
        .map(|c| match c {
            '1' => '¹',
            '2' => '²',
            '3' => '³',
            '4' => '⁴',
            '5' => '⁵',
            '6' => '⁶',
            '7' => '⁷',
            '8' => '⁸',
            '9' => '⁹',
            _ => '⁰',
        })
        .collect()
}

/// Bytes `a..b` of the file drop out of what the runs show.
fn remove_source(runs: &mut Vec<Run>, a: usize, b: usize) {
    let mut out = Vec::with_capacity(runs.len());
    for run in runs.drain(..) {
        let (start, end) = (run.source.start, run.source.end);
        if end <= a || start >= b || run.kind != RunKind::Text {
            out.push(run);
            continue;
        }
        if start < a {
            let keep = a - start;
            out.push(plain_run(&run.text[..keep], &run.style, start..a));
        }
        if end > b {
            let skip = b - start;
            out.push(plain_run(&run.text[skip..], &run.style, b..end));
        }
    }
    *runs = out;
}

/// Finds `[text]{attributes}` among the runs and makes it style. CommonMark sees only brackets.
fn apply_spans(runs: &mut Vec<Run>, source: &str) {
    // Each pass removes at least the brackets of one span.
    let mut from = 0;
    loop {
        let found = runs.iter().find_map(|run| {
            if run.kind != RunKind::Text || run.style.code {
                return None;
            }
            run.text.match_indices(']').find_map(|(offset, _)| {
                let at = run.source.start + offset;
                (at >= from && source.as_bytes().get(at + 1) == Some(&b'{')).then_some(at)
            })
        });
        let Some(close) = found else {
            return;
        };
        from = close + 1;
        let Some(end) = source[close..].find('}').map(|n| close + n) else {
            continue;
        };
        if source[close + 2..end].contains('\n') {
            continue;
        }
        let (attributes, good) = parse_attributes(&source[close + 2..end]);
        if !good || attributes.is_empty() {
            continue;
        }
        // The nearest `[` before it that nothing else has claimed, and wasn't escaped.
        let mut depth = 0;
        let mut open = None;
        'runs: for run in runs.iter().rev() {
            if run.kind != RunKind::Text || run.style.code || run.source.start >= close {
                continue;
            }
            let limit = (close - run.source.start).min(run.text.len());
            for (offset, c) in run.text[..limit].char_indices().rev() {
                let at = run.source.start + offset;
                let escaped = at > 0 && source.as_bytes()[at - 1] == b'\\';
                if escaped {
                    continue;
                }
                match c {
                    ']' => depth += 1,
                    '[' if depth == 0 => {
                        open = Some(at);
                        break 'runs;
                    }
                    '[' => depth -= 1,
                    _ => {}
                }
            }
        }
        let Some(open) = open else {
            continue;
        };
        remove_source(runs, close, end + 1);
        remove_source(runs, open, open + 1);
        for run in runs
            .iter_mut()
            .filter(|run| run.source.start > open && run.source.end <= close)
        {
            for (key, value) in &attributes {
                match (key.as_str(), value.as_str()) {
                    (".", "underline") => run.style.underline = true,
                    (".", "bold") => run.style.bold = true,
                    (".", "italic") => run.style.italic = true,
                    (".", "strike") => run.style.strike = true,
                    ("font", font) => run.style.font = Some(String::from(font)),
                    ("size", size) => run.style.size = size.parse().ok(),
                    (".", other) => run.style.other.push(format!(".{other}")),
                    (key, value) => run.style.other.push(format!("{key}=\"{value}\"")),
                }
            }
        }
    }
}

/// Joins runs that have become one, so that a word doesn't look like two to anything counting.
fn merge_runs(runs: &mut Vec<Run>) {
    let mut out: Vec<Run> = Vec::with_capacity(runs.len());
    for run in runs.drain(..) {
        if let Some(last) = out.last_mut()
            && last.kind == RunKind::Text
            && run.kind == RunKind::Text
            && last.style == run.style
            && last.source.end == run.source.start
        {
            last.text.push_str(&run.text);
            last.source.end = run.source.end;
            continue;
        }
        out.push(run);
    }
    *runs = out;
}

struct Builder<'a> {
    source: &'a str,
    doc: Vec<Block>,
    footnotes: Vec<(String, Vec<Block>)>,
    references: Vec<String>,
    current: Option<Block>,
    style: Style,
    quote: u32,
    lists: Vec<Option<u64>>,
    /// The bullet waiting for its item's first block, and where the item began.
    item: Option<(Marker, usize)>,
    in_footnote: Option<(String, Vec<Block>)>,
    /// The image being read: where it goes, and its description so far.
    image: Option<(String, Range<usize>, String)>,
    /// Where text may next start, past an image's attributes.
    skip_until: usize,
    /// Whether the open block is what follows a picture in its paragraph.
    after_picture: bool,
}

impl Builder<'_> {
    fn begin(&mut self, kind: Kind, range: Range<usize>) {
        self.finish();
        let (marker, start) = match self.item.take() {
            Some((marker, start)) => (Some(marker), start),
            None => (None, range.start),
        };
        self.current = Some(Block {
            kind,
            runs: Vec::new(),
            source: start..range.end,
            inline: range.start..range.start,
            depth: self.lists.len() as u32,
            quote: self.quote,
            marker,
            footnote: None,
            align: Alignment::Left,
        });
    }
    fn ensure(&mut self, range: &Range<usize>) {
        if self.current.is_none() {
            let line = self.source[range.start..]
                .find('\n')
                .map_or(self.source.len(), |n| range.start + n);
            self.begin(Kind::Paragraph, range.start..line);
        }
    }
    fn finish(&mut self) {
        let Some(mut block) = self.current.take() else {
            return;
        };
        // Nothing followed the picture after all.
        if core::mem::take(&mut self.after_picture) && block.runs.is_empty() {
            return;
        }
        // A line break at the very end, as Shift-Enter there writes, is a backslash the paragraph
        // ends on. It's still the break, with an empty line after it to type in.
        if block.kind == Kind::Paragraph
            && let Some(last) = block.runs.last_mut()
            && last.kind == RunKind::Text
            && last.text.ends_with('\\')
            && !last.text.ends_with("\\\\")
            && self.source.as_bytes().get(last.source.end) == Some(&b'\n')
            && self.source.as_bytes().get(last.source.end.wrapping_sub(1)) == Some(&b'\\')
        {
            let at = last.source.end - 1;
            last.text.pop();
            last.source.end = at;
            let style = last.style.clone();
            if last.text.is_empty() {
                block.runs.pop();
            }
            block.runs.push(Run { text: String::from("\n"), style, kind: RunKind::Hard, source: at..at + 2 });
            block.inline.end = at + 2;
        }
        if matches!(block.kind, Kind::Paragraph | Kind::Heading(_)) {
            apply_spans(&mut block.runs, self.source);
            // What ends a line isn't shown, but typing a space must still move the caret.
            let end = block.inline.end;
            let rest = &self.source[end..];
            let spaces = rest.len() - rest.trim_start_matches([' ', '\t']).len();
            if spaces > 0
                && matches!(rest.as_bytes().get(spaces), None | Some(b'\n'))
                && !block.runs.is_empty()
            {
                let style = block.runs.last().map(|r| r.style.clone()).unwrap_or_default();
                let style = Style {
                    code: false,
                    ..style
                };
                block.runs.push(plain_run(&rest[..spaces], &style, end..end + spaces));
                block.inline.end = end + spaces;
            }
            merge_runs(&mut block.runs);
        }
        // The newline that ends the last line of code isn't a line of its own.
        if matches!(block.kind, Kind::Code | Kind::Raw)
            && let Some(last) = block.runs.last_mut()
            && last.text.ends_with('\n')
        {
            last.text.pop();
            last.source.end -= 1;
            if last.text.is_empty() {
                block.runs.pop();
            }
        }
        let source_end = block.source.end;
        block.source.end = source_end.max(block.inline.end);
        while block.source.end > block.source.start
            && self.source.as_bytes()[block.source.end - 1] == b'\n'
        {
            block.source.end -= 1;
        }
        self.push(block);
    }
    fn push(&mut self, block: Block) {
        match &mut self.in_footnote {
            Some((_, blocks)) => blocks.push(block),
            None => self.doc.push(block),
        }
    }
    fn extend_inline(&mut self, range: &Range<usize>) {
        if let Some(block) = &mut self.current {
            if block.runs.is_empty() && block.inline.is_empty() {
                // A backslash before the first character is part of it.
                let escaped = range.start > 0 && self.source.as_bytes()[range.start - 1] == b'\\';
                block.inline = range.start - usize::from(escaped)..range.end;
            } else {
                block.inline.start = block.inline.start.min(range.start);
                block.inline.end = block.inline.end.max(range.end);
            }
        }
    }
    fn add_text(&mut self, text: &str, mut range: Range<usize>) {
        // An image's attributes were read already.
        let mut text = text;
        if range.start < self.skip_until {
            let cut = (self.skip_until - range.start).min(text.len());
            if cut == text.len() {
                return;
            }
            text = &text[cut..];
            range.start += cut;
        }
        if let Some((_, _, alt)) = &mut self.image {
            alt.push_str(text);
            return;
        }
        self.ensure(&range);
        self.extend_inline(&range);
        let style = self.style.clone();
        let exact = self.source.get(range.clone()) == Some(text);
        let Some(block) = &mut self.current else {
            return;
        };
        if exact {
            block.runs.push(plain_run(text, &style, range));
        } else {
            let raw = String::from(self.source.get(range.clone()).unwrap_or(""));
            block.runs.push(Run {
                text: String::from(text),
                style,
                kind: RunKind::Atom(raw),
                source: range,
            });
        }
    }
    fn add_special(&mut self, text: &str, kind: RunKind, range: Range<usize>) {
        self.ensure(&range);
        self.extend_inline(&range);
        let style = self.style.clone();
        if let Some(block) = &mut self.current {
            block.runs.push(Run {
                text: String::from(text),
                style,
                kind,
                source: range,
            });
        }
    }
    fn number_of(&mut self, label: &str) -> u32 {
        match self.references.iter().position(|r| r == label) {
            Some(at) => at as u32 + 1,
            None => {
                self.references.push(String::from(label));
                self.references.len() as u32
            }
        }
    }
    fn start(&mut self, tag: Tag, range: Range<usize>) {
        match tag {
            Tag::Paragraph => {
                self.begin(Kind::Paragraph, range);
            }
            Tag::Heading { level, .. } => {
                let level = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                };
                self.begin(Kind::Heading(level), range.clone());
                // Typing in an empty heading goes after its marks, not before them: "# " is a heading,
                // "Title# " isn't.
                let line = &self.source[range.clone()];
                let indent = line.len() - line.trim_start_matches(' ').len();
                let marks = line[indent..].len() - line[indent..].trim_start_matches('#').len();
                if marks > 0 {
                    let rest = &line[indent + marks..];
                    let spaces = rest.len() - rest.trim_start_matches([' ', '\t']).len();
                    let at = range.start + indent + marks + spaces;
                    if let Some(block) = &mut self.current {
                        block.inline = at..at;
                    }
                }
            }
            Tag::BlockQuote(_) => {
                self.finish();
                self.quote += 1;
            }
            Tag::CodeBlock(kind) => {
                let inner = match kind {
                    CodeBlockKind::Fenced(_) => {
                        // Inside the fence lines.
                        let slice = &self.source[range.clone()];
                        let start = slice.find('\n').map_or(range.end, |n| range.start + n + 1);
                        start..start
                    }
                    CodeBlockKind::Indented => range.start..range.start,
                };
                self.begin(Kind::Code, range);
                if let Some(block) = &mut self.current {
                    block.inline = inner;
                }
            }
            Tag::HtmlBlock => {
                self.begin(Kind::Raw, range.clone());
                if let Some(block) = &mut self.current {
                    block.inline = range.start..range.start;
                }
            }
            Tag::List(first) => {
                self.finish();
                self.lists.push(first);
            }
            Tag::Item => {
                self.finish();
                let marker = match self.lists.last_mut() {
                    Some(Some(number)) => {
                        let at = *number;
                        *number += 1;
                        Marker::Number(at)
                    }
                    _ => Marker::Bullet,
                };
                self.item = Some((marker, range.start));
            }
            Tag::FootnoteDefinition(label) => {
                self.finish();
                self.in_footnote = Some((String::from(label.as_ref()), Vec::new()));
            }
            Tag::Strong => {
                self.ensure(&range);
                self.extend_inline(&range);
                self.style.bold = true;
            }
            Tag::Emphasis => {
                self.ensure(&range);
                self.extend_inline(&range);
                self.style.italic = true;
            }
            Tag::Strikethrough => {
                self.ensure(&range);
                self.extend_inline(&range);
                self.style.strike = true;
            }
            Tag::Link {
                dest_url, title, ..
            } => {
                self.ensure(&range);
                self.extend_inline(&range);
                self.style.link = Some((String::from(dest_url.as_ref()), String::from(title.as_ref())));
            }
            Tag::Image { dest_url, .. } => {
                self.image = Some((String::from(dest_url.as_ref()), range, String::new()));
            }
            _ => {}
        }
    }
    fn end_image(&mut self) {
        let Some((dest, mut range, alt)) = self.image.take() else {
            return;
        };
        // Text around a picture goes on either side of it: nothing here wraps around pictures.
        let continues = self.current.as_ref().map(|b| (b.kind.clone(), b.source.end));
        // A paragraph with nothing in it yet leaves only what began it, for the picture to take.
        if self.current.as_ref().is_some_and(|b| b.runs.is_empty()) {
            if let Some(block) = self.current.take()
                && let Some(marker) = block.marker
            {
                self.item = Some((marker, block.source.start));
            }
        } else {
            self.finish();
        }
        let mut width = None;
        if self.source.as_bytes().get(range.end) == Some(&b'{')
            && let Some(close) = self.source[range.end..].find('}')
        {
            let (attributes, good) = parse_attributes(&self.source[range.end + 1..range.end + close]);
            if good {
                width = attributes
                    .iter()
                    .find_map(|(k, v)| (k == "width").then(|| Length::parse(v)))
                    .flatten();
                range.end += close + 1;
                self.skip_until = range.end;
            }
        }
        let (marker, start) = match self.item.take() {
            Some((marker, start)) => (Some(marker), start),
            None => (None, range.start),
        };
        self.push(Block {
            kind: Kind::Picture { dest, alt, width },
            runs: Vec::new(),
            source: start..range.end,
            inline: range.clone(),
            depth: self.lists.len() as u32,
            quote: self.quote,
            marker,
            footnote: None,
            align: Alignment::Left,
        });
        // What follows in the same paragraph.
        if let Some((kind, end)) = continues.filter(|(_, end)| *end > range.end) {
            let mut next = range.end..end;
            next.start = next.start.max(self.skip_until);
            self.current = Some(Block {
                kind,
                runs: Vec::new(),
                source: next.clone(),
                inline: next.start..next.start,
                depth: self.lists.len() as u32,
                quote: self.quote,
                marker: None,
                footnote: None,
                align: Alignment::Left,
            });
            self.after_picture = true;
        }
    }
    fn end(&mut self, tag: TagEnd, range: Range<usize>) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::HtmlBlock | TagEnd::CodeBlock => self.finish(),
            TagEnd::BlockQuote(_) => {
                self.finish();
                self.quote -= 1;
            }
            TagEnd::List(_) => {
                self.finish();
                self.lists.pop();
            }
            TagEnd::Item => {
                self.finish();
                // An item with nothing in it yet.
                if let Some((marker, start)) = self.item.take() {
                    let slice = &self.source[start..range.end];
                    let body = slice
                        .find(|c: char| !(c == '-' || c == '*' || c == '+' || c == '.' || c == ')' || c.is_ascii_digit()))
                        .unwrap_or(slice.len());
                    let spaces = slice[body..].len() - slice[body..].trim_start_matches(' ').len();
                    let at = start + body + spaces;
                    self.push(Block {
                        kind: Kind::Paragraph,
                        runs: Vec::new(),
                        source: start..at,
                        inline: at..at,
                        depth: self.lists.len() as u32,
                        quote: self.quote,
                        marker: Some(marker),
                        footnote: None,
                        align: Alignment::Left,
                    });
                }
            }
            TagEnd::FootnoteDefinition => {
                self.finish();
                if let Some((label, mut blocks)) = self.in_footnote.take() {
                    // One with nothing in it yet: typing goes after its `: `.
                    if blocks.is_empty() {
                        let slice = self.source[range.clone()].trim_end_matches('\n');
                        let at = range.start + slice.find("]:").map_or(slice.len(), |n| {
                            let rest = &slice[n + 2..];
                            n + 2 + rest.len() - rest.trim_start_matches(' ').len()
                        });
                        let mut block = empty(at);
                        block.source = range.start..at;
                        blocks.push(block);
                    } else if let Some(last) = blocks.last() {
                        // Enter at the end of a footnote writes a blank line and an indented empty
                        // one: a paragraph of the footnote, empty so far, to type in.
                        let end = last.source.end.max(last.inline.end);
                        let rest = &self.source[end..];
                        if let Some(line) = rest.strip_prefix("\n\n") {
                            let width = line.find('\n').unwrap_or(line.len());
                            let indent = line[..width].len() - line[..width].trim_start_matches(' ').len();
                            if indent >= 4 && indent == width {
                                let at = end + 2 + indent;
                                let mut block = empty(at);
                                block.source = end + 2..at;
                                block.quote = last.quote;
                                blocks.push(block);
                            }
                        }
                    }
                    self.footnotes.push((label, blocks));
                }
            }
            TagEnd::Strong => self.style.bold = false,
            TagEnd::Emphasis => self.style.italic = false,
            TagEnd::Strikethrough => self.style.strike = false,
            TagEnd::Link => self.style.link = None,
            TagEnd::Image => self.end_image(),
            _ => {}
        }
    }
}

/// An empty paragraph at this place in the file.
fn empty(at: usize) -> Block {
    Block {
        kind: Kind::Paragraph,
        runs: Vec::new(),
        source: at..at,
        inline: at..at,
        depth: 0,
        quote: 0,
        marker: None,
        footnote: None,
        align: Alignment::Left,
    }
}

/// An empty paragraph on a line of its own, inside quotes if the line starts with them: typing goes
/// after the "> ", where it stays in the quote.
fn quoted_empty(source: &str, at: usize) -> Block {
    let line_end = source[at..].find('\n').map_or(source.len(), |n| at + n);
    let line = &source[at..line_end];
    let mut quote = 0;
    let mut inside = 0;
    let bytes = line.as_bytes();
    loop {
        let mut next = inside;
        while next < bytes.len() && next - inside < 3 && bytes[next] == b' ' {
            next += 1;
        }
        if bytes.get(next) != Some(&b'>') {
            break;
        }
        next += 1;
        if bytes.get(next) == Some(&b' ') {
            next += 1;
        }
        quote += 1;
        inside = next;
    }
    let mut block = empty(at);
    if quote > 0 && line[inside..].trim().is_empty() {
        block.quote = quote;
        block.source = at..line_end;
        block.inline = at + inside..at + inside;
    }
    block
}

/// Markdown has no empty paragraphs, but pressing Enter twice means one. Every second blank line
/// counts as one. `first` is true before anything else in the file, and `last` after everything.
/// `last` is also true before a div's closing fence, whose own line ends the gap; `file_end` only at
/// the end of the file, where a final newline or nothing at all leaves room for one more.
fn gap_blocks(source: &str, gap: Range<usize>, first: bool, last: bool, file_end: bool, out: &mut Vec<Block>) {
    let mut starts = Vec::new();
    let mut at = gap.start;
    while at < gap.end {
        starts.push(at);
        at = source[at..gap.end].find('\n').map_or(gap.end, |n| at + n + 1);
    }
    if file_end && (source.is_empty() || source.ends_with('\n') || starts.is_empty()) {
        starts.push(source.len());
    }
    let count = starts.len();
    for (index, start) in starts.iter().enumerate() {
        let chosen = if first { index % 2 == 0 } else { index % 2 == 1 };
        if chosen && (last || index + 1 < count) {
            out.push(quoted_empty(source, *start));
        }
    }
}

pub fn parse(source: &str) -> Doc {
    let (masked, front, divs) = scan(source);
    let options = Options::ENABLE_FOOTNOTES | Options::ENABLE_STRIKETHROUGH;
    let mut builder = Builder {
        source: &masked,
        doc: Vec::new(),
        footnotes: Vec::new(),
        references: Vec::new(),
        current: None,
        style: Style::default(),
        quote: 0,
        lists: Vec::new(),
        item: None,
        in_footnote: None,
        image: None,
        skip_until: 0,
        after_picture: false,
    };
    let mut definitions: Vec<Range<usize>> = Vec::new();
    for (event, range) in Parser::new_ext(&masked, options).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                if matches!(tag, Tag::FootnoteDefinition(_)) {
                    definitions.push(range.clone());
                }
                builder.start(tag, range);
            }
            Event::End(tag) => builder.end(tag, range),
            Event::Text(text) => builder.add_text(&text, range),
            Event::Code(text) => {
                // The text between the backticks, when it's there as it shows.
                let slice = &masked[range.clone()];
                let inner = slice.find(text.as_ref()).map(|at| range.start + at..range.start + at + text.len());
                builder.ensure(&range);
                builder.extend_inline(&range);
                let mut style = builder.style.clone();
                style.code = true;
                let run = match inner {
                    Some(inner) => plain_run(&text, &style, inner),
                    None => Run {
                        text: String::from(text.as_ref()),
                        style,
                        kind: RunKind::Atom(String::from(slice)),
                        source: range,
                    },
                };
                if let Some(block) = &mut builder.current {
                    block.runs.push(run);
                }
            }
            Event::Html(text) => {
                if let Some(block) = &mut builder.current {
                    block.runs.push(plain_run(&text, &Style::default(), range.clone()));
                    block.inline.end = range.end;
                    if block.inline.start == block.source.start && block.runs.len() == 1 {
                        block.inline.start = range.start;
                    }
                }
            }
            Event::InlineHtml(text) => builder.add_text(&text, range),
            Event::SoftBreak => builder.add_special(" ", RunKind::Soft, range),
            Event::HardBreak => builder.add_special("\n", RunKind::Hard, range),
            Event::FootnoteReference(label) => {
                let number = builder.number_of(&label);
                let raw = String::from(&masked[range.clone()]);
                builder.add_special(&superscript(number), RunKind::Atom(raw), range);
            }
            Event::Rule => {
                builder.finish();
                let mut block = empty(range.start);
                block.kind = Kind::Rule;
                block.source = range.clone();
                block.inline = range;
                while block.source.end > block.source.start
                    && masked.as_bytes()[block.source.end - 1] == b'\n'
                {
                    block.source.end -= 1;
                }
                block.depth = builder.lists.len() as u32;
                block.quote = builder.quote;
                builder.push(block);
            }
            _ => {}
        }
    }
    builder.finish();
    let Builder {
        doc: body,
        mut footnotes,
        references,
        ..
    } = builder;

    // Every stretch of the file that's accounted for, to find the blank lines between them.
    let mut covered: Vec<Range<usize>> = body.iter().map(|b| b.source.clone()).collect();
    covered.extend(definitions);
    if let Some(front) = &front {
        covered.push(front.range.clone());
    }
    for div in &divs {
        covered.push(div.open.clone());
        covered.extend(div.close.clone());
    }
    covered.sort_by_key(|r| r.start);
    // Inside a div, the blank lines after its opening fence count as at the start of a file, and
    // those before its closing fence as at the end: aligning an empty line, or Enter at the end of
    // a div's last paragraph, makes an empty paragraph there to type in.
    let opens: Vec<usize> = divs.iter().map(|d| d.open.end).collect();
    let closes: Vec<usize> = divs.iter().filter_map(|d| d.close.as_ref().map(|c| c.start)).collect();
    let mut blocks: Vec<Block> = Vec::with_capacity(body.len());
    let mut body = body.into_iter().peekable();
    let mut at = 0;
    let mut first = true;
    for range in covered {
        // A stretch inside the last one, such as a block in a list item, has no gap before it.
        if range.start > at {
            let gap = skip_newline(source, at, range.start);
            let after_open = opens.contains(&at);
            let before_close = closes.contains(&range.start);
            gap_blocks(source, gap, first || after_open, before_close, false, &mut blocks);
        }
        at = at.max(range.end);
        first = false;
        while body.peek().is_some_and(|b| b.source.start <= range.start) {
            blocks.extend(body.next());
        }
    }
    blocks.extend(body);
    let gap = skip_newline(source, at, source.len());
    gap_blocks(source, gap, first, true, true, &mut blocks);
    if blocks.is_empty() {
        blocks.push(empty(source.len()));
    }

    for block in &mut blocks {
        block.align = divs
            .iter()
            .find(|d| {
                d.open.end <= block.source.start
                    && d.close.as_ref().is_none_or(|c| block.source.start < c.start)
            })
            .map_or(Alignment::Left, |d| d.align);
    }

    // Footnotes at the end, by when they're first mentioned. Others after those, as the file has them.
    footnotes.sort_by_key(|(label, _)| {
        references
            .iter()
            .position(|r| r == label)
            .unwrap_or(references.len())
    });
    let mut number = references.len() as u32;
    for (label, notes) in footnotes {
        let at = match references.iter().position(|r| *r == label) {
            Some(at) => at as u32 + 1,
            None => {
                number += 1;
                number
            }
        };
        for (index, mut note) in notes.into_iter().enumerate() {
            note.footnote = Some(if index == 0 { at } else { 0 });
            blocks.push(note);
        }
    }
    Doc {
        front,
        blocks,
        divs,
    }
}

/// A gap, past the newline that ends what came before it.
fn skip_newline(source: &str, at: usize, end: usize) -> Range<usize> {
    let after_line = at > 0 && at < end && source.as_bytes()[at] == b'\n' && source.as_bytes()[at - 1] != b'\n';
    at + usize::from(after_line)..end
}

/// Text as Markdown shows it literally, given what's around it. Only what would mean something else
/// is escaped.
fn escape(text: &str, out: &mut String, next: Option<char>) {
    let chars: Vec<char> = text.chars().collect();
    for (index, c) in chars.iter().copied().enumerate() {
        let before = if index == 0 { out.chars().last() } else { Some(chars[index - 1]) };
        let after = chars.get(index + 1).copied().or(next);
        let at_line_start = before.is_none() || before == Some('\n');
        match c {
            ' ' | '\t' if at_line_start || (is_line_blank_before(out) && index == 0) => {
                out.push_str(if c == ' ' { "&#32;" } else { "&#9;" });
                continue;
            }
            '\\' | '*' | '`' | '[' | ']' | '~' => out.push('\\'),
            '_' if !(before.is_some_and(char::is_alphanumeric) && after.is_some_and(char::is_alphanumeric)) => {
                out.push('\\');
            }
            '<' if after.is_some_and(|a| a.is_alphabetic() || matches!(a, '/' | '!' | '?')) => out.push('\\'),
            '&' if after.is_some_and(|a| a.is_alphanumeric() || a == '#') => out.push('\\'),
            '!' if after == Some('[') => out.push('\\'),
            '#' | '>' | '+' | '-' | '=' | ':' if at_line_start => out.push('\\'),
            '.' | ')' if line_is_digits(out, &chars, index) => out.push('\\'),
            _ => {}
        }
        out.push(c);
    }
}

fn is_line_blank_before(out: &str) -> bool {
    out.rsplit('\n')
        .next()
        .is_some_and(|line| !line.is_empty() && line.chars().all(|c| c == ' '))
}

/// Whether only digits come before this on its line, which would make it a list's number.
fn line_is_digits(out: &str, chars: &[char], index: usize) -> bool {
    let before_here = &chars[..index];
    let written = out.rsplit('\n').next().unwrap_or("");
    let has_any = !written.is_empty() || !before_here.is_empty();
    has_any && written.chars().all(|c| c.is_ascii_digit()) && before_here.iter().all(char::is_ascii_digit)
}

fn write_code(text: &str, out: &mut String) {
    let mut longest = 0;
    let mut current = 0;
    for c in text.chars() {
        current = if c == '`' { current + 1 } else { 0 };
        longest = longest.max(current);
    }
    let fence: String = core::iter::repeat_n('`', longest + 1).collect();
    let pad = text.starts_with('`') || text.ends_with('`') || text.starts_with(' ') && text.ends_with(' ');
    out.push_str(&fence);
    if pad {
        out.push(' ');
    }
    out.push_str(text);
    if pad {
        out.push(' ');
    }
    out.push_str(&fence);
}

fn first_char(runs: &[Run]) -> Option<char> {
    runs.first().and_then(|run| run.text.chars().next())
}

fn write_atoms(runs: &[Run], following: Option<char>, single_line: bool, out: &mut String) {
    for (index, run) in runs.iter().enumerate() {
        let next = first_char(&runs[index + 1..]).or(following);
        match &run.kind {
            RunKind::Soft => out.push(if single_line { ' ' } else { '\n' }),
            RunKind::Hard => out.push_str(if single_line { " " } else { "\\\n" }),
            RunKind::Atom(raw) => out.push_str(raw),
            RunKind::Text if run.style.code => write_code(&run.text, out),
            RunKind::Text => escape(&run.text, out, next),
        }
    }
}

/// Runs in stretches with the same value of something, for wrapping each stretch in its markup.
fn stretches<K: PartialEq>(runs: &[Run], key: impl Fn(&Run) -> K) -> Vec<&[Run]> {
    let mut out = Vec::new();
    let mut start = 0;
    for index in 1..=runs.len() {
        if index == runs.len() || key(&runs[index]) != key(&runs[start]) {
            out.push(&runs[start..index]);
            start = index;
        }
    }
    out
}

/// Emphasis can't start or end with a space, so those stay outside its markers.
type Inner<'a> = &'a dyn Fn(&[Run], Option<char>, &mut String);
fn wrap(runs: &[Run], marker: &str, following: Option<char>, inner: Inner, out: &mut String) {
    let mut owned: Vec<Run> = runs.to_vec();
    let mut before = String::new();
    let mut after = String::new();
    if let Some(first) = owned.first_mut()
        && first.kind == RunKind::Text
    {
        let kept = first.text.trim_start_matches(' ').len();
        let cut = first.text.len() - kept;
        before.push_str(&first.text[..cut]);
        first.text.drain(..cut);
    }
    if let Some(last) = owned.last_mut()
        && last.kind == RunKind::Text
    {
        let kept = last.text.trim_end_matches(' ').len();
        after.push_str(&last.text[kept..]);
        last.text.truncate(kept);
    }
    owned.retain(|run| !run.text.is_empty());
    write_plain_space(&before, out);
    if !owned.is_empty() {
        out.push_str(marker);
        inner(&owned, following, out);
        out.push_str(marker);
    }
    write_plain_space(&after, out);
}

fn write_plain_space(spaces: &str, out: &mut String) {
    for c in spaces.chars() {
        let line_start = out.is_empty() || out.ends_with('\n');
        if line_start {
            out.push_str("&#32;");
        } else {
            out.push(c);
        }
    }
}

fn write_strike(runs: &[Run], following: Option<char>, single_line: bool, out: &mut String) {
    let groups = stretches(runs, |r| r.style.strike);
    for (index, group) in groups.iter().enumerate() {
        let next = groups.get(index + 1).and_then(|g| first_char(g)).or(following);
        if group[0].style.strike {
            let inner = |r: &[Run], n: Option<char>, o: &mut String| write_atoms(r, n, single_line, o);
            wrap(group, "~~", next, &inner, out);
        } else {
            write_atoms(group, next, single_line, out);
        }
    }
}

fn write_italic(runs: &[Run], following: Option<char>, single_line: bool, out: &mut String) {
    let groups = stretches(runs, |r| r.style.italic);
    for (index, group) in groups.iter().enumerate() {
        let next = groups.get(index + 1).and_then(|g| first_char(g)).or(following);
        if group[0].style.italic {
            let inner = |r: &[Run], n: Option<char>, o: &mut String| write_strike(r, n, single_line, o);
            wrap(group, "*", next, &inner, out);
        } else {
            write_strike(group, next, single_line, out);
        }
    }
}

fn write_bold(runs: &[Run], following: Option<char>, single_line: bool, out: &mut String) {
    let groups = stretches(runs, |r| r.style.bold);
    for (index, group) in groups.iter().enumerate() {
        let next = groups.get(index + 1).and_then(|g| first_char(g)).or(following);
        if group[0].style.bold {
            let inner = |r: &[Run], n: Option<char>, o: &mut String| write_italic(r, n, single_line, o);
            wrap(group, "**", next, &inner, out);
        } else {
            write_italic(group, next, single_line, out);
        }
    }
}

fn write_link(runs: &[Run], following: Option<char>, single_line: bool, spans_only: bool, out: &mut String) {
    let groups = stretches(runs, |r| r.style.link.clone());
    for (index, group) in groups.iter().enumerate() {
        let next = groups.get(index + 1).and_then(|g| first_char(g)).or(following);
        let inner = |group: &[Run], next: Option<char>, out: &mut String| {
            if spans_only {
                write_atoms(group, next, single_line, out);
            } else {
                write_bold(group, next, single_line, out);
            }
        };
        match &group[0].style.link {
            Some((dest, title)) => {
                out.push('[');
                inner(group, Some(']'), out);
                out.push_str("](");
                if dest.contains(' ') || dest.is_empty() {
                    out.push('<');
                    out.push_str(dest);
                    out.push('>');
                } else {
                    out.push_str(dest);
                }
                if !title.is_empty() {
                    out.push_str(" \"");
                    out.push_str(&title.replace('"', "\\\""));
                    out.push('"');
                }
                out.push(')');
            }
            None => inner(group, next, out),
        }
    }
}

fn attributes_of(style: &Style, spans_only: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    if style.underline {
        parts.push(String::from(".underline"));
    }
    if spans_only {
        if style.bold {
            parts.push(String::from(".bold"));
        }
        if style.italic {
            parts.push(String::from(".italic"));
        }
        if style.strike {
            parts.push(String::from(".strike"));
        }
    }
    if let Some(font) = &style.font {
        parts.push(format!("font=\"{font}\""));
    }
    if let Some(size) = style.size {
        parts.push(format!("size={size}"));
    }
    parts.extend(style.other.iter().cloned());
    parts.join(" ")
}

/// Runs as Markdown. With `spans_only`, emphasis is written as span attributes too, for the odd case
/// where CommonMark's rules about what may touch a `*` would turn it into plain asterisks.
pub fn write(runs: &[Run], single_line: bool, spans_only: bool) -> String {
    write_spanning(runs, single_line, &|_| spans_only)
}

/// As `write`, with emphasis written as span attributes only for the runs `span` picks, by their index: the rest
/// keep `*` and `~~`, which every Markdown reader understands.
pub fn write_spanning(runs: &[Run], single_line: bool, span: &dyn Fn(usize) -> bool) -> String {
    let mut out = String::new();
    // Every run handed to these closures is an element of `runs`.
    let index = |run: &Run| (core::ptr::from_ref(run) as usize - runs.as_ptr() as usize) / core::mem::size_of::<Run>();
    let spanned = |run: &Run| {
        let style = &run.style;
        span(index(run)) && (style.bold || style.italic || style.strike)
    };
    let key = |run: &Run| {
        let (a, b, c, d) = run.style.span_key();
        let extra = if spanned(run) {
            (true, run.style.bold, run.style.italic, run.style.strike)
        } else {
            (false, false, false, false)
        };
        (a, b.clone(), c, d.to_vec(), extra)
    };
    let groups = stretches(runs, key);
    for (at, group) in groups.iter().enumerate() {
        let next = groups.get(at + 1).and_then(|g| first_char(g));
        let style = &group[0].style;
        let as_span = spanned(&group[0]);
        if style.has_span() || as_span {
            out.push('[');
            write_link(group, Some(']'), single_line, as_span, &mut out);
            out.push_str("]{");
            out.push_str(&attributes_of(style, as_span));
            out.push('}');
        } else {
            write_link(group, next, single_line, false, &mut out);
        }
    }
    out
}

/// A display offset in a block, as a byte of the file. Between runs it's the end of the left one, so
/// that what's typed there takes on the style before it, as in any word processor.
pub fn to_source(block: &Block, byte: usize) -> usize {
    if let Kind::Picture { .. } | Kind::Rule = block.kind {
        return if byte == 0 { block.source.start } else { block.source.end };
    }
    if byte == 0 || block.runs.is_empty() {
        return block.runs.first().map_or(block.inline.start, |r| r.source.start);
    }
    let mut at = 0;
    for run in &block.runs {
        let end = at + run.text.len();
        if byte <= end {
            return match run.kind {
                RunKind::Text => run.source.start + (byte - at),
                _ if byte == at => run.source.start,
                _ => run.source.end,
            };
        }
        at = end;
    }
    block.runs.last().map_or(block.inline.end, |r| r.source.end)
}

/// A byte of the file as a place on the page: the block nearest it, and the display offset there.
pub fn from_source(doc: &Doc, at: usize) -> (usize, usize) {
    let distance = |block: &Block| {
        let range = &block.source;
        range.start.saturating_sub(at).max(at.saturating_sub(range.end))
    };
    let mut best = 0;
    let mut least = usize::MAX;
    for (index, block) in doc.blocks.iter().enumerate() {
        let d = distance(block);
        if d < least {
            (best, least) = (index, d);
        }
    }
    let block = match doc.blocks.get(best) {
        Some(block) => block,
        None => return (0, 0),
    };
    if let Kind::Picture { .. } | Kind::Rule = block.kind {
        return (best, usize::from(at >= block.source.end));
    }
    let mut shown = 0;
    for run in &block.runs {
        if at <= run.source.start {
            return (best, shown);
        }
        if at <= run.source.end {
            return match run.kind {
                RunKind::Text => (best, shown + (at - run.source.start)),
                _ if at == run.source.end => (best, shown + run.text.len()),
                _ => (best, shown),
            };
        }
        shown += run.text.len();
    }
    (best, shown)
}

/// The file's bytes that show as themselves, in order. Anything else is markup.
pub fn visible_ranges(doc: &Doc) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = doc
        .blocks
        .iter()
        .flat_map(|block| block.runs.iter())
        .filter(|run| run.kind == RunKind::Text)
        .map(|run| run.source.clone())
        .collect();
    out.sort_by_key(|r| r.start);
    out
}

/// The style a block's first character has, or would have.
pub fn style_at(block: &Block, byte: usize) -> Style {
    let mut at = 0;
    for run in &block.runs {
        let end = at + run.text.len();
        if byte <= end && (byte > at || (byte == 0 && at == 0)) {
            return run.style.clone();
        }
        at = end;
    }
    block.runs.last().map(|r| r.style.clone()).unwrap_or_default()
}

/// Splits runs at a display offset. The left part keeps file positions as far as they go.
pub fn split_runs(runs: &[Run], byte: usize) -> (Vec<Run>, Vec<Run>) {
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut at = 0;
    for run in runs {
        let end = at + run.text.len();
        if end <= byte {
            left.push(run.clone());
        } else if at >= byte {
            right.push(run.clone());
        } else {
            let cut = byte - at;
            let mut first = run.clone();
            let mut second = run.clone();
            first.text.truncate(cut);
            second.text.drain(..cut);
            if run.kind != RunKind::Text {
                first.kind = RunKind::Text;
                second.kind = RunKind::Text;
            }
            left.push(first);
            right.push(second);
        }
        at = end;
    }
    (left, right)
}

/// A fresh run of text in a style.
pub fn new_run(text: &str, style: Style) -> Run {
    Run {
        text: String::from(text),
        style,
        kind: RunKind::Text,
        source: 0..0,
    }
}

/// Joins runs in the same style, whatever the file said, before writing them out.
pub fn normalized(runs: Vec<Run>) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::with_capacity(runs.len());
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        if let Some(last) = out.last_mut()
            && last.kind == RunKind::Text
            && run.kind == RunKind::Text
            && last.style == run.style
        {
            last.text.push_str(&run.text);
            continue;
        }
        out.push(run);
    }
    out
}

/// Literal list markers: what the next item after this one starts with.
pub fn next_marker(marker: &Marker) -> String {
    match marker {
        Marker::Bullet => String::from("- "),
        Marker::Number(number) => format!("{}. ", number + 1),
    }
}
