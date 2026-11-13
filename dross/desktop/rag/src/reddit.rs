//! Reddit's own writing, before the Markdown reader sees it, and where a Reddit address
//! leads.
//!
//! Reddit's additions to Markdown aren't Markdown, and its links are addresses Rag can
//! often show itself. Both are settled here: [text] turns the marks into ordinary
//! Markdown, [link] says where an address goes. Nothing here draws or lays out anything.

use crate::api;
use crate::m;
use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::ops::Range;
use oscar_intl::Intl;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

/// A text with Reddit's marks turned into Markdown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Text {
    /// What to hand to the Markdown reader.
    pub source: String,
    /// What the spoilers hid, in the order they came. The index in this list is the `N`
    /// of the `rag:spoiler/ID/N` that stands in for them, so opening one is a lookup.
    pub hidden: Vec<String>,
}

/// The longest thing a spoiler hides. Past this it isn't a passage, it's a post.
const MAX_HIDDEN: usize = 20_000;
/// The longest thing a superscript holds.
const MAX_RAISED: usize = 200;
/// The longest name that can be a group's or a user's.
const MAX_NAME: usize = 32;

/// Reddit's marks in a post's or a comment's own words, turned into ordinary Markdown:
/// `^word` and `^(several words)` become the words, since there is no superscript;
/// `>!hidden!<` becomes a link that says `Spoiler` and keeps the words for when it is
/// opened; a bare `r/name`, `/r/name`, `u/name` or `/u/name` becomes a link that opens
/// it in Rag. `id` is the fullname of the thing the words belong to, which is what a
/// spoiler in them is looked up by.
///
/// Nothing inside code, a link or raw HTML is touched: a group named in a command is a
/// group named in a command, and a link already says where it leads.
pub fn text(source: &str, id: &str, intl: &Intl) -> Text {
    text_open(source, id, intl, &|_| false)
}

/// The same, with the spoilers a person has already opened written as what they hide, in
/// place of the link that says `Spoiler` (1.7). `open` is asked by which spoiler it is
/// among the ones in these words, which is the `N` of the address the link would have had.
pub fn text_open(source: &str, id: &str, intl: &Intl, open: &dyn Fn(usize) -> bool) -> Text {
    let mut out = Text::default();
    let mut from = 0;
    for own in own(source) {
        // A part that starts before where we are is one we've already copied.
        if own.start < from || own.end > source.len() || own.start >= own.end {
            continue;
        }
        marks(&source[from..own.start], id, intl, open, &mut out);
        out.source.push_str(&source[own.clone()]);
        from = own.end;
    }
    marks(&source[from..], id, intl, open, &mut out);
    out
}

/// The parts of a text that mean exactly what they say: code, a link with its own
/// address, and a block of raw HTML, which the reader shows as words. In order, and none
/// inside another, because that is how the reader will see them too. A tag here and there
/// is not one of them: the words around it are still being read.
fn own(source: &str) -> Vec<Range<usize>> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut parts: Vec<Range<usize>> = Vec::new();
    // A code block, a link or an HTML block is read from its start to its end; a code
    // span and a run of HTML are one event each.
    let mut open: Vec<usize> = Vec::new();
    for (event, at) in Parser::new_ext(source, options).into_offset_iter() {
        match event {
            Event::Code(_) => parts.push(at),
            Event::Start(
                Tag::CodeBlock(_) | Tag::Link { .. } | Tag::Image { .. } | Tag::HtmlBlock,
            ) => {
                open.push(at.start);
            }
            Event::End(TagEnd::CodeBlock | TagEnd::Link | TagEnd::Image | TagEnd::HtmlBlock) => {
                if let Some(start) = open.pop() {
                    parts.push(start..at.end);
                }
            }
            _ => {}
        }
    }
    parts.sort_by_key(|part| part.start);
    // A part inside the one before it adds nothing: a code span in a link is part of
    // the link, and the link is longer.
    parts.dedup_by(|part, last| part.start >= last.start && part.end <= last.end);
    parts
}

