//! Markdown as messages write it, into blocks of styled text: paragraphs, headings, lists,
//! quotes, code and rules, with emphasis, inline code and links. Raw HTML is shown as text,
//! and an address is followed only where the caller's [Policy] allows it, so each program
//! keeps saying for itself where its links may lead. A table has equal columns, and above
//! [`MAX_COLUMNS`] each row stacks instead, with each value under its heading.
//!
//! Nothing here is drawn or laid out: what comes back is [Block]s for the toolkit's
//! `Document`.
#![no_std]

extern crate alloc;

use alloc::{
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use core::ops::Range;
use oscar_text::{Align, Span, clean};
use oscar_ui::widgets::{Block, Cell};
use pulldown_cmark::{Alignment, Event, Options, Parser, Tag, TagEnd};

const PARAGRAPH_GAP: u32 = 6;
const TIGHT_GAP: u32 = 2;
const MAX_NESTING: u32 = 8;
const HEADINGS: [u32; 3] = [18, 16, 14];
/// As `md.ts`'s `many-columns`.
const MAX_COLUMNS: usize = 6;
const STACKED_ROW_GAP: u32 = 8;

/// Finds the file an image tag names, as a block, given its path and words.
pub type Files<'a> = &'a dyn Fn(&str, &str) -> Option<Block>;

struct Table {
    alignments: Vec<Alignment>,
    in_head: bool,
    column: usize,
    /// Above the limit: its headings, to put with each value.
    labels: Option<Vec<String>>,
    has_rows: bool,
}

/// What a caller says about links and colours: which addresses may be followed, and what a
/// link's words, inline code and a block of code are drawn with. Nothing else about the
/// blocks depends on who asked.
#[derive(Clone, Copy)]
pub struct Policy {
    /// Whether an address may be followed. One that may not is shown as plain words.
    pub follow: fn(&str) -> bool,
    /// A link's words.
    pub link: u32,
    /// The background of a block of code.
    pub code: u32,
    /// The background of code inside a paragraph.
    pub inline_code: u32,
}
/// Nothing may be followed, and nothing is coloured: what [plain_text] reads with, and a
/// reasonable place for a caller to start from.
impl Default for Policy {
    fn default() -> Self {
        Policy {
            follow: |_| false,
            link: 0,
            code: 0,
            inline_code: 0,
        }
    }
}

#[derive(Default)]
struct Builder<'a> {
    policy: Policy,
    files: Option<Files<'a>>,
    /// An image tag naming a file: where its words start, and the path.
    file: Option<(usize, String)>,
    /// What follows a file starts a new paragraph, without the space that was before it.
    after_file: bool,
    table: Option<Table>,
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
        block.marker = core::mem::take(&mut self.marker);
        self.out.push(block);
    }
    /// What's been read as a block of its own, which may be empty.
    fn take_block(&mut self) -> Block {
        let end = self.text.trim_end().len();
        self.text.truncate(end);
        let mut spans = core::mem::take(&mut self.spans);
        let mut links = core::mem::take(&mut self.links);
        let mut fills = core::mem::take(&mut self.fills);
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
        Block {
            text: core::mem::take(&mut self.text),
            spans,
            links,
            fills,
            ..Block::default()
        }
    }
    /// Ends the paragraph being read, if there is one.
    fn flush(&mut self) {
        let mut block = self.take_block();
        if block.text.is_empty() {
            return;
        }
        if let Some(level) = self.heading {
            block.size = HEADINGS.get(level).copied();
            block.spans.insert(
                0,
                Span {
                    range: 0..block.text.len(),
                    bold: true,
                    ..Span::default()
                },
            );
        }
        self.place(block);
    }
    /// Ends a table's cell, which holds its place even with nothing in it.
    fn end_cell(&mut self) {
        let mut block = self.take_block();
        let Some(table) = &mut self.table else { return };
        let (column, in_head) = (table.column, table.in_head);
        table.column += 1;
        let columns = table.alignments.len() as u32;
        let alignment = table
            .alignments
            .get(column)
            .copied()
            .unwrap_or(Alignment::None);
        let stacked = table.labels.is_some();
        if stacked {
            if in_head {
                if let Some(labels) = &mut table.labels {
                    labels.push(block.text);
                }
                return;
            }
            let label = table
                .labels
                .as_ref()
                .and_then(|l| l.get(column))
                .cloned()
                .unwrap_or_default();
            let bold = vec![Span {
                range: 0..label.len(),
                bold: true,
                ..Span::default()
            }];
            let gap = if column == 0 {
                STACKED_ROW_GAP
            } else {
                TIGHT_GAP
            };
            self.place(Block {
                text: label,
                spans: bold,
                ..Block::default()
            });
            if let Some(last) = self.out.last_mut() {
                last.above = gap;
            }
            if !block.text.is_empty() {
                self.place(block);
                if let Some(last) = self.out.last_mut() {
                    last.above = TIGHT_GAP;
                }
            }
            return;
        }
        block.cell = Some(Cell {
            column: column as u32,
            columns,
        });
        block.align = match alignment {
            Alignment::Center => Align::Center,
            Alignment::Right => Align::End,
            Alignment::Left => Align::Start,
            // A heading is centered unless it says otherwise, as a browser has it.
            Alignment::None if in_head => Align::Center,
            Alignment::None => Align::Start,
        };
        if in_head {
            block.spans.insert(
                0,
                Span {
                    range: 0..block.text.len(),
                    bold: true,
                    ..Span::default()
                },
            );
        }
        let first = column == 0 && in_head;
        self.place(block);
        if !first && let Some(last) = self.out.last_mut() {
            last.above = 0;
        }
    }
    fn end_table(&mut self) {
        let Some(table) = self.table.take() else {
            return;
        };
        // A table with no rows keeps what it says, though it would have nothing to stack.
        if let Some(labels) = table.labels.filter(|_| !table.has_rows) {
            let text = labels.join(" · ");
            self.place(Block {
                spans: vec![Span {
                    range: 0..text.len(),
                    bold: true,
                    ..Span::default()
                }],
                text,
                ..Block::default()
            });
        }
    }
    /// An image tag's end, when it names one of the message's files: that file, in place.
    fn end_file(&mut self) -> bool {
        let Some((start, path)) = self.file.take() else {
            return false;
        };
        let words = self.text.split_off(start.min(self.text.len()));
        self.spans.retain(|s| s.range.end <= start);
        if let Some(block) = self.files.and_then(|files| files(&path, &words)) {
            self.flush();
            self.place(block);
            self.after_file = true;
        }
        true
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
        let text = if core::mem::take(&mut self.after_file) {
            text.trim_start()
        } else {
            text
        };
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
        self.spans.push(Span {
            range: range.clone(),
            underline: true,
            color: Some(self.policy.link),
            ..Span::default()
        });
        self.links.push((range, url));
    }
    fn end_link(&mut self) {
        let Some((start, url)) = self.link.take() else {
            return;
        };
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
        self.fills.push((range, self.policy.inline_code));
    }
    fn code_block(&mut self, code: String) {
        let code = code.trim_end_matches('\n').to_string();
        let block = Block {
            text: clean::block(&code).into_owned(),
            mono: true,
            background: Some(self.policy.code),
            copy: Some(code),
            ..Block::default()
        };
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
        // What's before it has to end a word: an address inside `4http://` isn't one.
        let boundary = !text[..found].ends_with(|c: char| c.is_alphanumeric());
        if boundary && (tail.starts_with("http://") || tail.starts_with("https://")) {
            let end = tail
                .find(|c: char| c.is_whitespace() || c == '<' || c == '>')
                .unwrap_or(tail.len());
            let address = tail[..end].trim_end_matches([
                '.', ',', ';', ':', '!', '?', '\'', '"', ')', ']', '*', '_', '~',
            ]);
            if address.len() > "https://".len() {
                return Some((&text[..found], address, &text[found + address.len()..]));
            }
        }
        from = found + 4;
    }
}

