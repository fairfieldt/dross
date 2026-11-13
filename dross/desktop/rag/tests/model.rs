//! The state that isn't a control: paging, merging what's new, dropping what's old,
//! grafting what was held back, and taking back a vote that didn't work (1.5, 1.6, 2.2).

use oscar_rag::{
    api::{self, Thing},
    model::{self, Groups, List, Model, Path, State, Target, Thread, ThreadState},
    read::Read,
    request::{self, Answer, CommentSort, Failure, Reply, Sort, Top, Vote},
};
use serde_json::{Value, json};

/// A post, with whatever a test needs said about it.
fn post(id: &str) -> api::Post {
    let mut value = json!({
        "id": id, "link_id": id.trim_start_matches("t3_"), "title": "A post", "author": "someone",
        "sub": "rust", "score": 10, "comments": 3, "created": 1_762_000_000.0,
        "permalink": "https://reddit.com/r/rust/comments/z1/", "path": "/r/rust/comments/z1/",
        "domain": "self.rust", "url": null, "over18": false, "stickied": false,
        "distinguished": "", "hint": "text", "media": {"kind": "text"}, "selftext": "",
    });
    post_as(&mut value)
}

fn post_as(value: &mut Value) -> api::Post {
    api::post(value).expect("the test's post is a post")
}

/// A page of posts, as qoi answers it.
fn page(ids: &[&str], after: Option<&str>) -> api::Listing {
    let posts: Vec<Value> = ids
        .iter()
        .map(|id| {
            json!({
                "id": id, "link_id": id.trim_start_matches("t3_"), "title": id, "author": "someone",
                "sub": "rust", "score": 10, "comments": 3, "created": 1_762_000_000.0,
                "permalink": "https://reddit.com/r/rust/comments/z1/", "path": "/r/rust/comments/z1/",
                "domain": "self.rust", "url": null, "over18": false, "stickied": false,
                "distinguished": "", "hint": "text", "media": {"kind": "text"}, "selftext": "",
            })
        })
        .collect();
    let value = json!({ "posts": posts, "after": after, "sort": "hot" });
    api::listing(&value).expect("the test's page is a page")
}

/// A list of a group, with a first page already loaded.
fn list(ids: &[&str]) -> List {
    let mut list = List::new(Target::Group("rust".into()).view(), 1);
    assert!(list.got(1, &page(ids, Some("c"))));
    list
}

/// A thread with a `more` at the top level and one under a comment.
fn thread() -> Thread {
    let value = json!({
        "post": {
            "id": "t3_z1", "link_id": "z1", "title": "A post", "author": "someone", "sub": "rust",
            "score": 10, "comments": 9, "created": 1_762_000_000.0,
            "permalink": "https://reddit.com/r/rust/comments/z1/", "path": "/r/rust/comments/z1/",
            "domain": "self.rust", "url": null, "over18": false, "stickied": false,
            "distinguished": "", "hint": "text", "media": {"kind": "text"}, "selftext": "",
        },
        "comments": [
            {"id": "t1_c1", "parent_id": "t3_z1", "author": "a", "score": 5, "created": 1_762_000_100.0,
             "body": "First.", "stickied": false, "distinguished": "", "is_op": false,
             "children": [
                 {"more": {"count": 4, "ids": ["c3", "c4"], "parent_id": "t1_c1"}}
             ]},
            {"more": {"count": 3, "ids": ["c5", "c6", "c7"], "parent_id": "t3_z1"}},
        ],
    });
    let mut thread = Thread::new(post("t3_z1"), CommentSort::Best, 1);
    let thread_value = api::thread(&value).expect("the test's thread is a thread");
    thread.comments = thread_value.comments;
    thread.state = ThreadState::Ready;
    thread
}

/// A comment, flat, as `/api/more` answers it.
fn comment(id: &str, parent: &str) -> Value {
    json!({
        "id": id, "parent_id": parent, "author": "b", "score": 1, "created": 1_762_000_200.0,
        "body": "Reply.", "stickied": false, "distinguished": "", "is_op": false,
    })
}

fn things(value: Value) -> Vec<Thing> {
    api::things(&value).expect("the test's answer is a list of things")
}

