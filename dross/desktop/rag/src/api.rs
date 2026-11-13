//! The qoi API's JSON, read strictly: the shapes SPEC.md 2.2 describes, and nothing else.
//!
//! Nothing here panics. A reply with the wrong types, a missing field, a name that isn't
//! one, or more than a page's worth of anything is `Err(Error::Unreadable)` — the same
//! thing a body that isn't JSON at all is, and the same thing the user is told.

use alloc::{
    boxed::Box,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use serde_json::Value;

/// How many posts a page may hold. qoi caps `limit` at 100 and nothing asks for more.
pub const MAX_LIST: usize = 100;
/// How many ids one `more` may hold back.
pub const MAX_IDS: usize = 100;
/// The comments of one thread, counted across every branch.
const MAX_THINGS: usize = 1000;
/// The pictures of one gallery.
const MAX_ITEMS: usize = 100;
/// How deep a comment tree is followed. qoi reads threads ten levels deep, so a tree
/// deeper than this is a server that isn't answering about a post.
const MAX_DEPTH: usize = 32;
/// The longest title, in bytes.
const MAX_TITLE: usize = 4096;
/// The longest body, in bytes.
const MAX_TEXT: usize = 200_000;
/// The longest name: an author, a group, a cursor, a fullname.
const MAX_NAME: usize = 64;
/// The longest address.
const MAX_URL: usize = 4096;
/// The largest picture preview that can be worth fetching.
const MAX_SIDE: u64 = 4096;

/// Why a request didn't bring back what it should.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The server answered with an error of its own. Its code chooses the words (1.11).
    Api(ApiError),
    /// The bytes aren't JSON, or aren't this shape, or are past a limit.
    Unreadable,
}

/// What the server said when it said no.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    /// The HTTP status.
    pub status: u16,
    /// What it says went wrong, when it says.
    pub code: Option<Code>,
    /// How long to wait before asking again, in seconds.
    pub retry_after: Option<u64>,
    /// Its own words. Shown only for a write it refused (2.2).
    pub message: String,
}

/// The reason qoi gave for a failure. Rag's words come from this and the status, never
/// from `message` (1.11).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    /// Reddit is rate limiting.
    RateLimited,
    /// The sign-in expired.
    Reauth,
    /// Reddit blocked the server.
    Blocked,
    /// Private or quarantined.
    Forbidden,
    /// No such thing.
    NotFound,
    /// Reddit wants a challenge answered.
    Challenge,
    /// Reddit itself failed.
    Upstream,
}

/// Reads an error reply. Any status of 400 or more is one; a body that isn't what 2.2
/// describes still says at least its status.
pub fn error(status: u16, value: &Value) -> ApiError {
    let code = text(value, "code", MAX_NAME).and_then(|code| {
        Some(match code {
            "rate_limited" => Code::RateLimited,
            "reauth_required" => Code::Reauth,
            "blocked" => Code::Blocked,
            "forbidden" => Code::Forbidden,
            "not_found" => Code::NotFound,
            "challenge" => Code::Challenge,
            "upstream" => Code::Upstream,
            _ => return None,
        })
    });
    ApiError {
        status,
        code,
        retry_after: value.get("retry_after").and_then(Value::as_u64),
        message: text(value, "error", MAX_TEXT)
            .unwrap_or_default()
            .to_string(),
    }
}

/// Reads a reply's bytes. Invalid UTF-8, a body that isn't JSON, and nesting past
/// serde_json's own bound are all `Unreadable`, none of them a panic.
pub fn parse(bytes: &[u8]) -> Result<Value, Error> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| Error::Unreadable)?;
    // Every answer 2.2 describes is an object. A list or a bare value is some other
    // program talking, and is read the same way as a body that isn't JSON at all.
    value.is_object().then_some(value).ok_or(Error::Unreadable)
}

