//! The shapes of 2.2, against files written from what qoi's backend answers. Every one
//! of them is a fixture: nothing here goes near Reddit.

use oscar_rag::api::{self, ApiError, Code, Distinguished, Kind, Thing, Write};
use serde_json::{Value, json};

/// A fixture, read from this crate's own `tests/fixtures`.
fn fixture(name: &str) -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/");
    let body = std::fs::read(format!("{path}{name}")).expect("the fixture is there");
    api::parse(&body).unwrap_or_else(|why| panic!("{name} should be readable: {why:?}"))
}

fn read<T>(name: &str, f: impl Fn(&Value) -> Option<T>) -> T {
    let value = fixture(name);
    f(&value).unwrap_or_else(|| panic!("{name} should read as its shape"))
}

/// The first thing of a page, thread or list, whichever it is.
fn first<T>(things: &[T]) -> &T {
    things.first().expect("the fixture has one")
}

/// A comment, or the name of the marker that isn't one.
fn comment(thing: &Thing) -> &api::Node {
    match thing {
        Thing::Comment(node) => node,
        Thing::More(more) => panic!("a marker of {} is not a comment", more.count),
    }
}

#[test]
fn me_names_the_account() {
    let signed = read("me.json", api::me);
    assert_eq!(signed.name.as_deref(), Some("dross"));
    assert_eq!(signed.karma, 1234);
    assert!(signed.signed_in());

    // `auth` is read for nothing: its states are what the error codes say (2.2).
    let out = read("me-anon.json", api::me);
    assert_eq!(out.name, None);
    assert_eq!(out.karma, 0);
    assert!(!out.signed_in());
}

#[test]
fn accounts_lists_names_and_the_current_one() {
    let list = read("accounts.json", api::accounts);
    assert_eq!(list.names, ["dross", "alt"]);
    assert_eq!(list.current.as_deref(), Some("dross"));

    // Nobody signed in says so with an empty list and no name.
    let none = api::accounts(&json!({"accounts": [], "current": null})).unwrap();
    assert!(none.names.is_empty());
    assert_eq!(none.current, None);
}

#[test]
fn subs_are_the_groups_the_account_follows() {
    assert_eq!(
        read("subs.json", api::subs),
        ["rust", "programming", "unix"]
    );
    assert!(api::subs(&json!({"subs": []})).unwrap().is_empty());
}

#[test]
fn health_says_whether_the_address_is_one() {
    assert!(api::health(&fixture("health.json")));
    assert!(!api::health(&json!({"ok": false})));
    assert!(!api::health(&json!({})));
}

#[test]
fn about_is_a_name_and_its_title() {
    let group = read("about.json", api::about);
    assert_eq!(group.name, "rust");
    assert_eq!(group.title, "Rust");
}

#[test]
fn listing_posts_are_whole_rows() {
    let page = read("listing.json", api::listing);
    assert_eq!(page.posts.len(), 3);
    assert_eq!(page.after.as_deref(), Some("t3_z3"));

    // A text post: its own words, nothing to show, and no domain to add (1.7).
    let text = first(&page.posts);
    assert_eq!(text.id, "t3_z1");
    assert_eq!(text.link_id, "z1");
    assert_eq!(text.title, "How to borrow without copying");
    assert_eq!(text.author, "seaofbroccoli");
    assert_eq!(text.sub, "rust");
    assert_eq!(text.score, 42);
    assert_eq!(text.likes, Some(true));
    assert_eq!(text.comments, 7);
    assert_eq!(text.created, 1_762_000_000);
    assert_eq!(
        text.permalink,
        "https://reddit.com/r/rust/comments/z1/how_to_borrow_without_copying/"
    );
    assert_eq!(text.kind, Kind::Text);
    assert!(!text.is_link());
    assert_eq!(text.link_domain(), None);
    assert_eq!(text.media.kind, Kind::Text);
    assert_eq!(text.media.src, None);
    assert_eq!(text.media.preview, None);
    assert!(!text.media.has_picture());
    assert_eq!(
        text.selftext,
        "Borrowing is the part of Rust that took longest for me to want."
    );

    // A link post: a domain, an address, a picture, and the tags a row can carry.
    let link = &page.posts[1];
    assert_eq!(link.kind, Kind::Link);
    assert!(link.is_link());
    assert_eq!(link.link_domain(), Some("example.com"));
    assert_eq!(link.url.as_deref(), Some("https://example.com/a"));
    assert_eq!(link.media.src.as_deref(), Some("https://example.com/a"));
    assert_eq!(
        link.media.preview.as_ref().map(|p| p.src.as_str()),
        Some("https://i.redd.it/z2.jpg")
    );
    assert_eq!(
        link.media.preview.as_ref().map(|p| (p.width, p.height)),
        Some((640, 480))
    );
    assert!(link.over18);
    assert!(link.stickied);
    assert_eq!(link.distinguished, Distinguished::Moderator);
    assert_eq!(link.likes, None);
    assert_eq!(link.score, 0);

    // A picture too big to fetch whole still has the one that isn't.
    let picture = &page.posts[2];
    assert_eq!(picture.kind, Kind::Image);
    assert_eq!(
        picture.media.src.as_deref(),
        Some("https://i.redd.it/z3.jpg")
    );
    assert_eq!(
        picture.media.preview.as_ref().map(|p| (p.width, p.height)),
        Some((960, 600))
    );
    assert!(picture.media.has_picture());
    assert_eq!(picture.author, "[deleted]");
    assert_eq!(picture.score, -3);
    assert_eq!(picture.distinguished, Distinguished::Admin);
}

