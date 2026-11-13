//! What has been read: the marks, what they say, and the bound they hold to (2.6).

use oscar_rag::{api, read::Read};
use serde_json::{Value, json};

/// A post, with whatever a test needs said about it.
fn post(id: &str, made: impl FnOnce(&mut Value)) -> api::Post {
    let mut value = json!({
        "id": id, "link_id": "z1", "title": "A post", "author": "someone", "sub": "rust",
        "score": 1, "comments": 3, "created": 1_762_000_000.0,
        "permalink": "https://reddit.com/r/rust/comments/z1/", "path": "/r/rust/comments/z1/",
        "domain": "self.rust", "url": null, "over18": false, "stickied": false,
        "distinguished": "", "hint": "text", "media": {"kind": "text"}, "selftext": "",
    });
    made(&mut value);
    api::post(&value).expect("the test's post is a post")
}

const NOW: i64 = 1_762_000_600;

#[test]
fn a_post_that_hasnt_been_read_says_nothing() {
    let read = Read::default();
    let one = post("t3_z1", |_| {});
    assert!(!read.is_read("t3_z1"));
    assert_eq!(read.mark("t3_z1"), None);
    // A post never read has no new comments: all of them are new, which is not what
    // `N new` says (1.5).
    assert_eq!(read.unread(&one), None);
    assert!(!read.is_new_comment("t3_z1", NOW + 10));
}

#[test]
fn opening_a_post_marks_it_and_counts_from_then() {
    let mut read = Read::default();
    // Opening says what the post said when it was built, which is what `N new` is
    // measured against (2.6).
    read.opened("t3_z1", NOW, 3);
    let mut now = post("t3_z1", |_| {});
    assert!(read.is_read("t3_z1"));
    assert_eq!(read.unread(&now), None);

    // The same post, with more comments now.
    now.comments = 7;
    assert_eq!(read.unread(&now), Some(4));
    // Fewer, or none, is not new.
    now.comments = 3;
    assert_eq!(read.unread(&now), None);
    now.comments = 1;
    assert_eq!(read.unread(&now), None);
}

#[test]
fn a_comment_is_new_when_the_thread_was_read_before_it() {
    let mut read = Read::default();
    read.opened("t3_z1", NOW, 3);
    // Before it was opened, and at the second of it: not new.
    assert!(!read.is_new_comment("t3_z1", NOW - 100));
    assert!(!read.is_new_comment("t3_z1", NOW));
    // After it: new, and that's the whole of the rule (2.6).
    assert!(read.is_new_comment("t3_z1", NOW + 1));
    // A thread that has never been read has no new comments.
    assert!(!read.is_new_comment("t3_z2", NOW + 100));
}

#[test]
fn marking_read_and_unread_is_the_same_said_both_ways() {
    let mut read = Read::default();
    let one = post("t3_z1", |v| v["comments"] = json!(9));
    read.mark_read(&one, NOW);
    assert!(read.is_read("t3_z1"));
    assert_eq!(
        read.mark("t3_z1"),
        Some(oscar_rag::read::ReadPost {
            at: NOW,
            comments: 9
        })
    );
    // Marking it unread takes the mark away, and with it the `N new` (1.9).
    read.mark_unread("t3_z1");
    assert!(!read.is_read("t3_z1"));
    assert_eq!(read.mark("t3_z1"), None);
    // Taken back once, written, and asked again: nothing more changed.
    read.saved();
    read.mark_unread("t3_z1");
    assert!(!read.changed());
}

#[test]
fn mark_all_read_marks_only_what_wasnt_and_says_how_many() {
    let mut read = Read::default();
    let (one, two, three) = (
        post("t3_z1", |_| {}),
        post("t3_z2", |_| {}),
        post("t3_z3", |_| {}),
    );
    read.mark_read(&one, NOW);
    // Two that weren't are what it says it marked. All three are read now, and the one
    // that was before has its count taken up to now too: marking all read is said about
    // the list as it is, not about what a person happened to have opened (1.9).
    assert_eq!(
        read.mark_all_read(&[one.clone(), two.clone(), three.clone()], NOW + 60),
        2
    );
    assert_eq!(
        read.mark("t3_z1"),
        Some(oscar_rag::read::ReadPost {
            at: NOW + 60,
            comments: 3
        })
    );
    assert_eq!(read.mark("t3_z2").unwrap().at, NOW + 60);
    assert_eq!(read.len(), 3);
    // Nothing new, said again: none are counted, and all stay read.
    assert_eq!(read.mark_all_read(&[one, two, three], NOW + 120), 0);
    assert_eq!(read.len(), 3);
}

