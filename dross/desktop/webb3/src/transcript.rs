//! What each transcript item shows, as the web client's `ItemView.tsx` has it: messages from people
//! and tasks, the events webb3 and harnesses add, and tool calls as rows that open. Anything webb3
//! wrote that this client doesn't know shows as an event with its text behind a chevron, so a newer
//! server never shows markup here. `agent` has the web client's cards for webb3's own tools. What
//! isn't an item shows here too: text being written, sends on their way, and what's going on now.
use alloc::{boxed::Box, string::{String, ToString}, vec::Vec};
use crate::api::{BackgroundTask, Command, Item, ItemBody, Part, SharedFile, ToolCall, UserMessage, parts_of};
use crate::files::suggested_name;
use crate::markdown::{self, CODE_BACKGROUND};
use crate::pending::{SendRow, SendStatus};
use crate::rules::{self, UtcTime};
use crate::streams::Stream;
use crate::tags::{self, Segment, Source, Tag};
use crate::text::strip_ansi;
use crate::{m, words};
use oscar_intl::Intl;
use oscar_text::{Align, Span, clean};
use oscar_ui::Msg;
use oscar_ui::widgets::{Block, BlockRow, Picture, Section};
use serde_json::Value;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::sync::Arc;

mod agent;
pub use agent::{agent_title, is_agent_action};

/// The pictures asked for, by blob: `None` while one is on its way, or if it can't be shown.
pub type Pictures = BTreeMap<String, Option<Arc<Picture>>>;

/// What the server said of a shared file a message links to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileCard {
    Known(Box<SharedFile>),
    Gone,
    Failed,
}
/// What's come of those asked for, by the file's id.
pub type FileCards = BTreeMap<String, FileCard>;
/// How many of a message's links to shared files have cards.
const MAX_CARDS: usize = 8;

/// Where `#/files/ID` leads, for a link's address.
fn shared_file_of(url: &str) -> Option<String> {
    match crate::route::Route::parse(url) {
        crate::route::Route::Files(Some(id)) if url.starts_with("#/files/") => Some(id),
        _ => None,
    }
}

/// The shared files a message links to, to ask about for their cards.
pub fn file_links(item: &Item) -> Vec<String> {
    let parts: &[Part] = match &item.body {
        ItemBody::User(message) => &message.parts,
        ItemBody::Agent { parts } => parts,
        _ => return Vec::new(),
    };
    let mut ids = Vec::new();
    for part in parts {
        let Part::Text(text) = part else { continue };
        for (at, _) in text.match_indices("#/files/") {
            let rest = &text[at..];
            let end = rest.find([')', '>', ']', '"', ' ', '\n', '?']).unwrap_or(rest.len());
            if let Some(id) = shared_file_of(&rest[..end]).filter(|id| !ids.contains(id))
                && ids.len() < MAX_CARDS
            {
                ids.push(id);
            }
        }
    }
    ids
}

const YOU: u32 = 0xb0281e;
const AGENT: u32 = 0x1f5f9e;
const QUIET: u32 = 0x5f5f5f;
const FLAG: u32 = 0xb0281e;
const LINK: u32 = 0x1f5f9e;
const ADDED: u32 = 0xdcf3dc;
const REMOVED: u32 = 0xf8dcdc;
const HUNK: u32 = 0xe3e6f2;
const WARNING: u32 = 0xa16207;
const GAP: u32 = 4;
/// How much of one block of text is laid out.
const MAX_BLOCK: usize = 16 << 10;
/// How much of a message is read as Markdown, whose blocks are each limited as above.
const MAX_MESSAGE: usize = 256 << 10;
/// Longest title on a card, in bytes.
const MAX_TITLE: usize = 240;
/// A time's size, as the web client's `.msg-when` has it.
const WHEN_SIZE: u32 = 12;

fn truncated(text: &str) -> String {
    if text.len() <= MAX_BLOCK {
        return text.to_string();
    }
    format!("{}…", &text[..text.floor_char_boundary(MAX_BLOCK)])
}

/// A block no longer than can be laid out, with what's beyond its end gone.
fn limited(mut block: Block) -> Block {
    if block.text.len() <= MAX_BLOCK {
        return block;
    }
    let end = block.text.floor_char_boundary(MAX_BLOCK);
    block.text.truncate(end);
    block.spans.retain_mut(|span| {
        span.range.end = span.range.end.min(end);
        span.range.start < span.range.end
    });
    block.fills.retain_mut(|(range, _)| {
        range.end = range.end.min(end);
        range.start < range.end
    });
    block.links.retain_mut(|(range, _)| {
        range.end = range.end.min(end);
        range.start < range.end
    });
    block.text.push('…');
    block
}

/// A plain block of text from elsewhere.
fn plain(text: &str) -> Block {
    Block { text: clean::block(&truncated(text)).into_owned(), ..Block::default() }
}
fn mono(text: &str) -> Block {
    Block { mono: true, ..plain(text) }
}

/// A title from Markdown: its words, without ids people don't read.
fn title_text(text: &str, fallback: Msg, intl: &Intl) -> String {
    let words = without_ids(&markdown::plain_text(text));
    let joined = words.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.is_empty() {
        return intl.format(&fallback);
    }
    joined[..joined.floor_char_boundary(MAX_TITLE)].to_string()
}

fn uuid_length(text: &str) -> Option<usize> {
    const GROUPS: [usize; 5] = [8, 4, 4, 4, 12];
    let bytes = text.as_bytes();
    let mut at = 0;
    for (index, group) in GROUPS.iter().enumerate() {
        if index > 0 {
            if bytes.get(at) != Some(&b'-') {
                return None;
            }
            at += 1;
        }
        for _ in 0..*group {
            if !bytes.get(at).is_some_and(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b.to_ascii_lowercase())) {
                return None;
            }
            at += 1;
        }
    }
    Some(at)
}

/// Removes UUIDs, with a `word:` before them, and a harness's own `claude:…` ids.
fn without_ids(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let starts_word = out.chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        if starts_word
            && let Some(length) = ["claude:", "codex:", "pi:", "opencode:"].iter().find_map(|p| {
                let id = rest.strip_prefix(p)?;
                let end = id.find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')).unwrap_or(id.len());
                (end > 0).then_some(p.len() + end)
            })
        {
            at += length;
            continue;
        }
        if let Some(length) = uuid_length(rest) {
            let kept = out.trim_end_matches(|c: char| c.is_ascii_alphabetic());
            if out.len() > kept.len() || out.ends_with(':') {
                let before_colon = out.strip_suffix(':').map(|b| b.trim_end_matches(|c: char| c.is_ascii_alphabetic()).len());
                if let Some(keep) = before_colon {
                    out.truncate(keep);
                }
            }
            at += length;
            continue;
        }
        let c = rest.chars().next().unwrap_or(' ');
        out.push(c);
        at += c.len_utf8();
    }
    out
}

fn notification_label(tag: &str) -> Option<Msg> {
    Some(match tag {
        "webb3-wake" => m::wake_up(),
        "webb3-todo-due" => m::todo_due(),
        "webb3-scout-report" => m::scout_report(),
        "webb3-heartbeat" => m::check_in(),
        "webb3-review" => m::nightly_review(),
        "webb3-scout-run" => m::scout_check(),
        "webb3-call" => m::on_the_call(),
        "webb3-call-ended" => m::call_ended(),
        "side-sessions-event" => m::task_update(),
        _ => return None,
    })
}

fn context_label(tag: &str) -> Option<Msg> {
    Some(match tag {
        "system-reminder" | "side-sessions-event" => m::system_reminder(),
        "user-prompt-submit-hook" => m::hook_output(),
        "ide_opened_file" => m::opened_file(),
        "ide_selection" => m::selection(),
        "in-app-browser-context" => m::browser_context(),
        "webb3-worktree" => m::worktree(),
        _ => return None,
    })
}

/// Tags that carry what the user wrote, so the message stays theirs.
const OWN_TAGS: &[&str] = &["pasted_content", "send_user_message_question_reply", "bash-input"];
/// Another task's message: a card with who sent it, the text behind a chevron.
const COLLAPSED: &[&str] = &["webb3-message", "cross-session-message", "agent-message"];

#[derive(Clone, Debug)]
enum Piece {
    Text(String),
    Tag(Tag),
    Part(Part),
}

fn pieces(parts: &[Part], source: Source) -> Vec<Piece> {
    let mut list = Vec::new();
    for part in parts {
        match part {
            Part::Text(text) => {
                for segment in tags::segments(text, source) {
                    list.push(match segment {
                        Segment::Text(text) => Piece::Text(text),
                        Segment::Tag(tag) => Piece::Tag(tag),
                    });
                }
            }
            other => list.push(Piece::Part(other.clone())),
        }
    }
    // The Codex app puts this heading between the browser context and the prompt.
    for at in 1..list.len() {
        let follows = matches!(&list[at - 1], Piece::Tag(t) if t.name == "in-app-browser-context");
        if let (true, Piece::Text(text)) = (follows, &mut list[at]) {
            let trimmed = text.trim_start();
            if let Some(rest) = trimmed.strip_prefix("## My request:") {
                *text = rest.trim_start().to_string();
            }
        }
    }
    list
}

