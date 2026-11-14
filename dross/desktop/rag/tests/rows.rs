//! The rows of the post list and the groups pane, against every case 1.5 and 1.4 say a
//! row can be. Nothing is drawn here: a row is checked by what it says.

use oscar_intl::Intl;
use oscar_rag::{
    api,
    model::{self, List, List as Listing, State, Target, View},
    read::Read,
    request::{SearchSort, Sort, Top, UserSort},
    rows::{self, Ctx},
};
use oscar_ui::Theme;
use oscar_ui::widgets::{ListRow, Mark, RowKind};
use serde_json::{Value, json};

/// What time it is, for the ages.
const NOW: i64 = 1_762_000_000 + 3 * 3600;

/// The words, the colors and the clock a row is built with, with nothing else said
/// about it: no post read, the time as above, and no title long enough to be cut.
struct Bench {
    read: Read,
    intl: Intl,
    theme: Theme,
}

impl Bench {
    fn new() -> Bench {
        Bench {
            read: Read::default(),
            intl: Intl::new(&[]),
            theme: Theme::default(),
        }
    }

    fn ctx(&self) -> Ctx<'_> {
        Ctx {
            read: &self.read,
            now: Some(NOW),
            intl: &self.intl,
            theme: &self.theme,
            cut: &|_| false,
        }
    }

    /// The rows of a listing, as the window is handed them.
    fn rows(&self, list: &Listing) -> Vec<ListRow> {
        rows::posts(list, None, &self.ctx())
    }

    /// The detail line of one row, as the text it says, without the isolates a message
    /// format puts around what it substituted (1.5 is about the words).
    fn detail(&self, list: &Listing, at: usize) -> String {
        plain(&self.rows(list)[at].detail[0].text)
    }

    /// The color a piece of a row is said in.
    fn color_of(&self, list: &Listing, row: usize, line: usize, words: &str) -> Option<u32> {
        let built = self.rows(list);
        let line = &built[row].detail[line];
        line.spans
            .iter()
            .find(|span| plain(&line.text[span.range.clone()]) == plain(words))
            .map(|span| span.color)
            .unwrap_or(Some(self.theme.ink))
    }
}

/// A post as it came, with whatever a test needs said about it.
fn said(value: Value) -> api::Post {
    let mut json = json!({
        "id": "t3_z1", "link_id": "z1", "title": "How to borrow without copying",
        "author": "seaofbroccoli", "sub": "rust", "score": 482, "comments": 96,
        "created": 1_762_000_000.0, "permalink": "https://reddit.com/r/rust/comments/z1/",
        "path": "/r/rust/comments/z1/", "domain": "self.rust", "url": null, "over18": false,
        "stickied": false, "distinguished": "", "hint": "text", "media": {"kind": "text"},
        "selftext": "",
    });
    if let (Value::Object(extra), Value::Object(base)) = (value, &mut json) {
        for (key, value) in extra {
            base.insert(key, value);
        }
    }
    api::post(&json).expect("the test's post is a post")
}

fn post(id: &str) -> api::Post {
    said(json!({ "id": id, "link_id": id.trim_start_matches("t3_") }))
}

/// A listing of these posts, of some sort of place, ready to be looked at.
fn listing(posts: Vec<api::Post>, view: View) -> Listing {
    let mut list = List::new(view, 1);
    list.posts = posts;
    list.state = State::Ready;
    list.selected = Some(0);
    list
}

fn group(name: &str) -> View {
    View::Group {
        name: name.into(),
        sort: Sort::Hot,
        t: Top::All,
    }
}

/// The words of a formatted string, without the isolates around its parts.
fn plain(text: &str) -> String {
    // The isolate marks a message format puts around what it substituted.
    text.replace(['\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}'], "")
}

fn keys(rows: &[ListRow]) -> Vec<&str> {
    rows.iter().map(|row| row.key.as_str()).collect()
}

#[test]
fn a_plain_post_says_who_and_how_much() {
    let bench = Bench::new();
    let list = listing(vec![post("t3_z1")], group("rust"));
    // 1.5: `u/author · N points · N comments`, and nothing else.
    assert_eq!(
        bench.detail(&list, 0),
        "u/seaofbroccoli · 482 points · 96 comments"
    );
    // In the muted color, at 13px: the row says it, and says nothing else.
    let built = bench.rows(&list);
    assert_eq!(
        built[0].detail[0].spans[0].color,
        Some(bench.theme.detail_ink)
    );
    assert_eq!(built[0].detail.len(), 1);
}