#[test]
fn a_distinguished_that_isn_t_one_is_no_tag() {
    // This is Reddit's own free-text field. A new value there must not make a page
    // unreadable; it means nothing a row would show.
    let page = json!({"posts": [with("post.json", |post| post["distinguished"] = json!("awards"))],
                      "after": null});
    let page = api::listing(&page).unwrap();
    assert_eq!(first(&page.posts).distinguished, Distinguished::None);
}

#[test]
fn a_post_that_is_a_gallery_carries_every_picture() {
    let page = read("gallery.json", api::listing);
    let post = first(&page.posts);
    assert_eq!(post.kind, Kind::Gallery);
    assert_eq!(post.media.kind, Kind::Gallery);
    assert_eq!(post.media.items.len(), 2);
    assert_eq!(
        post.media.items[0].src.as_deref(),
        Some("https://i.redd.it/g1-0.jpg")
    );
    assert_eq!(
        post.media.items[0]
            .preview
            .as_ref()
            .map(|p| (p.width, p.height)),
        Some((320, 240))
    );
    assert_eq!(
        post.media.items[1]
            .preview
            .as_ref()
            .map(|p| (p.width, p.height)),
        Some((160, 120))
    );
    assert!(post.media.has_picture());
    // A gallery has no one picture of its own; the items are the whole of it.
    assert_eq!(post.media.preview, None);
}

#[test]
fn a_post_with_nothing_to_show_reads_as_nothing_to_show() {
    let page = read("media-none.json", api::listing);
    let post = first(&page.posts);
    assert_eq!(post.kind, Kind::Video);
    assert!(post.kind.is_video());
    assert_eq!(post.media.preview, None);
    assert_eq!(post.media.items.len(), 0);
    assert!(!post.media.has_picture());
    // The address is still there, because 1.7 says to link it when there's no picture.
    assert_eq!(post.media.src.as_deref(), Some("https://v.redd.it/abc"));
}

#[test]
fn a_thread_is_its_post_and_its_comments_in_order() {
    let thread = read("thread.json", api::thread);
    assert_eq!(thread.post.link_id, "z1");
    assert_eq!(thread.post.selftext, "Borrowing.");

    // A marker at the top level is between the comments, not after them (2.2).
    let seen: Vec<&str> = thread
        .comments
        .iter()
        .map(|thing| match thing {
            Thing::Comment(_) => "comment",
            Thing::More(_) => "more",
        })
        .collect();
    assert_eq!(seen, ["comment", "more", "comment"]);

    let top = comment(first(&thread.comments));
    assert_eq!(top.id, "t1_c1");
    assert_eq!(top.parent, "t3_z1");
    assert_eq!(top.author, "seaofbroccoli");
    assert_eq!(top.body, "Borrow it.");
    assert_eq!(top.score, 9);
    assert_eq!(top.created, 1_762_000_300);
    assert!(top.is_op);
    assert!(top.stickied);
    assert_eq!(top.distinguished, Distinguished::Moderator);
    // The reply, and the marker that says there are more of them: said as a field or as
    // a thing among the replies, it is the same statement, and the node ends with it.
    assert_eq!(top.children.len(), 2);

    // The replies are nested, and what's held back under them is read from the node.
    let reply = comment(first(&top.children));
    assert_eq!(reply.id, "t1_c2");
    assert_eq!(reply.parent, "t1_c1");
    assert_eq!(reply.likes, Some(false));
    assert!(reply.children.is_empty());
    let held = top.more.as_ref().expect("the reply is held back");
    assert_eq!(held.count, 3);
    assert_eq!(held.ids, ["c9"]);
    assert_eq!(held.parent, "t1_c1");

    // A top-level marker names its ids and what they answer.
    let Thing::More(marked) = &thread.comments[1] else {
        panic!("a marker between comments")
    };
    assert_eq!(marked.count, 12);
    assert_eq!(marked.ids, ["c3", "c4"]);
    assert_eq!(marked.parent, "t3_z1");
    assert_eq!(comment(&thread.comments[2]).id, "t1_c5");
}

