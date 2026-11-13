//! What Rag asks the server for, and what comes back. Nothing here is about sockets:
//! `Request::exchange` is a method, a path and a body, and `net` is what carries them.
//!
//! Names are checked before anything is asked. A group, a user or an id that isn't one
//! is `None` — a thing the model avoids and a test checks, rather than a request that
//! would come back with words nobody wrote for it.

use crate::api::{self, About, Accounts, ApiError, Listing, Me, Thing, Thread, Write};
use alloc::{
    boxed::Box,
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::fmt::Display;

/// How many posts a page asks for. qoi allows up to 100; 25 is a screenful (2.2).
pub const PAGE: u32 = 25;
/// What every `/api/` request says it accepts.
pub const JSON: &str = "application/json";
/// What `/media` says it accepts.
pub const IMAGE: &str = "image/jpeg, image/png";
/// The longest reply a person can reasonably send.
/// How long a reply can be, which is what the field holds to (1.8, 2.2).
pub const MAX_REPLY: usize = 40_000;
/// The longest title that can be posted.
const MAX_TITLE: usize = 300;
/// The longest address that can be asked for or posted.
const MAX_URL: usize = 4096;

/// One thing to ask the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Does this address answer at all. `GET /api/health` (1.11: Server… Connect).
    Health,
    /// Who is signed in. `GET /api/me`
    Me,
    /// The accounts there are. `GET /api/accounts`
    Accounts,
    /// Use one of them. `POST /api/account`
    SelectAccount { name: String },
    /// The groups the account is subscribed to. `GET /api/subs`
    Subs,
    /// A group's posts. `GET /api/r/GROUP`
    Listing {
        group: String,
        sort: Sort,
        t: Top,
        after: Option<String>,
    },
    /// What someone posted. `GET /api/user/NAME`
    User {
        name: String,
        sort: UserSort,
        after: Option<String>,
    },
    /// `GET /api/search`
    Search {
        query: String,
        group: Option<String>,
        sort: SearchSort,
        t: Top,
        after: Option<String>,
    },
    /// A post and its comments. `GET /api/r/GROUP/comments/LINK_ID`
    Comments {
        group: String,
        link: String,
        sort: CommentSort,
    },
    /// The comments one `more` held back. `GET /api/more`
    More {
        link: String,
        parent: Option<String>,
        ids: Vec<String>,
        sort: CommentSort,
    },
    /// What a group calls itself. `GET /api/r/GROUP/about`
    About { group: String },
    /// `POST /api/vote`
    Vote { id: String, dir: Vote },
    /// `POST /api/comment`
    Comment { parent: String, text: String },
    /// `POST /api/submit`
    Submit {
        group: String,
        title: String,
        kind: Submit,
    },
    /// `POST /api/subscribe`
    Subscribe { group: String, subscribe: bool },
    /// The bytes of one preview. `GET /media?u=`
    Picture { url: String },
}

/// Which way a vote goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vote {
    Up,
    Down,
    /// Taking the vote back.
    None,
}
impl Vote {
    /// What to send when this is asked of something that already says it (1.8). The same
    /// key again takes a vote back, so an upvote on what's upvoted is no vote at all.
    pub fn aimed(self, likes: Option<bool>) -> Vote {
        match (self, likes) {
            (Vote::Up, Some(true)) | (Vote::Down, Some(false)) => Vote::None,
            _ => self,
        }
    }

    fn number(self) -> i8 {
        match self {
            Vote::Up => 1,
            Vote::Down => -1,
            Vote::None => 0,
        }
    }
}

/// What a new post is: its own text, or an address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Submit {
    Text { text: String, nsfw: bool },
    Link { url: String, nsfw: bool },
}

/// How a group's posts are ordered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Hot,
    New,
    Top,
    Rising,
    /// The account's own front page starts here. Nothing else offers it (1.5).
    Best,
}
impl Sort {
    /// The word the server is asked with, and the one the settings file keeps (1.5, 2.6).
    pub fn param(self) -> &'static str {
        match self {
            Sort::Hot => "hot",
            Sort::New => "new",
            Sort::Top => "top",
            Sort::Rising => "rising",
            Sort::Best => "best",
        }
    }

    /// The sort a word asks for, from the settings file (2.6). Anything else is no sort.
    pub fn from_param(words: &str) -> Option<Self> {
        Some(match words {
            "hot" => Sort::Hot,
            "new" => Sort::New,
            "top" => Sort::Top,
            "rising" => Sort::Rising,
            "best" => Sort::Best,
            _ => return None,
        })
    }
}