#[test]
fn one_of_a_thing_is_said_as_one() {
    let bench = Bench::new();
    let list = listing(
        vec![said(json!({ "score": 1, "comments": 1 }))],
        group("rust"),
    );
    assert_eq!(
        bench.detail(&list, 0),
        "u/seaofbroccoli · 1 point · 1 comment"
    );
    let list = listing(
        vec![said(json!({ "score": 0, "comments": 0 }))],
        group("rust"),
    );
    assert_eq!(
        bench.detail(&list, 0),
        "u/seaofbroccoli · 0 points · 0 comments"
    );
}

#[test]
fn what_is_new_since_it_was_read_is_said_after_the_comments() {
    let mut bench = Bench::new();
    bench.read.opened("t3_z1", NOW - 60, 90);
    let list = listing(vec![post("t3_z1")], group("rust"));
    assert_eq!(
        bench.detail(&list, 0),
        "u/seaofbroccoli · 482 points · 96 comments, 6 new"
    );
    // And in the accent color, which plain text can't say (1.5).
    assert_eq!(
        bench.color_of(&list, 0, 0, "6 new"),
        Some(bench.theme.accent)
    );
    // The rest of the line stays muted.
    assert_eq!(
        bench.color_of(&list, 0, 0, "96 comments"),
        Some(bench.theme.detail_ink)
    );
    // A post that was never opened has no new count, however many comments it has.
    let bench = Bench::new();
    assert!(!bench.detail(&list, 0).contains("new"));
}

#[test]
fn a_group_is_said_where_a_listing_mixes_them() {
    let bench = Bench::new();
    let one = post("t3_z1");
    // Front page, All, a `+` group, a search over all, and a person's posts all mix (1.5).
    let mixed = [
        View::Group {
            name: "front".into(),
            sort: Sort::Best,
            t: Top::All,
        },
        group("all"),
        group("games+boards"),
        View::Search {
            query: "borrow".into(),
            group: None,
            sort: SearchSort::Relevance,
            t: Top::All,
        },
        View::User {
            name: "seaofbroccoli".into(),
            sort: UserSort::Hot,
        },
    ];
    for view in mixed {
        let line = bench.detail(&listing(vec![one.clone()], view), 0);
        assert!(line.ends_with(" · rust"), "{line}");
    }
    // One group, and a search inside one: a row doesn't say what every row says.
    let plain = [
        group("rust"),
        View::Search {
            query: "borrow".into(),
            group: Some("rust".into()),
            sort: SearchSort::Relevance,
            t: Top::All,
        },
    ];
    for view in plain {
        let line = bench.detail(&listing(vec![one.clone()], view), 0);
        assert!(!line.contains(" · rust"), "{line}");
    }
}

#[test]
fn a_link_post_says_where_it_leads() {
    let bench = Bench::new();
    let list = listing(
        vec![said(
            json!({ "domain": "blog.rust-lang.org", "hint": "link", "url": "https://blog.rust-lang.org/2025/10/30/x.html" }),
        )],
        group("rust"),
    );
    assert!(
        bench.detail(&list, 0).ends_with(" · blog.rust-lang.org"),
        "the domain is said"
    );
    // A self post's domain is its own group's, and isn't said twice (2.2).
    let list = listing(vec![post("t3_z1")], group("rust"));
    assert!(!bench.detail(&list, 0).contains("self.rust"));
}