/// A mark that was read: the words it is written with, the words it stands for, and
/// where it ends.
struct Mark {
    /// What the mark covers, from its first character to past its last.
    at: Range<usize>,
    /// The words it is worth: a superscript's, a spoiler's, a name's.
    words: Range<usize>,
    /// What it names, for a group or a user.
    kind: Option<&'static str>,
}
impl Mark {
    /// The words it stands for, in the text it was read from.
    fn held<'a>(&self, text: &'a str) -> &'a str {
        &text[self.words.clone()]
    }
}

/// The marks in one run of text that is none of those things.
fn marks(text: &str, id: &str, intl: &Intl, open: &dyn Fn(usize) -> bool, out: &mut Text) {
    let bytes = text.as_bytes();
    // What's been read with nothing to say about it.
    let mut plain = 0;
    let mut at = 0;
    while at < bytes.len() {
        let mark = match bytes[at] {
            b'^' => raised(bytes, at),
            b'>' => hidden_at(bytes, at),
            b'r' | b'u' | b'/' => named_at(bytes, at),
            _ => None,
        };
        let Some(mark) = mark else {
            at += 1;
            continue;
        };
        out.source.push_str(&text[plain..at]);
        match mark.kind {
            // `^word` and `^(several words)`: the words, and no caret (1.7).
            None if bytes[at] == b'^' => marks(mark.held(text), id, intl, open, out),
            // `>!hidden!<`: a link that says `Spoiler`, and the words kept for it; once
            // opened, the words in its place (1.7).
            None => {
                let at = out.hidden.len();
                let held = mark.held(text).to_string();
                if open(at) {
                    out.source.push_str(&held);
                } else {
                    out.hidden.push(held);
                    out.source.push_str(&written(
                        &intl.format(&m::spoiler()),
                        &format!("rag:spoiler/{id}/{at}"),
                    ));
                }
            }
            // A bare `r/name` or `u/name`: a link that opens it in Rag. The words are
            // what was written, so a `/` a person typed is still there.
            Some(kind) => out.source.push_str(&written(
                &text[mark.at.clone()],
                &format!("rag:{kind}{}", mark.held(text)),
            )),
        }
        at = mark.at.end;
        plain = at;
    }
    out.source.push_str(&text[plain..]);
}

/// The words of a mark, leading where Rag itself can go.
fn written(words: &str, to: &str) -> String {
    format!("[{words}]({to})")
}

/// Whether a `^` here is Reddit's, and what it holds.
fn raised(bytes: &[u8], at: usize) -> Option<Mark> {
    let (words, end) = match bytes.get(at + 1) {
        // `^(several words)`, which ends at the bracket, and is no mark at all without
        // one to close it.
        Some(b'(') => {
            let end = closing(bytes, at + 2, b')')?;
            // A mark of nothing is not a mark, and neither is one of a whole post.
            if end == at + 2 || end - (at + 2) > MAX_RAISED {
                return None;
            }
            (at + 2..end, end + 1)
        }
        // `^word`, which ends at the next space.
        Some(byte) if !byte.is_ascii_whitespace() && *byte != b'^' => {
            let mut end = at + 1;
            while bytes
                .get(end)
                .is_some_and(|byte| !byte.is_ascii_whitespace())
            {
                end += 1;
            }
            (at + 1..end, end)
        }
        _ => return None,
    };
    Some(Mark {
        at: at..end,
        words,
        kind: None,
    })
}

/// Whether a `>!` here opens a spoiler, and what it hides.
fn hidden_at(bytes: &[u8], at: usize) -> Option<Mark> {
    if bytes.get(at + 1) != Some(&b'!') {
        return None;
    }
    // The `!` of the `!<` that ends it.
    let end = closing(bytes, at + 2, b'!')?;
    let words = at + 2..end;
    // A mark of nothing is a pair of marks that never met, and neither is one that
    // holds more than a passage.
    if bytes.get(end + 1) != Some(&b'<') || words.is_empty() || words.len() > MAX_HIDDEN {
        return None;
    }
    Some(Mark {
        at: at..end + 2,
        words,
        kind: None,
    })
}