fn reply(generation: u64, answer: Answer) -> Reply {
    Reply {
        id: 1,
        generation,
        answer,
    }
}

// --- paging (1.5) ---

#[test]
fn opening_a_group_asks_for_its_first_page() {
    let mut model = Model::default();
    let asking = model
        .open(&Target::Group("rust".into()))
        .expect("a group is a name");
    assert_eq!(
        asking,
        request::Request::Listing {
            group: "rust".into(),
            sort: Sort::Hot,
            t: Top::All,
            after: None
        }
    );
    let list = model.list.clone().expect("the list is being looked at");
    assert_eq!(list.state, State::Loading);
    assert_eq!(list.generation, model.generation());
}

#[test]
fn a_first_page_selects_its_first_post_and_load_more_adds_after_it() {
    let mut list = List::new(Target::Group("rust".into()).view(), 1);
    assert!(list.got(1, &page(&["t3_a", "t3_b"], Some("cursor"))));
    assert_eq!(list.posts.len(), 2);
    assert_eq!(
        list.selected.map(|at| list.posts[at].id.clone()),
        Some("t3_a".into())
    );

    // Load more: the next page is added in place, and the selection stays (1.5).
    let asking = list.more().expect("there is a cursor, so there is more");
    assert_eq!(
        asking,
        request::Request::Listing {
            group: "rust".into(),
            sort: Sort::Hot,
            t: Top::All,
            after: Some("cursor".into())
        }
    );
    assert_eq!(list.state, State::More);
    assert!(list.got(1, &page(&["t3_c"], None)));
    let ids = list
        .posts
        .iter()
        .map(|post| post.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["t3_a", "t3_b", "t3_c"]);
    assert_eq!(
        list.selected.map(|at| list.posts[at].id.clone()),
        Some("t3_a".into())
    );
    // With no cursor there is no next page, and no asking for one.
    assert_eq!(list.after, None);
    assert!(list.more().is_none());
}

#[test]
fn getting_new_posts_adds_what_wasnt_there_at_the_top_and_keeps_the_rest() {
    let mut list = list(&["t3_a", "t3_b", "t3_c"]);
    // The second one is selected, and it's the one being read.
    list.select(1, &Read::default(), None);
    assert_eq!(
        list.selected.map(|at| list.posts[at].id.clone()),
        Some("t3_b".into())
    );

    assert!(list.get_new().is_some());
    // A page in a new order, with one post that wasn't there before.
    let answer = page(&["t3_new", "t3_c", "t3_b", "t3_a"], Some("cursor"));
    assert!(list.got(1, &answer));

    // What wasn't there is at the top; what was keeps its place (1.5).
    let ids = list
        .posts
        .iter()
        .map(|post| post.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["t3_new", "t3_a", "t3_b", "t3_c"]);
    // And the selected post is still the one that was selected.
    assert_eq!(
        list.selected.map(|at| list.posts[at].id.clone()),
        Some("t3_b".into())
    );
}

#[test]
fn getting_new_posts_updates_what_a_post_says_without_moving_it() {
    let mut list = list(&["t3_a", "t3_b"]);
    let updated = json!({
        "id": "t3_a", "link_id": "a", "title": "A post", "author": "someone", "sub": "rust",
        "score": 99, "likes": false, "comments": 42, "created": 1_762_000_000.0,
        "permalink": "https://reddit.com/r/rust/comments/z1/", "path": "/r/rust/comments/z1/",
        "domain": "self.rust", "url": null, "over18": false, "stickied": false,
        "distinguished": "", "hint": "text", "media": {"kind": "text"}, "selftext": "",
    });
    let mut value = json!({ "posts": [updated.clone()], "after": null });
    // Its points and its comment count are what changed (1.5).
    assert!(list.get_new().is_some());
    assert!(list.got(1, &api::listing(&value).unwrap()));
    let at = list
        .posts
        .iter()
        .position(|post| post.id == "t3_a")
        .unwrap();
    assert_eq!(at, 0);
    assert_eq!(list.posts[0].score, 99);
    assert_eq!(list.posts[0].comments, 42);
    assert_eq!(list.posts[0].likes, Some(false));
    // The other post is untouched, and nothing was added.
    assert_eq!(list.posts.len(), 2);
    // A page that answers with nothing takes nothing away: qoi caches a listing for
    // sixty seconds, so Get new within that can answer the same, or less (2.2).
    assert!(list.get_new().is_some());
    value["posts"] = json!([]);
    assert!(list.got(1, &api::listing(&value).unwrap()));
    assert_eq!(list.posts.len(), 2);
}

