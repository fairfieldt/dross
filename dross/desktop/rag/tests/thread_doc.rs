//! The reading pane's sections, from a thread (1.6). What is checked is what a person is
//! shown: the order of it, what each line says, and what it leads to.

use oscar_intl::Intl;
use oscar_rag::{
    api,
    model::{self, Thread},
    read::Read,
    request::{Answer, CommentSort, Failure, Reply},
    thread_doc::{self, Ctx, DEEPEST},
};
use oscar_ui::{Theme, widgets::Section};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

/// The time the fixture's posts and comments were made, and an hour later.
const THEN: i64 = 1_762_000_000;
const LATER: i64 = THEN + 3600;

/// What every section is built with: the read marks, the time, the words, the colors.
/// Nothing in these tests is narrow, so an address is shown whole. The window is the one
/// that knows how wide a line is; here that is a grapheme count.
struct Bench {
    read: Read,
    now: Option<i64>,
    intl: Intl,
    theme: Theme,
    /// What the window has been told about this post's pictures (1.7).
    pictures: model::Pictures,
    /// What has been decoded, by the address it was asked for.
    decoded: BTreeMap<String, Arc<oscar_ui::widgets::Picture>>,
    /// The passages a person has opened (1.7).
    shown: model::Spoilers,
    /// How wide the reading pane's text is, which is what a picture's place is measured
    /// against (1.7).
    width: u32,
}

impl Bench {
    fn new() -> Self {
        Self {
            read: Read::default(),
            now: Some(LATER),
            intl: Intl::new(&["en"]),
            theme: Theme::default(),
            pictures: model::Pictures::default(),
            decoded: BTreeMap::new(),
            shown: model::Spoilers::default(),
            width: 600,
        }
    }

    fn ctx(&self) -> Ctx<'_> {
        Ctx {
            read: &self.read,
            now: self.now,
            intl: &self.intl,
            theme: &self.theme,
            cut: &|address| address.to_string(),
            text_width: self.width,
            media: thread_doc::Media {
                asked: &self.pictures,
                decoded: &self.decoded,
            },
            spoilers: &self.shown,
        }
    }

    fn sections(&self, thread: &Thread) -> Vec<Section> {
        thread_doc::sections(thread, &self.ctx())
    }
}

/// The fixture thread, as qoi answers it.
fn fixture() -> Thread {
    let value = fixture_value();
    let mut thread = Thread::new(
        api::post(&value["post"]).expect("the fixture's post is a post"),
        CommentSort::Best,
        1,
    );
    let answer = Answer::Thread(Box::new(
        api::thread(&value).expect("the fixture is a thread"),
    ));
    thread.got(&reply(1, answer));
    thread
}

fn fixture_value() -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/thread.json");
    let body = std::fs::read(path).expect("the fixture is there");
    serde_json::from_slice(&body).expect("the fixture is JSON")
}

/// A thread of one comment under another, down to `deep` levels, for what 1.6 says about
/// a comment past six.
fn deep(deep: u32) -> Thread {
    let mut last = json!({
        "id": "t1_bottom", "parent_id": "t1_c1", "author": "deep", "score": 1,
        "created": 1_762_000_200.0, "body": "At the bottom.",
        "stickied": false, "distinguished": "", "is_op": false,
    });
    for at in (2..deep).rev() {
        last = json!({
            "id": format!("t1_c{at}"), "parent_id": format!("t1_c{}", at - 1), "author": "b",
            "score": 1, "created": 1_762_000_200.0, "body": "Deeper.",
            "stickied": false, "distinguished": "", "is_op": false,
            "children": [last],
        });
    }
    let value = json!({
        "post": post(),
        "comments": [{
            "id": "t1_c1", "parent_id": "t3_z1", "author": "a", "score": 5,
            "created": 1_762_000_100.0, "body": "Top.",
            "stickied": false, "distinguished": "", "is_op": false,
            "children": [last],
        }],
    });
    let mut thread = Thread::new(api::post(&value["post"]).unwrap(), CommentSort::Best, 1);
    thread.got(&reply(
        1,
        Answer::Thread(Box::new(api::thread(&value).unwrap())),
    ));
    thread
}

