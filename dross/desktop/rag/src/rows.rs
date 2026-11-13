//! The rows of the two lists, from the state and the read marks (2.3).
//!
//! This is where what a post *is* becomes what a post *says*: the detail line of 1.5, the
//! dot of an unread one, the words of an empty list. It writes no Markdown and asks for
//! nothing; it is given the listing, the read state and the time, and returns rows.

use crate::{
    age,
    api::{Code, Post},
    model::{Groups, List, Target, Thread},
    read::Read,
    request::{Answer, Failure},
};
use alloc::{
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use oscar_intl::Intl;
use oscar_ui::{
    Theme,
    widgets::{ListRow, Mark, RichLine},
};

/// The one red Rag draws in (2.9): NSFW, and a vote that is down. The theme has no red,
/// and it reads on the face and the paper both, which is what both lists are drawn on.
pub const RED: u32 = 0x9b2c2c;

/// What's in every row, besides the state: the marks, the time, the words, the colors.
pub struct Ctx<'a> {
    pub read: &'a Read,
    /// What time it is, if the machine was told (2.5). Without it a row has no age.
    pub now: Option<i64>,
    pub intl: &'a Intl,
    pub theme: &'a Theme,
    /// Whether a title is longer than the row can show (1.5's tooltip). The window knows
    /// this and the row builder can't, so it is asked.
    pub cut: &'a dyn Fn(&str) -> bool,
}

/// The post list (1.5): the posts that show, and the row that asks for more.
///
/// `open` is the post in the reading pane, which Hide read posts keeps on screen (1.5).
pub fn posts(list: &List, open: Option<&str>, ctx: &Ctx) -> Vec<ListRow> {
    let shown = list.visible(ctx.read, open);
    let mut rows = Vec::new();
    for at in shown {
        rows.push(post(&list.posts[at], list, ctx));
    }
    if rows.is_empty() {
        return empty(list, ctx);
    }
    // The last row is the one that asks (1.5). It is an action, not a post, so the
    // arrows never land on it and the selection stays where it was.
    if list.after.is_some() {
        rows.push(more(list, ctx));
    }
    rows
}

/// One post (1.5).
fn post(post: &Post, list: &List, ctx: &Ctx) -> ListRow {
    let read = ctx.read.is_read(&post.id);
    let mut row = ListRow::item(post.id.clone(), post.title.clone());
    // Bold while unread, with a dot before it; a read one has the room of a dot (1.5).
    // The dot is the same ink as the title: bold and a quiet dot say unread between
    // them, and a coloured one would be a second statement the line doesn't make.
    row.title_bold = !read;
    row.title_lines = 2;
    row.mark = Some(if read {
        Mark::NoDot
    } else {
        Mark::Dot(ctx.theme.ink)
    });
    row.trailing = ctx.intl.format(&age::short(
        age::since(post.created, ctx.now).unwrap_or(age::Age::Now),
    ));
    row.detail = vec![detail(post, list, ctx)];
    row.detail_lines = 1;
    // The whole title, when the row had to cut it (1.5).
    row.tooltip = if (ctx.cut)(&post.title) {
        post.title.clone()
    } else {
        Default::default()
    };
    row
}