/// Where an address may be followed, as the caller's policy says.
fn follow(policy: &Policy, href: &str) -> bool {
    (policy.follow)(href.trim())
}

/// The blocks of a Markdown text.
pub fn blocks(source: &str, policy: Policy) -> Vec<Block> {
    blocks_with(source, None, policy)
}

/// The blocks of a Markdown text whose image tags may name files the caller has.
pub fn blocks_with(source: &str, files: Option<Files>, policy: Policy) -> Vec<Block> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut b = Builder {
        policy,
        files,
        ..Builder::default()
    };
    for event in Parser::new_ext(source, options) {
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
                Tag::Table(alignments) => {
                    b.flush();
                    let labels = (alignments.len() > MAX_COLUMNS).then(Vec::new);
                    b.table = Some(Table {
                        alignments,
                        in_head: false,
                        column: 0,
                        labels,
                        has_rows: false,
                    });
                }
                Tag::TableHead => {
                    if let Some(table) = &mut b.table {
                        table.in_head = true;
                        table.column = 0;
                    }
                }
                Tag::TableRow => {
                    if let Some(table) = &mut b.table {
                        table.column = 0;
                        table.has_rows = true;
                    }
                }
                Tag::Emphasis => b.italic += 1,
                Tag::Strong => b.bold += 1,
                Tag::Strikethrough => b.strike += 1,
                Tag::Link { dest_url, .. } => {
                    let url = follow(&b.policy, &dest_url).then(|| dest_url.trim().to_string());
                    b.link = Some((b.text.len(), url));
                }
                Tag::Image { dest_url, .. }
                    if b.files.is_some_and(|files| files(&dest_url, "").is_some()) =>
                {
                    b.file = Some((b.text.len(), dest_url.to_string()));
                }
                Tag::Image { dest_url, .. } => {
                    let url = follow(&b.policy, &dest_url).then(|| dest_url.trim().to_string());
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
                TagEnd::Image if b.end_file() => {}
                TagEnd::Link | TagEnd::Image => b.end_link(),
                TagEnd::TableCell => b.end_cell(),
                TagEnd::TableHead => {
                    if let Some(table) = &mut b.table {
                        table.in_head = false;
                    }
                }
                TagEnd::Table => b.end_table(),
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
                b.place(Block {
                    rule: true,
                    ..Block::default()
                });
            }
            Event::TaskListMarker(done) => b.plain_run(if done { "[x] " } else { "[ ] " }),
            _ => {}
        }
    }
    b.flush();
    b.out
}