#[test]
fn more_things_are_flat_and_in_reading_order() {
    let things = read("more.json", api::things);
    assert_eq!(things.len(), 3);
    let seen: Vec<String> = things
        .iter()
        .map(|thing| match thing {
            Thing::Comment(node) => node.id.clone(),
            Thing::More(more) => format!("more:{}", more.count),
        })
        .collect();
    assert_eq!(seen, ["t1_c3", "more:2", "t1_c4"]);

    // What `/api/more` brings has no children of its own: the model joins them (2.5).
    for thing in &things {
        if let Thing::Comment(node) = thing {
            assert!(node.children.is_empty());
            assert_eq!(node.more, None);
        }
    }
    assert_eq!(comment(&things[0]).parent, "t1_c1");
    assert_eq!(comment(&things[2]).parent, "t3_z1");
}

#[test]
fn a_write_says_what_it_made() {
    match read("comment.json", api::write) {
        Write::Done { made: Some(made) } => {
            assert_eq!(made.id, "t1_c5");
            assert_eq!(made.parent.as_deref(), Some("t3_z1"));
            assert_eq!(made.author.as_deref(), Some("dross"));
            assert_eq!(made.body.as_deref(), Some("Thanks."));
            assert_eq!(made.created, Some(1_762_000_600));
        }
        other => panic!("a comment should read as made: {other:?}"),
    }
}

#[test]
fn a_write_that_was_refused_keeps_its_own_words() {
    // 1.8: these are shown as they are, not mapped to anything of ours.
    assert_eq!(
        read("write-refused.json", api::write),
        Write::Refused("that comment was deleted".to_string())
    );
    // What qoi itself says when it won't send the request at all.
    let why = api::write(&json!({"error": "you can't join that and that together"})).unwrap();
    assert_eq!(
        why,
        Write::Refused("you can't join that and that together".to_string())
    );
}

#[test]
fn a_write_that_said_yes_said_yes() {
    // A vote and a subscribe answer nothing but that they did it.
    assert_eq!(read("vote.json", api::write), Write::Done { made: None });
    assert_eq!(
        read("subscribe.json", api::write),
        Write::Done { made: None }
    );
}

#[test]
fn an_error_reply_keeps_what_the_server_said() {
    let rate = api::error(429, &fixture("error-rate.json"));
    assert_eq!(rate.status, 429);
    assert_eq!(rate.code, Some(Code::RateLimited));
    assert_eq!(rate.retry_after, Some(30));

    let blocked = api::error(403, &fixture("error-blocked.json"));
    assert_eq!(blocked.code, Some(Code::Blocked));
    assert_eq!(blocked.retry_after, None);

    let expired = api::error(401, &fixture("error-reauth.json"));
    assert_eq!(expired.code, Some(Code::Reauth));

    // A body that isn't the shape 2.2 describes still says at least its status.
    let bare = api::error(502, &json!({"detail": "nope"}));
    assert_eq!(
        (bare.status, bare.code, bare.retry_after),
        (502, None, None)
    );
    let html = api::error(500, &Value::Null);
    assert_eq!(
        (html.status, html.code, html.retry_after),
        (500, None, None)
    );
}

#[test]
fn every_code_that_exists_is_known() {
    // The codes 2.2 lists are the ones 1.11 has words for. A new one upstream is not
    // an error to read, it's no code, and falls back to the status's own words.
    for (code, name) in [
        (Code::RateLimited, "rate_limited"),
        (Code::Reauth, "reauth_required"),
        (Code::Blocked, "blocked"),
        (Code::Forbidden, "forbidden"),
        (Code::NotFound, "not_found"),
        (Code::Challenge, "challenge"),
        (Code::Upstream, "upstream"),
    ] {
        assert_eq!(
            api::error(400, &json!({"error": "x", "code": name})).code,
            Some(code)
        );
    }
    assert_eq!(
        api::error(400, &json!({"error": "x", "code": "sideways"})).code,
        None
    );
    // A code that isn't a name at all is the same answer.
    assert_eq!(api::error(400, &json!({"code": 7})).code, None);
}

