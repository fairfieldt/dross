//! Markdown as messages use it, into blocks of styled text: paragraphs, headings, lists, quotes,
//! code and rules, with emphasis, inline code and links. As the web client's `md.ts` does, it shows
//! raw HTML as text and leads only to http(s), mailto and webb3's own routes. A table shows as its
//! source until there's a table to draw.
use oscar_text::{Span, clean};
use oscar_ui::widgets::Block;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::ops::Range;

pub const CODE_BACKGROUND: u32 = 0xf1f1f1;
const INLINE_CODE: u32 = 0xe6e6e6;
const LINK: u32 = 0x1f5f9e;
const PARAGRAPH_GAP: u32 = 6;
const TIGHT_GAP: u32 = 2;
const MAX_NESTING: u32 = 8;
const HEADINGS: [u32; 3] = [18, 16, 14];

/// Whether an address may be followed.
fn safe(href: &str) -> bool {
    let href = href.trim();
    let starts = |scheme: &str| href.get(..scheme.len()).is_some_and(|s| s.eq_ignore_ascii_case(scheme));
    starts("http:") || starts("https:") || starts("mailto:") || href.starts_with("#/")
}

#[derive(Default)]
struct Builder<'a> {
    source: &'a str,
    out: Vec<Block>,
    text: String,
    spans: Vec<Span>,
    fills: Vec<(Range<usize>, u32)>,
    links: Vec<(Range<usize>, String)>,
    bold: u32,
    italic: u32,
    strike: u32,
    /// Where the link or image being read starts, and where it leads if it may.
    link: Option<(usize, Option<String>)>,
    image: bool,
    heading: Option<usize>,
    code: Option<String>,
    quote: u32,
    lists: Vec<Option<u64>>,
    marker: String,
}
impl Builder<'_> {
    fn gap(&self) -> u32 {
        if self.out.is_empty() {
            0
        } else if self.marker.is_empty() || self.lists.is_empty() {
            PARAGRAPH_GAP
        } else {
            TIGHT_GAP
        }
    }
    fn place(&mut self, mut block: Block) {
        block.above = self.gap();
        block.quote = self.quote.min(MAX_NESTING);
        block.indent = (self.lists.len() as u32).min(MAX_NESTING);
        block.marker = std::mem::take(&mut self.marker);
        self.out.push(block);
    }
    /// Ends the paragraph being read, if there is one.
    fn flush(&mut self) {
        let end = self.text.trim_end().len();
        self.text.truncate(end);
        let mut spans = std::mem::take(&mut self.spans);
        let mut links = std::mem::take(&mut self.links);
        let mut fills = std::mem::take(&mut self.fills);
        if self.text.is_empty() {
            return;
        }
        for span in &mut spans {
            span.range.end = span.range.end.min(end);
        }
        for (range, _) in &mut links {
            range.end = range.end.min(end);
        }
        for (range, _) in &mut fills {
            range.end = range.end.min(end);
        }
        links.retain(|(r, _)| r.start < r.end);
        fills.retain(|(r, _)| r.start < r.end);
        let mut block = Block { text: std::mem::take(&mut self.text), spans, links, fills, ..Block::default() };
        if let Some(level) = self.heading {
            block.size = HEADINGS.get(level).copied();
            block.spans.insert(0, Span { range: 0..block.text.len(), bold: true, ..Span::default() });
        }
        self.place(block);
    }
    /// Ends a list item, which shows its marker even with nothing in it.
    fn flush_item(&mut self) {
        self.flush();
        if !self.marker.is_empty() {
            self.place(Block::default());
        }
    }
    fn emphasis(&self, range: Range<usize>) -> Option<Span> {
        (self.bold > 0 || self.italic > 0 || self.strike > 0).then(|| Span {
            range,
            bold: self.bold > 0,
            italic: self.italic > 0,
            strike: self.strike > 0,
            ..Span::default()
        })
    }
    fn plain_run(&mut self, text: &str) {
        let start = self.text.len();
        self.text.push_str(&clean::block(text));
        let range = start..self.text.len();
        if let Some(span) = self.emphasis(range) {
            self.spans.push(span);
        }
    }
    /// A run of text, with bare addresses in it made into links, as GitHub's Markdown does.
    fn run(&mut self, text: &str) {
        if self.link.is_some() {
            return self.plain_run(text);
        }
        let mut rest = text;
        while let Some((before, address, after)) = next_address(rest) {
            self.plain_run(before);
            let start = self.text.len();
            self.plain_run(address);
            self.add_link(start, address.to_string());
            rest = after;
        }
        self.plain_run(rest);
    }
    fn add_link(&mut self, start: usize, url: String) {
        let range = start..self.text.len();
        self.spans.push(Span { range: range.clone(), underline: true, color: Some(LINK), ..Span::default() });
        self.links.push((range, url));
    }
    fn end_link(&mut self) {
        let Some((start, url)) = self.link.take() else { return };
        if self.image && start == self.text.len() {
            // A picture with no words shows its address.
            if let Some(url) = &url {
                self.plain_run(&url.clone());
            }
        }
        if let Some(url) = url
            && start < self.text.len()
        {
            self.add_link(start, url);
        }
        self.image = false;
    }
    fn inline_code(&mut self, code: &str) {
        let start = self.text.len();
        self.text.push_str(&clean::block(code));
        let range = start..self.text.len();
        self.spans.push(Span {
            range: range.clone(),
            mono: true,
            bold: self.bold > 0,
            italic: self.italic > 0,
            strike: self.strike > 0,
            ..Span::default()
        });
        self.fills.push((range, INLINE_CODE));
    }
    fn code_block(&mut self, code: String) {
        let code = code.trim_end_matches('\n').to_string();
        let block = Block {
            text: clean::block(&code).into_owned(),
            mono: true,
            background: Some(CODE_BACKGROUND),
            copy: Some(code),
            ..Block::default()
        };
        self.place(block);
    }
    fn source_block(&mut self, range: Range<usize>) {
        let text = self.source.get(range).unwrap_or("").trim_end();
        let block = Block { text: clean::block(text).into_owned(), mono: true, ..Block::default() };
        self.place(block);
    }
}