fn post() -> Value {
    json!({
        "id": "t3_z1", "link_id": "z1", "title": "How to borrow without copying",
        "author": "seaofbroccoli", "sub": "rust", "score": 42, "comments": 3,
        "created": THEN as f64, "permalink": "https://reddit.com/r/rust/comments/z1/",
        "path": "/r/rust/comments/z1/", "domain": "self.rust", "url": null,
        "over18": false, "stickied": false, "distinguished": "", "hint": "text",
        "media": {"kind": "text"}, "selftext": "",
    })
}

fn reply(generation: u64, answer: Answer) -> Reply {
    Reply {
        id: 1,
        generation,
        answer,
    }
}

/// The section a key names.
fn section<'a>(sections: &'a [Section], key: &str) -> &'a Section {
    sections
        .iter()
        .find(|section| section.key == key)
        .unwrap_or_else(|| {
            panic!(
                "{key} is there: {:?}",
                sections.iter().map(|s| s.key.as_str()).collect::<Vec<_>>()
            )
        })
}

/// The text of every block of a section, which is what a person reads. The marks around
/// the parts that could run the other way aren't part of what it says.
fn said(section: &Section) -> Vec<String> {
    section.blocks.iter().map(|b| plain(&b.text)).collect()
}

fn plain(text: &str) -> String {
    text.replace(['\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}'], "")
}

fn first(section: &Section) -> &oscar_ui::widgets::Block {
    section.blocks.first().expect("the section has a block")
}

// --- the post (1.6) ---

#[test]
fn the_post_is_the_first_thing_and_says_what_it_is() {
    let bench = Bench::new();
    let thread = fixture();
    let built = bench.sections(&thread);
    assert_eq!(
        built.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(),
        ["post", "comments-head", "c/t1_c1", "more/1", "c/t1_c5"]
    );
    let post = section(&built, "post");
    // The title, big and bold, is the first line (1.6).
    let title = first(post);
    assert_eq!(title.text, "How to borrow without copying");
    assert_eq!(title.size, Some(18));
    assert!(title.spans.iter().any(|span| span.bold));
    // Then the header: who, where, when, in the order 1.6 gives.
    let lines = said(post);
    assert_eq!(lines[1], "From u/seaofbroccoli");
    assert_eq!(lines[2], "Group rust");
    assert!(lines[3].starts_with("Posted "), "{:?}", lines[3]);
    assert!(lines[3].contains("42 points"), "{}", lines[3]);
    assert!(lines[3].contains("7 comments"), "{}", lines[3]);
    // Every header line is on the panel color, with nothing between them.
    for line in &post.blocks[1..=3] {
        assert!(line.background.is_some());
        assert!(line.flush);
    }
    // The names lead where Rag can show them.
    let from = &post.blocks[1];
    assert_eq!(
        from.links
            .iter()
            .map(|(_, to)| to.as_str())
            .collect::<Vec<_>>(),
        ["rag:u/seaofbroccoli"]
    );
    assert_eq!(
        post.blocks[2]
            .links
            .iter()
            .map(|(_, to)| to.as_str())
            .collect::<Vec::<_>>(),
        ["rag:r/rust"]
    );
}

#[test]
fn a_link_post_says_where_it_goes_and_cuts_a_long_address_in_the_middle() {
    let bench = Bench::new();
    let long = "https://example.com/a/very/long/path/that/will/not/fit/on/one/line/at/all";
    let mut value = post();
    value["url"] = json!(long);
    value["domain"] = json!("example.com");
    value["hint"] = json!("link");
    let mut thread = Thread::new(api::post(&value).unwrap(), CommentSort::Best, 1);
    thread.state = model::ThreadState::Ready;
    let built = thread_doc::post(&thread, &bench.ctx());
    let lines = said(&built);
    assert_eq!(
        lines.last().expect("there's a link line"),
        &format!("Link {long}")
    );

    // The same, where the window says the address won't fit: the beginning and the end
    // stay, and the words copied are still the whole address (1.6).
    let narrow = Ctx {
        // The window asks the toolkit to cut between graphemes; this address is plain
        // bytes, so bytes say the same thing here.
        cut: &|address: &str| {
            if address.len() <= 30 {
                return address.to_string();
            }
            format!("{}…{}", &address[..17], &address[address.len() - 12..])
        },
        ..bench.ctx()
    };
    let cut = thread_doc::post(&thread, &narrow);
    let shown = cut.blocks.last().expect("there's a link line");
    let line = plain(&shown.text);
    assert!(line.starts_with("Link https://"), "{line}");
    assert!(line.contains('…'), "{line}");
    assert!(line.ends_with("/at/all"), "{line}");
    assert!(shown.one_line);
    assert_eq!(shown.copy.as_deref(), Some(long));
}