/// Whether anything in the list shows.
fn visible(list: &[Piece]) -> bool {
    list.iter().any(|piece| match piece {
        Piece::Part(_) => true,
        Piece::Text(text) => !text.trim().is_empty(),
        Piece::Tag(tag) => !tags::NEVER_SHOWN.contains(&tag.name.as_str()) && !strip_ansi(&tag.body).trim().is_empty(),
    })
}

fn is_notification(piece: &Piece) -> bool {
    let Piece::Tag(tag) = piece else { return false };
    let name = tag.name.as_str();
    notification_label(name).is_some()
        || name == "task-notification"
        || name == "heartbeat"
        || (name.starts_with("webb3-") && !tags::NEVER_SHOWN.contains(&name) && name != "webb3-worktree")
}

/// The sends a harness joined into one message, one per text part, each with its own source: only
/// a composed send's own text is webb3's. Attachments stay with the first.
fn joined(message: &UserMessage) -> Vec<(Vec<Part>, Option<String>)> {
    let texts: Vec<(usize, &Part)> = message.parts.iter().enumerate().filter(|(_, p)| matches!(p, Part::Text(_))).collect();
    if message.merged_ids.is_empty() || texts.len() < 2 {
        return vec![(message.parts.clone(), message.sender.clone())];
    }
    let others: Vec<Part> = message.parts.iter().filter(|p| !matches!(p, Part::Text(_))).cloned().collect();
    texts
        .into_iter()
        .enumerate()
        .map(|(index, (at, part))| {
            let mut parts = if index == 0 { others.clone() } else { Vec::new() };
            parts.push(part.clone());
            let sender = message.sender.clone().or_else(|| message.composed.iter().find(|(p, _)| *p == at).map(|(_, s)| s.clone()));
            (parts, sender)
        })
        .collect()
}

/// What the sender of a message wrote, without the context the harness added.
fn user_text(list: &[Piece]) -> String {
    let parts: Vec<String> = list
        .iter()
        .filter_map(|piece| match piece {
            Piece::Part(_) => None,
            Piece::Text(text) => Some(text.trim().to_string()),
            Piece::Tag(tag) if tag.name == "bash-input" => Some(format!("! {}", tag.body.trim())),
            Piece::Tag(tag) if OWN_TAGS.contains(&tag.name.as_str()) || tags::PEER_TAGS.contains(&tag.name.as_str()) => Some(tag.body.trim().to_string()),
            Piece::Tag(_) => None,
        })
        .filter(|t| !t.is_empty())
        .collect();
    parts.join("\n\n")
}

fn notice_word(status: &str) -> Msg {
    match status {
        "completed" => m::notice_finished(),
        "update" => m::notice_update(),
        "stopped" => m::notice_stopped(),
        "failed" => m::notice_failed(),
        "needs_approval" => m::notice_needs_approval(),
        "needs_input" => m::notice_has_question(),
        _ => m::notice_reported(),
    }
}

/// Who a user message is from, or `None` when it isn't a message from anyone.
fn sender_label(origin: &str, list: &[Piece], intl: &Intl) -> Option<(bool, String)> {
    let tag = list.iter().find_map(|p| match p {
        Piece::Tag(t) if tags::PEER_TAGS.contains(&t.name.as_str()) => Some(t),
        _ => None,
    });
    let peer = origin == "peer" || tag.is_some();
    let own = list.iter().any(|p| match p {
        Piece::Part(_) => true,
        Piece::Text(text) => !text.trim().is_empty(),
        Piece::Tag(t) => OWN_TAGS.contains(&t.name.as_str()),
    });
    // Reminders, task notifications and the like: the harness talking to the model.
    if !peer && (origin == "system" || !own) {
        return None;
    }
    let name = tag.and_then(|t| t.attr("name")).filter(|n| !n.is_empty());
    if let (Some(t), Some(name)) = (tag, name)
        && t.name == "webb3-task-notification"
    {
        let word = intl.format(&notice_word(t.attr("status").unwrap_or("")));
        return Some((peer, format!("{name} {word}")));
    }
    if let Some(t) = tag.filter(|t| t.name == "webb3-post") {
        let label = if t.attr("kind") == Some("user") {
            intl.format(&m::your_post())
        } else {
            intl.format(&m::post_from(t.attr("from").unwrap_or("")))
        };
        return Some((peer, label));
    }
    let label = match (peer, name) {
        (true, Some(name)) => intl.format(&m::from_named(name)),
        (true, None) => intl.format(&m::from_task()),
        _ => intl.format(&m::you()),
    };
    Some((peer, label))
}

/// What an item shows, besides the item.
#[derive(Clone, Copy)]
pub struct Context<'a> {
    /// The rows opened.
    pub open: &'a BTreeSet<String>,
    pub pictures: &'a Pictures,
    pub file_cards: &'a FileCards,
    pub intl: &'a Intl,
    /// Milliseconds since 1970, if this machine knows. Without it, nothing says how old it is.
    pub now: Option<i64>,
    /// The last of a run of tools and thinking, which says when the run was.
    pub ends_run: bool,
    /// The newest next-step box, while its answer is still wanted.
    pub answerable: bool,
    /// What's closed shows open, for a Find hit.
    pub reveal: bool,
}

/// How long ago, and when in full, in the catalog's words.
pub fn when(at: Option<i64>, now: Option<i64>, intl: &Intl) -> Option<(String, String)> {
    let age = rules::age(at, now)?;
    Some((intl.format(&words::age(age)), full_date(at?)))
}

/// A date and time in full. This client has no time zones.
pub fn full_date(ms: i64) -> String {
    let UtcTime { year, month, day, hour, minute } = rules::utc_time(ms);
    format!("{year}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}

/// What a link does that's for this client rather than somewhere to go. Markdown can't lead to these.
const ACTION: &str = "action:";

/// A link in a transcript that does something.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Delivers this waiting send now, by its client id.
    SendNow(String),
    /// Takes this waiting send back, and its words go back in the message box.
    Unsend(String),
    /// A send that failed, or one that's held, is given up on.
    Dismiss(String),
    /// Sends this as the user's message.
    Say(String),
    /// Saves a shared file, by its id.
    SaveFile(String),
    /// Saves an attachment, by its blob, as this name.
    SaveAttachment { blob: String, name: String },
}
impl Action {
    fn url(&self) -> String {
        match self {
            Action::SendNow(id) => format!("{ACTION}now:{id}"),
            Action::Unsend(id) => format!("{ACTION}unsend:{id}"),
            Action::Dismiss(id) => format!("{ACTION}dismiss:{id}"),
            Action::Say(text) => format!("{ACTION}say:{text}"),
            Action::SaveFile(id) => format!("{ACTION}file:{id}"),
            Action::SaveAttachment { blob, name } => format!("{ACTION}attachment:{blob}:{name}"),
        }
    }
    pub fn parse(url: &str) -> Option<Self> {
        let (kind, rest) = url.strip_prefix(ACTION)?.split_once(':')?;
        let rest = rest.to_string();
        Some(match kind {
            "now" => Action::SendNow(rest),
            "unsend" => Action::Unsend(rest),
            "dismiss" => Action::Dismiss(rest),
            "say" => Action::Say(rest),
            "file" => Action::SaveFile(rest),
            "attachment" => {
                let (blob, name) = rest.split_once(':')?;
                Action::SaveAttachment { blob: blob.to_string(), name: name.to_string() }
            }
            _ => return None,
        })
    }
}

/// Builds one item's blocks. Rows are numbered in order, which is what keeps one open as the item
/// changes.
struct Builder<'a> {
    id: &'a str,
    context: Context<'a>,
    intl: &'a Intl,
    rows: usize,
    blocks: Vec<Block>,
    /// Levels of indent for what's being added, inside something open.
    depth: u32,
    /// When this item was made.
    at: Option<i64>,
}