#[test]
fn what_a_post_is_and_how_it_was_made_is_said_at_the_end() {
    let bench = Bench::new();
    let line = |value: Value| bench.detail(&listing(vec![said(value)], group("rust")), 0);
    // In 1.5's order: Pinned, NSFW, then the kind.
    assert!(line(json!({ "stickied": true })).ends_with(" · Pinned"));
    assert!(line(json!({ "over18": true })).ends_with(" · NSFW"));
    // A distinguished post is pinned too, as qoi says it is (2.2).
    assert!(line(json!({ "distinguished": "moderator" })).ends_with(" · Pinned"));
    // NSFW is the red word, which plain text can't say.
    let nsfw = listing(vec![said(json!({ "over18": true }))], group("rust"));
    assert_eq!(bench.color_of(&nsfw, 0, 0, "NSFW"), Some(rows::RED));

    for (hint, word, media) in [
        (
            "image",
            "Picture",
            json!({"kind": "image", "preview": {"src": "https://preview.redd.it/x.jpg", "width": 960, "height": 720}}),
        ),
        ("gallery", "Gallery", json!({"kind": "gallery"})),
        ("video", "Video", json!({"kind": "video"})),
    ] {
        let line = line(json!({ "hint": hint, "media": media }));
        assert!(line.ends_with(&format!(" · {word}")), "{hint} said {line}");
    }
    // A text post and a link post are not kinds a row names.
    for hint in ["text", "link"] {
        let line = line(
            json!({ "hint": hint, "domain": if hint == "link" { "example.com" } else { "self.rust" } }),
        );
        for word in ["Picture", "Gallery", "Video"] {
            assert!(!line.contains(word), "{hint} said {word}");
        }
    }
    // Everything at once, in order.
    let all = line(
        json!({ "stickied": true, "over18": true, "hint": "gallery", "media": {"kind": "gallery"} }),
    );
    assert!(all.ends_with(" · Pinned · NSFW · Gallery"), "{all}");
}

#[test]
fn an_unread_post_is_bold_and_has_a_dot() {
    use oscar_ui::widgets::Mark;
    let mut bench = Bench::new();
    let list = listing(vec![post("t3_z1")], group("rust"));
    let built = bench.rows(&list);
    assert!(built[0].title_bold, "unread is bold");
    // The dot is the row's own ink: bold and a quiet dot say unread between them, and a
    // coloured one would be a second statement the line doesn't make (1.5).
    assert_eq!(built[0].mark, Some(Mark::Dot(bench.theme.ink)));
    // Two lines of title, and the age where a row's trailing text goes.
    assert_eq!(built[0].title_lines, 2);
    assert_eq!(plain(&built[0].trailing), "3 h");

    // Read: not bold, and the room of a dot where it was (1.5).
    bench.read.opened("t3_z1", NOW, 96);
    let built = bench.rows(&list);
    assert!(!built[0].title_bold);
    assert_eq!(built[0].mark, Some(Mark::NoDot));
}

#[test]
fn an_age_is_said_short_at_the_end_of_a_row() {
    let bench = Bench::new();
    let made = |ago: i64| {
        let list = listing(
            vec![said(json!({ "created": (NOW - ago) as f64 }))],
            group("rust"),
        );
        plain(&bench.rows(&list)[0].trailing)
    };
    // 1.5's own examples, and the steps between them.
    assert_eq!(made(30), "now", "under a minute is now");
    assert_eq!(made(9 * 60), "9 m");
    assert_eq!(made(3 * 3600), "3 h");
    assert_eq!(made(2 * 86_400), "2 d");
    assert_eq!(made(70 * 86_400), "2 mo");
    assert_eq!(made(800 * 86_400), "2 y");
    // A machine with no clock says no age (2.5).
    let mut ctx = bench.ctx();
    ctx.now = None;
    let built = rows::posts(&listing(vec![post("t3_z1")], group("rust")), None, &ctx);
    assert_eq!(plain(&built[0].trailing), "now");
}

#[test]
fn a_title_that_was_cut_carries_its_whole_self() {
    let bench = Bench::new();
    let list = listing(vec![post("t3_z1")], group("rust"));
    // The row builder doesn't lay out, so the window says what it had to cut (1.5).
    let mut ctx = bench.ctx();
    ctx.cut = &|_| true;
    let built = rows::posts(&list, None, &ctx);
    assert_eq!(built[0].tooltip, "How to borrow without copying");
    // When it wasn't cut, the row has no tooltip.
    assert_eq!(bench.rows(&list)[0].tooltip, "");
}

#[test]
fn the_last_row_asks_for_more_when_there_is_more() {
    let bench = Bench::new();
    let mut list = listing(vec![post("t3_z1")], group("rust"));
    // No cursor, no row.
    assert_eq!(bench.rows(&list).len(), 1);
    list.after = Some("c".into());
    let built = bench.rows(&list);
    assert_eq!(built.len(), 2);
    assert_eq!(
        built[1].kind,
        RowKind::Action,
        "it is an action, not a post"
    );
    assert_eq!(built[1].title, "Load more posts");
    // While it's on its way it says so, and there is still only one (1.5).
    list.state = State::More;
    let built = bench.rows(&list);
    assert_eq!(built[1].title, "Loading…");
    assert_eq!(built.len(), 2);
}