#[test]
fn getting_new_posts_when_nothing_was_there_is_a_first_page() {
    let mut list = List::new(Target::Group("rust".into()).view(), 1);
    assert!(list.get_new().is_some());
    assert!(list.got(1, &page(&["t3_a"], None)));
    assert_eq!(list.posts.len(), 1);
    assert_eq!(list.selected, Some(0));
}

#[test]
fn hide_read_keeps_only_the_unread_ones_and_the_one_that_is_open() {
    let mut read = Read::default();
    read.opened("t3_a", 1, 3);
    let mut list = list(&["t3_a", "t3_b", "t3_c"]);
    // Off: everything shows.
    assert_eq!(list.visible(&read, None), [0, 1, 2]);
    list.hide_read = true;
    assert_eq!(list.visible(&read, None), [1, 2]);
    // The post being read stays, even though it's read (1.5).
    assert_eq!(list.visible(&read, Some("t3_a")), [0, 1, 2]);
    // Rows are chosen from what shows, so the second row is t3_c.
    list.select(1, &read, None);
    assert_eq!(
        list.selected.map(|at| list.posts[at].id.clone()),
        Some("t3_c".into())
    );
    assert_eq!(list.selected_row(&read, None), Some(1));
}

#[test]
fn arrows_move_the_selection_and_ask_for_nothing() {
    let mut list = list(&["t3_a", "t3_b"]);
    let read = Read::default();
    // There is no asking in any of this: 1.4 and 1.5 both say arrowing doesn't load.
    list.select(1, &read, None);
    assert_eq!(
        list.selected.map(|at| list.posts[at].id.clone()),
        Some("t3_b".into())
    );
    assert_eq!(list.state, State::Ready);
    // Past the end there is nothing to choose, and the selection is left where it was.
    list.select(9, &read, None);
    assert_eq!(
        list.selected.map(|at| list.posts[at].id.clone()),
        Some("t3_b".into())
    );
}

#[test]
fn choosing_a_sort_starts_the_list_again() {
    let mut list = list(&["t3_a"]);
    let asking = list
        .set_sort(Sort::Top, Top::Week)
        .expect("Top is another sort");
    assert_eq!(
        asking,
        request::Request::Listing {
            group: "rust".into(),
            sort: Sort::Top,
            t: Top::Week,
            after: None
        }
    );
    assert_eq!(list.view.sort(), (Sort::Top, Top::Week));
    assert!(list.posts.is_empty());
    // The same one again is not a change, and asks for nothing.
    assert!(list.set_sort(Sort::Top, Top::Week).is_none());
}

// --- generations (2.4) ---

#[test]
fn an_answer_from_where_the_user_was_is_dropped() {
    let mut list = List::new(Target::Group("rust".into()).view(), 1);
    // The user went elsewhere, and the list's generation went with it.
    assert!(list.open(Target::Group("erlang".into()).view()).is_some());
    assert_eq!(list.generation, 2);
    // The answer to the first group arrives now. It changes nothing.
    assert!(!list.got(1, &page(&["t3_a"], None)));
    assert!(list.posts.is_empty());
    assert_eq!(list.state, State::Loading);
    // The right generation is taken.
    assert!(list.got(2, &page(&["t3_a"], None)));
    assert_eq!(list.posts.len(), 1);

    // The same for a failure.
    assert!(!list.failed(1, &Failure::TimedOut));
    assert!(list.failed(2, &Failure::TimedOut));
    assert_eq!(list.state, State::Failed(Failure::TimedOut));
    // A list that was there stays there when a later page fails (1.11).
    assert_eq!(list.posts.len(), 1);
}