impl Builder<'_> {
    fn add(&mut self, mut block: Block) {
        if self.blocks.is_empty() {
            block.above = 0;
        } else if block.above == 0 && block.cell.is_none() {
            block.above = GAP;
        }
        block.indent += self.depth;
        self.blocks.push(block);
    }
    fn add_tight(&mut self, mut block: Block) {
        block.indent += self.depth;
        self.blocks.push(block);
    }
    fn word(&self, message: &Msg) -> String {
        self.intl.format(message)
    }
    fn new_row(&mut self) -> (String, bool) {
        let key = format!("{}#{}", self.id, self.rows);
        self.rows += 1;
        let open = self.context.reveal || self.context.open.contains(&key);
        (key, open)
    }
    /// Says how old this item is at the end of a line, and in full when the pointer rests on the line.
    fn add_when(&self, block: &mut Block) {
        if let Some((age, full)) = when(self.at, self.context.now, self.intl) {
            block.text.push_str(" · ");
            let start = block.text.len();
            block.text.push_str(&age);
            block.spans.push(Span { range: start..block.text.len(), color: Some(QUIET), ..Span::default() });
            block.tip = Some(full);
        }
    }
    /// A line with who or what this is, and its Copy button.
    fn heading(&mut self, label: &str, color: Option<u32>, copy: Option<String>) {
        let mut block = Block::plain(clean::block(label).into_owned());
        block.spans.push(Span { range: 0..block.text.len(), bold: true, color, ..Span::default() });
        self.add_when(&mut block);
        block.copy = copy.filter(|c| !c.is_empty());
        self.add(block);
    }
    /// A small line that says when this was.
    fn when_line(&mut self) {
        if let Some((age, full)) = when(self.at, self.context.now, self.intl) {
            self.add(Block { size: Some(WHEN_SIZE), color: Some(QUIET), tip: Some(full), ..Block::plain(age) });
        }
    }
    /// A row that opens, with its first words strong: `label title`. Whether it's open.
    fn row(&mut self, label: &str, title: &str, flag: Option<(String, u32)>) -> bool {
        let (key, open) = self.new_row();
        let mut text = clean::block(label).into_owned();
        let mut spans = vec![Span { range: 0..text.len(), bold: true, ..Span::default() }];
        if let Some((flag, color)) = flag {
            text.push(' ');
            let start = text.len();
            text.push_str(&flag);
            spans.push(Span { range: start..text.len(), bold: true, color: Some(color), ..Span::default() });
        }
        if !title.is_empty() {
            text.push(' ');
            text.push_str(&clean::block(title));
        }
        self.add(Block {
            text,
            spans,
            row: Some(BlockRow { key, open: Some(open) }),
            one_line: true,
            ..Block::default()
        });
        open
    }
    fn inside(&mut self, fill: impl FnOnce(&mut Self)) {
        self.depth += 1;
        fill(self);
        self.depth -= 1;
    }
    fn markdown(&mut self, text: &str) {
        let end = text.floor_char_boundary(MAX_MESSAGE);
        self.add_read(markdown::blocks(&text[..end]));
    }
    /// Adds what Markdown became, with a card under a link to a shared file. A link that's all there is becomes its card.
    fn add_read(&mut self, blocks: Vec<Block>) {
        let mut cards = 0;
        for block in blocks {
            let links: Vec<(String, String)> = block
                .links
                .iter()
                .filter_map(|(range, url)| Some((shared_file_of(url)?, block.text.get(range.clone()).unwrap_or("").to_string())))
                .take(MAX_CARDS - cards)
                .collect();
            let alone = links.len() == 1 && block.links.first().is_some_and(|(range, _)| range.start == 0 && range.end == block.text.len());
            if !alone {
                self.add(limited(block));
            }
            cards += links.len();
            for (id, label) in links {
                self.file_card(&id, &label);
            }
        }
    }
    /// A shared file: its name, leading to its page, how large it is and who shared it, and a way to save it.
    fn file_card(&mut self, id: &str, label: &str) {
        let card = self.context.file_cards.get(id).cloned();
        let name = match &card {
            Some(FileCard::Known(file)) => file.name.clone(),
            _ if !label.is_empty() => label.to_string(),
            _ => self.word(&m::files_type_file()),
        };
        let name = clean::identifier(&name).into_owned();
        let end = name.len();
        self.add(Block {
            spans: vec![Span { range: 0..end, bold: true, underline: true, color: Some(LINK), ..Span::default() }],
            links: vec![(0..end, format!("#/files/{}", crate::route::encoded(id)))],
            ..Block::plain(name)
        });
        match card {
            Some(FileCard::Known(file)) => {
                let size = self.word(&words::file_size(self.intl, u64::try_from(file.bytes).unwrap_or(0)));
                let details = format!("{size} · {}", clean::identifier(&file.uploader));
                self.saving_line(&details, Action::SaveFile(id.to_string()));
            }
            Some(FileCard::Gone) => {
                let words = self.word(&m::files_gone());
                self.quiet(&words);
            }
            Some(FileCard::Failed) => {
                let words = self.word(&m::files_load_failed());
                self.quiet(&words);
            }
            None => {}
        }
    }
    /// Words, and a link after them that saves what they're about.
    fn saving_line(&mut self, words: &str, action: Action) {
        let download = self.word(&m::files_download());
        let text = format!("{} · {download}", clean::block(words));
        let start = text.len() - download.len();
        let end = text.len();
        self.add(Block {
            color: Some(QUIET),
            spans: vec![Span { range: start..end, underline: true, color: Some(LINK), ..Span::default() }],
            links: vec![(start..end, action.url())],
            ..Block::plain(text)
        });
    }
    fn quiet(&mut self, text: &str) {
        self.add(Block { color: Some(QUIET), ..plain(text) });
    }
    fn preformatted(&mut self, text: &str, color: Option<u32>) {
        self.add(Block { color, ..mono(text) });
    }
    /// Something the harness added: its name and first line, and the rest when opened.
    fn disclosure(&mut self, label: &str, preview: Option<&str>, body: &str) {
        let title = preview.map_or(String::new(), |p| tags::first_line(p).to_string());
        if self.row(label, &title, None) {
            self.inside(|s| s.add(plain(body)));
        }
    }
    /// An event: its name, a title, and its details when opened.
    fn card(&mut self, label: &str, title: &str, preview: Option<&str>, details: impl FnOnce(&mut Self)) {
        let open = self.row(label, title, None);
        if open {
            self.inside(details);
        } else if let Some(preview) = preview {
            let (first, _) = tags::first_sentence(preview);
            let first = title_text(&first, m::notification(), self.intl);
            self.inside(|s| s.add(Block { color: Some(QUIET), one_line: true, ..plain(&first) }));
        }
    }

    fn pieces(&mut self, list: &[Piece], as_markdown: bool) {
        for piece in list {
            match piece {
                Piece::Part(part) => self.attachment(part),
                Piece::Tag(tag) => self.tag(tag, list),
                Piece::Text(text) => {
                    if text.trim().is_empty() {
                        continue;
                    }
                    let text = text.strip_prefix('\n').unwrap_or(text).trim_end();
                    if as_markdown {
                        self.markdown(text);
                    } else {
                        self.add(plain(text));
                    }
                }
            }
        }
    }

    /// A picture with this name, or the name alone until there's a picture to show.
    fn picture_block(&self, blob: Option<&str>, name: &str) -> Block {
        let image = blob.and_then(|b| self.context.pictures.get(b)).cloned().flatten();
        let image_key = image.as_ref().and(blob).map(str::to_string);
        Block { color: Some(QUIET), image, image_key, ..plain(name) }
    }

    fn attachment(&mut self, part: &Part) {
        let name = match part {
            Part::Text(_) => return,
            Part::Image { .. } => self.word(&m::image()),
            Part::File { name, .. } if !name.is_empty() => name.clone(),
            Part::File { .. } => self.word(&m::image()),
        };
        let Part::File { content: Some(blob), .. } = part else {
            return self.add(self.picture_block(part.picture(), &name));
        };
        if part.picture().is_some() {
            self.add(self.picture_block(part.picture(), &name));
        }
        self.saving_line(&name, Action::SaveAttachment { blob: blob.clone(), name: suggested_name(&name) });
    }

    fn tag(&mut self, tag: &Tag, list: &[Piece]) {
        let name = tag.name.as_str();
        let body = tag.body.trim();
        if tags::NEVER_SHOWN.contains(&name) {
            return;
        }
        if let Some(label) = notification_label(name) {
            let label = self.word(&label);
            return self.internal_notification(tag, &label);
        }
        if let Some(label) = context_label(name) {
            let text = strip_ansi(&tag.body);
            let text = text.trim();
            if !text.is_empty() {
                let label = self.word(&label);
                let preview = (name != "in-app-browser-context").then_some(text);
                self.disclosure(&label, preview, text);
            }
            return;
        }
        match name {
            "task-notification" => return self.task_note(&tag.body),
            "cross-session-message" | "agent-message" | "webb3-message" | "webb3-task" | "webb3-task-notification" => {
                return self.markdown(body);
            }
            "webb3-post" => {
                if let Some(subject) = tag.attr("subject") {
                    self.add(Block {
                        spans: vec![Span { range: 0..subject.len(), bold: true, ..Span::default() }],
                        ..plain(subject)
                    });
                }
                return self.markdown(body);
            }
            "command-name" => {
                let args = list.iter().find_map(|p| match p {
                    Piece::Tag(t) if t.name == "command-args" => Some(t.body.trim()),
                    _ => None,
                });
                let slash = if body.starts_with('/') { "" } else { "/" };
                let line = match args.filter(|a| !a.is_empty()) {
                    Some(args) => format!("{slash}{body} {args}"),
                    None => format!("{slash}{body}"),
                };
                return self.add(mono(&line));
            }
            "bash-input" => return self.add(mono(&format!("! {body}"))),
            "local-command-stdout" | "local-command-stderr" | "bash-stdout" | "bash-stderr" => {
                let text = strip_ansi(body);
                if !text.trim().is_empty() {
                    self.preformatted(text.trim(), name.ends_with("stderr").then_some(FLAG));
                }
                return;
            }
            "pasted_content" => {
                let label = self.word(&m::pasted_text());
                return self.disclosure(&label, Some(body), body);
            }
            "heartbeat" => return self.heartbeat(&tag.body),
            "send_user_message_question_reply" => return self.answers(body),
            "webb3-user-answer" => return self.user_answer(tag),
            "webb3-user-action" => return self.user_action(tag),
            "webb3-user-completed" | "webb3-user-reply" => {
                if let Some(completion) = completion_of(tag) {
                    return self.completion(&completion);
                }
            }
            _ => {}
        }
        // webb3 wrote it but this client doesn't know it, or it isn't well formed: an event, its
        // details behind the chevron, never markup or the user's words.
        if name.starts_with("webb3-") {
            let label = self.word(&m::event());
            return self.internal_notification(tag, &label);
        }
        self.add(plain(body));
    }

    fn internal_notification(&mut self, tag: &Tag, label: &str) {
        let body = tag.body.trim();
        let todo = tag.attr("todo").filter(|t| is_todo_ref(t));
        let title = match tag.name.as_str() {
            "webb3-todo-due" => match todo {
                Some(todo) => self.word(&m::todo_named(todo, body)),
                None => body.to_string(),
            },
            "webb3-scout-report" | "webb3-scout-run" => tag.attr("scout").unwrap_or("").to_string(),
            _ => String::new(),
        };
        let title = if title.is_empty() { title } else { title_text(&title, m::notification(), self.intl) };
        let link = match (tag.name.as_str(), todo, tag.attr("task")) {
            ("webb3-todo-due", Some(todo), _) => Some(format!("#/todos/{}", &todo[1..])),
            ("webb3-scout-report", _, Some(task)) => Some(format!("#/s/{}", crate::route::encoded(task))),
            _ => None,
        };
        let open = self.linked_row(label, &title, link);
        if open {
            self.inside(|s| {
                if tag.name == "webb3-call" || tag.name == "webb3-call-ended" {
                    s.call_body(tag);
                } else {
                    s.markdown(body);
                }
            });
        }
    }

    /// A row that opens, with its first words strong and the rest leading somewhere if `link` says.
    fn linked_row(&mut self, label: &str, title: &str, link: Option<String>) -> bool {
        let (key, open) = self.new_row();
        let mut line = clean::block(label).into_owned();
        let mut spans = vec![Span { range: 0..line.len(), bold: true, ..Span::default() }];
        let mut links = Vec::new();
        if !title.is_empty() {
            line.push(' ');
            let start = line.len();
            line.push_str(&clean::block(title));
            if let Some(url) = link {
                spans.push(Span { range: start..line.len(), underline: true, color: Some(LINK), ..Span::default() });
                links.push((start..line.len(), url));
            }
        }
        self.add(Block { text: line, spans, links, row: Some(BlockRow { key, open: Some(open) }), one_line: true, ..Block::default() });
        open
    }

    /// A call's words, each with who said them, or what's said about it.
    fn call_body(&mut self, tag: &Tag) {
        let body = tag.body.trim();
        let summary = tags::field(body, "summary");
        if let Some(summary) = summary {
            self.markdown(summary);
        }
        let lines = call_lines(body);
        if lines.is_empty() && summary.is_none() {
            return self.markdown(body);
        }
        for (you, words) in lines {
            let who = self.word(&if you { m::you() } else { m::webb() });
            let start = who.len() + 2;
            let mut block = plain(&format!("{who}: {words}"));
            block.spans.push(Span { range: 0..start.min(block.text.len()), bold: true, ..Span::default() });
            self.add(block);
        }
    }

    /// The user's answer to what this agent asked through webb3's inbox. An approval is a decision, not a message: one
    /// line of what was decided, without what webb3 passes on to the agent.
    fn user_answer(&mut self, tag: &Tag) {
        let body = tag.body.trim();
        if tag.attr("kind") == Some("approval") {
            let denied = tag.attr("decision") == Some("denied");
            let line = tags::first_line(body);
            let what = line.strip_prefix("Not approved: ").or_else(|| line.strip_prefix("Approved: ")).unwrap_or(line);
            let said = if denied { m::you_denied(what) } else { m::you_allowed(what) };
            let word = self.word(&said);
            self.add(plain(&word));
            if denied {
                // A no may come with the user's reason, after a blank line.
                let why = body.split_once("\n\n").map_or("", |(_, why)| why.trim());
                if !why.is_empty() {
                    self.markdown(why);
                }
            }
            return;
        }
        let label = self.word(&m::inbox_answer());
        let mut block = plain(&label);
        let end = block.text.len();
        match tag.attr("id").filter(|id| !id.is_empty()) {
            Some(id) => {
                block.spans.push(Span { range: 0..end, bold: true, underline: true, color: Some(LINK), ..Span::default() });
                block.links.push((0..end, inbox_link(id)));
            }
            None => block.spans.push(Span { range: 0..end, bold: true, ..Span::default() }),
        }
        self.add_when(&mut block);
        self.add(block);
        self.markdown(body);
    }

    /// Something the user did with an Inbox item or a To-do. Only what its writer said gives it a title and a link.
    fn user_action(&mut self, tag: &Tag) {
        let (subject, route, from, to, at, via) = action_fields(tag);
        let fallback = m::inbox_or_todo();
        let title = title_text(subject.as_deref().unwrap_or(""), fallback, self.intl);
        let label = self.word(&action_word(to.as_deref().unwrap_or("")));
        let link = route.filter(|route| is_action_route(route));
        if self.linked_row(&label, &title, link) {
            self.inside(|s| match (&from, &to) {
                (Some(from), Some(to)) => {
                    s.add(plain(&format!("{from} → {to}")));
                    if let Some(at) = &at {
                        let word = s.word(&m::action_time(at.as_str()));
                        s.add(plain(&word));
                    }
                    if let Some(via) = &via {
                        let word = s.word(&m::action_via(via.as_str()));
                        s.add(plain(&word));
                    }
                }
                _ => s.markdown(tag.body.trim()),
            });
        }
    }

    /// The user completed or answered what a task asked of them: what they did, linked to the item; their own words;
    /// and behind a chevron what the task had asked, which is the task's text, not theirs.
    fn completion(&mut self, done: &Completion) {
        let line = |s: &mut Self, before: Msg, link_words: &str, url: String, after: &str| {
            let mut block = plain(&s.word(&before));
            block.text.push(' ');
            let start = block.text.len();
            block.text.push_str(&clean::block(link_words));
            let end = block.text.len();
            block.spans.push(Span { range: start..end, underline: true, color: Some(LINK), ..Span::default() });
            block.links.push((start..end, url));
            block.text.push_str(&clean::block(after));
            s.add(block);
        };
        match done {
            Completion::Todo { todo, done, title, note } => {
                let number = &todo[1..];
                let name = self.word(&m::todo_ref(todo.as_str()));
                let before = if *done { m::you_marked() } else { m::you_dropped() };
                let after = if *done { self.word(&m::marked_done(title.as_str())) } else { format!(": {title}") };
                line(self, before, &name, format!("#/todos/{number}"), &after);
                if let Some(note) = note {
                    self.markdown(note);
                }
            }
            Completion::Reply { id, needs, reply } => {
                line(self, m::you_replied_to(), needs, inbox_link(id), "");
                if !reply.is_empty() {
                    self.markdown(reply);
                }
            }
            Completion::Need { id, needs, asked, note } => {
                line(self, m::you_marked_done(), needs, inbox_link(id), "");
                if let Some(note) = note {
                    self.markdown(note);
                }
                if !asked.is_empty() {
                    let label = self.word(&m::request());
                    let (key, open) = self.new_row();
                    let title = tags::first_line(asked);
                    let mut text = label.clone();
                    let bold = text.len();
                    text.push(' ');
                    text.push_str(&clean::block(title));
                    self.add(Block {
                        text,
                        spans: vec![Span { range: 0..bold, bold: true, ..Span::default() }],
                        row: Some(BlockRow { key, open: Some(open) }),
                        one_line: true,
                        ..Block::default()
                    });
                    if open {
                        self.inside(|s| s.markdown(asked));
                    }
                }
            }
        }
    }

    /// Claude's own subagents and background commands.
    fn task_note(&mut self, body: &str) {
        let summary = tags::field(body, "summary");
        let status = tags::field(body, "status").unwrap_or("");
        let failed = status == "failed" || status == "killed";
        let ids: Vec<&str> = ["task-id", "tool-use-id", "output-file"].iter().filter_map(|k| tags::field(body, k)).collect();
        let human = |text: &str| ids.iter().fold(text.to_string(), |t, id| t.replace(id, ""));
        let named = summary.and_then(|s| {
            let (kind, rest) = s.split_once(" \"")?;
            let (name, state) = rest.split_once("\" ")?;
            matches!(kind, "Agent" | "Background command").then_some((kind, name, state))
        });
        let label = match named {
            Some((kind, _, state)) => {
                let state = if state.starts_with("is waiting") { self.word(&m::waiting_word()) } else { title_text(state, m::notification(), self.intl) };
                if kind == "Agent" { self.word(&m::task_state(state.as_str())) } else { self.word(&m::command_state(state.as_str())) }
            }
            None if failed => self.word(&m::task_failed()),
            None => self.word(&m::task_update()),
        };
        let title = human(named.map_or(summary.unwrap_or(""), |n| n.1));
        let title = if title.trim().is_empty() { String::new() } else { title_text(&title, m::notification(), self.intl) };
        let result = tags::field(body, "result").map(human);
        let (note, event) = (tags::field(body, "note"), tags::field(body, "event"));
        let no_details = summary.is_none() && result.is_none();
        self.card(&label, &title, result.as_deref(), |s| {
            if let Some(summary) = summary {
                s.add(plain(summary));
            }
            if let Some(note) = note {
                s.add(plain(note));
            }
            if let Some(event) = event {
                s.preformatted(&strip_ansi(event), None);
            }
            if let Some(result) = &result {
                s.markdown(result);
            }
            if no_details {
                s.add(plain(&tags::without_fields(body)));
            }
        });
    }

    fn heartbeat(&mut self, body: &str) {
        let text = tags::field(body, "instructions").or(tags::field(body, "message")).or(tags::field(body, "decision"));
        if let Some(text) = text {
            let label = self.word(&m::automation());
            let text = text.to_string();
            if self.row(&label, "", None) {
                self.inside(|s| s.add(plain(&text)));
            }
        }
    }

    /// Codex: the user's answers to questions the agent asked.
    fn answers(&mut self, body: &str) {
        let Ok(Value::Array(list)) = serde_json::from_str::<Value>(body) else {
            return self.add(plain(body));
        };
        for answer in &list {
            if let Some(question) = answer.get("question").and_then(Value::as_str) {
                self.quiet(question);
            }
            self.add(plain(answer.get("answer").and_then(Value::as_str).unwrap_or("")));
        }
    }

    fn user(&mut self, message: &UserMessage) {
        for (parts, sender) in joined(message) {
            let source = Source { webb3: sender.is_some(), worktree: message.worktree, harness: message.origin == "system" };
            self.user_part(&parts, source, message);
        }
    }

    fn user_part(&mut self, parts: &[Part], source: Source, message: &UserMessage) {
        let list = pieces(parts, source);
        let report = list.iter().find_map(|p| match p {
            Piece::Tag(t) if t.name == "webb3-task-notification" && t.attr("name").is_some_and(|n| !n.is_empty()) => Some(t),
            _ => None,
        });
        if let Some(report) = report {
            return self.task_report(report);
        }
        let answer = list.iter().find_map(|p| match p {
            Piece::Tag(t) if t.name == "webb3-user-answer" => Some(t),
            _ => None,
        });
        if let Some(answer) = answer {
            return self.user_answer(answer);
        }
        let Some((peer, label)) = sender_label(&message.origin, &list, self.intl) else {
            if visible(&list) {
                let notification = list.iter().any(is_notification);
                let before = self.blocks.len();
                self.pieces(&list, false);
                if !notification {
                    for block in &mut self.blocks[before..] {
                        if block.color.is_none() {
                            block.color = Some(QUIET);
                        }
                    }
                }
            }
            return;
        };
        let text = user_text(&list);
        let collapsed = list.iter().find_map(|p| match p {
            Piece::Tag(t) if peer && COLLAPSED.contains(&t.name.as_str()) => Some(t),
            _ => None,
        });
        if let Some(tag) = collapsed {
            return self.peer_card(tag, &list, text);
        }
        let color = if peer { AGENT } else { YOU };
        self.heading(&label, Some(color), Some(text));
        self.pieces(&list, peer);
    }

    /// Another task's message: who sent it, linked to its task, and its text once opened.
    fn peer_card(&mut self, tag: &Tag, list: &[Piece], text: String) {
        let name = tag.attr("name").filter(|n| !n.is_empty());
        let name = name.map_or_else(|| self.word(&m::another_task()), |n| title_text(n, m::another_task(), self.intl));
        let place: Vec<&str> = ["machine", "harness"].iter().filter_map(|k| tag.attr(k)).filter(|v| !v.is_empty()).collect();
        let label = self.word(&m::message_from());
        let (key, open) = self.new_row();
        let mut line = format!("{label} ");
        let start = line.len();
        line.push_str(&clean::block(&name));
        let end = line.len();
        let mut spans = vec![Span { range: 0..start, bold: true, ..Span::default() }];
        let mut links = Vec::new();
        if let Some(id) = tag.attr("id").filter(|i| !i.is_empty()) {
            spans.push(Span { range: start..end, underline: true, color: Some(LINK), ..Span::default() });
            links.push((start..end, format!("#/s/{id}")));
        }
        if !place.is_empty() {
            line.push(' ');
            let from = line.len();
            line.push_str(&clean::block(&place.join(" · ")));
            spans.push(Span { range: from..line.len(), color: Some(QUIET), ..Span::default() });
        }
        let mut block = Block {
            text: line,
            spans,
            links,
            copy: (!text.is_empty()).then_some(text),
            row: Some(BlockRow { key, open: Some(open) }),
            one_line: true,
            ..Block::default()
        };
        self.add_when(&mut block);
        self.add(block);
        if open {
            self.inside(|s| s.pieces(list, true));
        }
    }

    /// A task this agent started, reporting back: what happened, its title, and its first sentence
    /// with the rest behind a chevron.
    fn task_report(&mut self, tag: &Tag) {
        let status = tag.attr("status").unwrap_or("");
        let waiting: i64 = ["running", "waiting"].iter().filter_map(|k| tag.attr(k)?.parse::<i64>().ok()).sum();
        let kind = if status == "update" {
            if waiting > 0 {
                self.word(&m::task_update_waiting(waiting))
            } else {
                self.word(&m::task_update())
            }
        } else {
            let word = self.word(&notice_word(status));
            self.word(&m::task_state(word.as_str()))
        };
        let body = tag.body.trim();
        self.heading(&kind, None, Some(body.to_string()));
        let title = title_text(tag.attr("name").unwrap_or(""), m::task(), self.intl);
        let mut block = plain(&title);
        if let Some(id) = tag.attr("id").filter(|i| !i.is_empty()) {
            let end = block.text.len();
            block.spans.push(Span { range: 0..end, underline: true, color: Some(LINK), ..Span::default() });
            block.links.push((0..end, format!("#/s/{id}")));
        }
        self.add(block);
        if body.is_empty() {
            return;
        }
        let (first, more) = tags::first_sentence(body);
        let first = title_text(&first, m::notification(), self.intl);
        if !more {
            return self.add(plain(&first));
        }
        if self.row(&first, "", None) {
            self.inside(|s| s.markdown(body));
        }
    }

    fn agent(&mut self, parts: &[Part]) {
        let text: Vec<String> = parts
            .iter()
            .filter_map(|p| match p {
                Part::Text(t) => Some(tags::trailing_heartbeat(t).0.trim().to_string()),
                _ => None,
            })
            .filter(|t| !t.is_empty())
            .collect();
        let label = self.word(&m::agent());
        self.heading(&label, Some(AGENT), Some(text.join("\n\n")));
        // Files its image tags show appear where the text puts them.
        let named: Vec<&Part> = parts.iter().filter(|p| matches!(p, Part::File { path, blob: Some(_), .. } if !path.is_empty())).collect();
        for part in parts {
            let Part::Text(text) = part else {
                if !named.contains(&part) {
                    self.attachment(part);
                }
                continue;
            };
            let (text, heartbeat) = tags::trailing_heartbeat(text);
            let files = |path: &str, words: &str| {
                named.iter().find_map(|p| match p {
                    Part::File { path: own, name, .. } if own == path => {
                        Some(self.picture_block(p.picture(), if words.is_empty() { name } else { words }))
                    }
                    _ => None,
                })
            };
            let end = text.floor_char_boundary(MAX_MESSAGE);
            let blocks = markdown::blocks_with(&text[..end], Some(&files));
            self.add_read(blocks);
            if let Some(heartbeat) = heartbeat {
                self.heartbeat(heartbeat);
            }
        }
    }

    fn tool(&mut self, call: &ToolCall) {
        let ours = call.webb3_tool().is_some();
        let label = match call.kind.as_str() {
            _ if ours => String::from("webb3"),
            "exec" => self.word(&m::kind_run()),
            "read" => self.word(&m::kind_read()),
            "edit" => self.word(&m::kind_edit()),
            "search" => self.word(&m::kind_search()),
            "fetch" => self.word(&m::kind_fetch()),
            "webSearch" => self.word(&m::kind_web_search()),
            "subagent" => self.word(&m::agent()),
            "plan" => self.word(&m::kind_plan()),
            "ask" => self.word(&m::kind_ask()),
            "mcp" if !call.server.is_empty() => call.server.clone(),
            "mcp" => self.word(&m::kind_mcp()),
            _ => call.name.clone(),
        };
        let flag = match call.status.as_str() {
            "running" => Some((self.word(&m::running()), QUIET)),
            "failed" => Some((self.word(&m::failed()), FLAG)),
            "interrupted" => Some((self.word(&m::stopped()), FLAG)),
            "declined" => Some((self.word(&m::declined()), FLAG)),
            _ => None,
        };
        let title = if ours { self.agent_row_title(call) } else { strip_ansi(&tool_title(call)) };
        let open = self.row(&label, tags::first_line(&title), flag);
        // What the agent looked at shows without opening the call.
        let pictures: Vec<&Part> = call.output.iter().filter(|p| p.picture().is_some()).collect();
        if !pictures.is_empty() {
            self.inside(|s| pictures.iter().for_each(|p| s.attachment(p)));
        }
        if let Some(child) = &call.child_session {
            let words = self.word(&m::open_agent());
            let end = words.len();
            self.inside(|s| {
                s.add(Block {
                    spans: vec![Span { range: 0..end, underline: true, color: Some(LINK), ..Span::default() }],
                    links: vec![(0..end, format!("#/s/{child}"))],
                    ..plain(&words)
                });
            });
        }
        if open {
            self.inside(|s| {
                if ours {
                    s.agent_tool_body(call);
                } else {
                    s.tool_body(call);
                }
            });
        }
    }

    fn tool_body(&mut self, call: &ToolCall) {
        if let Some(input) = &call.input {
            self.add(Block { background: Some(CODE_BACKGROUND), ..mono(input) });
        }
        for (path, diff) in &call.changes {
            self.add(Block { color: Some(QUIET), ..mono(path) });
            if let Some(diff) = diff {
                self.diff(diff);
            }
        }
        let failed = call.status == "failed";
        for part in &call.output {
            let Part::Text(text) = part else {
                if part.picture().is_none() {
                    self.attachment(part);
                }
                continue;
            };
            let (text, reminders) = tags::tool_text(&strip_ansi(text));
            if !text.is_empty() {
                self.preformatted(&text, failed.then_some(FLAG));
            }
            for reminder in reminders {
                let label = self.word(&m::system_reminder());
                self.disclosure(&label, Some(&reminder), &reminder);
            }
        }
        if let Some(code) = call.exit.filter(|c| *c != 0) {
            let text = self.word(&m::exit_code(code));
            self.quiet(&text);
        }
    }

    fn diff(&mut self, diff: &str) {
        let diff = truncated(diff);
        let mut first = true;
        for line in diff.split('\n') {
            let background = if line.starts_with('+') {
                ADDED
            } else if line.starts_with('-') {
                REMOVED
            } else if line.starts_with("@@") {
                HUNK
            } else {
                CODE_BACKGROUND
            };
            let block = Block { background: Some(background), flush: true, ..mono(if line.is_empty() { " " } else { line }) };
            if first {
                self.add(block);
                first = false;
            } else {
                self.add_tight(block);
            }
        }
    }
}