#[test]
fn nothing_to_show_says_so() {
    let bench = Bench::new();
    let empty = listing(Vec::new(), group("rust"));
    let built = bench.rows(&empty);
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].title, "No posts.");
    assert_eq!(built[0].kind, RowKind::Message);

    let mut hide = empty;
    hide.hide_read = true;
    assert_eq!(bench.rows(&hide)[0].title, "No unread posts.");
}

#[test]
fn hide_read_leaves_only_the_unread_ones_and_the_one_that_is_open() {
    let mut bench = Bench::new();
    bench.read.opened("t3_z1", NOW, 96);
    let list = listing(vec![post("t3_z1"), post("t3_z2")], group("rust"));
    let mut hide = list.clone();
    hide.hide_read = true;
    // The one that's open stays (1.5).
    let built = rows::posts(&hide, Some("t3_z1"), &bench.ctx());
    assert_eq!(keys(&built), ["t3_z1", "t3_z2"]);
    let built = rows::posts(&hide, None, &bench.ctx());
    assert_eq!(keys(&built), ["t3_z2"]);
    // With Hide read off, both are there.
    assert_eq!(keys(&bench.rows(&list)), ["t3_z1", "t3_z2"]);
}

#[test]
fn a_row_is_its_post_and_nothing_else() {
    let bench = Bench::new();
    let list = listing(vec![post("t3_z1"), post("t3_z2")], group("rust"));
    let built = bench.rows(&list);
    // The key is the post's fullname, which is what a row keeps its identity by.
    assert_eq!(keys(&built), ["t3_z1", "t3_z2"]);
    assert_eq!(built[0].kind, RowKind::Item);
    assert_eq!(built[0].title, "How to borrow without copying");
}

#[test]
fn a_list_that_is_loading_says_so_and_shows_nothing() {
    let bench = Bench::new();
    let mut loading = List::new(group("rust"), 1);
    loading.state = State::Loading;
    let built = bench.rows(&loading);
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].title, "Loading…");
    // A list that failed still shows what it had: the words about what went wrong are
    // the window's to say, in the status line (1.11).
    let mut failed = listing(vec![post("t3_z1")], group("rust"));
    failed.state = State::Failed(oscar_rag::request::Failure::Unreachable);
    assert_eq!(keys(&bench.rows(&failed)), ["t3_z1"]);
}

// --- the groups pane (1.4) ---

fn pane() -> (Read, Intl, Theme) {
    (Read::default(), Intl::new(&[]), Theme::default())
}

fn building<'a>(read: &'a Read, intl: &'a Intl, theme: &'a Theme) -> Ctx<'a> {
    Ctx {
        read,
        now: None,
        intl,
        theme,
        cut: &|_| false,
    }
}

#[test]
fn the_groups_are_the_rows_in_the_order_the_pane_says() {
    let (read, intl, theme) = pane();
    let ctx = building(&read, &intl, &theme);
    let mut groups = model::Groups::default();
    // Signed out: no Front page, and nothing under a Subscribed heading.
    let built = rows::groups(&groups, &|_| None, &ctx);
    assert_eq!(keys(&built), ["g/all"]);
    assert_eq!(built[0].title, "All");

    groups.signed_in(true);
    groups.set_subscribed(vec!["rust".into(), "Erlang".into()]);
    groups.opened(&Target::User("seaofbroccoli".into()));
    let built = rows::groups(&groups, &|_| None, &ctx);
    // Front page first, then All, then the headings and what's under them (1.4).
    assert_eq!(
        keys(&built),
        [
            "g/front",
            "g/all",
            "h/subscribed",
            "g/Erlang",
            "g/rust",
            "h/other",
            "u/seaofbroccoli"
        ]
    );
    assert_eq!(built[0].title, "Front page");
    // Sorted without regard to case, and shown as they were, without an `r/`.
    assert_eq!(built[3].title, "Erlang");
    assert_eq!(built[4].title, "rust");
    // Case decides nothing about the order.
    let mut again = model::Groups::default();
    again.signed_in(true);
    again.set_subscribed(vec!["rust".into(), "Erlang".into(), "amiga".into()]);
    let built = rows::groups(&again, &|_| None, &ctx);
    assert_eq!(&keys(&built)[3..6], ["g/amiga", "g/Erlang", "g/rust"]);
    assert_eq!(built[2].kind, RowKind::Heading);
    assert_eq!(built[2].title, "Subscribed");
}