#[test]
fn a_thread_answers_only_for_itself() {
    let mut thread = thread();
    thread.generation = 4;
    let answer = Answer::Thread(Box::new(api::thread(&json!({
        "post": {
            "id": "t3_z1", "link_id": "z1", "title": "A post", "author": "someone", "sub": "rust",
            "score": 10, "comments": 9, "created": 1_762_000_000.0,
            "permalink": "https://reddit.com/r/rust/comments/z1/", "path": "/r/rust/comments/z1/",
            "domain": "self.rust", "url": null, "over18": false, "stickied": false,
            "distinguished": "", "hint": "text", "media": {"kind": "text"}, "selftext": "",
        },
        "comments": [],
    }))
        .unwrap()));
    assert!(!thread.got(&reply(3, answer.clone())));
    assert!(thread.got(&reply(4, answer)));
    assert!(thread.comments.is_empty());
}

// --- `more` (2.2) ---

#[test]
fn a_more_under_a_comment_asks_for_that_comment_and_becomes_its_branch() {
    let mut thread = thread();
    let under = Path(vec![0, 0]);
    let asking = thread.more(&under).expect("that row is a marker");
    assert_eq!(
        asking,
        request::Request::More {
            link: "z1".into(),
            parent: Some("t1_c1".into()),
            ids: vec![],
            sort: CommentSort::Best,
        }
    );
    assert_eq!(thread.state, ThreadState::More(under.key()));

    // The whole branch comes back: two comments, one under the other, and a marker for
    // what's still held back under the deeper one.
    let back = things(json!({ "things": [
        comment("t1_c3", "t1_c1"),
        comment("t1_c4", "t1_c3"),
        {"more": {"count": 2, "ids": ["c8"], "parent_id": "t1_c4"}},
    ] }));
    assert!(thread.filled(&under, &back));
    assert_eq!(thread.state, ThreadState::Ready);

    // The comment's children are the branch: c3 with c4 under it, and the marker with
    // its own parent's node (2.2).
    let Thing::Comment(first) = &thread.comments[0] else {
        panic!("the first is a comment")
    };
    let ids = first
        .children
        .iter()
        .map(|child| match child {
            Thing::Comment(node) => node.id.clone(),
            Thing::More(marker) => format!("more:{}", marker.parent),
        })
        .collect::<Vec<_>>();
    assert_eq!(ids, ["t1_c3"]);
    let Thing::Comment(c3) = &first.children[0] else {
        panic!("c3 is a comment")
    };
    assert_eq!(c3.children.len(), 1);
    let Thing::Comment(c4) = &c3.children[0] else {
        panic!("c4 is a comment")
    };
    assert_eq!(c4.id, "t1_c4");
    assert!(
        matches!(&c4.children[0], Thing::More(_)),
        "the marker went under its own parent"
    );
}

#[test]
fn a_more_at_the_top_level_asks_for_its_ids_and_keeps_the_row_while_any_remain() {
    let mut thread = thread();
    let at = Path(vec![1]);
    let asking = thread.more(&at).expect("that row is a marker");
    // The top level asks for the ids, and names no parent (2.2).
    assert_eq!(
        asking,
        request::Request::More {
            link: "z1".into(),
            parent: None,
            ids: vec!["c5".into(), "c6".into(), "c7".into()],
            sort: CommentSort::Best,
        }
    );

    // c5 came back as a comment — and it is also the first id, which qoi reads the
    // thread at and never answers. c6 is answered by nothing.
    let back = things(json!({ "things": [comment("t1_c6", "t3_z1")] }));
    assert!(thread.filled(&at, &back));

    let ids = thread
        .comments
        .iter()
        .map(|thing| match thing {
            Thing::Comment(node) => node.id.clone(),
            Thing::More(marker) => format!("more:{}", marker.ids.join("+")),
        })
        .collect::<Vec<_>>();
    // The comment went before the row, and the row lost the id that came back and the
    // first one regardless — but not c7, so it stays (2.2).
    assert_eq!(ids, ["t1_c1", "t1_c6", "more:c7"]);

    // Using it again takes the last id, and the row goes with it.
    let at = Path(vec![2]);
    assert!(thread.more(&at).is_some());
    assert!(thread.filled(
        &at,
        &things(json!({ "things": [comment("t1_c7", "t3_z1")] }))
    ));
    let ids = thread
        .comments
        .iter()
        .map(|thing| match thing {
            Thing::Comment(node) => node.id.clone(),
            Thing::More(marker) => format!("more:{}", marker.ids.join("+")),
        })
        .collect::<Vec<_>>();
    assert_eq!(ids, ["t1_c1", "t1_c6", "t1_c7"]);
}