/// Over what period `Top` counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Top {
    Hour,
    Day,
    Week,
    Month,
    Year,
    All,
}
impl Top {
    pub fn param(self) -> &'static str {
        match self {
            Top::Hour => "hour",
            Top::Day => "day",
            Top::Week => "week",
            Top::Month => "month",
            Top::Year => "year",
            Top::All => "all",
        }
    }

    /// The period a word asks for, from the settings file (2.6).
    pub fn from_param(words: &str) -> Option<Self> {
        Some(match words {
            "hour" => Top::Hour,
            "day" => Top::Day,
            "week" => Top::Week,
            "month" => Top::Month,
            "year" => Top::Year,
            "all" => Top::All,
            _ => return None,
        })
    }
}

/// How a user's posts are ordered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserSort {
    Hot,
    New,
    Top,
    Controversial,
}
impl UserSort {
    pub fn param(self) -> &'static str {
        match self {
            UserSort::Hot => "hot",
            UserSort::New => "new",
            UserSort::Top => "top",
            UserSort::Controversial => "controversial",
        }
    }
}

/// How search results are ordered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchSort {
    Relevance,
    Hot,
    New,
    Top,
    /// Most comments.
    Comments,
}
impl SearchSort {
    pub fn param(self) -> &'static str {
        match self {
            SearchSort::Relevance => "relevance",
            SearchSort::Hot => "hot",
            SearchSort::New => "new",
            SearchSort::Top => "top",
            SearchSort::Comments => "comments",
        }
    }
}

/// How a thread's comments are ordered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommentSort {
    Best,
    Top,
    New,
    Old,
    Controversial,
    /// Questions and answers.
    QandA,
}
impl CommentSort {
    pub fn param(self) -> &'static str {
        match self {
            CommentSort::Best => "best",
            CommentSort::Top => "top",
            CommentSort::New => "new",
            CommentSort::Old => "old",
            CommentSort::Controversial => "controversial",
            CommentSort::QandA => "qa",
        }
    }
}

/// What goes on the wire for one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exchange {
    pub method: Method,
    /// The path with its query, ready to send.
    pub path: String,
    /// The body, which is JSON and gets its `Content-Length` from its own bytes.
    pub body: Option<String>,
    /// What the request says it accepts.
    pub accept: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