/// A tool's words: its title, or for one titled only with its name, what it was given.
fn tool_title(call: &ToolCall) -> String {
    let tool = if call.kind == "mcp" { call.name.rsplit("__").next().unwrap_or(&call.name) } else { &call.name };
    let bare = call.title == call.name || call.title == tool || call.title == format!("{} {tool}", call.server);
    if !bare {
        return call.title.clone();
    }
    let hint = call.hint.as_str();
    if call.kind == "mcp" {
        return format!("{tool} {hint}").trim().to_string();
    }
    hint.to_string()
}

/// A To-do's name in a message: `A12`.
fn is_todo_ref(text: &str) -> bool {
    text.strip_prefix('A').is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

fn inbox_link(id: &str) -> String {
    format!("#/?item=i:{}", crate::route::encoded(id))
}

/// `(you, words)` of a call's text, from its `User: …` and `You, by voice: …` lines. A line that's neither goes with the
/// one before it. The fast backend's own summary isn't words said on the call.
fn call_lines(body: &str) -> Vec<(bool, String)> {
    let mut lines: Vec<(bool, String)> = Vec::new();
    for raw in body.lines() {
        if raw.starts_with("Fast assistant's request: ") || raw.starts_with("<summary>") {
            continue;
        }
        if let Some(words) = raw.strip_prefix("User:") {
            lines.push((true, words.trim_start().to_string()));
        } else if let Some(words) = raw.strip_prefix("You, by voice:") {
            lines.push((false, words.trim_start().to_string()));
        } else if let Some((_, words)) = lines.last_mut().filter(|_| !raw.trim().is_empty()) {
            words.push('\n');
            words.push_str(raw);
        }
    }
    lines.retain(|(_, words)| !words.trim().is_empty());
    lines
}

/// What the user did with something a task asked of them, from a tag that says what it needs to.
enum Completion {
    Need { id: String, needs: String, asked: String, note: Option<String> },
    Todo { todo: String, done: bool, title: String, note: Option<String> },
    Reply { id: String, needs: String, reply: String },
}

fn completion_of(tag: &Tag) -> Option<Completion> {
    const NOTE: &str = "\n\nYour user's note: ";
    let body = tag.body.trim();
    if tag.name == "webb3-user-reply" {
        return Some(Completion::Reply { id: tag.attr("id")?.to_string(), needs: tag.attr("needs")?.to_string(), reply: body.to_string() });
    }
    let (text, note) = match body.rfind(NOTE) {
        Some(at) => (body[..at].trim(), Some(body[at + NOTE.len()..].trim()).filter(|n| !n.is_empty()).map(str::to_string)),
        None => (body, None),
    };
    if tag.attr("kind") == Some("need")
        && let (Some(id), Some(needs)) = (tag.attr("id"), tag.attr("needs"))
    {
        return Some(Completion::Need { id: id.to_string(), needs: needs.to_string(), asked: text.to_string(), note });
    }
    let todo = tag.attr("todo").filter(|t| is_todo_ref(t))?;
    let done = match tag.attr("status")? {
        "done" => true,
        "dropped" => false,
        _ => return None,
    };
    Some(Completion::Todo { todo: todo.to_string(), done, title: text.to_string(), note })
}

/// `(subject, route, from, to, at, via)`. Only what the tag's writer said, or the exact sentence older servers wrote,
/// says what this was about: nothing's taken from an agent's words.
#[allow(clippy::type_complexity)]
fn action_fields(tag: &Tag) -> (Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>) {
    let attr = |name: &str| tag.attr(name).map(str::to_string);
    if tag.attr("version") == Some("1") {
        return (attr("subject"), attr("route"), attr("from"), attr("to"), attr("at"), attr("via"));
    }
    let old = || {
        let rest = tag.body.trim().strip_prefix("The user changed [")?;
        let (subject, rest) = rest.split_once("](")?;
        let (route, rest) = rest.split_once("): ")?;
        let (from, rest) = rest.split_once(" → ")?;
        let (to, rest) = rest.split_once(" at ")?;
        let (at, via) = rest.split_once(" via ")?;
        let via = via.strip_suffix('.')?;
        let lower = |word: &str| word.bytes().all(|b| b.is_ascii_lowercase());
        if !route.starts_with("#/") || route.contains(char::is_whitespace) || !lower(from) || !lower(to) || !lower(via) || at.contains(char::is_whitespace) {
            return None;
        }
        // Older Inbox observations have no human title: their ids aren't to be shown.
        let subject = if subject.starts_with("Inbox item ") { "Inbox item" } else { subject };
        Some((Some(subject.to_string()), Some(route.to_string()), Some(from.to_string()), Some(to.to_string()), Some(at.to_string()), Some(via.to_string())))
    };
    old().unwrap_or_default()
}

fn action_word(to: &str) -> Msg {
    match to {
        "answered" => m::action_answered(),
        "done" | "completed" | "dismissed" => m::action_completed(),
        "open" => m::action_reopened(),
        "skipped" => m::action_skipped(),
        "dropped" => m::action_dropped(),
        "approved" => m::action_approved(),
        "denied" => m::action_denied(),
        _ => m::action_updated(),
    }
}

/// Internal routes only, so that a malformed tag can't make its title lead elsewhere.
fn is_action_route(route: &str) -> bool {
    if let Some(number) = route.strip_prefix("#/todos/") {
        return !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
    }
    let rest = route.strip_prefix("#/?item=").and_then(|r| r.strip_prefix("i:").or_else(|| r.strip_prefix("i%3A")).or_else(|| r.strip_prefix("i%3a")));
    rest.is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

/// A question of Claude's own question tool, answered.
struct Asked {
    header: String,
    question: String,
    options: Vec<String>,
    answer: String,
}

/// Claude's own question tool, answered: each question with the person's answer.
fn answered(call: &ToolCall) -> Option<Vec<Asked>> {
    if call.kind != "ask" || call.status != "completed" {
        return None;
    }
    let answers = call.given.get("answers").filter(|a| a.is_object())?;
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    let list: Vec<_> = crate::api::rows(&call.given, "questions")
        .iter()
        .filter_map(|q| {
            let question = text(q, "question");
            let answer = answers.get(&question)?.as_str()?.to_string();
            let options = crate::api::rows(q, "options").iter().map(|o| text(o, "label")).filter(|l| !l.is_empty()).collect();
            Some(Asked { header: text(q, "header"), question, options, answer })
        })
        .collect();
    (!list.is_empty()).then_some(list)
}

fn is_sent_files(call: &ToolCall) -> bool {
    call.name == "SendUserFile" && call.status != "failed"
}

/// Whether this goes in a run of tools and thinking between messages, which share one time.
pub fn in_run(item: &Item) -> bool {
    match &item.body {
        ItemBody::Reasoning { text } => !text.is_empty(),
        ItemBody::Tool(call) => !call.is_next_step() && !is_agent_action(call) && !is_sent_files(call),
        _ => false,
    }
}

impl Builder<'_> {
    fn reasoning(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let label = self.word(&m::thinking());
        let line = tags::first_line(text).trim_matches(|c: char| matches!(c, '#' | '*' | '_') || c.is_whitespace()).to_string();
        let (key, open) = self.new_row();
        let mut words = clean::block(&label).into_owned();
        let bold = words.len();
        if !open && !line.is_empty() {
            words.push(' ');
            words.push_str(&clean::block(&line));
        }
        self.add(Block {
            text: words,
            spans: vec![Span { range: 0..bold, bold: true, ..Span::default() }],
            row: Some(BlockRow { key, open: Some(open) }),
            one_line: true,
            ..Block::default()
        });
        if open {
            self.inside(|s| s.markdown(text));
        }
    }

    fn plan(&mut self, entries: &[(String, String)]) {
        for (text, status) in entries {
            let mut block = plain(text);
            let end = block.text.len();
            block.indent = 1;
            match status.as_str() {
                "completed" | "done" => {
                    block.marker = String::from("[x]");
                    block.color = Some(QUIET);
                }
                "inProgress" | "in_progress" | "running" => {
                    block.marker = String::from("[ ]");
                    block.spans.push(Span { range: 0..end, bold: true, ..Span::default() });
                }
                _ => block.marker = String::from("[ ]"),
            }
            if self.blocks.is_empty() {
                self.add(block);
            } else {
                self.add_tight(block);
            }
        }
    }

    fn notice(&mut self, text: &str, code: &str, level: &str) {
        if code == "command" {
            let list = pieces(&[Part::Text(text.to_string())], Source { harness: true, ..Source::default() });
            return self.pieces(&list, false);
        }
        let color = match level {
            "warning" => WARNING,
            "error" => FLAG,
            _ => QUIET,
        };
        self.add(Block { color: Some(color), ..plain(&strip_ansi(text)) });
    }

    /// Files the agent sent the user, on its side like its messages.
    fn sent_files(&mut self, call: &ToolCall) {
        let caption = call.given.get("caption").and_then(Value::as_str).map_or("", str::trim).to_string();
        let label = self.word(&m::agent());
        self.heading(&label, Some(AGENT), (!caption.is_empty()).then(|| caption.clone()));
        if !caption.is_empty() {
            self.markdown(&caption);
        }
        // Still sending: the files it named.
        if call.output.is_empty() {
            for name in crate::api::rows(&call.given, "files").iter().filter_map(Value::as_str) {
                self.attachment(&Part::File { name: name.to_string(), path: name.to_string(), blob: None, content: None });
            }
        }
        for part in call.output.iter().filter(|p| matches!(p, Part::File { path, .. } if !path.is_empty())) {
            self.attachment(part);
        }
    }

    /// The agent's questions, each with the options it offered and the one picked.
    fn answered_questions(&mut self, list: &[Asked]) {
        let label = self.word(&if list.len() == 1 { m::question() } else { m::questions() });
        let copy: Vec<String> = list.iter().map(|asked| self.word(&m::answer_copied(asked.question.as_str(), asked.answer.as_str()))).collect();
        self.heading(&label, None, Some(copy.join("\n\n")));
        for Asked { header, question, options, answer } in list {
            if !header.is_empty() {
                self.quiet(header);
            }
            self.markdown(question);
            // Several choices come joined with ", ", and anything else is the person's own text.
            let parts: Vec<&str> = if options.contains(answer) { vec![answer.as_str()] } else { answer.split(", ").collect() };
            let own = !parts.iter().all(|p| options.iter().any(|o| o == p));
            for option in options {
                let picked = !own && parts.contains(&option.as_str());
                let mut block = plain(option);
                block.indent = 1;
                block.marker = String::from(if picked { "[x]" } else { "[ ]" });
                if picked {
                    block.spans.push(Span { range: 0..block.text.len(), bold: true, ..Span::default() });
                }
                self.add_tight(block);
            }
            if own {
                let word = self.word(&m::answer());
                self.quiet(&word);
                self.add(plain(answer));
            }
        }
    }

    /// The box the desktop app shows at the end of a turn: the recap, and while it's the latest thing in the task, the
    /// question with what can be said to it.
    fn next_step(&mut self, call: &ToolCall) {
        let given = &call.given;
        let text = |key: &str| given.get(key).and_then(Value::as_str).filter(|t| !t.trim().is_empty());
        if let Some(recap) = text("recap") {
            self.add(plain(recap));
        }
        let Some(ask) = text("ask") else { return };
        let mut asked = plain(ask);
        asked.spans.push(Span { range: 0..asked.text.len(), bold: true, ..Span::default() });
        self.add(asked);
        if !self.context.answerable {
            return;
        }
        let buttons: Vec<(String, String)> = crate::api::rows(given, "actions")
            .iter()
            .filter_map(|action| {
                if let Some(kind) = action.get("action").and_then(Value::as_str) {
                    let (label, message) = app_action(kind)?;
                    return Some((self.word(&label), self.word(&message)));
                }
                let label = action.get("label").and_then(Value::as_str).filter(|l| !l.is_empty())?;
                let message = action.get("message").and_then(Value::as_str).filter(|l| !l.is_empty()).unwrap_or(label);
                Some((label.to_string(), message.to_string()))
            })
            .collect();
        if !buttons.is_empty() {
            let actions: Vec<(String, Action)> = buttons.into_iter().map(|(label, message)| (label, Action::Say(message))).collect();
            self.action_line(&actions);
        }
    }

    /// A line of things that can be done, each a link.
    fn action_line(&mut self, actions: &[(String, Action)]) {
        let mut block = Block::default();
        for (label, action) in actions {
            if !block.text.is_empty() {
                block.text.push_str("   ");
            }
            let start = block.text.len();
            block.text.push_str(&clean::block(label));
            let end = block.text.len();
            block.spans.push(Span { range: start..end, underline: true, color: Some(LINK), ..Span::default() });
            block.links.push((start..end, action.url()));
        }
        if !block.text.is_empty() {
            self.add(block);
        }
    }
}

fn app_action(kind: &str) -> Option<(Msg, Msg)> {
    Some(match kind {
        "commit" => (m::step_commit(), m::step_commit_message()),
        "create_pr" => (m::step_create_pr(), m::step_create_pr_message()),
        "merge" => (m::step_merge(), m::step_merge_message()),
        "fix_ci" => (m::step_fix_ci(), m::step_fix_ci_message()),
        "address_comments" => (m::step_comments(), m::step_comments_message()),
        "resolve_conflicts" => (m::step_conflicts(), m::step_conflicts_message()),
        "verify" => (m::step_verify(), m::step_verify_message()),
        _ => return None,
    })
}

/// One item as a section of the document. `None` for one with nothing to show.
pub fn section(item: &Item, context: Context) -> Option<Section> {
    let mut built = Builder { id: &item.id, context, intl: context.intl, rows: 0, blocks: Vec::new(), depth: 0, at: item.created_at };
    match &item.body {
        ItemBody::User(message) => built.user(message),
        ItemBody::Agent { parts } => built.agent(parts),
        ItemBody::Tool(call) if call.is_next_step() => built.next_step(call),
        ItemBody::Tool(call) if is_agent_action(call) => built.agent_action(call),
        ItemBody::Tool(call) if is_sent_files(call) => built.sent_files(call),
        ItemBody::Tool(call) => match answered(call) {
            Some(list) => {
                built.at = item.completed_at.or(item.created_at);
                built.answered_questions(&list);
            }
            None => built.tool(call),
        },
        ItemBody::Notice { text, code, level } => built.notice(text, code, level),
        ItemBody::Reasoning { text } => built.reasoning(text),
        ItemBody::Plan { entries } => built.plan(entries),
        ItemBody::Compaction => {
            let word = built.word(&m::compacted());
            built.add(Block { color: Some(QUIET), align: Align::Center, ..plain(&word) });
        }
    }
    // An answered question has said when, on its card.
    let has_when = matches!(&item.body, ItemBody::Tool(call) if answered(call).is_some());
    if context.ends_run && in_run(item) && !has_when {
        built.when_line();
    }
    (!built.blocks.is_empty()).then(|| Section { key: item.id.clone(), blocks: built.blocks })
}

/// The key of the section showing text as it's written.
pub fn stream_key(stream: &str) -> String {
    format!("stream:{stream}")
}

/// Text being written, which comes out as the message it will be; thinking and output stay closed unless opened.
pub fn stream_section(stream: &Stream, context: Context) -> Option<Section> {
    let key = stream_key(&stream.id);
    let mut built = Builder { id: &key, context, intl: context.intl, rows: 0, blocks: Vec::new(), depth: 0, at: None };
    match stream.kind.as_str() {
        "text" => {
            let label = built.word(&m::agent());
            built.heading(&label, Some(AGENT), None);
            let end = stream.text.floor_char_boundary(MAX_MESSAGE);
            for block in markdown::blocks(&stream.text[..end]) {
                built.add(limited(block));
            }
        }
        "reasoning" => {
            let label = built.word(&m::thinking());
            if built.row(&label, "", None) {
                built.inside(|s| s.markdown(&stream.text));
            }
        }
        _ => {
            let label = built.word(&m::output());
            if built.row(&label, "", None) {
                built.inside(|s| s.preformatted(&strip_ansi(&stream.text), None));
            }
        }
    }
    let blocks = built.blocks;
    Some(Section { key, blocks })
}

/// The key of a waiting send's section.
pub fn send_key(command: &str) -> String {
    format!("send:{command}")
}

fn send_status(status: &SendStatus) -> Msg {
    match status {
        SendStatus::NotDelivered(None) => m::not_delivered(),
        SendStatus::NotDelivered(Some(why)) => m::not_delivered_because(why.as_str()),
        SendStatus::Unsending => m::unsending(),
        SendStatus::CouldntUnsend(None) => m::couldnt_unsend(),
        SendStatus::CouldntUnsend(Some(why)) => m::couldnt_unsend_because(why.as_str()),
        SendStatus::Error(why) => m::plain_words(why.as_str()),
        SendStatus::SendNowFailed(None) => m::send_now_failed(),
        SendStatus::SendNowFailed(Some(why)) => m::send_now_failed_because(why.as_str()),
        SendStatus::QueuedForCompaction => m::queued_compaction(),
        SendStatus::WaitingForCodex => m::waiting_for_codex(),
        SendStatus::QueuedForStep => m::queued_step(),
        SendStatus::Sending => m::sending(),
    }
}

/// A send on its way, under the thread. An event webb3 delivers, a check-in or a wake-up, shows as it will once delivered,
/// never as the user's raw text.
pub fn send_section(command: &Command, row: &SendRow, context: Context) -> Section {
    let key = send_key(&command.id);
    let mut built = Builder { id: &key, context, intl: context.intl, rows: 0, blocks: Vec::new(), depth: 0, at: None };
    let id = command.client_message_id.clone().unwrap_or_default();
    let text = command.text();
    let composed = command.from_webb3();
    let list = pieces(&[Part::Text(text.clone())], Source { webb3: composed, ..Source::default() });
    let from = sender_label("", &list, context.intl);
    let not_delivered = matches!(row.status, SendStatus::NotDelivered(_));
    let mut actions: Vec<(String, Action)> = Vec::new();
    if row.cancel_delivery {
        actions.push((built.word(&m::cancel_delivery()), Action::Dismiss(id.clone())));
    }
    if from.is_none() && composed && visible(&list) {
        built.pieces(&list, false);
        if not_delivered {
            let word = built.word(&m::not_delivered());
            built.quiet(&word);
        }
        built.action_line(&actions);
        let blocks = built.blocks;
        return Section { key, blocks };
    }
    if row.send_now {
        actions.push((built.word(&m::send_now()), Action::SendNow(id.clone())));
    }
    if row.unsend {
        actions.push((built.word(&m::unsend()), Action::Unsend(id.clone())));
    }
    if row.dismiss {
        actions.push((built.word(&m::dismiss()), Action::Dismiss(id)));
    }
    let (peer, label) = from.unwrap_or_else(|| (false, built.word(&m::you())));
    let status = built.word(&send_status(&row.status));
    let color = if peer { AGENT } else { YOU };
    built.heading(&label, Some(color), None);
    let problem = matches!(row.status, SendStatus::NotDelivered(_) | SendStatus::CouldntUnsend(_) | SendStatus::Error(_) | SendStatus::SendNowFailed(_));
    built.add(Block { color: Some(if problem { FLAG } else { QUIET }), ..plain(&status) });
    built.action_line(&actions);
    for part in parts_of(command.content()) {
        built.attachment(&part);
    }
    if peer {
        built.pieces(&list, true);
    } else if !text.is_empty() {
        built.add(plain(&text));
    }
    let blocks = built.blocks;
    Section { key, blocks }
}

/// What the task is doing now.
pub fn activity_section(label: &str) -> Section {
    Section { key: String::from(ACTIVITY), blocks: vec![Block { color: Some(QUIET), ..plain(label) }] }
}
/// The section that says what the task is doing now, which stays last.
pub const ACTIVITY: &str = "activity";
/// The section with what's running in the background.
pub const BACKGROUND: &str = "background";

/// What's running in the background, behind a chevron: its output, and whatever's known of how it was started.
pub fn background_section(tasks: &[BackgroundTask], count: i64, context: Context) -> Section {
    let mut built = Builder { id: BACKGROUND, context, intl: context.intl, rows: 0, blocks: Vec::new(), depth: 0, at: None };
    let label = built.word(&m::background_running(count));
    let titles: Vec<&str> = tasks.iter().map(|t| t.title.as_str()).collect();
    let single = count == 1 && tasks.len() == 1;
    let open = built.row(&label, &titles.join(" · "), None);
    if open {
        built.inside(|s| {
            if single {
                s.background_body(&tasks[0]);
                return;
            }
            if tasks.is_empty() {
                let word = s.word(&m::background_unknown());
                s.quiet(&word);
            }
            for task in tasks {
                if s.row(&task.title, "", None) {
                    s.inside(|s| s.background_body(task));
                }
            }
        });
    }
    Section { key: String::from(BACKGROUND), blocks: built.blocks }
}

impl Builder<'_> {
    fn background_body(&mut self, task: &BackgroundTask) {
        if let Some(cwd) = &task.cwd {
            self.quiet(cwd);
        }
        if let Some(command) = &task.command {
            self.add(Block { background: Some(CODE_BACKGROUND), ..mono(command) });
        }
        if task.output_truncated {
            let word = self.word(&m::recent_output());
            self.quiet(&word);
        }
        if task.output.is_empty() {
            let word = self.word(&m::no_output());
            self.quiet(&word);
        } else {
            self.preformatted(&strip_ansi(&task.output), None);
        }
    }
}