#[test]
fn the_markers_are_where_the_rows_are() {
    let thread = thread();
    let keys = thread.paths().iter().map(Path::key).collect::<Vec<_>>();
    assert_eq!(keys, ["more/0/0", "more/1"]);
    // A row that isn't a marker has no path, and a comment's own row isn't one either.
    assert!(thread.path_of("more/9").is_none());
    assert_eq!(
        thread.paths().first().map(Path::key),
        Some("more/0/0".to_string())
    );
}

#[test]
fn a_more_that_failed_says_so_where_it_is_and_can_be_used_again() {
    let mut thread = thread();
    let at = Path(vec![1]);
    thread.more(&at);
    assert_eq!(thread.state, ThreadState::More(at.key()));
    assert!(thread.failed(1));
    assert_eq!(thread.state, ThreadState::Failed(at.key()));
    // One click again, one request again (1.6).
    assert!(thread.more_by_key(&at.key()).is_some());
    assert_eq!(thread.state, ThreadState::More(at.key()));
}

// --- votes (1.8) ---

#[test]
fn a_vote_on_a_post_changes_it_at_once() {
    let mut list = list(&["t3_a"]);
    let asking = list.vote("t3_a", Vote::Up).expect("that post is there");
    assert_eq!(
        asking,
        request::Request::Vote {
            id: "t3_a".into(),
            dir: Vote::Up
        }
    );
    // The post came with no vote, so an up vote is one more and says so.
    assert_eq!((list.posts[0].score, list.posts[0].likes), (11, Some(true)));
    // Down from up is two off, and said as down.
    list.vote("t3_a", Vote::Down);
    assert_eq!((list.posts[0].score, list.posts[0].likes), (9, Some(false)));
    // And back to nothing, at the number it started with.
    list.vote("t3_a", Vote::None);
    assert_eq!((list.posts[0].score, list.posts[0].likes), (10, None));
}

#[test]
fn a_vote_that_didnt_work_is_taken_back() {
    let mut list = list(&["t3_a"]);
    list.vote("t3_a", Vote::Up);
    assert_eq!((list.posts[0].score, list.posts[0].likes), (11, Some(true)));
    list.voted("t3_a", false);
    // As it was said before it was asked for (1.8).
    assert_eq!((list.posts[0].score, list.posts[0].likes), (10, None));
    // One that worked keeps what it said.
    list.vote("t3_a", Vote::Up);
    list.voted("t3_a", true);
    assert_eq!((list.posts[0].score, list.posts[0].likes), (11, Some(true)));
    // A reply about a vote that wasn't asked for changes nothing.
    list.voted("t3_other", false);
    assert_eq!((list.posts[0].score, list.posts[0].likes), (11, Some(true)));
}

#[test]
fn a_vote_on_a_comment_changes_it_and_reverts_the_same_way() {
    let mut reading = thread();
    let asking = reading
        .vote("t1_c1", Vote::Up)
        .expect("that comment is there");
    assert_eq!(
        asking,
        request::Request::Vote {
            id: "t1_c1".into(),
            dir: Vote::Up
        }
    );
    let score = |thread: &Thread, id: &str| {
        let node = thread.comment(id).expect("that comment is there");
        (node.score, node.likes)
    };
    assert_eq!(score(&reading, "t1_c1"), (6, Some(true)));
    reading.voted("t1_c1", false);
    assert_eq!(score(&reading, "t1_c1"), (5, None));
    // A vote on a reply, which is deeper in the tree.
    let mut reading = thread();
    let under = Path(vec![0, 0]);
    // It has to have been asked for, as every answer is.
    assert!(reading.more(&under).is_some());
    let value = json!({ "things": [comment("t1_c9", "t1_c1")] });
    reading.filled(&under, &things(value));
    assert!(reading.vote("t1_c9", Vote::Down).is_some());
    // The reply came with no vote, so it is one off and said as down. Its parent is
    // untouched, and still what it was said before.
    assert_eq!(score(&reading, "t1_c9"), (0, Some(false)));
    assert_eq!(score(&reading, "t1_c1"), (5, None));
    reading.voted("t1_c9", false);
    // Back to what it was said, and a second "it didn't work" changes nothing more.
    assert_eq!(score(&reading, "t1_c9"), (1, None));
    reading.voted("t1_c9", false);
    assert_eq!(score(&reading, "t1_c9"), (1, None));
}