/// A Markdown text's lines with no marks, as a list row reads them: each with its spaces closed up, and none empty. Links
/// and pictures are their words, and code is its text. A soft break ends a line, as in the text as it was written.
pub fn plain_lines(source: &str) -> Vec<String> {
    fn flush(line: &mut String, lines: &mut Vec<String>) {
        for part in line.split('\n') {
            let words: Vec<&str> = part.split_whitespace().collect();
            if !words.is_empty() {
                lines.push(words.join(" "));
            }
        }
        line.clear();
    }
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let (mut line, mut lines) = (String::new(), Vec::new());
    for event in Parser::new_ext(source, options) {
        match event {
            Event::Text(text) | Event::Code(text) => line.push_str(&text),
            Event::SoftBreak | Event::HardBreak => line.push('\n'),
            // What's inside a sentence isn't the end of a line. Anything else is.
            Event::Start(
                Tag::Emphasis
                | Tag::Strong
                | Tag::Strikethrough
                | Tag::Link { .. }
                | Tag::Image { .. },
            )
            | Event::End(
                TagEnd::Emphasis
                | TagEnd::Strong
                | TagEnd::Strikethrough
                | TagEnd::Link
                | TagEnd::Image,
            ) => {}
            Event::Start(_) | Event::End(_) => flush(&mut line, &mut lines),
            _ => {}
        }
    }
    flush(&mut line, &mut lines);
    lines
}

/// A Markdown text as one plain line, for titles.
pub fn plain_text(source: &str) -> String {
    let blocks = blocks(source, Policy::default());
    let text: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
    text.join(" ")
}