/// A post's one line of detail (1.5), in the order it says: who, points, comments, what's
/// new, and then the things that only sometimes apply.
fn detail(post: &Post, list: &List, ctx: &Ctx) -> RichLine {
    let intl = ctx.intl;
    let muted = Some(ctx.theme.detail_ink);
    // Which part is joined by a comma rather than a middot, if there is one.
    let mut comma = usize::MAX;
    let mut parts: Vec<(String, Option<u32>)> = vec![
        (format!("u/{}", post.author), muted),
        (
            intl.format(&crate::m::detail_points(post.score)),
            voted(post.likes, ctx.theme).or(muted),
        ),
        (
            intl.format(&crate::m::detail_comments(post.comments as i64)),
            muted,
        ),
    ];
    // What's new since this post was read. It comes after a comma rather than a middot,
    // and in the accent color; everything else on the line is separated and muted (1.5).
    if let Some(new) = ctx.read.unread(post) {
        let said = intl.format(&crate::m::detail_new(new as i64));
        parts.push((said, Some(ctx.theme.accent)));
        comma = parts.len() - 1;
    }
    // The group, where a listing mixes them (1.5).
    if list.view.mixes() && !post.sub.is_empty() {
        parts.push((post.sub.clone(), muted));
    }
    // The domain a link post leads to. `self.rust` is the group's own and says nothing
    // the row doesn't already say, which is what `link_domain` is for (2.2).
    if let Some(domain) = post.link_domain() {
        parts.push((domain.to_string(), muted));
    }
    // Stickied by a moderator, or distinguished as one: either is what a row says is
    // pinned (1.5, and 2.2 says qoi tells the two apart).
    if post.pinned() {
        parts.push((intl.format(&crate::m::pinned()), muted));
    }
    if post.over18 {
        parts.push((intl.format(&crate::m::nsfw()), Some(RED)));
    }
    // What kind of thing it is, for the ones a row can't show otherwise (1.5).
    let kind = match post.kind {
        crate::api::Kind::Image => Some(crate::m::kind_picture()),
        crate::api::Kind::Gallery => Some(crate::m::kind_gallery()),
        crate::api::Kind::Video => Some(crate::m::kind_video()),
        _ => None,
    };
    if let Some(kind) = kind {
        parts.push((intl.format(&kind), muted));
    }
    line(&parts, comma)
}

/// Parts joined by ` · ` — except the one at `comma`, which is joined by `, ` — each
/// whole whichever way its own words run.
fn line(parts: &[(String, Option<u32>)], comma: usize) -> RichLine {
    let mut out = RichLine::new();
    for (at, (part, color)) in parts
        .iter()
        .enumerate()
        .filter(|(_, (part, _))| !part.is_empty())
    {
        if at > 0 {
            out = out.push(if at == comma { ", " } else { " · " }, None);
        }
        out = out.push(part, *color);
    }
    out
}

/// The row that asks for the next page (1.5). While it's on its way it says so, and
/// there is no second one to ask twice.
fn more(list: &List, ctx: &Ctx) -> ListRow {
    let words = match list.state {
        crate::model::State::More => crate::m::loading_posts(),
        _ => crate::m::load_more(),
    };
    let mut row = ListRow::action("load-more", ctx.intl.format(&words));
    row.detail_lines = 0;
    row
}

/// A list with nothing in it (1.5), or the words of what went wrong (1.11).
fn empty(list: &List, ctx: &Ctx) -> Vec<ListRow> {
    if let crate::model::State::Failed(why) = &list.state {
        return failed(why, ctx.intl);
    }
    let words = match &list.state {
        crate::model::State::Loading | crate::model::State::More => crate::m::loading_posts(),
        // Hide read posts says why there's nothing to see (1.5).
        _ if list.hide_read => crate::m::no_unread_posts(),
        _ => crate::m::no_posts(),
    };
    vec![ListRow::message("empty", ctx.intl.format(&words))]
}

/// A pane that failed, in place of its content (1.11). The same words the status line
/// says, and a **Try again** the user has to mean: nothing is retried by itself.
///
/// The row is there even while a `retry_after` hasn't passed. Waiting that out is the
/// window's doing, not a reason to hide the row and leave the pane with nothing in it.
pub fn failed(why: &Failure, intl: &Intl) -> Vec<ListRow> {
    vec![
        ListRow::message("error", words(why, intl)),
        ListRow::action("try-again", intl.format(&crate::m::try_again())),
    ]
}

/// What the points are said as when the vote on them is the user's own (1.8). Nothing
/// is coloured until it is: a post nobody has voted says nothing about a vote.
pub fn voted(likes: Option<bool>, theme: &Theme) -> Option<u32> {
    match likes {
        Some(true) => Some(theme.accent),
        Some(false) => Some(RED),
        None => None,
    }
}

/// What one failure is said as (1.11). The words come from the reason qoi gave and the
/// status, never from the text it sent with them.
pub fn words(why: &Failure, intl: &Intl) -> String {
    let said = match why {
        // Nothing came back, in any of the ways that means.
        Failure::Unreachable | Failure::TimedOut | Failure::NoServer => {
            crate::m::error_unreachable()
        }
        Failure::Certificate => crate::m::error_certificate(),
        // Too big to be real, or not JSON: the same answer from the reader's side.
        Failure::Unreadable | Failure::TooBig => crate::m::error_unreadable(),
        Failure::Api(why) => match why.code {
            Some(Code::RateLimited) => match why.retry_after {
                Some(seconds) => return intl.format(&crate::m::error_rate(seconds as i64)),
                // Without a number, say roughly how long (1.11).
                None => crate::m::error_rate_minute(),
            },
            Some(Code::Blocked | Code::Challenge) => crate::m::error_blocked(),
            Some(Code::Forbidden) => crate::m::error_forbidden(),
            Some(Code::NotFound) => crate::m::error_not_found(),
            Some(Code::Reauth) => crate::m::error_reauth(),
            // Reddit itself failed, or nothing here was recognised.
            Some(Code::Upstream) | None => crate::m::error_upstream(),
        },
    };
    intl.format(&said)
}