impl Request {
    /// The request as it goes on the wire, or `None` when a name in it isn't one.
    /// Nothing is sent without this: qoi would answer 400 with words of its own, and
    /// not asking is a better answer than that.
    pub fn exchange(&self) -> Option<Exchange> {
        match self {
            Request::Health => Some(get("/api/health")),
            Request::Me => Some(get("/api/me")),
            Request::Accounts => Some(get("/api/accounts")),
            Request::Subs => Some(get("/api/subs")),
            Request::SelectAccount { name } => {
                // qoi only accepts a name it already holds, which is always a user's.
                api::user_ok(name)?;
                post("/api/account", &body([("name", Field::Words(name))]))
            }
            Request::Listing {
                group,
                sort,
                t,
                after,
            } => {
                api::group_ok(group)?;
                let mut query = Query::new();
                query.pair("sort", sort.param());
                // Only `top` counts over a period, and a compound has none of its own.
                if matches!(sort, Sort::Top) && !group.contains('+') {
                    query.pair("t", t.param());
                }
                if let Some(after) = after {
                    query.pair("after", after);
                }
                query.pair("limit", PAGE);
                Some(get(&format!("/api/r/{group}{query}")))
            }
            Request::User { name, sort, after } => {
                api::user_ok(name)?;
                let mut query = Query::new();
                query.pair("sort", sort.param());
                if let Some(after) = after {
                    query.pair("after", after);
                }
                query.pair("limit", PAGE);
                Some(get(&format!("/api/user/{name}{query}")))
            }
            Request::Search {
                query: words,
                group,
                sort,
                t,
                after,
            } => {
                if words.is_empty() || words.len() > MAX_TITLE {
                    return None;
                }
                if let Some(group) = group {
                    api::group_ok(group)?;
                }
                let mut query = Query::new();
                query.pair("q", words);
                // No `sub` at all is qoi's "all"; an empty one would be no group.
                if let Some(group) = group {
                    query.pair("sub", group);
                }
                query.pair("sort", sort.param());
                if matches!(sort, SearchSort::Top) {
                    query.pair("t", t.param());
                }
                if let Some(after) = after {
                    query.pair("after", after);
                }
                query.pair("limit", PAGE);
                Some(get(&format!("/api/search{query}")))
            }
            Request::Comments { group, link, sort } => {
                api::group_ok(group)?;
                api::link_ok(link)?;
                let mut query = Query::new();
                query.pair("sort", sort.param());
                Some(get(&format!("/api/r/{group}/comments/{link}{query}")))
            }
            Request::More {
                link,
                parent,
                ids,
                sort,
            } => {
                api::link_ok(link)?;
                // A branch under a comment, or a top-level marker by its ids: 2.2's two ways.
                // A branch under a comment, or a top-level marker by its ids: 2.2's two ways.
                if parent.is_none() && ids.is_empty() {
                    return None;
                }
                if let Some(parent) = parent {
                    api::thing_ok(parent)?;
                }
                if ids.len() > api::MAX_IDS {
                    return None;
                }
                for id in ids {
                    api::link_ok(id)?;
                }
                let mut query = Query::new();
                query.pair("link", link);
                if let Some(parent) = parent {
                    query.pair("parent", parent);
                }
                // A list of names joined by `,`, which is what qoi splits on. Each is
                // checked on its own, so the join needs no encoding of its own.
                query.raw("ids", &ids.join(","));
                query.pair("sort", sort.param());
                Some(get(&format!("/api/more{query}")))
            }
            Request::About { group } => {
                api::group_ok(group)?;
                Some(get(&format!("/api/r/{group}/about")))
            }
            Request::Vote { id, dir } => {
                api::thing_ok(id)?;
                let way = dir.number().to_string();
                post(
                    "/api/vote",
                    &body([("id", Field::Words(id)), ("dir", Field::Words(&way))]),
                )
            }
            Request::Comment { parent, text } => {
                api::thing_ok(parent)?;
                if text.is_empty() || text.len() > MAX_REPLY {
                    return None;
                }
                post(
                    "/api/comment",
                    &body([
                        ("parent", Field::Words(parent)),
                        ("text", Field::Words(text)),
                    ]),
                )
            }
            Request::Submit { group, title, kind } => {
                api::group_ok(group)?;
                if title.is_empty() || title.len() > MAX_TITLE {
                    return None;
                }
                // qoi takes `url` or `text`, never both; an empty one means it wasn't
                // given, and it reads any value at `nsfw` as true, so an absent one is
                // how "not racy" is said.
                let (words, url, kind, nsfw) = match kind {
                    Submit::Text { text, nsfw } => (text.as_str(), "", "self", *nsfw),
                    Submit::Link { url, nsfw } => {
                        if url.len() > MAX_URL {
                            return None;
                        }
                        ("", url.as_str(), "link", *nsfw)
                    }
                };
                post(
                    "/api/submit",
                    &body([
                        ("sr", Field::Words(group)),
                        ("title", Field::Words(title)),
                        ("kind", Field::Words(kind)),
                        ("text", Field::Words(words)),
                        ("url", Field::Words(url)),
                        ("nsfw", Field::Words(if nsfw { "true" } else { "" })),
                    ]),
                )
            }
            Request::Subscribe { group, subscribe } => {
                // qoi refuses a compound here, so only a single name is asked about.
                api::single_ok(group)?;
                post(
                    "/api/subscribe",
                    &body([
                        ("sub", Field::Words(group)),
                        ("subscribe", Field::Answer(*subscribe)),
                    ]),
                )
            }
            Request::Picture { url } => {
                if url.is_empty() || url.len() > MAX_URL {
                    return None;
                }
                Some(Exchange {
                    method: Method::Get,
                    path: format!("/media?u={}", encode(url)),
                    body: None,
                    accept: IMAGE,
                })
            }
        }
    }
}

fn get(path: &str) -> Exchange {
    Exchange {
        method: Method::Get,
        path: path.to_string(),
        body: None,
        accept: JSON,
    }
}
fn post(path: &str, body: &str) -> Option<Exchange> {
    Some(Exchange {
        method: Method::Post,
        path: path.to_string(),
        body: Some(body.to_string()),
        accept: JSON,
    })
}

