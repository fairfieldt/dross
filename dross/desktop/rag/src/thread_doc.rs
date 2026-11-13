//! The reading pane: a thread and the read marks, as the sections of a `Document` (1.6).
//!
//! Like `rows`, this asks for nothing and draws nothing. It is given a thread, the read
//! state and the time, and returns sections — one for the post, one above the comments,
//! and one per top-level comment, so that a vote, a collapse or a branch that arrived
//! reshapes that section and no other (2.7).

use crate::{
    age,
    api::{Distinguished, Kind, Node, Post, Shown, Thing},
    m,
    model::{self, Path, Thread},
    read::Read,
    reddit,
    request::CommentSort,
    rows,
};
use alloc::{
    collections::BTreeMap,
    format,
    string::{String, ToString},
    sync::Arc,
    vec,
    vec::Vec,
};
use core::ops::Range;
use oscar_intl::Intl;
use oscar_text::{Span, clean};
use oscar_ui::{
    Theme,
    widgets::{Block, BlockRow, Picture, Section, fit},
};

/// Past this depth a comment stays where it is, and its line says whose it answers (1.6).
pub const DEEPEST: u32 = 6;
/// The room around the reading pane's text (1.6).
pub const PADDING: u32 = 16;
/// The tallest a picture is shown, however tall it is (1.7).
pub const TALLEST: u32 = 480;
/// The largest picture qoi offers (2.2). A document is given this as its picture bounds: a
/// picture is never drawn larger than it is, so this only lets it be larger than a thumbnail.
pub const WIDEST: u32 = 960;
/// What the row in a marked post's place is, and what its activation says (1.7).
pub const SHOW: &str = "show-picture";
/// The title (1.6).
const TITLE: u32 = 18;
/// What a comment's author line is said with, and what a heading is said with.
const SMALLER: u32 = 2;

/// The section a post and its own words are in.
pub fn post_key() -> &'static str {
    "post"
}
/// The section with the rule, the heading and the sort.
pub fn head_key() -> &'static str {
    "comments-head"
}
/// The section a top-level comment is in.
pub fn key(id: &str) -> String {
    format!("c/{id}")
}
/// What the reading pane says when there's nothing to read yet (1.6).
pub fn none_key() -> &'static str {
    "none"
}

/// What's in every section, besides the thread: the time, the words, the colors.
pub struct Ctx<'a> {
    pub read: &'a Read,
    /// What time it is, if the machine was told (2.5). Without it nothing says an age.
    pub now: Option<i64>,
    pub intl: &'a Intl,
    pub theme: &'a Theme,
    /// An address too long for the line, shortened the way the toolkit cuts one: keeping
    /// the beginning and the end, dropping the middle (1.6). Only the window knows how
    /// wide the reading pane is.
    pub cut: &'a dyn Fn(&str) -> String,
    /// How wide the reading pane's text is, in pixels: what a picture is scaled to fit, and
    /// the width a place is kept for one that hasn't arrived (1.7). Zero before the first
    /// frame, when there is nothing to measure against.
    pub text_width: u32,
    /// What's been asked about this post's pictures, and what's been decoded of them (1.7).
    pub media: Media<'a>,
    /// The passages a person has opened, which are shown as what they hide (1.7).
    pub spoilers: &'a model::Spoilers,
}

/// What the window knows about the pictures of the post being read (1.7). The model keeps
/// what has been asked; the decoded ones are in the picture cache, which the window holds and
/// the picture window shares.
pub struct Media<'a> {
    pub asked: &'a model::Pictures,
    /// The pictures already decoded, by the address they were asked for. Only what is here
    /// can be shown; the window looks these up before it asks for a document.
    pub decoded: &'a BTreeMap<String, Arc<Picture>>,
}

/// Every section of the reading pane, top to bottom (1.6).
pub fn sections(thread: &Thread, ctx: &Ctx) -> Vec<Section> {
    // A thread opened from an address has no post to say anything about yet (1.9): the
    // answer brings the post with the comments, and until then there is nothing to show.
    if thread.state == model::ThreadState::Seeking {
        return vec![Section {
            key: none_key().to_string(),
            blocks: vec![Block::plain(ctx.intl.format(&m::read_opening()))],
        }];
    }
    let mut out = vec![post(thread, ctx), head(thread, ctx)];
    for (at, thing) in thread.comments.iter().enumerate() {
        match thing {
            Thing::Comment(node) => out.push(Section {
                key: key(&node.id),
                blocks: under(node, 0, None, Path(vec![at]), thread, ctx),
            }),
            // A marker between top-level comments is a section of its own: its answer is
            // put back in that place and nowhere else (2.2).
            Thing::More(_) => out.push(Section {
                key: Path(vec![at]).key(),
                blocks: held(Path(vec![at]), thread, ctx),
            }),
        }
    }
    if thread.comments.is_empty() {
        // While they're on their way the post says so itself; an empty thread says it
        // here (1.6).
        if thread.state == crate::model::ThreadState::Part {
            return out;
        }
        out.push(Section {
            key: none_key().to_string(),
            blocks: vec![Block::plain(ctx.intl.format(&m::no_comments()))],
        });
    }
    out
}