/// A string that must be there, and no longer than the shape allows.
fn text<'a>(value: &'a Value, key: &str, max: usize) -> Option<&'a str> {
    let found = value.get(key)?.as_str()?;
    (found.len() <= max).then_some(found)
}
/// A string that may be absent, null or empty, all three of which qoi uses to mean
/// "there isn't one". An address or a body that is empty is a different thing, and is
/// read by [required].
fn optional<'a>(value: &'a Value, key: &str, max: usize) -> Option<Option<&'a str>> {
    match value.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(found) => {
            let found = found.as_str()?;
            if found.is_empty() {
                return Some(None);
            }
            (found.len() <= max).then_some(Some(found))
        }
    }
}
/// A string that has to say something: an address, a body, a name.
fn required<'a>(value: &'a Value, key: &str, max: usize) -> Option<&'a str> {
    let found = text(value, key, max)?;
    (!found.is_empty()).then_some(found)
}
/// A string in a list, where the value itself is the string.
fn item(value: &Value, max: usize) -> Option<&str> {
    let found = value.as_str()?;
    (found.len() <= max && !found.is_empty()).then_some(found)
}
fn number(value: &Value, key: &str) -> Option<i64> {
    value.get(key)?.as_i64()
}
/// A count that can't be negative.
fn count(value: &Value, key: &str) -> Option<u64> {
    count_of(value.get(key)?)
}
/// A count that can't be negative, from a value that is the count itself.
pub fn count_of(field: &Value) -> Option<u64> {
    field.as_u64()
}
/// A time in seconds since 1970, which comes as a float. Nothing outside a plausible
/// range is a thing Reddit says.
fn seconds(value: &Value, key: &str) -> Option<i64> {
    seconds_of(value.get(key)?)
}
/// A time in seconds, from a value that is the time itself. `read` finds these in the
/// file it keeps, where a mark is an array rather than an object.
pub fn seconds_of(field: &Value) -> Option<i64> {
    let whole = field
        .as_i64()
        .or_else(|| field.as_f64().map(|f| f as i64))?;
    (0..4_000_000_000).contains(&whole).then_some(whole)
}
fn flag(value: &Value, key: &str) -> Option<bool> {
    value.get(key)?.as_bool()
}
/// A vote: `true` upvoted, `false` downvoted, absent or null not voted.
fn likes(value: &Value, key: &str) -> Option<bool> {
    value.get(key).and_then(Value::as_bool)
}
/// A list of what parses, checked against the limit before any of it is read.
fn each<T>(
    value: &Value,
    key: &str,
    max: usize,
    mut f: impl FnMut(&Value) -> Option<T>,
) -> Option<Vec<T>> {
    let list = value.get(key)?.as_array()?;
    if list.len() > max {
        return None;
    }
    list.iter().map(&mut f).collect()
}
/// A list of strings.
fn strings(value: &Value, key: &str, max: usize) -> Option<Vec<String>> {
    each(value, key, max, |found| {
        item(found, MAX_NAME).map(str::to_string)
    })
}

/// The account the server is using, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Me {
    /// Its name, and its karma. Both are nothing when nobody is signed in.
    pub name: Option<String>,
    pub karma: i64,
}
impl Me {
    pub fn signed_in(&self) -> bool {
        self.name.is_some()
    }
}

/// `GET /api/me`. `auth` is read for nothing: its states are what the error codes say.
pub fn me(value: &Value) -> Option<Me> {
    match value.get("user") {
        None | Some(Value::Null) => Some(Me {
            name: None,
            karma: 0,
        }),
        Some(user) => Some(Me {
            name: Some(text(user, "name", MAX_NAME)?.to_string()),
            karma: number(user, "karma").unwrap_or(0),
        }),
    }
}

/// The accounts the server holds, and which one is in use.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Accounts {
    pub names: Vec<String>,
    pub current: Option<String>,
}

/// `GET /api/accounts`, and the answer to `POST /api/account`.
pub fn accounts(value: &Value) -> Option<Accounts> {
    Some(Accounts {
        names: strings(value, "accounts", MAX_LIST)?,
        current: optional(value, "current", MAX_NAME)?.map(str::to_string),
    })
}

/// The groups the account is subscribed to. Empty when nobody is signed in.
pub fn subs(value: &Value) -> Option<Vec<String>> {
    strings(value, "subs", 5000)
}

/// Whether this address answers as a qoi. `/api/health` is what Connect asks (1.11).
pub fn health(value: &Value) -> bool {
    value.get("ok").and_then(Value::as_bool).unwrap_or(false)
}

/// A group's name and the title it says for itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct About {
    pub name: String,
    pub title: String,
}

/// `GET /api/r/GROUP/about`
pub fn about(value: &Value) -> Option<About> {
    Some(About {
        name: text(value, "name", MAX_NAME)?.to_string(),
        title: text(value, "title", MAX_TITLE)?.to_string(),
    })
}