/// Whether an `r/`, `u/`, `/r/` or `/u/` here names a group or a user.
fn named_at(bytes: &[u8], at: usize) -> Option<Mark> {
    let kind = match bytes.get(at) {
        // `/r/` and `/u/` are how people write them too (1.7).
        Some(b'/') => match bytes.get(at + 1) {
            Some(b'r') if bytes.get(at + 2) == Some(&b'/') => "r/",
            Some(b'u') if bytes.get(at + 2) == Some(&b'/') => "u/",
            _ => return None,
        },
        Some(b'r') if bytes.get(at + 1) == Some(&b'/') => "r/",
        Some(b'u') if bytes.get(at + 1) == Some(&b'/') => "u/",
        _ => return None,
    };
    let name = at + if bytes[at] == b'/' { 3 } else { 2 };
    let len = name_len(bytes, name, kind == "u/");
    // A name of none is not a name, nor is one in the middle of a word, nor one longer
    // than any name Reddit has — which is a sentence, not a name.
    if len == 0
        || len == MAX_NAME
        || !before(bytes, at)
        || bytes
            .get(name + len)
            .is_some_and(|byte| names_it(*byte, kind == "u/"))
    {
        return None;
    }
    let ok = match kind {
        "r/" => api::single_ok,
        _ => api::user_ok,
    }(core::str::from_utf8(bytes.get(name..name + len)?).ok()?);
    ok.is_some().then(|| Mark {
        at: at..name + len,
        words: name..name + len,
        kind: Some(kind),
    })
}

/// Whether the byte before this one is where a word ends: nothing, a space, or a mark of
/// its own. A letter, a digit, a `.`, a `-` or a `/` before it means this is the middle
/// of something — a domain, a path, a word with an `r/` in it.
fn before(bytes: &[u8], at: usize) -> bool {
    let Some(byte) = at.checked_sub(1).map(|at| bytes[at]) else {
        return true;
    };
    byte.is_ascii_whitespace()
        || matches!(
            byte,
            b'(' | b'['
                | b'{'
                | b'<'
                | b'*'
                | b'_'
                | b'~'
                | b'"'
                | b'\''
                | b'`'
                | b'|'
                | b':'
                | b';'
                | b','
                | b'!'
                | b'?'
        )
}

/// How long a name is.
fn name_len(bytes: &[u8], at: usize, user: bool) -> usize {
    let mut len = 0;
    while len < MAX_NAME
        && bytes
            .get(at + len)
            .is_some_and(|byte| names_it(*byte, user))
    {
        len += 1;
    }
    len
}

/// Whether this byte is part of a name: letters, digits and `_`, and `-` as well for a
/// user, since Reddit spells some names that way.
fn names_it(byte: u8, user: bool) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || (user && byte == b'-')
}

/// Where a link leads, as far as Rag can go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// A group, which opens in the groups pane.
    Group(String),
    /// A user, the same.
    User(String),
    /// A post: its group, its id, and the comment to stop at, when the address names one.
    Post {
        group: String,
        link: String,
        at: Option<String>,
    },
    /// A passage a spoiler hid, at this place among the ones in that thing.
    Spoiler { id: String, at: usize },
    /// The thread's comment sort.
    Sort,
    /// Somewhere Rag can't show. Its address goes in the Link dialog (1.7).
    Outside(String),
}

/// Where a link leads. Rag's own `rag:` targets, and Reddit's addresses for a group, a
/// user, a post or a comment. Everything else is [Link::Outside], an address that only
/// looks like Reddit's included: `reddit.com.evil.test` is not Reddit.
pub fn link(href: &str) -> Link {
    let href = href.trim();
    if let Some(rest) = strip(href, "rag:") {
        return inside(rest);
    }
    reddit(href).unwrap_or_else(|| Link::Outside(href.to_string()))
}