#[test]
fn what_was_written_comes_back_as_it_was() {
    let mut read = Read::default();
    read.opened("t3_z1", NOW, 12);
    read.opened("t3_z2", NOW - 100, 0);
    read.saved();
    let written = read.save();
    let again = Read::load(&written);
    assert_eq!(again, read);
    assert_eq!(again.mark("t3_z1").unwrap().comments, 12);
    assert!(again.is_read("t3_z2"));
}

#[test]
fn a_file_that_doesnt_parse_is_ignored() {
    // 2.6: a file that doesn't parse is ignored, and replaced at the next save.
    for left in [
        "",
        "not json",
        "[]",
        "null",
        "{}",
        "{\"posts\": []}",
        "{\"posts\": 3}",
    ] {
        let read = Read::load(left);
        assert_eq!(read.len(), 0, "{left} was read as something");
        // Ignored, and not waiting to be written: there's nothing new to say.
        assert!(!read.changed());
    }
}

#[test]
fn a_post_in_a_file_that_isn_t_one_is_left_out() {
    // One wrong line doesn't lose the file. What isn't a post's fullname, or isn't a
    // pair of numbers, says nothing about what has been read.
    let read = Read::load(
        r#"{"posts": {
            "t3_z1": [1762000000, 3],
            "t1_c1": [1762000000, 3],
            "notanid": [1762000000, 3],
            "t3_z2": [1762000000],
            "t3_z3": ["when?", 3],
            "t3_z4": [1762000000, -1],
            "t3_z5": [1762000000, 0]
        }}"#,
    );
    assert!(read.is_read("t3_z1"));
    assert!(read.is_read("t3_z5"));
    assert_eq!(read.len(), 2);
}

#[test]
fn a_file_from_the_future_is_read_as_far_as_it_goes() {
    // A mark written by a newer Rag, with fields a person can't have typed.
    let read = Read::load(r#"{"posts": {"t3_z1": [1762000000, 3]}, "who_knows": true}"#);
    assert_eq!(read.len(), 1);
}

#[test]
fn the_bound_keeps_the_newest_and_lets_the_oldest_go() {
    use oscar_rag::read::MAX_POSTS;
    let mut read = Read::default();
    // Filled past the bound, oldest first, so that what goes is what was read longest ago.
    for at in 0..(MAX_POSTS + 500) {
        read.opened(&format!("t3_{at:05}"), 1_000_000 + at as i64, 0);
    }
    assert_eq!(read.len(), MAX_POSTS);
    // The first five hundred were the oldest, and are what's gone.
    assert!(!read.is_read("t3_00000"));
    assert!(!read.is_read("t3_00499"));
    // The newest are all there.
    assert!(read.is_read("t3_00500"));
    assert!(read.is_read(&format!("t3_{:05}", MAX_POSTS + 499)));
}

#[test]
fn the_bound_holds_when_a_full_file_is_read() {
    use oscar_rag::read::MAX_POSTS;
    let mut posts = serde_json::Map::new();
    for at in 0..(MAX_POSTS + 1000) {
        posts.insert(format!("t3_{at:05}"), json!([1_000_000 + at as i64, 0]));
    }
    let read = Read::load(&json!({ "posts": posts }).to_string());
    assert_eq!(read.len(), MAX_POSTS);
    assert!(!read.is_read("t3_00000"));
    assert!(read.is_read(&format!("t3_{:05}", MAX_POSTS + 999)));
}

#[test]
fn writing_is_only_worth_it_after_something_changed() {
    let mut read = Read::default();
    assert!(!read.changed());
    read.opened("t3_z1", NOW, 0);
    assert!(read.changed());
    read.saved();
    assert!(!read.changed());
    read.mark_unread("t3_z1");
    assert!(read.changed());
    // Nothing changed by a mark that wasn't there.
    let mut empty = Read::default();
    empty.mark_unread("t3_nope");
    assert!(!empty.changed());
}

#[test]
fn a_thread_with_nothing_in_it_is_still_read() {
    let mut read = Read::default();
    read.opened("t3_z1", NOW, 0);
    let _ = post("t3_z1", |v| v["comments"] = json!(0));
    assert!(read.is_read("t3_z1"));
    // A post that has gained its first comments is new, from nothing.
    let mut later = post("t3_z1", |v| v["comments"] = json!(1));
    assert_eq!(read.unread(&later), Some(1));
    later.comments = 0;
    assert_eq!(read.unread(&later), None);
}