#[test]
fn while_the_comments_are_coming_the_post_says_so() {
    let bench = Bench::new();
    let thread = Thread::new(api::post(&post()).unwrap(), CommentSort::Best, 1);
    let built = bench.sections(&thread);
    let post = section(&built, "post");
    assert_eq!(
        post.blocks.last().expect("a line").text,
        "Loading comments…"
    );
    // Nothing else is said about comments there aren't.
    assert_eq!(said(section(&built, "comments-head")).len(), 2);
}

// --- the heading and the sort (1.6) ---

#[test]
fn the_heading_names_the_sort_and_leads_to_the_others() {
    let bench = Bench::new();
    let thread = fixture();
    let built = bench.sections(&thread);
    let head = section(&built, "comments-head");
    assert!(head.blocks[0].rule, "a rule first");
    assert_eq!(said(head)[1], "Comments, sorted by Best");
    assert_eq!(head.blocks[1].links[0].1, "rag:sort");
    let mut again = fixture();
    again.sort = CommentSort::Controversial;
    let again = bench.sections(&again);
    let head = section(&again, "comments-head");
    assert_eq!(said(head)[1], "Comments, sorted by Controversial");
}

// --- a comment (1.6) ---

#[test]
fn a_comment_is_its_line_then_its_words() {
    let bench = Bench::new();
    let thread = fixture();
    let built = bench.sections(&thread);
    let comment = section(&built, "c/t1_c1");
    let line = &comment.blocks[0];
    // The line is the thing that collapses it, and it's open.
    let row = line.row.as_ref().expect("the author line is a row");
    assert_eq!(row.key, "t1_c1");
    assert_eq!(row.open, Some(true));
    // Who, in bold; then what they are; then the points and how old.
    assert!(line.text.starts_with("u/seaofbroccoli"), "{}", line.text);
    assert!(
        line.spans
            .iter()
            .any(|span| span.bold && &line.text[span.range.clone()] == "u/seaofbroccoli")
    );
    let line = plain(&line.text);
    assert!(line.contains("OP"), "{line}");
    assert!(line.contains("Moderator"), "{line}");
    assert!(line.contains("Pinned"), "{line}");
    assert!(line.contains("9 points"), "{line}");
    assert!(line.contains("55 minutes ago"), "{line}");
    // Its words come from Markdown, under the line, ahead of what it holds back.
    let below = said(comment);
    assert_eq!(below[1], "Borrow it.");
    assert!(below.contains(&"Or move it.".to_string()), "{below:?}");
}

#[test]
fn a_comment_newer_than_the_last_reading_says_new() {
    let thread = fixture();

    // Opened after the last comment: nothing is new.
    let mut read_late = Bench::new();
    read_late.read.opened("t3_z1", LATER, 7);
    for line in said(section(&read_late.sections(&thread), "c/t1_c1")) {
        assert!(!line.contains("new"), "nothing is newer: {line}");
    }

    // Read before they were written: every line says new.
    let mut early = Bench::new();
    early.read.opened("t3_z1", THEN + 150, 7);
    let lines: Vec<String> = early
        .sections(&thread)
        .iter()
        .flat_map(|section| section.blocks.iter())
        .filter(|block| {
            block
                .row
                .as_ref()
                .is_some_and(|row| row.key.starts_with("t1_"))
        })
        .map(|block| plain(&block.text))
        .collect();
    assert_eq!(lines.len(), 3, "every comment: {lines:?}");
    for line in lines {
        assert!(line.contains("new"), "every one is newer: {line}");
    }
}

#[test]
fn collapsing_an_author_line_hides_its_words_and_counts_its_replies() {
    let bench = Bench::new();
    let mut thread = fixture();
    thread.collapse("t1_c1");
    let built = bench.sections(&thread);
    let comment = section(&built, "c/t1_c1");
    // The line, and nothing else.
    assert_eq!(said(comment).len(), 1);
    let shown = &comment.blocks[0];
    assert_eq!(shown.row.as_ref().expect("a row").open, Some(false));
    // With the number of what it hides, whole: the reply and the marker's three.
    let line = plain(&shown.text);
    assert!(line.ends_with("· 4 replies"), "{line}");
    // Opening it again is the same line used again.
    thread.collapse("t1_c1");
    let built = bench.sections(&thread);
    assert!(said(section(&built, "c/t1_c1")).len() > 1);
}