/// What a post is: its own text, a link, pictures, a video, an embed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Nothing but the post's own words.
    Text,
    /// A link somewhere else.
    Link,
    /// One picture.
    Image,
    /// Several pictures.
    Gallery,
    Video,
    Embed,
    /// A picture or video hosted somewhere the server won't fetch from.
    External,
}
impl Kind {
    fn parse(text: &str) -> Option<Kind> {
        Some(match text {
            "text" => Kind::Text,
            "link" => Kind::Link,
            "image" => Kind::Image,
            "gallery" => Kind::Gallery,
            "video" => Kind::Video,
            "embed" => Kind::Embed,
            "external" => Kind::External,
            _ => return None,
        })
    }
    /// Whether a person would call this a video, which is what 1.7 says to label.
    pub fn is_video(self) -> bool {
        matches!(self, Kind::Video | Kind::Embed | Kind::External)
    }
}

/// A picture small enough to read whole: at most 960 px across, and the only one
/// Rag ever fetches (2.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub src: String,
    pub width: u32,
    pub height: u32,
}
fn preview(value: &Value) -> Option<Preview> {
    let (width, height) = (count(value, "width")?, count(value, "height")?);
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return None;
    }
    Some(Preview {
        src: required(value, "src", MAX_URL)?.to_string(),
        width: width as u32,
        height: height as u32,
    })
}
fn shown(value: &Value, key: &str) -> Option<Option<Preview>> {
    match value.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(found) => Some(Some(preview(found)?)),
    }
}

/// One picture of a gallery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub kind: Kind,
    pub src: Option<String>,
    pub preview: Option<Preview>,
}

/// What a post carries with its words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Media {
    pub kind: Kind,
    /// Where it is at its source. Only ever shown as a link, never fetched (2.2).
    pub src: Option<String>,
    pub preview: Option<Preview>,
    /// A gallery's pictures, in order. Empty for anything else.
    pub items: Vec<Item>,
}
impl Media {
    /// Nothing to show. A line with the reason and a link to `src` is what 1.7 asks for.
    pub fn has_picture(&self) -> bool {
        self.preview.is_some() || self.items.iter().any(|item| item.preview.is_some())
    }

    /// The pictures the post offers, in the order they are (1.7). A gallery's are its items;
    /// anything else that carries one has the single preview. A text or link post offers none:
    /// what it leads to is already in the header.
    pub fn shown(&self) -> Vec<Shown<'_>> {
        match self.kind {
            Kind::Text | Kind::Link => Vec::new(),
            Kind::Gallery => self
                .items
                .iter()
                .map(|item| Shown {
                    preview: item.preview.as_ref(),
                    src: item.src.as_deref(),
                })
                .collect(),
            _ => vec![Shown {
                preview: self.preview.as_ref(),
                src: self.src.as_deref(),
            }],
        }
    }
}

/// One picture a post offers: what to ask qoi for, and what to give the person when there
/// isn't one (2.2: `preview` is the only thing fetched, `src` is only ever a link).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown<'a> {
    pub preview: Option<&'a Preview>,
    pub src: Option<&'a str>,
}
impl Shown<'_> {
    /// The address to link to when the picture can't be shown: the preview's when there is
    /// one, since that's what was asked for, and the source otherwise.
    pub fn address(&self) -> Option<&str> {
        self.preview.map(|p| p.src.as_str()).or(self.src)
    }
}

fn media(value: &Value) -> Option<Media> {
    let kind = Kind::parse(text(value, "kind", MAX_NAME)?)?;
    let items = match value.get("items") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(list)) => {
            if list.len() > MAX_ITEMS {
                return None;
            }
            list.iter()
                .map(|item| {
                    Some(Item {
                        kind: Kind::parse(text(item, "kind", MAX_NAME)?).unwrap_or(Kind::Image),
                        src: optional(item, "src", MAX_URL)?.map(str::to_string),
                        preview: shown(item, "preview")?,
                    })
                })
                .collect::<Option<Vec<_>>>()?
        }
        Some(_) => return None,
    };
    Some(Media {
        kind,
        src: optional(value, "src", MAX_URL)?.map(str::to_string),
        preview: shown(value, "preview")?,
        items,
    })
}