/// The post: its title, who and where and when, and its own words (1.6).
pub fn post(thread: &Thread, ctx: &Ctx) -> Section {
    let post = &thread.post;
    let said = clean::display(&post.title).into_owned();
    let mut blocks = vec![Block {
        size: Some(TITLE),
        spans: bold(&said),
        text: said,
        ..Block::default()
    }];
    blocks.extend(header(post, ctx));
    blocks.extend(markdown(&post.selftext, &post.id, ctx));
    blocks.extend(media(post, ctx));
    // What the listing already had is shown at once, with the words that say the rest
    // is coming (1.6).
    if thread.state == crate::model::ThreadState::Part {
        blocks.push(Block::plain(ctx.intl.format(&m::read_loading())));
    }
    Section {
        key: post_key().to_string(),
        blocks,
    }
}

/// The header block: on the panel color, in detail-size text, one line to each thing it
/// says (1.6).
fn header(post: &Post, ctx: &Ctx) -> Vec<Block> {
    let muted = ctx.theme.detail_ink;
    let mut lines: Vec<Line> = Vec::new();
    let mut from = Line::new(muted);
    from.word(&ctx.intl.format(&m::head_from()), None, false);
    from.space();
    from.lead(
        &format!("u/{}", post.author),
        &format!("rag:u/{}", post.author),
        ctx.theme.link,
    );
    lines.push(from);
    let mut group = Line::new(muted);
    group.word(&ctx.intl.format(&m::head_group()), None, false);
    group.space();
    group.lead(&post.sub, &format!("rag:r/{}", post.sub), ctx.theme.link);
    lines.push(group);
    // Posted · how old · how many points · how many comments, and what the post is
    // marked as, at the end (1.6).
    let mut posted = Line::new(muted);
    posted.word(&ctx.intl.format(&m::head_posted()), None, false);
    posted.space();
    if let Some(at) = age::since(post.created, ctx.now) {
        posted.word(&ctx.intl.format(&age::long(at)), None, false);
    }
    posted.gap();
    // A vote the user gave shows in the points themselves (1.8).
    posted.word(
        &ctx.intl.format(&m::detail_points(post.score)),
        rows::voted(post.likes, ctx.theme),
        false,
    );
    posted.gap();
    posted.word(
        &ctx.intl.format(&m::detail_comments(post.comments as i64)),
        None,
        false,
    );
    if post.pinned() {
        posted.gap();
        posted.word(&ctx.intl.format(&m::pinned()), None, false);
    }
    match post.distinguished {
        Distinguished::None => {}
        Distinguished::Moderator | Distinguished::Admin => {
            posted.gap();
            posted.word(&said(&post.distinguished, ctx), None, false);
        }
    }
    lines.push(posted);
    // A link post says where it goes, cut in the middle if it's long (1.6).
    if let Some(url) = post.is_link().then(|| post.url.clone()).flatten() {
        let mut link = Line::new(muted);
        link.word(&ctx.intl.format(&m::head_link()), None, false);
        link.space();
        // What's copied is the whole address, however the line shows it (1.6).
        link.lead(&(ctx.cut)(&url), &url, ctx.theme.link);
        // Shown cut, copied whole (1.6).
        lines.push(link);
        let shown = lines.pop().expect("the link line was just added");
        let mut block = panel(&shown, ctx);
        block.one_line = true;
        block.copy = Some(url);
        let mut out: Vec<Block> = lines.iter().map(|line| panel(line, ctx)).collect();
        out.push(block);
        return out;
    }
    lines.iter().map(|line| panel(line, ctx)).collect()
}