#[test]
fn a_group_with_unread_posts_is_bold_and_counts_them() {
    let (read, intl, theme) = pane();
    let ctx = building(&read, &intl, &theme);
    let mut groups = model::Groups::default();
    groups.opened(&Target::Group("rust".into()));
    let built = rows::groups(&groups, &|at| (at.name() == "rust").then_some(7), &ctx);
    let at = built.iter().position(|row| row.key == "g/rust").unwrap();
    assert!(built[at].title_bold);
    assert_eq!(built[at].badge, Some(7));
    // A group that hasn't been loaded shows no count: Rag doesn't know (1.4).
    let built = rows::groups(&groups, &|_| None, &ctx);
    let at = built.iter().position(|row| row.key == "g/rust").unwrap();
    assert!(!built[at].title_bold);
    assert_eq!(built[at].badge, None);
}

#[test]
fn a_row_key_names_the_thing_it_is_a_row_for() {
    // The window gets keys back from events and has to know what they were.
    assert_eq!(rows::target("g/front"), Some(Target::Front));
    assert_eq!(rows::target("g/all"), Some(Target::All));
    assert_eq!(rows::target("g/rust"), Some(Target::Group("rust".into())));
    assert_eq!(
        rows::target("u/seaofbroccoli"),
        Some(Target::User("seaofbroccoli".into()))
    );
    assert_eq!(rows::target("h/subscribed"), None);
    assert_eq!(rows::target("t3_z1"), None);
    // And the other way round, for every kind.
    for at in [
        Target::Front,
        Target::All,
        Target::Group("rust".into()),
        Target::User("a-b".into()),
    ] {
        assert_eq!(rows::target(&rows::key(&at)), Some(at));
    }
}

#[test]
fn a_vote_shows_in_the_points_and_nothing_else_does() {
    let bench = Bench::new();
    let mut list = listing(vec![post("t3_z1")], group("rust"));
    // Nobody has voted it: the points are said like the rest of the line (1.5).
    assert_eq!(
        bench.color_of(&list, 0, 0, "482 points"),
        Some(bench.theme.detail_ink)
    );
    // Upvoted: the accent (1.8).
    list.posts[0].likes = Some(true);
    assert_eq!(
        bench.color_of(&list, 0, 0, "482 points"),
        Some(bench.theme.accent)
    );
    // Downvoted: red, which is the program's own (2.9).
    list.posts[0].likes = Some(false);
    assert_eq!(bench.color_of(&list, 0, 0, "482 points"), Some(rows::RED));
    // The rest of the line is not the vote's to colour.
    assert_eq!(
        bench.color_of(&list, 0, 0, "96 comments"),
        Some(bench.theme.detail_ink)
    );
    // A vote taken back is nothing said about a vote again.
    list.posts[0].likes = None;
    assert_eq!(
        bench.color_of(&list, 0, 0, "482 points"),
        Some(bench.theme.detail_ink)
    );
    // The number itself has nothing to do with it: a post down to a negative score that
    // nobody has voted is said the same plain way (1.5), and the same negative number
    // that the server says was upvoted is said in the accent (1.8).
    list.posts[0].score = -3;
    assert_eq!(
        bench.color_of(&list, 0, 0, "-3 points"),
        Some(bench.theme.detail_ink)
    );
    list.posts[0].likes = Some(true);
    assert_eq!(
        bench.color_of(&list, 0, 0, "-3 points"),
        Some(bench.theme.accent)
    );
}

#[test]
fn the_dot_on_an_unread_post_is_the_same_ink_as_its_title() {
    let mut bench = Bench::new();
    let list = listing(vec![post("t3_z1"), post("t3_z2")], group("rust"));
    let second = list.posts[1].clone();
    bench.read.mark_read(&second, 0);
    let rows = bench.rows(&list);
    // Unread: the dot is the row's own ink and nothing else's — not the accent, which
    // says a vote or a "new", and not the quiet grey of the detail line (1.5). On a
    // chosen row the list itself draws that ink as the colour a chosen row's text has.
    assert_eq!(rows[0].mark, Some(Mark::Dot(bench.theme.ink)));
    assert_ne!(rows[0].mark, Some(Mark::Dot(bench.theme.accent)));
    assert_ne!(
        rows[0].mark,
        Some(Mark::Dot(bench.theme.detail_ink)),
        "not the detail line's grey either"
    );
    // Read: the room of a dot, in no colour at all.
    assert_eq!(rows[1].mark, Some(Mark::NoDot));
}