/// The first web address in `text`: what's before it, it, and what's after it. A mark that ends
/// a sentence isn't part of the address.
fn next_address(text: &str) -> Option<(&str, &str, &str)> {
    let mut from = 0;
    loop {
        let found = text[from..].find("http")? + from;
        let tail = &text[found..];
        let boundary = text[..found].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        if boundary && (tail.starts_with("http://") || tail.starts_with("https://")) {
            let end = tail.find(|c: char| c.is_whitespace() || c == '<' || c == '>').unwrap_or(tail.len());
            let address = tail[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '"', ')', ']', '*', '_', '~']);
            if address.len() > "https://".len() {
                return Some((&text[..found], address, &text[found + address.len()..]));
            }
        }
        from = found + 4;
    }
}

/// The blocks of a Markdown text.
pub fn blocks(source: &str) -> Vec<Block> {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut b = Builder { source, ..Builder::default() };
    let mut skip_to: Option<TagEnd> = None;
    for (event, range) in Parser::new_ext(source, options).into_offset_iter() {
        if let Some(end) = &skip_to {
            if matches!(&event, Event::End(tag) if tag == end) {
                skip_to = None;
            }
            continue;
        }
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph | Tag::HtmlBlock => b.flush(),
                Tag::Heading { level, .. } => {
                    b.flush();
                    b.heading = Some(level as usize);
                }
                Tag::BlockQuote(_) => {
                    b.flush();
                    b.quote += 1;
                }
                Tag::CodeBlock(_) => {
                    b.flush();
                    b.code = Some(String::new());
                }
                Tag::List(start) => {
                    b.flush_item();
                    b.lists.push(start);
                }
                Tag::Item => {
                    b.flush_item();
                    b.marker = match b.lists.last_mut() {
                        Some(Some(n)) => {
                            *n += 1;
                            format!("{}.", *n - 1)
                        }
                        _ => "•".to_string(),
                    };
                }
                Tag::Table(_) => {
                    b.flush();
                    b.source_block(range);
                    skip_to = Some(TagEnd::Table);
                }
                Tag::Emphasis => b.italic += 1,
                Tag::Strong => b.bold += 1,
                Tag::Strikethrough => b.strike += 1,
                Tag::Link { dest_url, .. } => {
                    let url = safe(&dest_url).then(|| dest_url.trim().to_string());
                    b.link = Some((b.text.len(), url));
                }
                Tag::Image { dest_url, .. } => {
                    let url = safe(&dest_url).then(|| dest_url.trim().to_string());
                    b.link = Some((b.text.len(), url));
                    b.image = true;
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph | TagEnd::HtmlBlock => b.flush(),
                TagEnd::Item => b.flush_item(),
                TagEnd::Heading(_) => {
                    b.flush();
                    b.heading = None;
                }
                TagEnd::BlockQuote(_) => {
                    b.flush();
                    b.quote = b.quote.saturating_sub(1);
                }
                TagEnd::CodeBlock => {
                    if let Some(code) = b.code.take() {
                        b.code_block(code);
                    }
                }
                TagEnd::List(_) => {
                    b.flush();
                    b.lists.pop();
                }
                TagEnd::Emphasis => b.italic = b.italic.saturating_sub(1),
                TagEnd::Strong => b.bold = b.bold.saturating_sub(1),
                TagEnd::Strikethrough => b.strike = b.strike.saturating_sub(1),
                TagEnd::Link | TagEnd::Image => b.end_link(),
                _ => {}
            },
            Event::Text(text) => match &mut b.code {
                Some(code) => code.push_str(&text),
                None => b.run(&text),
            },
            Event::Code(code) => b.inline_code(&code),
            Event::Html(text) | Event::InlineHtml(text) => b.plain_run(&text),
            Event::SoftBreak => b.plain_run(" "),
            Event::HardBreak => b.plain_run("\n"),
            Event::Rule => {
                b.flush();
                b.place(Block { rule: true, ..Block::default() });
            }
            Event::TaskListMarker(done) => b.plain_run(if done { "[x] " } else { "[ ] " }),
            _ => {}
        }
    }
    b.flush();
    b.out
}

/// A Markdown text as one plain line, for titles.
pub fn plain_text(source: &str) -> String {
    let blocks = blocks(source);
    let text: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
    text.join(" ")
}
