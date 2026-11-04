//! What each transcript item shows, as the web client's `ItemView.tsx` has it: messages from people
//! and tasks, the events webb3 and harnesses add, and tool calls as rows that open. Anything webb3
//! wrote that this client doesn't know shows as an event with its text behind a chevron, so a newer
//! server never shows markup here. Cards the web client draws for its own tools aren't here yet;
//! those calls show as ordinary tool rows.
use alloc::{string::{String, ToString}, vec::Vec};
use crate::api::{Item, ItemBody, Part, ToolCall, UserMessage};
use crate::markdown::{self, CODE_BACKGROUND};
use crate::tags::{self, Segment, Source, Tag};
use crate::text::strip_ansi;
use crate::m;
use oscar_intl::Intl;
use oscar_text::{Span, clean};
use oscar_ui::Msg;
use oscar_ui::widgets::{Block, BlockRow, Picture, Section};
use serde_json::Value;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::sync::Arc;

/// The pictures asked for, by blob: `None` while one is on its way, or if it can't be shown.
pub type Pictures = BTreeMap<String, Option<Arc<Picture>>>;

const YOU: u32 = 0xb0281e;
const AGENT: u32 = 0x1f5f9e;
const QUIET: u32 = 0x5f5f5f;
const FLAG: u32 = 0xb0281e;
const LINK: u32 = 0x1f5f9e;
const ADDED: u32 = 0xdcf3dc;
const REMOVED: u32 = 0xf8dcdc;
const HUNK: u32 = 0xe3e6f2;
const GAP: u32 = 4;
/// How much of one block of text is laid out.
const MAX_BLOCK: usize = 16 << 10;
/// Longest title on a card, in bytes.
const MAX_TITLE: usize = 240;

fn truncated(text: &str) -> String {
    if text.len() <= MAX_BLOCK {
        return text.to_string();
    }
    format!("{}…", &text[..text.floor_char_boundary(MAX_BLOCK)])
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
    if !message.merged || texts.len() < 2 {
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

/// Builds one item's blocks. Rows are numbered in order, which is what keeps one open as the item
/// changes.
struct Builder<'a> {
    id: &'a str,
    open: &'a BTreeSet<String>,
    pictures: &'a Pictures,
    intl: &'a Intl,
    rows: usize,
    blocks: Vec<Block>,
    /// Levels of indent for what's being added, inside something open.
    depth: u32,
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
    /// A line with who or what this is, and its Copy button.
    fn heading(&mut self, label: &str, color: Option<u32>, copy: Option<String>) {
        let mut block = Block::plain(clean::block(label).into_owned());
        block.spans.push(Span { range: 0..block.text.len(), bold: true, color, ..Span::default() });
        block.copy = copy.filter(|c| !c.is_empty());
        self.add(block);
    }
    /// A row that opens, with its first words strong: `label title`. Whether it's open.
    fn row(&mut self, label: &str, title: &str, flag: Option<(String, u32)>) -> bool {
        let key = format!("{}#{}", self.id, self.rows);
        self.rows += 1;
        let open = self.open.contains(&key);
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
        for block in markdown::blocks(&truncated(text)) {
            self.add(block);
        }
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
        let image = blob.and_then(|b| self.pictures.get(b)).cloned().flatten();
        Block { color: Some(QUIET), image, ..plain(name) }
    }

    fn attachment(&mut self, part: &Part) {
        let name = match part {
            Part::Text(_) => return,
            Part::Image { .. } => self.word(&m::image()),
            Part::File { name, .. } if !name.is_empty() => name.clone(),
            Part::File { .. } => self.word(&m::image()),
        };
        self.add(self.picture_block(part.picture(), &name));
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
        let title = match tag.name.as_str() {
            "webb3-todo-due" => body.to_string(),
            "webb3-scout-report" | "webb3-scout-run" => tag.attr("scout").unwrap_or("").to_string(),
            _ => String::new(),
        };
        let title = if title.is_empty() { title } else { title_text(&title, m::notification(), self.intl) };
        let open = self.row(label, &title, None);
        if open {
            self.inside(|s| s.markdown(body));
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
        let key = format!("{}#{}", self.id, self.rows);
        self.rows += 1;
        let open = self.open.contains(&key);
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
        self.add(Block {
            text: line,
            spans,
            links,
            copy: (!text.is_empty()).then_some(text),
            row: Some(BlockRow { key, open: Some(open) }),
            one_line: true,
            ..Block::default()
        });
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
            let blocks = markdown::blocks_with(&truncated(text), Some(&files));
            for block in blocks {
                self.add(block);
            }
            if let Some(heartbeat) = heartbeat {
                self.heartbeat(heartbeat);
            }
        }
    }

    fn tool(&mut self, call: &ToolCall) {
        let label = match call.kind.as_str() {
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
        let title = strip_ansi(&tool_title(call));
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
            self.inside(|s| s.tool_body(call));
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

/// One item as a section of the document. `None` for one with nothing to show.
pub fn section(item: &Item, open: &BTreeSet<String>, pictures: &Pictures, intl: &Intl) -> Option<Section> {
    let mut built = Builder { id: &item.id, open, pictures, intl, rows: 0, blocks: Vec::new(), depth: 0 };
    match &item.body {
        ItemBody::User(message) => built.user(message),
        ItemBody::Agent { parts } => built.agent(parts),
        ItemBody::Tool(call) => built.tool(call),
        ItemBody::Notice { text, code } => {
            if code == "command" {
                let list = pieces(&[Part::Text(text.clone())], Source { harness: true, ..Source::default() });
                built.pieces(&list, false);
            } else {
                built.quiet(&strip_ansi(text));
            }
        }
    }
    (!built.blocks.is_empty()).then(|| Section { key: item.id.clone(), blocks: built.blocks })
}

/// The task a route opens, from a link such as `#/s/12%3Aab`.
pub fn task_of_route(route: &str) -> Option<String> {
    let rest = route.strip_prefix("#/s/")?;
    let id = rest.split(['?', '/']).next().filter(|id| !id.is_empty())?;
    let bytes = id.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = (bytes[at] == b'%').then(|| id.get(at + 1..at + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        match hex {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}