/// The groups pane (1.4): Front page, All, Subscribed, Other.
///
/// `unread` says how many unread posts a target has among what was loaded this session —
/// which the window knows because that is what it loaded. Nothing is fetched for a group
/// that hasn't been opened, so nothing is said about one.
pub fn groups(groups: &Groups, unread: &dyn Fn(&Target) -> Option<u64>, ctx: &Ctx) -> Vec<ListRow> {
    let mut rows = Vec::new();
    let heading = |rows: &mut Vec<ListRow>, at: &str, said: oscar_intl::Msg| {
        rows.push(ListRow::heading(format!("h/{at}"), ctx.intl.format(&said)));
    };
    if groups.signed_in {
        rows.push(group(&Target::Front, ctx, unread));
    }
    rows.push(group(&Target::All, ctx, unread));
    let followed = groups.following();
    if !followed.is_empty() {
        heading(&mut rows, "subscribed", crate::m::heading_subscribed());
        for name in followed {
            rows.push(group(&Target::Group(name.clone()), ctx, unread));
        }
    }
    if !groups.other.is_empty() {
        heading(&mut rows, "other", crate::m::heading_other());
        for target in &groups.other {
            rows.push(group(target, ctx, unread));
        }
    }
    rows
}

/// What a group is shown as (1.4). `front` and `all` are what qoi calls the two places
/// every account has; they are never what a person is told — those are the Front page
/// row and the All row, by their own names. Everything else is Reddit's own spelling,
/// without an `r/`.
pub fn display(name: &str, intl: &Intl) -> String {
    match name {
        "front" => intl.format(&crate::m::group_front()),
        "all" => intl.format(&crate::m::group_all()),
        other => other.to_string(),
    }
}

/// One group or person (1.4). Names show as Reddit has them, without an `r/`.
fn group(target: &Target, ctx: &Ctx, unread: &dyn Fn(&Target) -> Option<u64>) -> ListRow {
    let name = match target {
        Target::Front => display("front", ctx.intl),
        Target::All => display("all", ctx.intl),
        Target::Group(name) | Target::User(name) => display(name, ctx.intl),
    };
    let mut row = ListRow::item(key(target), name);
    // A group with unread posts in what has been loaded is bold, with the count (1.4).
    if let Some(new) = unread(target) {
        row.title_bold = true;
        row.badge = Some(new as u32);
    }
    row
}

/// A row's key, which is the target itself: the same group is the same row from one
/// rebuild to the next, and the list keeps its selection by that (see `List`'s own keys).
pub fn key(target: &Target) -> String {
    match target {
        Target::Front => "g/front".to_string(),
        Target::All => "g/all".to_string(),
        Target::Group(name) => format!("g/{name}"),
        Target::User(name) => format!("u/{name}"),
    }
}

/// The target a row key names, for a window that got a key back from an event.
pub fn target(key: &str) -> Option<Target> {
    let (kind, name) = key.split_once('/')?;
    match (kind, name) {
        ("g", "front") => Some(Target::Front),
        ("g", "all") => Some(Target::All),
        ("g", name) => Some(Target::Group(name.to_string())),
        ("u", name) => Some(Target::User(name.to_string())),
        _ => None,
    }
}

/// What a thread's answer was, for a window that only has the reply. Nothing else here
/// needs it; it is here so that the reading pane and the list agree on one thing.
pub fn is_thread(answer: &Answer) -> bool {
    matches!(answer, Answer::Thread(_))
}

/// A thread's own state, for nothing more than the compiler's sake: the reading pane is
/// `thread_doc`, which is another milestone.
pub fn open_thread(_thread: &Thread) -> Vec<ListRow> {
    Vec::new()
}