/// What the post carries with its words (1.7): a picture, a gallery's first, or the still of
/// a video. Nothing here fetches anything; it says what is there and what to ask for.
fn media(post: &Post, ctx: &Ctx) -> Vec<Block> {
    let offered = post.media.shown();
    if offered.is_empty() {
        return Vec::new();
    }
    // For a post marked over 18 nothing is fetched or shown until a person asks, and then
    // that holds for the session (1.7).
    if post.over18 && !ctx.media.asked.revealed(&post.id) {
        let mut line = Line::new(ctx.theme.link);
        line.word(&ctx.intl.format(&m::show_picture()), None, false);
        let mut block = line.block();
        block.row = Some(BlockRow {
            key: SHOW.to_string(),
            open: None,
        });
        return vec![block];
    }
    let mut out = picture(offered[0], ctx);
    // A gallery shows its first picture and says which of them that is. The rest are
    // fetched only when shown, which is in the picture window (1.7).
    if offered.len() > 1 {
        let mut line = Line::new(ctx.theme.detail_ink);
        line.word(
            &ctx.intl.format(&m::gallery_count(1, offered.len() as i64)),
            None,
            false,
        );
        out.push(caption(&line, ctx));
    }
    // A video, an embed, or something hosted somewhere qoi won't fetch: the still, a line
    // saying what it is, and a link to it. Rag plays nothing (1.7).
    if matches!(post.kind, Kind::Video | Kind::Embed | Kind::External) {
        let mut line = Line::new(ctx.theme.detail_ink);
        // What it is. qoi's `media` has no provider's name in it, so a video says `Video`
        // and anything else says where it comes from, which is the only thing there that
        // names one; what's wanted from qoi is written down in the README.
        match post.kind {
            Kind::Video => line.word(&ctx.intl.format(&m::video()), None, false),
            _ => line.word(&post.domain, None, false),
        }
        line.gap();
        // The post's own address, which is where this can be watched. Rag plays nothing.
        line.lead(
            &ctx.intl.format(&m::link()),
            post.url.as_deref().unwrap_or(&post.permalink),
            ctx.theme.link,
        );
        out.push(caption(&line, ctx));
    }
    out
}

/// One picture: its place while its bytes are on their way, the picture itself, or the words
/// that say why there isn't one (1.7).
fn picture(offered: Shown<'_>, ctx: &Ctx) -> Vec<Block> {
    let Some(preview) = offered.preview else {
        // There's nothing to fetch. Say so, and give the address it would have come from.
        let mut line = Line::new(ctx.theme.detail_ink);
        line.word(&ctx.intl.format(&m::no_picture()), None, false);
        if let Some(to) = offered.address() {
            give(&mut line, to, ctx);
        }
        return vec![caption(&line, ctx)];
    };
    let why = match ctx.media.asked.state(&preview.src) {
        // Nothing asked for yet, or it's on its way: the picture's place, at the size it
        // will take, so that the text below it doesn't move when it arrives (1.7).
        None | Some(model::Asked::Asking) => {
            let room = ctx.text_width.saturating_sub(2).max(1);
            let (_, tall) = fit(preview.width, preview.height, room, TALLEST);
            return vec![Block {
                text: ctx.intl.format(&m::picture_loading()),
                min_height: tall,
                ..Block::default()
            }];
        }
        Some(model::Asked::Failed(why)) => crate::rows::words(&why, ctx.intl),
        // The bytes came and aren't a picture this can read.
        Some(model::Asked::Got) => match ctx.media.decoded.get(&preview.src).cloned() {
            Some(picture) => {
                return vec![Block {
                    image: Some(picture),
                    image_key: Some(preview.src.clone()),
                    ..Block::default()
                }];
            }
            None => ctx.intl.format(&m::bad_picture()),
        },
    };
    // A line with the reason, and a link to the picture itself (1.7).
    let mut line = Line::new(ctx.theme.detail_ink);
    line.word(&why, None, false);
    if let Some(to) = offered.address() {
        give(&mut line, to, ctx);
    }
    vec![caption(&line, ctx)]
}

/// The word that gives an address, for the one thing still to be done with it (1.7).
fn give(line: &mut Line, to: &str, ctx: &Ctx) {
    line.space();
    line.lead(&ctx.intl.format(&m::link()), to, ctx.theme.link);
}

/// A line under a picture: what it is, which one it is, or why it isn't there (1.7).
fn caption(line: &Line, ctx: &Ctx) -> Block {
    let mut block = line.block();
    block.color = Some(ctx.theme.detail_ink);
    block.size = Some(ctx.theme.text_size.saturating_sub(SMALLER));
    block
}

/// The rule, the heading and the sort the comments are in (1.6).
pub fn head(thread: &Thread, ctx: &Ctx) -> Section {
    let mut line = Line::new(ctx.theme.ink);
    line.word(&ctx.intl.format(&m::comments_sorted()), None, false);
    line.space();
    line.lead(
        &ctx.intl.format(&words(thread.sort)),
        "rag:sort",
        ctx.theme.link,
    );
    let mut heading = line.block();
    heading.spans = bold(&line.text);
    Section {
        key: head_key().to_string(),
        blocks: vec![
            Block {
                rule: true,
                ..Block::default()
            },
            heading,
        ],
    }
}