#[test]
fn nothing_that_isn_t_json_is_unreadable() {
    let nothing = [
        ("html", b"<!doctype html><h1>502</h1>".as_slice()),
        ("a list", b"[1,2,3]".as_slice()),
        ("invalid UTF-8", b"{\"a\": \"\xff\xfe\"}".as_slice()),
        ("truncated", b"{\"posts\": [".as_slice()),
        ("empty", b"".as_slice()),
        ("a bare word", b"nope".as_slice()),
    ];
    for (what, body) in nothing {
        assert_eq!(
            api::parse(body).err(),
            Some(api::Error::Unreadable),
            "{what} should not read"
        );
    }
}

#[test]
fn a_wrong_type_or_a_missing_field_is_unreadable() {
    let whole = fixture("post.json");
    assert!(api::post(&whole).is_some());

    // Every one of these is the same answer as a body that isn't JSON at all.
    let wrong = [
        json!({"after": null}),                // a page with no posts field at all
        json!({"posts": {}, "after": null}),   // not a list
        json!({"posts": [{}], "after": null}), // a post with nothing in it
        json!({"posts": [{"id": "t3_z1"}], "after": null}), // almost all of it missing
        json!({"posts": [], "after": 3}),      // a cursor that isn't a name
        json!({"posts": "t3_z1", "after": null}), // posts that aren't a list
    ];
    for case in &wrong {
        assert_eq!(api::listing(case), None, "{case} should not read as a page");
    }

    // A number that's a string, a name that's null, a kind that isn't one.
    assert_eq!(
        api::post(&with("post.json", |post| post["score"] = json!("42"))),
        None
    );
    assert_eq!(
        api::post(&with("post.json", |post| post["author"] = json!(null))),
        None
    );
    assert_eq!(
        api::post(&with("post.json", |post| post["hint"] = json!("sound"))),
        None
    );
    assert_eq!(
        api::post(&with("post.json", |post| post["stickied"] = json!("yes"))),
        None
    );
    assert_eq!(
        api::post(&with("post.json", |post| post["media"]["kind"] = json!("sound"))),
        None
    );
    // A thread without its post, and a post without its media.
    assert_eq!(api::thread(&json!({"comments": []})), None);
    assert_eq!(
        api::post(&with("post.json", |post| post["media"] = json!(null))),
        None
    );
}

#[test]
fn an_empty_cursor_is_no_next_page() {
    // 2.2: `"after": CURSOR or ""` — the empty one is how "there is no more" is said.
    let page = json!({"posts": [], "after": ""});
    assert_eq!(api::listing(&page).unwrap().after, None);
    let page = json!({"posts": [], "after": null});
    assert_eq!(api::listing(&page).unwrap().after, None);
    let page = json!({"posts": [], "after": "t3_z9"});
    assert_eq!(api::listing(&page).unwrap().after.as_deref(), Some("t3_z9"));
}

#[test]
fn a_page_larger_than_one_is_an_error_not_a_cut() {
    let posts = |count| Value::Array(core::iter::repeat_n(fixture("post.json"), count).collect());
    assert_eq!(
        api::listing(&json!({"posts": posts(101), "after": null})),
        None
    );
    assert!(api::listing(&json!({"posts": posts(100), "after": null})).is_some());
}

#[test]
fn a_field_longer_than_its_shape_is_unreadable() {
    let title = with("post.json", |post| post["title"] = json!("t".repeat(4097)));
    assert_eq!(api::post(&title), None);
    let body = with("comment.json", |reply| {
        reply["json"]["data"]["body"] = json!("b".repeat(200_001))
    });
    assert_eq!(api::write(&body), None);
    // A name longer than a name is not a name.
    let author = with("post.json", |post| post["author"] = json!("a".repeat(65)));
    assert_eq!(api::post(&author), None);
}