/// Whether the writer is a moderator or an admin of the group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Distinguished {
    #[default]
    None,
    Moderator,
    Admin,
}
impl Distinguished {
    /// Anything it doesn't recognise is no tag at all. This is Reddit's own free-text
    /// field, and a new value there must not make a thread unreadable.
    fn parse(text: &str) -> Distinguished {
        match text {
            "moderator" => Distinguished::Moderator,
            "admin" => Distinguished::Admin,
            _ => Distinguished::None,
        }
    }
}

/// A post, as a listing or a thread describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Post {
    /// Its fullname, `t3_…`, which is what a vote is for.
    pub id: String,
    /// The same without its prefix, which is what a thread's path is made of.
    pub link_id: String,
    pub title: String,
    pub author: String,
    pub sub: String,
    pub score: i64,
    pub likes: Option<bool>,
    pub comments: u64,
    /// When it was made, in seconds since 1970.
    pub created: i64,
    /// Its own address at Reddit.
    pub permalink: String,
    /// Where it leads, which for a link post isn't its own page.
    pub url: Option<String>,
    pub domain: String,
    pub over18: bool,
    pub stickied: bool,
    pub distinguished: Distinguished,
    pub kind: Kind,
    pub media: Media,
    /// Its own words, as Markdown. Whole in a thread, cut at 8000 characters in a listing.
    pub selftext: String,
}
impl Post {
    /// A post a moderator pinned, either by sticking it or by distinguishing it (1.5).
    pub fn pinned(&self) -> bool {
        self.stickied || self.distinguished != Distinguished::None
    }

    /// A link post is one whose `hint` is `link`, or whose domain isn't its own page (2.2).
    pub fn is_link(&self) -> bool {
        self.kind == Kind::Link || !self.domain.starts_with("self.")
    }

    /// The domain as a post's detail line shows it. `self.rust` is the group's own and
    /// says nothing a row doesn't already say.
    pub fn link_domain(&self) -> Option<&str> {
        self.is_link()
            .then_some(self.domain.as_str())
            .filter(|domain| !domain.is_empty())
    }

    /// The base36 id of the user or group a `u/` or `r/` name would open. Nothing here:
    /// the addresses come from `reddit`.
    pub fn author_link(&self) -> String {
        u_format(&self.author)
    }
}
fn u_format(name: &str) -> String {
    alloc::format!("u/{name}")
}

/// A comment, or the marker that says more are held back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Thing {
    Comment(Box<Node>),
    More(More),
}

/// A comment, with its replies nested.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// Its fullname, `t1_…`.
    pub id: String,
    /// The fullname of what it answers.
    pub parent: String,
    pub author: String,
    pub score: i64,
    pub likes: Option<bool>,
    pub created: i64,
    /// Its words, as Markdown.
    pub body: String,
    pub stickied: bool,
    pub distinguished: Distinguished,
    pub is_op: bool,
    /// Its replies, and what's held back after them.
    pub children: Vec<Thing>,
    /// What's held back under this comment, when there's a marker among its children.
    pub more: Option<More>,
}

/// The comments Reddit held back under something.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct More {
    /// How many there are, which can be more than the ids it names.
    pub count: u64,
    pub ids: Vec<String>,
    /// The fullname of the comment they answer, or of the post at the top level.
    pub parent: String,
}
fn more(value: &Value) -> Option<More> {
    Some(More {
        count: count(value, "count")?,
        ids: each(value, "ids", MAX_IDS, |id| {
            item(id, MAX_NAME).map(str::to_string)
        })?,
        parent: named(value, "parent_id", "t1_")
            .or_else(|| named(value, "parent_id", "t3_"))?
            .to_string(),
    })
}

/// One thing in a thread. A value with a `more` and nothing else is only a marker:
/// a thread's top level and `/api/more` both say them.
fn thing(value: &Value, depth: usize) -> Option<Thing> {
    if !value.is_object() {
        return None;
    }
    if value.get("id").is_none() {
        return Some(Thing::More(more(value.get("more")?)?));
    }
    Some(Thing::Comment(Box::new(node(value, depth)?)))
}