/// The words a comment sort is named with (1.6).
pub fn words(sort: CommentSort) -> oscar_intl::Msg {
    match sort {
        CommentSort::Best => m::comments_best(),
        CommentSort::Top => m::comments_top(),
        CommentSort::New => m::comments_new(),
        CommentSort::Old => m::comments_old(),
        CommentSort::Controversial => m::comments_controversial(),
        CommentSort::QandA => m::comments_qa(),
    }
}

/// A comment and everything under it, as the blocks of its section (1.6).
fn under(
    node: &Node,
    depth: u32,
    above: Option<&str>,
    at: Path,
    thread: &Thread,
    ctx: &Ctx,
) -> Vec<Block> {
    let collapsed = thread.collapsed.contains(&node.id);
    let mut out = vec![author(node, depth, above, collapsed, thread, ctx)];
    if collapsed {
        return out;
    }
    out.extend(bodied(&node.body, &node.id, depth, ctx));
    // A marker or a reply is found by its place among what the comment answers, which is
    // the one thing that doesn't move while a branch is being fetched (2.2).
    for (child, thing) in node.children.iter().enumerate() {
        let below = {
            let mut walk = at.0.clone();
            walk.push(child);
            Path(walk)
        };
        match thing {
            Thing::Comment(reply) => out.extend(under(
                reply,
                depth + 1,
                Some(&node.author),
                below,
                thread,
                ctx,
            )),
            Thing::More(_) => out.extend(held(below, thread, ctx)),
        }
    }
    out
}

/// The line that says who wrote a comment, and is the thing that collapses it (1.6).
fn author(
    node: &Node,
    depth: u32,
    above: Option<&str>,
    collapsed: bool,
    thread: &Thread,
    ctx: &Ctx,
) -> Block {
    let muted = ctx.theme.detail_ink;
    let mut line = Line::new(ctx.theme.ink);
    // Past six levels the indent can't say whose it is, so the line says it (1.6).
    if let Some(who) = above.filter(|_| depth > DEEPEST) {
        line.word(
            &ctx.intl.format(&m::to_user(format!("u/{who}"))),
            None,
            false,
        );
        line.gap();
    }
    line.word(&format!("u/{}", node.author), None, true);
    if node.is_op {
        line.tag(&ctx.intl.format(&m::tag_op()), ctx.theme.accent);
    }
    match node.distinguished {
        Distinguished::None => {}
        Distinguished::Moderator | Distinguished::Admin => {
            line.tag(&said(&node.distinguished, ctx), muted);
        }
    }
    if node.stickied {
        line.tag(&ctx.intl.format(&m::pinned()), muted);
    }
    // Newer than the last time this thread was read (1.6).
    if ctx.read.is_new_comment(&thread.post.id, node.created) {
        line.tag(&ctx.intl.format(&m::tag_new()), ctx.theme.accent);
    }
    line.gap();
    line.word(
        &ctx.intl.format(&m::detail_points(node.score)),
        rows::voted(node.likes, ctx.theme),
        false,
    );
    // With no clock the line says the points and nothing about when (2.5).
    if let Some(at) = age::since(node.created, ctx.now) {
        line.gap();
        line.word(&ctx.intl.format(&age::long(at)), None, false);
    }
    // A collapsed comment says how many replies are hidden with it (1.6).
    if collapsed {
        let held = replies(node);
        if held > 0 {
            line.gap();
            line.word(&ctx.intl.format(&m::replies(held as i64)), None, false);
        }
    }
    let mut block = line.block();
    block.indent = depth.min(DEEPEST);
    block.row = Some(BlockRow {
        key: node.id.clone(),
        open: Some(!collapsed),
    });
    // The current comment's line has the selection color behind it (1.6).
    if thread.current.as_deref() == Some(node.id.as_str()) {
        block.background = Some(ctx.theme.selection);
    }
    block
}

/// A comment's words, from Markdown, at its own depth (1.6).
fn bodied(words: &str, id: &str, depth: u32, ctx: &Ctx) -> Vec<Block> {
    markdown(words, id, ctx)
        .into_iter()
        .map(|mut block| {
            block.indent += depth;
            block
        })
        .collect()
}