// --- the model, as the panes use it ---

#[test]
fn opening_a_post_marks_it_from_what_it_said_before() {
    let mut model = Model::default();
    let one = post("t3_z1");
    let asking = model.open_post(&one, 1_762_000_600, CommentSort::Best);
    assert_eq!(
        asking,
        request::Request::Comments {
            group: "rust".into(),
            link: "z1".into(),
            sort: CommentSort::Best
        }
    );
    // Read now, with the count it had when it was opened (2.6).
    assert!(model.read.is_read("t3_z1"));
    assert_eq!(model.read.mark("t3_z1").unwrap().comments, 3);
    assert_eq!(model.read.mark("t3_z1").unwrap().at, 1_762_000_600);
    let thread = model.thread.clone().expect("the thread is open");
    // Only its post, and nothing current (1.6).
    assert_eq!(thread.state, ThreadState::Part);
    assert!(thread.comments.is_empty());
    assert_eq!(thread.current, None);
    assert_eq!(thread.generation, model.generation());
}

#[test]
fn asking_for_the_comments_again_is_a_new_generation() {
    let mut model = Model::default();
    model.open_post(&post("t3_z1"), 1_762_000_600, CommentSort::Best);
    let first = model.generation();
    assert_eq!(model.thread.as_ref().unwrap().generation, first);
    // Another sort (1.6): the comments are asked for again, and the ask carries a
    // generation of its own, so what is still on its way from the first is too old (2.4).
    assert!(model.thread.as_mut().unwrap().set_sort(CommentSort::Top));
    let asking = model.refresh_thread().expect("a thread is open");
    assert_eq!(
        asking,
        request::Request::Comments {
            group: "rust".into(),
            link: "z1".into(),
            sort: CommentSort::Top
        }
    );
    assert!(model.generation() > first, "a newer ask");
    let thread = model.thread.as_ref().unwrap();
    assert_eq!(thread.generation, model.generation());
    assert_eq!(thread.sort, CommentSort::Top);
    assert!(thread.current.is_none(), "nothing is current again");

    // With no thread open there's nothing to ask for.
    model.thread = None;
    assert!(model.refresh_thread().is_none());
}

#[test]
fn an_answer_goes_to_the_pane_it_belongs_to() {
    let mut model = Model::default();
    model.open(&Target::Group("rust".into()));
    let generation = model.generation();

    // A page for the list.
    let changed = model.got(&reply(
        generation,
        Answer::Listing(Box::new(page(&["t3_a"], None))),
    ));
    assert!(changed.list && !changed.thread);
    assert_eq!(model.list.as_ref().unwrap().posts.len(), 1);

    // A failure, with the thread open: it is the thread's, because that is what's waiting.
    let one = post("t3_z1");
    model.open_post(&one, 1, CommentSort::Best);
    let changed = model.got(&reply(
        model.generation(),
        Answer::Failed(Failure::TimedOut),
    ));
    assert!(changed.thread && !changed.list);
    assert_eq!(model.thread.as_ref().unwrap().state, ThreadState::Part);

    // With nothing waiting, the same failure is the list's (1.11).
    let mut model = Model::default();
    model.open(&Target::Group("rust".into()));
    let generation = model.generation();
    model.got(&reply(
        generation,
        Answer::Listing(Box::new(page(&["t3_a"], None))),
    ));
    let changed = model.got(&reply(generation, Answer::Failed(Failure::Unreachable)));
    assert!(changed.list && !changed.thread);
    assert_eq!(
        model.list.as_ref().unwrap().state,
        State::Failed(Failure::Unreachable)
    );
    // The posts are still there.
    assert_eq!(model.list.as_ref().unwrap().posts.len(), 1);
}