#[test]
fn depth_is_indented_up_to_six_and_past_that_the_line_says_whose() {
    let bench = Bench::new();
    let thread = deep(9);
    let built = bench.sections(&thread);
    let lines: Vec<(u32, String)> = built
        .iter()
        .flat_map(|section| section.blocks.iter())
        .filter(|block| block.row.is_some())
        .map(|block| (block.indent, plain(&block.text)))
        .collect();
    assert_eq!(lines.len(), 9, "one line each: {lines:?}");
    // One level per depth, and no further.
    let indents: Vec<u32> = lines.iter().map(|(at, _)| *at).collect();
    assert_eq!(
        indents,
        (0..9u32).map(|at| at.min(DEEPEST)).collect::<Vec<_>>()
    );
    // A comment too deep to show by indent says whose it answers.
    assert!(lines[7].1.starts_with("to u/b · u/"), "{}", lines[7].1);
    for (at, (indent, line)) in lines.iter().enumerate() {
        let deep = *indent >= DEEPEST && at > DEEPEST as usize;
        assert_eq!(
            line.starts_with("to u/"),
            deep,
            "only a comment past six says whose it answers: {line}"
        );
    }
}

// --- what was held back (1.6) ---

#[test]
fn a_held_branch_asks_for_its_own_number() {
    let bench = Bench::new();
    let thread = fixture();
    let built = bench.sections(&thread);
    // Under the comment it belongs to, where its answer goes back.
    let under = section(&built, "c/t1_c1");
    let row = under
        .blocks
        .iter()
        .find(|block| block.row.as_ref().is_some_and(|r| r.key == "more/0/1"))
        .expect("the marker under the comment is a row");
    assert_eq!(plain(&row.text), "Load 3 more replies");
    // The one between top-level comments is a section of its own.
    let top = first(section(&built, "more/1"));
    assert_eq!(plain(&top.text), "Load more comments");
    assert_eq!(top.row.as_ref().expect("a row").key, "more/1");
}

#[test]
fn a_row_asking_says_so_and_a_row_that_failed_can_be_used_again() {
    let bench = Bench::new();
    let mut thread = fixture();
    // Asking for the branch under the first comment.
    let asked = thread
        .more(&model::Path(vec![0, 1]))
        .expect("the marker is there");
    assert!(matches!(asked, oscar_rag::request::Request::More { .. }));
    let built = bench.sections(&thread);
    let under = section(&built, "c/t1_c1");
    let row = under
        .blocks
        .iter()
        .find(|block| block.row.as_ref().is_some_and(|r| r.key == "more/0/1"))
        .expect("the row is still there");
    assert_eq!(row.text, "Loading…");

    // It didn't come back. The row says so, and is still a row.
    thread.state = model::ThreadState::Failed("more/0/1".into());
    let built = bench.sections(&thread);
    let under = section(&built, "c/t1_c1");
    let row = under
        .blocks
        .iter()
        .find(|block| block.row.as_ref().is_some_and(|r| r.key == "more/0/1"))
        .expect("the row is still there");
    assert_eq!(row.text, "Couldn't load. Try again.");
    assert!(row.row.as_ref().expect("a row").open.is_none());
}

// --- nothing to read (1.6) ---

#[test]
fn a_thread_with_no_comments_says_so() {
    let bench = Bench::new();
    let mut thread = fixture();
    thread.comments = Vec::new();
    thread.state = model::ThreadState::Ready;
    let built = bench.sections(&thread);
    assert_eq!(said(section(&built, "none")), ["No comments yet."]);
}

#[test]
fn the_current_comment_is_the_one_with_the_selection_behind_it() {
    let bench = Bench::new();
    let mut thread = fixture();
    assert!(
        !first(section(&bench.sections(&thread), "c/t1_c1"))
            .background
            .is_some()
    );
    thread.set_current(Some("t1_c1"));
    let built = bench.sections(&thread);
    let line = first(section(&built, "c/t1_c1"));
    assert_eq!(line.background, Some(bench.theme.selection));
}

// --- pictures (1.7) ---

/// The preview address of the picture these tests use.
const AT: &str = "https://preview.redd.it/z1.jpg?width=960";