/// One of Rag's own targets: `r/NAME`, `u/NAME`, `post/GROUP/LINK_ID`, `spoiler/ID/N`,
/// `sort`. One that isn't shaped right leads nowhere, and is shown as an address.
fn inside(target: &str) -> Link {
    let (kind, rest) = target.split_once('/').unwrap_or((target, ""));
    let named = |ok: Option<()>, link: Link| ok.map(|_| link);
    let read = match kind {
        "sort" if rest.is_empty() => Some(Link::Sort),
        "r" => named(api::group_ok(rest), Link::Group(rest.to_string())),
        "u" => named(api::user_ok(rest), Link::User(rest.to_string())),
        // A post, and the comment to stop at after it, which a link may name.
        "post" => {
            let (path, at) = rest.split_once('#').unwrap_or((rest, ""));
            let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
            match parts.as_slice() {
                [group, link] if api::group_ok(group).is_some() && api::link_ok(link).is_some() => {
                    Some(Link::Post {
                        group: (*group).to_string(),
                        link: (*link).to_string(),
                        at: (!at.is_empty()).then(|| at.to_string()),
                    })
                }
                _ => None,
            }
        }
        "spoiler" => match rest.split_once('/') {
            Some((id, at)) if api::thing_ok(id).is_some() => {
                at.parse::<usize>().ok().map(|at| Link::Spoiler {
                    id: id.to_string(),
                    at,
                })
            }
            _ => None,
        },
        _ => None,
    };
    // What isn't one of these leads nowhere, and is shown as the address it is.
    read.unwrap_or_else(|| Link::Outside(format!("rag:{target}")))
}

/// The pages of a group that are still the group (1.5).
const SORTS: [&str; 4] = ["hot", "new", "top", "rising"];

/// Where a Reddit address leads, or nothing when it isn't one.
fn reddit(href: &str) -> Option<Link> {
    let rest = strip_scheme(href)?;
    let (path, query, at) = path_of(rest)?;
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    // A post, and the comment to stop at: its own address names it in its path, in a
    // fragment, or asks for it as `?comment=`.
    let post = |group: &str, link: &str, rest: &[&str]| -> Option<Link> {
        api::group_ok(group)?;
        api::link_ok(link)?;
        let in_path = rest
            .iter()
            .copied()
            .find(|part| api::thing_ok(part).is_some());
        let in_query = query
            .split('&')
            .find_map(|pair| strip(pair, "comment="))
            .filter(|id| api::thing_ok(id).is_some());
        let at = in_path.or(in_query).or(at).map(str::to_string);
        Some(Link::Post {
            group: group.to_string(),
            link: link.to_string(),
            at,
        })
    };
    match parts.as_slice() {
        // A group, at its own page or at one of its sorts.
        ["r", group] => api::group_ok(group).map(|_| Link::Group((*group).to_string())),
        ["r", group, sort] if SORTS.contains(sort) => {
            api::group_ok(group).map(|_| Link::Group((*group).to_string()))
        }
        ["r", group, "comments", link, rest @ ..] => post(group, link, rest),
        ["user" | "u", name] => api::user_ok(name).map(|_| Link::User((*name).to_string())),
        _ => None,
    }
}

/// An address without its scheme, or nothing if it has none to be read with.
fn strip_scheme(href: &str) -> Option<&str> {
    ["https://", "http://", "//"]
        .iter()
        .find_map(|scheme| strip(href, scheme))
}

/// The path and query of an address, when its host is Reddit's and nothing else. A
/// fragment is not part of where a link leads.
fn path_of(rest: &str) -> Option<(&str, &str, Option<&str>)> {
    let (host, path) = rest.split_once('/')?;
    // A user info or a port is not part of a host's name.
    let host = host
        .rsplit('@')
        .next()
        .unwrap_or(host)
        .split(':')
        .next()
        .unwrap_or("");
    let host = host.to_ascii_lowercase();
    // Only Reddit's own hosts: `reddit.com.evil.test` ends with something else, and a
    // short `redd.it` link has no group in it to ask with.
    let reddit = host == "reddit.com" || host.ends_with(".reddit.com");
    let (path, fragment) = path.split_once('#').unwrap_or((path, ""));
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    // A fragment naming a comment is part of where the link leads, and nothing else is.
    let fragment = fragment.strip_prefix("/").unwrap_or(fragment);
    let at = api::thing_ok(fragment).is_some().then_some(fragment);
    reddit.then_some((path, query, at))
}

/// What follows a prefix, when the text starts with it, whatever its case.
fn strip<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

/// Where a byte next appears at or after `from`.
fn closing(bytes: &[u8], from: usize, want: u8) -> Option<usize> {
    (from..bytes.len()).find(|at| bytes[*at] == want)
}