/// One field of a body. Almost all of them are words; `subscribe` is a real JSON
/// true/false, because qoi checks that it is one and answers 400 to anything else
/// (`/api/subscribe` in server.py).
enum Field<'a> {
    /// Words, as JSON writes them. Nothing is sent for none.
    Words(&'a str),
    /// A real true or false.
    Answer(bool),
}

/// A JSON body from fields in order. An empty value is left out, which is how qoi
/// reads "not given": it takes `url` or `text`, never both.
fn body<'a>(fields: impl IntoIterator<Item = (&'static str, Field<'a>)>) -> String {
    let mut out = String::from("{");
    let mut first = true;
    for (name, value) in fields {
        let said = match value {
            // Nothing is sent for a field with nothing in it.
            Field::Words("") => continue,
            Field::Words(text) => {
                let mut written = String::new();
                escape(&mut written, text);
                written
            }
            Field::Answer(yes) => (if yes { "true" } else { "false" }).to_string(),
        };
        if !core::mem::take(&mut first) {
            out.push(',');
        }
        escape(&mut out, name);
        out.push(':');
        out.push_str(&said);
    }
    out.push('}');
    out
}

/// A string as JSON writes it. Only what JSON has to say another way is touched: the
/// control characters become `\uXXXX`, and every other byte goes through as it is,
/// which leaves UTF-8 exactly as it was. A body is then always something the server
/// can read whatever it thinks the encoding is.
fn escape(out: &mut String, text: &str) {
    out.push('"');
    let bytes = text.as_bytes();
    // The part of the string up to here needs nothing said about it.
    let mut plain = 0;
    for (at, byte) in bytes.iter().enumerate() {
        let instead = match byte {
            b'"' => "\\\"",
            b'\\' => "\\\\",
            b'\n' => "\\n",
            b'\r' => "\\r",
            b'\t' => "\\t",
            0x00..=0x1f => {
                out.push_str(&text[plain..at]);
                out.push_str(&format!("\\u{byte:04x}"));
                plain = at + 1;
                continue;
            }
            _ => "",
        };
        if !instead.is_empty() {
            out.push_str(&text[plain..at]);
            out.push_str(instead);
            plain = at + 1;
        }
    }
    out.push_str(&text[plain..]);
    out.push('"');
}

/// Query parameters, in the order they were added.
struct Query(String);
impl core::fmt::Display for Query {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}
impl Query {
    fn new() -> Self {
        Query(String::new())
    }
    fn pair(&mut self, name: &str, value: impl Display) {
        self.raw(name, &encode(&value.to_string()));
    }
    /// A value that is already what it will be sent as.
    fn raw(&mut self, name: &str, value: &str) {
        self.0.push(if self.0.is_empty() { '?' } else { '&' });
        self.0.push_str(name);
        self.0.push('=');
        self.0.push_str(value);
    }
}

/// An address as one query value: everything that isn't unreserved becomes `%XX`.
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(*byte as char)
            }
            byte => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// What one request brought back. The `id` and `generation` are the request's own, so
/// that a reply to a place the user has left is dropped rather than shown (2.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub id: u64,
    pub generation: u64,
    pub answer: Answer,
}

/// The answer to one kind of request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// `/api/health` answered.
    Health,
    Me(Box<Me>),
    Accounts(Box<Accounts>),
    /// The groups the account is subscribed to.
    Subs(Vec<String>),
    Listing(Box<Listing>),
    Thread(Box<Thread>),
    /// The comments one `more` held back, flat and in reading order.
    More(Vec<Thing>),
    About(Box<About>),
    /// What Reddit said to a vote, a comment, a submit or a subscribe.
    Wrote(Box<Write>),
    /// The bytes of one picture.
    Picture(Vec<u8>),
    /// It didn't work.
    Failed(Failure),
}

/// Why a request didn't bring back an answer. Each of these has its own words (1.11).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The server answered with an error of its own.
    Api(ApiError),
    /// Nothing could be read from what it sent.
    Unreadable,
    /// The connection couldn't be made, or stopped.
    Unreachable,
    /// It didn't answer in time.
    TimedOut,
    /// It sent more than a reply is allowed to be.
    TooBig,
    /// There's no address to ask yet.
    NoServer,
    /// The certificate couldn't be checked, or there's no clock to check it with.
    Certificate,
}

impl From<api::Error> for Failure {
    fn from(why: api::Error) -> Self {
        match why {
            api::Error::Api(why) => Failure::Api(why),
            api::Error::Unreadable => Failure::Unreadable,
        }
    }
}