/// A post carrying `media`, as qoi describes it, and a thread of it with nothing else.
fn carrying(media: Value, over18: bool) -> Thread {
    let mut value = post();
    let kind = media["kind"].as_str().unwrap_or("text").to_string();
    value["media"] = media;
    value["over18"] = json!(over18);
    value["hint"] = json!(kind);
    value["url"] = match kind.as_str() {
        "link" | "video" | "embed" | "external" => json!("https://elsewhere.test/a"),
        _ => Value::Null,
    };
    let mut thread = Thread::new(api::post(&value).unwrap(), CommentSort::Best, 1);
    thread.state = model::ThreadState::Ready;
    thread
}

fn image(at: &str, width: u32, height: u32) -> Value {
    json!({
        "kind": "image", "src": "https://i.redd.it/z1.jpg",
        "preview": {"src": at, "width": width, "height": height},
    })
}

/// The blocks the post is made of, which is where anything it carries shows.
fn blocks(thread: &Thread, bench: &Bench) -> Vec<oscar_ui::widgets::Block> {
    thread_doc::post(thread, &bench.ctx()).blocks
}

#[test]
fn a_picture_shows_its_place_first_and_takes_exactly_that_room() {
    let bench = Bench::new();
    let thread = carrying(image(AT, 960, 720), false);
    let built = blocks(&thread, &bench);
    let place = built
        .iter()
        .find(|block| block.text.contains("Loading picture…"))
        .expect("the picture's place says what's on its way");
    // The room a 960×720 picture takes in 600 pixels of text, which is what the text below
    // it will not move by (1.7).
    assert_eq!(place.min_height, 448);

    // Asked for, and nothing asked again (1.7).
    let mut asking = Bench::new();
    assert!(asking.pictures.ask(AT));
    assert!(!asking.pictures.ask(AT));
    let built = blocks(&thread, &asking);
    assert!(
        built
            .iter()
            .any(|block| block.text.contains("Loading picture…")),
        "while it's on its way its place stays"
    );
}

#[test]
fn a_picture_is_shown_at_its_own_size_and_never_larger() {
    let mut bench = Bench::new();
    bench.pictures.ask(AT);
    bench.pictures.got(AT);
    let picture = std::sync::Arc::new(
        oscar_ui::widgets::Picture::new(960, 720, vec![0x22_44_66; 960 * 720]).unwrap(),
    );
    bench.decoded.insert(AT.into(), picture);
    let built = blocks(&carrying(image(AT, 960, 720), false), &bench);
    let shown = built
        .iter()
        .find(|block| block.image.is_some())
        .expect("the picture is there");
    // Clicking it is what opens the picture window, and it is named by its address (1.7).
    assert_eq!(shown.image_key.as_deref(), Some(AT));

    // A small picture keeps its place at its own size: 64×48, not the 480 it's allowed.
    let small = Bench::new();
    let tiny = image("https://preview.redd.it/tiny.jpg", 64, 48);
    let thread = carrying(tiny, false);
    let place = blocks(&thread, &small)
        .iter()
        .find(|block| block.text.contains("Loading picture…"))
        .expect("its place is kept")
        .min_height;
    assert_eq!(place, 48, "a 64×48 picture is not drawn larger");

    // And a tall one is kept to the tallest 1.7 allows.
    let tall = Bench::new();
    let high = image("https://preview.redd.it/tall.jpg", 960, 4000);
    let place = blocks(&carrying(high, false), &tall)
        .iter()
        .find(|block| block.text.contains("Loading picture…"))
        .expect("its place is kept")
        .min_height;
    assert_eq!(place, thread_doc::TALLEST);
}

#[test]
fn a_marked_post_shows_nothing_until_it_is_asked_for() {
    let bench = Bench::new();
    let thread = carrying(image(AT, 960, 720), true);
    let built = blocks(&thread, &bench);
    let row = built
        .iter()
        .find(|block| block.row.is_some())
        .expect("there's a row in its place");
    assert_eq!(row.text, "Show picture");
    assert_eq!(row.row.as_ref().unwrap().key, thread_doc::SHOW);
    // Nothing about a picture: not its place, and so nothing to fetch.
    assert!(
        !said(&thread_doc::post(&thread, &bench.ctx()))
            .iter()
            .any(|line| line.contains("Loading"))
    );

    // Asked once, and it holds (1.7).
    let mut asked = Bench::new();
    asked.pictures.reveal("t3_z1");
    assert!(asked.pictures.revealed("t3_z1"));
    assert!(
        blocks(&thread, &asked)
            .iter()
            .any(|block| block.text.contains("Loading picture…")),
        "its picture is shown from then on"
    );
    assert!(asked.pictures.ask(AT), "and it is asked for once");
}