#[test]
fn subs_and_accounts_move_the_groups_pane() {
    let mut model = Model::default();
    let me = api::me(&json!({"user": {"name": "someone", "karma": 1}, "auth": {"state": "ok"}}))
        .unwrap();
    let changed = model.got(&reply(0, Answer::Me(Box::new(me))));
    assert!(changed.groups);
    assert!(model.groups.signed_in);
    // Front page is a row now, and it is the first (1.4).
    assert_eq!(model.groups.targets()[0], Target::Front);

    let changed = model.got(&reply(
        0,
        Answer::Subs(vec!["rust".into(), "erlang".into()]),
    ));
    assert!(changed.groups);
    assert!(model.groups.subscribed("rust"));
    // Sorted without regard to case (1.4).
    assert_eq!(model.groups.subscribed, ["erlang", "rust"]);
    // What was opened is not said twice.
    model.groups.opened(&Target::Group("erlang".into()));
    assert_eq!(model.groups.other, []);

    // Signing out takes Front page and the subscriptions with it.
    let out = api::me(&json!({"user": null, "auth": {"state": "signed_out"}})).unwrap();
    model.got(&reply(0, Answer::Me(Box::new(out))));
    assert!(!model.groups.signed_in);
    assert!(model.groups.subscribed.is_empty());
    assert_eq!(model.groups.targets()[0], Target::All);
}

#[test]
fn a_group_opened_this_session_is_other_until_it_is_closed() {
    let mut groups = Groups::default();
    groups.opened(&Target::Group("erlang".into()));
    groups.opened(&Target::User("seaofbroccoli".into()));
    // In the order opened, newest first among the others (1.4).
    assert_eq!(
        groups.other,
        [
            Target::User("seaofbroccoli".into()),
            Target::Group("erlang".into())
        ]
    );
    // Front page and All are never in Other.
    groups.opened(&Target::All);
    groups.opened(&Target::Front);
    assert_eq!(groups.other.len(), 2);
    groups.close(&Target::Group("erlang".into()));
    assert_eq!(groups.other, [Target::User("seaofbroccoli".into())]);
    // The pane's rows name the headings they belong to.
    let rows = model::rows_of(&groups);
    assert!(rows.contains(&"g/all".to_string()));
    assert!(rows.contains(&"u/seaofbroccoli".to_string()));
    assert!(!rows.contains(&"g/erlang".to_string()));
}

#[test]
fn a_subscribed_group_is_not_in_other() {
    let mut groups = Groups::default();
    groups.set_subscribed(vec!["rust".into()]);
    groups.opened(&Target::Group("rust".into()));
    assert!(groups.other.is_empty());
    // Unsubscribed, it is: the row moves (1.8).
    assert!(groups.set_subscribed_to("rust", false));
    assert!(!groups.subscribed("rust"));
    groups.opened(&Target::Group("rust".into()));
    assert_eq!(groups.other, [Target::Group("rust".into())]);
    // A group that isn't a name, and one that can't be subscribed to (1.8).
    assert!(!groups.set_subscribed_to("", true));
    assert!(!Target::All.subscribable());
    assert!(!Target::Group("a+b".into()).subscribable());
    assert!(!Target::Front.subscribable());
    assert!(Target::Group("rust".into()).subscribable());
}

#[test]
fn a_mark_read_reaches_the_list_that_shows_it() {
    let mut model = Model::default();
    model.open(&Target::Group("rust".into()));
    let generation = model.generation();
    model.got(&reply(
        generation,
        Answer::Listing(Box::new(page(&["t3_a", "t3_b"], None))),
    ));
    let one = model.list.as_ref().unwrap().posts[0].clone();
    model.read.mark_read(&one, 1_762_000_600);

    let mut list = model.list.clone().unwrap();
    list.hide_read = true;
    assert_eq!(list.visible(&model.read, None), [1]);
    // Marked unread again, it shows.
    model.mark_read("t3_a", false, 0);
    list.hide_read = true;
    assert_eq!(list.visible(&model.read, None), [0, 1]);
    // Mark all read says how many it marked (1.9).
    assert_eq!(model.mark_all_read(1_762_000_700), 2);
    assert!(model.read.is_read("t3_a") && model.read.is_read("t3_b"));
}