/// The post's or a comment's own words, from Markdown (1.7).
fn markdown(source: &str, id: &str, ctx: &Ctx) -> Vec<Block> {
    if source.trim().is_empty() {
        return Vec::new();
    }
    // What a person has opened stays open: the words are written where the link was (1.7).
    let words = reddit::text_open(source, id, ctx.intl, &|at| ctx.spoilers.shown(id, at));
    let theme = ctx.theme;
    oscar_markdown::blocks(
        &words.source,
        oscar_markdown::Policy {
            // Every address is a link; whether Rag can show it is settled when it's used
            // (1.7), not by how it looks.
            follow: |_| true,
            link: theme.link,
            code: theme.panel,
            inline_code: theme.panel,
        },
    )
}

/// The row for the comments Reddit held back (1.6): one click, one request; while it's on
/// its way it says so, and if it failed it says that and can be used again.
fn held(at: Path, thread: &Thread, ctx: &Ctx) -> Vec<Block> {
    let count = thread
        .marker(&at)
        .map_or(0, |marker| marker.count)
        // A top-level marker counts the post's own comments among what it holds back.
        .max(1);
    let asked = thread.state == crate::model::ThreadState::More(at.key());
    let failed = thread.state == crate::model::ThreadState::Failed(at.key());
    let mut line = Line::new(ctx.theme.link);
    let said = if asked {
        ctx.intl.format(&m::loading_posts())
    } else if failed {
        ctx.intl.format(&m::couldnt_load())
    } else if at.0.len() == 1 {
        ctx.intl.format(&m::load_more_comments())
    } else {
        ctx.intl.format(&m::load_replies(count as i64))
    };
    line.word(&said, None, false);
    let mut block = line.block();
    block.indent = at.0.len().saturating_sub(1) as u32;
    block.row = Some(BlockRow {
        key: at.key(),
        open: None,
    });
    vec![block]
}

/// A line of the header, on the panel color with nothing above or below it (1.6).
fn panel(line: &Line, ctx: &Ctx) -> Block {
    let mut block = line.block();
    block.background = Some(ctx.theme.panel);
    block.flush = true;
    block.color = Some(ctx.theme.detail_ink);
    block.size = Some(ctx.theme.text_size.saturating_sub(SMALLER));
    block
}

/// A block's whole text in bold.
fn bold(text: &str) -> Vec<Span> {
    vec![Span {
        range: 0..text.len(),
        bold: true,
        ..Span::default()
    }]
}

/// `Moderator` or `Admin`, as 1.6 names them.
fn said(who: &Distinguished, ctx: &Ctx) -> String {
    ctx.intl.format(&match who {
        Distinguished::Moderator => m::tag_moderator(),
        Distinguished::Admin => m::tag_admin(),
        Distinguished::None => m::tag_moderator(),
    })
}

/// How many replies a comment has, counted whole, for a collapsed line (1.6).
fn replies(node: &Node) -> usize {
    node.children
        .iter()
        .map(|child| match child {
            Thing::Comment(reply) => 1 + replies(reply),
            Thing::More(more) => more.count as usize,
        })
        .sum()
}

/// A block's text, built in pieces, each said in its own color.
#[derive(Clone)]
struct Line {
    text: String,
    spans: Vec<Span>,
    links: Vec<(Range<usize>, String)>,
    /// The color of everything that doesn't say otherwise.
    muted: u32,
}

impl Line {
    fn new(muted: u32) -> Self {
        Self {
            text: String::new(),
            spans: Vec::new(),
            links: Vec::new(),
            muted,
        }
    }
    fn word(&mut self, text: &str, color: Option<u32>, bold: bool) {
        let at = self.text.len();
        self.text.push_str(&clean::display(text));
        let range = at..self.text.len();
        if range.is_empty() {
            return;
        }
        if bold || color.is_some() {
            self.spans.push(Span {
                range,
                bold,
                color,
                ..Span::default()
            });
        }
    }
    /// Words that lead somewhere, in the color of things that do (1.7).
    fn lead(&mut self, text: &str, to: &str, color: u32) {
        let at = self.text.len();
        self.text.push_str(&clean::display(text));
        let range = at..self.text.len();
        if range.is_empty() {
            return;
        }
        self.spans.push(Span {
            range: range.clone(),
            color: Some(color),
            ..Span::default()
        });
        self.links.push((range, to.to_string()));
    }
    /// ` · ` between the parts of a line (1.6).
    fn gap(&mut self) {
        self.word(" · ", Some(self.muted), false);
    }
    fn space(&mut self) {
        self.word(" ", None, false);
    }
    /// A tag after the author's name.
    fn tag(&mut self, said: &str, color: u32) {
        self.gap();
        self.word(said, Some(color), false);
    }
    fn block(&self) -> Block {
        Block {
            text: self.text.clone(),
            spans: self.spans.clone(),
            links: self.links.clone(),
            ..Block::default()
        }
    }
}