/// A comment and its replies. `depth` bounds how far the tree is followed, so that a
/// server that never stops nesting is an error rather than a lost stack.
fn node(value: &Value, depth: usize) -> Option<Node> {
    if depth > MAX_DEPTH {
        return None;
    }
    // What's held back under a comment is a field beside its replies, and a thing with
    // a `more` and no `id` among the replies is the same statement said another way.
    // Comments out of `/api/more` have no `children` at all: they have none.
    let children = match value.get("children") {
        None | Some(Value::Null) => Vec::new(),
        Some(_) => each(value, "children", MAX_THINGS, |child| {
            thing(child, depth + 1)
        })?,
    };
    let held = match value.get("more") {
        None | Some(Value::Null) => None,
        Some(found) => Some(more(found)?),
    }
    .or_else(|| {
        children.iter().rev().find_map(|child| match child {
            Thing::More(more) => Some(more.clone()),
            Thing::Comment(_) => None,
        })
    });
    // Said as a field or said as a thing among the replies, it is the same statement:
    // after the replies there are some comments this didn't carry. It goes into the
    // children, because that is where a row for it is found and where its answer goes
    // back to (1.6, 2.2).
    let children = match &held {
        Some(marker)
            if !children
                .iter()
                .any(|child| matches!(child, Thing::More(marked) if marked.ids == marker.ids)) =>
        {
            let mut with = children;
            with.push(Thing::More(marker.clone()));
            with
        }
        _ => children,
    };
    Some(Node {
        id: named(value, "id", "t1_")?.to_string(),
        parent: named(value, "parent_id", "t1_")
            .or_else(|| named(value, "parent_id", "t3_"))?
            .to_string(),
        author: required(value, "author", MAX_NAME)?.to_string(),
        score: number(value, "score")?,
        likes: likes(value, "likes"),
        created: seconds(value, "created")?,
        body: required(value, "body", MAX_TEXT)?.to_string(),
        stickied: flag(value, "stickied")?,
        distinguished: Distinguished::parse(text(value, "distinguished", MAX_NAME).unwrap_or("")),
        is_op: flag(value, "is_op")?,
        children,
        more: held,
    })
}

/// A page of posts, and the cursor for the next one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub posts: Vec<Post>,
    /// Where the next page starts. Nothing means there is no more.
    pub after: Option<String>,
}

/// `GET /api/r/GROUP`, `/api/user/NAME` and `/api/search`, which all answer the same way.
pub fn listing(value: &Value) -> Option<Listing> {
    Some(Listing {
        posts: each(value, "posts", MAX_LIST, post)?,
        after: optional(value, "after", MAX_NAME)?.map(str::to_string),
    })
}

/// A post and its comments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    pub post: Post,
    /// The top-level comments and the markers between them, in reading order.
    pub comments: Vec<Thing>,
}

/// `GET /api/r/GROUP/comments/LINK_ID`
pub fn thread(value: &Value) -> Option<Thread> {
    Some(Thread {
        post: post(value.get("post")?)?,
        comments: each(value, "comments", MAX_THINGS, |child| thing(child, 0))?,
    })
}

/// What `/api/more` brings back: comments and markers flat, in reading order. Each
/// comment says what it answers; none of them has children of its own.
pub fn things(value: &Value) -> Option<Vec<Thing>> {
    each(value, "things", MAX_THINGS, |child| thing(child, 0))
}

/// `POST`
pub fn post(value: &Value) -> Option<Post> {
    let kind = Kind::parse(text(value, "hint", MAX_NAME)?)?;
    Some(Post {
        id: named(value, "id", "t3_")?.to_string(),
        link_id: text(value, "link_id", MAX_NAME)
            .filter(|id| base36(id))?
            .to_string(),
        title: text(value, "title", MAX_TITLE)?.to_string(),
        author: text(value, "author", MAX_NAME)?.to_string(),
        sub: text(value, "sub", MAX_NAME)?.to_string(),
        score: number(value, "score")?,
        likes: likes(value, "likes"),
        comments: count(value, "comments")?,
        created: seconds(value, "created")?,
        permalink: text(value, "permalink", MAX_URL)?.to_string(),
        url: optional(value, "url", MAX_URL)?.map(str::to_string),
        domain: text(value, "domain", MAX_NAME)?.to_string(),
        over18: flag(value, "over18")?,
        stickied: flag(value, "stickied")?,
        distinguished: Distinguished::parse(text(value, "distinguished", MAX_NAME).unwrap_or("")),
        kind,
        media: media(value.get("media")?)?,
        selftext: text(value, "selftext", MAX_TEXT)?.to_string(),
    })
}