#[test]
fn a_name_that_isnt_one_asks_for_nothing() {
    let mut model = Model::default();
    // 2.2's names are checked before anything is sent.
    assert!(model.open(&Target::Group("not a name".into())).is_none());
    assert!(model.open(&Target::User("".into())).is_none());
    assert!(model.list.is_none(), "and nothing was opened");
    assert!(model.open(&Target::Group("games+boards".into())).is_some());
    assert!(
        model
            .search(View::Search {
                query: "borrow".into(),
                group: None,
                sort: request::SearchSort::Relevance,
                t: Top::All,
            })
            .is_some()
    );
    assert!(
        model
            .search(View::Search {
                query: "".into(),
                group: None,
                sort: request::SearchSort::Relevance,
                t: Top::All,
            })
            .is_none()
    );
}

use oscar_rag::model::View;

// --- voting and collapsing what the window's keys ask for (1.8, 1.9) ---

/// A model with a list and one of its posts open.
fn reading() -> Model {
    let mut model = Model::default();
    model.list = Some(list(&["t3_z1"]));
    model.thread = Some(thread());
    model
}

#[test]
fn a_vote_on_the_post_being_read_changes_both_copies_and_asks_once() {
    let mut model = reading();
    let asking = model.vote("t3_z1", Vote::Up).expect("that post is here");
    assert_eq!(
        asking,
        request::Request::Vote {
            id: "t3_z1".into(),
            dir: Vote::Up
        },
        "one thing is asked for the same post said twice"
    );
    // The list's row and the reading pane's header are the same post, and both say its
    // new points at once (1.8).
    assert_eq!(model.list.as_ref().unwrap().posts[0].score, 11);
    assert_eq!(model.thread.as_ref().unwrap().post.score, 11);
    // A vote that didn't work is taken back in both.
    model.failed_write("t3_z1");
    assert_eq!(model.list.as_ref().unwrap().posts[0].score, 10);
    assert_eq!(model.thread.as_ref().unwrap().post.score, 10);
    assert_eq!(model.list.as_ref().unwrap().posts[0].likes, None);
}

#[test]
fn what_a_thing_says_it_was_voted_as_is_what_the_next_key_is_judged_by() {
    let model = reading();
    // Neither the post nor the comment has been voted on (1.8).
    assert_eq!(model.likes("t3_z1"), Some(None));
    assert_eq!(model.likes("t1_c1"), Some(None));
    // Something the window doesn't have isn't a thing to vote on at all.
    assert_eq!(model.likes("t1_nowhere"), None);
    let mut model = model;
    model.vote("t1_c1", Vote::Down);
    assert_eq!(model.likes("t1_c1"), Some(Some(false)));
}

#[test]
fn collapsing_all_hides_every_comment_with_replies_and_the_same_thing_shows_them() {
    let mut thread = thread();
    // The test's thread has one comment with something under it, and one with nothing.
    assert!(thread.collapse_all(), "they were open, so this hides them");
    assert!(thread.collapsed("t1_c1"), "the one with replies is hidden");
    // Again: everything is hidden, so the same key opens it, since a hidden
    // comment's own line is the only way back to its words (1.9).
    assert!(
        !thread.collapse_all(),
        "they were hidden, so this opens them"
    );
    assert!(thread.collapsed.is_empty());
    // A comment the person hid on their own is part of "everything": once it's the only
    // one left hidden, the key that hides everything is what opens it again. Nothing is
    // left behind hidden when the rest come back (1.9).
    thread.collapse("t1_c1");
    assert!(thread.collapsed("t1_c1"));
    assert!(
        !thread.collapse_all(),
        "everything was hidden, so this opens"
    );
    assert!(!thread.collapsed("t1_c1"));
}