#[test]
fn a_gallery_shows_its_first_and_says_which_of_them_it_is() {
    let media = json!({
        "kind": "gallery",
        "items": [
            {"kind": "image", "src": "https://i.redd.it/g0.jpg", "preview": {"src": "https://preview.redd.it/g0.jpg", "width": 800, "height": 600}},
            {"kind": "image", "src": "https://i.redd.it/g1.jpg", "preview": {"src": "https://preview.redd.it/g1.jpg", "width": 800, "height": 600}},
            {"kind": "image", "src": "https://i.redd.it/g2.jpg", "preview": {"src": "https://preview.redd.it/g2.jpg", "width": 800, "height": 600}},
        ],
    });
    let bench = Bench::new();
    let built = said(&thread_doc::post(&carrying(media, false), &bench.ctx()));
    assert!(built.iter().any(|line| line == "1 of 3"), "{built:?}");
    // Only the first has a place: the rest are fetched when they're shown (1.7).
    assert_eq!(
        built
            .iter()
            .filter(|line| line.contains("Loading picture…"))
            .count(),
        1
    );
}

#[test]
fn a_video_says_what_it_is_and_leads_to_it() {
    let media = json!({
        "kind": "video", "src": "https://v.redd.it/abc",
        "preview": {"src": "https://preview.redd.it/v.jpg", "width": 480, "height": 270},
    });
    let bench = Bench::new();
    let built = thread_doc::post(&carrying(media, false), &bench.ctx());
    let line = said(&built)
        .into_iter()
        .find(|line| line.contains("Video"))
        .expect("the line says what it is");
    assert_eq!(line, "Video · Link");
    let block = built
        .blocks
        .iter()
        .find(|block| block.text.contains("Video"))
        .unwrap();
    // The post's own address, because that's where it can be watched (1.7).
    assert_eq!(block.links[0].1, "https://elsewhere.test/a");
}

#[test]
fn a_picture_that_can_not_be_shown_says_why_and_gives_the_address() {
    let thread = carrying(image(AT, 960, 720), false);

    // The bytes came and aren't a picture this can read.
    let mut bad = Bench::new();
    bad.pictures.ask(AT);
    bad.pictures.got(AT);
    let block = blocks(&thread, &bad)
        .into_iter()
        .find(|block| block.text.contains("Couldn't read that picture."))
        .expect("it says why");
    assert_eq!(block.links[0].1, AT);

    // The fetch didn't work: the words 1.11 gives for that, and the address.
    let mut failed = Bench::new();
    failed.pictures.ask(AT);
    failed.pictures.failed(AT, Failure::Unreachable);
    let lines = said(&thread_doc::post(&thread, &failed.ctx()));
    assert!(
        lines
            .iter()
            .any(|line| line == "Can't reach the server. Try again. Link"),
        "{lines:?}"
    );

    // There was never a picture to fetch.
    let none = json!({"kind": "image", "src": "https://i.redd.it/z1.jpg"});
    let lines = said(&thread_doc::post(
        &carrying(none, false),
        &Bench::new().ctx(),
    ));
    assert!(
        lines
            .iter()
            .any(|line| line == "There's no picture to show. Link"),
        "{lines:?}"
    );
}

#[test]
fn a_passage_opened_stays_open() {
    let mut value = post();
    value["selftext"] = json!("Before >!hidden!< after.");
    let thread = {
        let mut thread = Thread::new(api::post(&value).unwrap(), CommentSort::Best, 1);
        thread.state = model::ThreadState::Ready;
        thread
    };
    let bench = Bench::new();
    let closed = said(&thread_doc::post(&thread, &bench.ctx()));
    assert!(
        closed.iter().any(|line| line == "Before Spoiler after."),
        "{closed:?}"
    );

    // Opened, its words are there and the link isn't (1.7).
    let mut open = Bench::new();
    assert!(open.shown.open("t3_z1", 0));
    let built = thread_doc::post(&thread, &open.ctx());
    let shown = said(&built);
    assert!(
        shown.iter().any(|line| line == "Before hidden after."),
        "{shown:?}"
    );
    // The words are the passage's own now, not a link that stands for it.
    assert!(
        built
            .blocks
            .iter()
            .flat_map(|block| block.links.iter())
            .all(|(_, to)| !to.starts_with("rag:spoiler")),
        "the passage isn't a link any more"
    );
}