#[test]
fn nothing_is_stretched_to_fit() {
    // A body of nested arrays is an error, not a stack that runs out. The bound is
    // serde_json's own; what matters is that it is reached and answered, at any size.
    for depth in [20, 2_000, 200_000] {
        let deep = format!("[{}]", "[".repeat(depth));
        assert_eq!(
            api::parse(deep.as_bytes()).err(),
            Some(api::Error::Unreadable),
            "{depth} deep"
        );
    }

    // A comment tree nested past where anything ends is the same kind of answer. qoi
    // reads threads ten levels deep, so thirty is a server that isn't answering.
    assert!(api::thread(&json!({"post": fixture("post.json"), "comments": [nest(30)]})).is_some());
    assert_eq!(
        api::thread(&json!({"post": fixture("post.json"), "comments": [nest(40)]})),
        None
    );

    // A marker with more ids than one page's worth is not a marker.
    let ids = Value::Array(core::iter::repeat_n(json!("c3"), 101).collect());
    let marker = json!({"more": {"count": 101, "ids": ids, "parent_id": "t3_z1"}});
    assert_eq!(api::things(&json!({"things": [marker]})), None);
}

#[test]
fn a_count_that_is_negative_is_not_a_count() {
    // qoi passes Reddit's numbers through, and a negative count would be shown as one.
    // A score can be negative; a number of comments can't.
    assert_eq!(
        api::post(&with("post.json", |post| post["comments"] = json!(-1))),
        None
    );
    assert_eq!(
        api::post(&with("post.json", |post| post["score"] = json!(-42))).map(|p| p.score),
        Some(-42)
    );
    let marker = json!({"more": {"count": -1, "ids": [], "parent_id": "t3_z1"}});
    assert_eq!(api::things(&json!({"things": [marker]})), None);
}

#[test]
fn a_time_outside_the_realm_of_posts_is_no_time() {
    for bad in [
        json!(-1),
        json!(9_000_000_000u64),
        json!("1762000000"),
        json!(null),
    ] {
        let created = with("post.json", |post| post["created"] = bad.clone());
        assert_eq!(api::post(&created), None, "{bad} should not read as a time");
    }
    // A float is what comes, and its whole seconds are what's meant.
    let created = with("post.json", |post| {
        post["created"] = json!(1_762_000_000.75)
    });
    assert_eq!(
        api::post(&created).map(|post| post.created),
        Some(1_762_000_000)
    );
}

#[test]
fn a_picture_too_large_or_too_small_to_be_one_is_no_post() {
    for side in [0u64, 5000] {
        let preview =
            with(
                "post.json",
                |post| {
                    post["media"]["preview"] =
                        json!({"src": "https://i.redd.it/z2.jpg", "width": side, "height": 480})
                },
            );
        assert_eq!(
            api::post(&preview),
            None,
            "a {side} px preview is not a preview"
        );
    }
    // A preview with no address is nothing to fetch.
    let src = with("post.json", |post| {
        post["media"]["preview"]["src"] = json!("")
    });
    assert_eq!(api::post(&src), None);
}

#[test]
fn a_name_that_isn_t_one_is_no_post() {
    // A fullname is what a vote is for, and a link id what a thread's path is made of.
    for id in ["t9_z1", "z1", "t3_", "t3_z1/../../x", ""] {
        let named = with("post.json", |post| post["id"] = json!(id));
        assert_eq!(api::post(&named), None, "{id} is not a fullname");
    }
    for link in ["z1!", "", "z1 z2", "a".repeat(33).as_str()] {
        let named = with("post.json", |post| post["link_id"] = json!(link));
        assert_eq!(api::post(&named), None, "{link} is not a link id");
    }
}

/// A fixture with one field changed, for the shapes that must not read.
fn with(name: &str, f: impl FnOnce(&mut Value)) -> Value {
    let mut value = fixture(name);
    f(&mut value);
    value
}

/// A comment tree `deep` levels tall.
fn nest(deep: usize) -> Value {
    let mut node = json!({"id": "t1_c0", "parent_id": "t3_z1", "author": "a", "score": 1,
        "likes": null, "created": 1, "body": "b", "stickied": false, "distinguished": "",
        "is_op": false, "children": []});
    for _ in 0..deep {
        node = json!({"id": "t1_c0", "parent_id": "t3_z1", "author": "a", "score": 1,
            "likes": null, "created": 1, "body": "b", "stickied": false, "distinguished": "",
            "is_op": false, "children": [node]});
    }
    node
}

/// An `ApiError` compared as a whole, so a missing field is a failing test.
#[test]
fn an_error_without_a_body_is_still_an_error() {
    let error: ApiError = api::error(404, &Value::Null);
    assert_eq!(error.status, 404);
    assert_eq!(error.code, None);
    assert_eq!(error.retry_after, None);
    assert_eq!(error.message, "");
}