/// What an approval holds, as an Inbox item shows it and the transcript's card does: what it's for, the tool and machine,
/// and each field before and after.
pub fn approval_blocks(item: &crate::api::InboxItem, intl: &Intl) -> Vec<Block> {
    let open = BTreeSet::new();
    let pictures = Pictures::new();
    let file_cards = FileCards::new();
    let context = Context { open: &open, pictures: &pictures, file_cards: &file_cards, intl, now: None, ends_run: false, answerable: false, reveal: false };
    let mut built = Builder { id: &item.id, context, intl, rows: 0, blocks: Vec::new(), depth: 0, at: None };
    let title = built.word(&m::tool_approval());
    built.heading(&title, None, None);
    built.markdown(&item.text);
    let Some(held) = &item.held else { return built.blocks };
    let place: Vec<&str> = [held.tool.as_deref(), held.machine.as_deref()].into_iter().flatten().collect();
    if !place.is_empty() {
        built.quiet(&place.join(" · "));
    }
    if let Some(disclosure) = &held.disclosure {
        built.add(plain(&disclosure.title));
        for field in &disclosure.fields {
            let line = built.word(&if field.changed { m::field_changed(field.label.as_str()) } else { m::field_unchanged(field.label.as_str()) });
            built.heading(&line, None, None);
            if field.changed {
                let before = built.word(&m::before());
                built.quiet(&before);
                built.add(Block { background: Some(CODE_BACKGROUND), ..plain(&field.before) });
                let after = built.word(&m::after());
                built.quiet(&after);
                built.add(Block { background: Some(CODE_BACKGROUND), ..plain(&field.after) });
            } else {
                built.add(Block { background: Some(CODE_BACKGROUND), ..plain(&field.before) });
            }
        }
    }
    built.blocks
}