/// What a write made, when it said what that was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Made {
    /// Its fullname, `t1_…` or `t3_…`.
    pub id: String,
    pub parent: Option<String>,
    pub author: Option<String>,
    pub body: Option<String>,
    pub created: Option<i64>,
}

/// What Reddit said to a vote, a comment or a submit. A 200 still failed if it filled
/// `errors` or set `error` (2.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Write {
    /// It worked. `made` is what it made, when it said.
    Done { made: Option<Made> },
    /// It refused, in its own words, which are shown as they are (1.8).
    Refused(String),
}

/// A group as qoi reads it: one name, names joined by `+`, `all`, or `front` (2.2).
pub fn group_ok(group: &str) -> Option<()> {
    if group.is_empty() || group.len() > 8 * 64 {
        return None;
    }
    group
        .split('+')
        .all(|part| single_ok(part).is_some())
        .then_some(())
}

/// One group name, with no `+` in it.
pub fn single_ok(group: &str) -> Option<()> {
    if group.is_empty() || group.len() > 64 {
        return None;
    }
    group
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        .then_some(())
}

/// A user as qoi reads it.
pub fn user_ok(name: &str) -> Option<()> {
    if name.is_empty() || name.len() > 32 {
        return None;
    }
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        .then_some(())
}

/// A post's id without its prefix, which is what a thread's path is made of.
pub fn link_ok(link: &str) -> Option<()> {
    base36(link).then_some(())
}

/// A fullname: `t1_…` or `t3_…`. Everything a vote or a reply is for.
pub fn thing_ok(id: &str) -> Option<()> {
    let (kind, rest) = id.split_once('_')?;
    (matches!(kind, "t1" | "t3") && base36(rest)).then_some(())
}
/// A Reddit id: base36, and nothing else.
fn base36(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// A fullname of one kind, which is what a post's `id` and a comment's `parent_id` are.
fn named<'a>(value: &'a Value, key: &str, prefix: &str) -> Option<&'a str> {
    named_id(text(value, key, MAX_NAME)?, prefix)
}

/// A fullname of one kind, on its own rather than as a field of something: `read` keeps
/// posts by theirs, and a key is only as good as the name it is.
pub fn named_id<'a>(id: &'a str, prefix: &str) -> Option<&'a str> {
    (id.strip_prefix(prefix).is_some_and(base36)).then_some(id)
}

/// A write's answer. `value` is the whole body: Reddit's own JSON, passed through by
/// qoi, with `errors` and `error` meaning the same thing it always means there (2.2).
pub fn write(value: &Value) -> Option<Write> {
    // What qoi itself says when it won't send the request at all.
    if let Some(why) = text(value, "error", MAX_TEXT) {
        return Some(Write::Refused(why.to_string()));
    }
    let reply = value.get("json");
    match reply {
        // A vote and a subscribe answer nothing but that they did it.
        None | Some(Value::Null) => Some(Write::Done { made: None }),
        Some(reply) => match reply.get("errors") {
            None | Some(Value::Null) => Some(Write::Done {
                made: Some(made(reply.get("data")?)?),
            }),
            Some(errors) => Some(Write::Refused(refused(errors)?)),
        },
    }
}

/// What Reddit says when it refuses a write: a list of `code, message` pairs, of which
/// the message is the part written for a person to read. Shown as it is (1.8).
fn refused(errors: &Value) -> Option<String> {
    let row = errors.as_array()?.first()?.as_array()?;
    let why = row.get(1).or_else(|| row.first())?.as_str()?;
    (!why.is_empty() && why.len() <= MAX_TEXT).then(|| why.to_string())
}

/// The thing a write made: a comment's or a submission's `data`.
fn made(data: &Value) -> Option<Made> {
    // Only what a person could go on and read or vote is worth keeping.
    let id = named(data, "name", "t1_").or_else(|| named(data, "name", "t3_"))?;
    Some(Made {
        id: id.to_string(),
        parent: optional(data, "parent_id", MAX_NAME)?.map(str::to_string),
        author: optional(data, "author", MAX_NAME)?.map(str::to_string),
        body: optional(data, "body", MAX_TEXT)?.map(str::to_string),
        created: seconds(data, "created_utc"),
    })
}