/// What Find looks through in an item: what its author wrote, without the context the harness added, tools or thinking.
pub fn find_text(item: &Item, intl: &Intl) -> String {
    match &item.body {
        ItemBody::Agent { parts } => {
            let words: Vec<String> = parts
                .iter()
                .filter_map(|p| if let Part::Text(t) = p { Some(tags::trailing_heartbeat(t).0.trim().to_string()) } else { None })
                .filter(|t| !t.is_empty())
                .collect();
            markdown::plain_text(&words.join("\n\n"))
        }
        ItemBody::User(message) => {
            let mut out = Vec::new();
            for (parts, sender) in joined(message) {
                let source = Source { webb3: sender.is_some(), worktree: message.worktree, harness: message.origin == "system" };
                let list = pieces(&parts, source);
                let words = user_text(&list);
                let peer = sender_label(&message.origin, &list, intl).is_some_and(|(peer, _)| peer);
                out.push(if peer { markdown::plain_text(&words) } else { words });
            }
            out.join("\n\n")
        }
        _ => String::new(),
    }
}

/// The messages of a conversation as Markdown, for the clipboard.
pub fn conversation_text(items: &[Item], agent_name: &str, intl: &Intl) -> String {
    let mut out = Vec::new();
    for item in items {
        match &item.body {
            ItemBody::User(message) => {
                for (parts, sender) in joined(message) {
                    let source = Source { webb3: sender.is_some(), worktree: message.worktree, harness: message.origin == "system" };
                    let list = pieces(&parts, source);
                    let text = user_text(&list);
                    if let Some((_, label)) = sender_label(&message.origin, &list, intl).filter(|_| !text.is_empty()) {
                        out.push(format!("**{label}**\n\n{text}"));
                    }
                }
            }
            ItemBody::Agent { parts } => {
                let words: Vec<String> = parts
                    .iter()
                    .filter_map(|p| if let Part::Text(t) = p { Some(tags::trailing_heartbeat(t).0.trim().to_string()) } else { None })
                    .filter(|t| !t.is_empty())
                    .collect();
                if !words.is_empty() {
                    out.push(format!("**{agent_name}**\n\n{}", words.join("\n\n")));
                }
            }
            ItemBody::Tool(call) => {
                if let Some(list) = answered(call) {
                    let said: Vec<String> = list.iter().map(|asked| intl.format(&m::answer_copied(asked.question.as_str(), asked.answer.as_str()))).collect();
                    out.push(format!("**{agent_name}**\n\n{}", said.join("\n\n")));
                } else if is_sent_files(call)
                    && let Some(caption) = call.given.get("caption").and_then(Value::as_str).map(str::trim).filter(|c| !c.is_empty())
                {
                    out.push(format!("**{agent_name}**\n\n{caption}"));
                }
            }
            _ => {}
        }
    }
    out.join("\n\n")
}
