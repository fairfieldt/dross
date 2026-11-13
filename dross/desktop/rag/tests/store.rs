//! The files the program keeps between runs (2.6): what it says about itself, and what it
//! says about what has been read. These are bytes in and bytes out, so a model can be
//! restarted against a directory of a test's own making without a file being opened.

use oscar_rag::{
    read::{MAX_POSTS, Read},
    request::{Sort, Top},
    store::{self, Draft, Drafts, MAX_DRAFT, MAX_DRAFTS, Settings},
};

fn said(words: &str) -> Settings {
    Settings::parse(words.as_bytes())
}

/// The bytes of a file that has been written by the program itself.
fn kept(said: &Settings) -> Settings {
    Settings::parse(&said.bytes())
}

#[test]
fn a_file_that_does_not_parse_says_nothing() {
    // Ignored, and replaced at the next save (2.6): the window opens as if it had never
    // been written.
    for words in ["", "not json at all", "[]", "null", "{\"server\": "] {
        let said = said(words);
        assert_eq!(said, Settings::default(), "{words:?}");
    }
}

#[test]
fn an_empty_file_is_the_window_as_it_starts() {
    let said = Settings::default();
    assert_eq!(said.server, None);
    assert_eq!(said.group, None);
    assert!(said.sorts.is_empty());
    assert!(!said.hide_read);
    // The sizes 1.3 starts the panes at.
    assert_eq!(said.groups_width, store::GROUPS_WIDTH);
    assert_eq!(said.list_height, store::LIST_HEIGHT);
}

#[test]
fn what_the_window_says_comes_back_as_it_was_said() {
    let mut said = Settings {
        server: Some("rd.tdf.sh".into()),
        group: Some("rust".into()),
        sorts: [("rust".to_string(), (Sort::Top, Top::Week))]
            .into_iter()
            .collect(),
        hide_read: true,
        groups_width: 240,
        list_height: 300,
    };
    let back = kept(&said);
    assert_eq!(back, said);
    // And the sort of a group is what was written for it.
    assert_eq!(back.sort_of("rust"), Some((Sort::Top, Top::Week)));
    assert_eq!(back.sort_of("golang"), None);
    // Writing it again says the same thing: there is nothing to drift.
    assert_eq!(kept(&back), back);
    said.group = None;
    assert_ne!(kept(&said).group, Some("rust".into()));
}

#[test]
fn a_file_says_only_what_could_be_used() {
    // A sort that isn't one, a group that isn't a name, a period on a sort that has
    // none, and sizes that aren't sizes: none of them are kept, and the rest of the
    // file still is (2.6).
    let said = said(
        r#"{
            "server": "rd.tdf.sh",
            "group": "not a group",
            "sorts": {
                "rust": ["nonsense", "week"],
                "golang": ["top", "when"],
                "unix": ["top", "month"],
                "python": ["new"],
                "not a group": ["hot"],
                "": ["hot"]
            },
            "hide_read": true,
            "groups_width": "wide",
            "list_height": -20
        }"#,
    );
    assert_eq!(said.server.as_deref(), Some("rd.tdf.sh"));
    assert_eq!(said.group, None, "a name Reddit can't have");
    assert_eq!(said.sorts.len(), 2, "{:?}", said.sorts);
    assert_eq!(said.sort_of("unix"), Some((Sort::Top, Top::Month)));
    // A sort that isn't Top has no period, whatever the file said.
    assert_eq!(said.sort_of("python"), Some((Sort::New, Top::All)));
    assert!(said.hide_read);
    // Sizes that aren't sizes are left as they start.
    assert_eq!(said.groups_width, store::GROUPS_WIDTH);
    assert_eq!(said.list_height, store::LIST_HEIGHT);
}

#[test]
fn an_address_is_a_host_and_nothing_else() {
    // What the Server dialog takes (1.11), and what this file keeps.
    assert!(store::is_host("rd.tdf.sh"));
    assert!(store::is_host("qoi.internal.example"));
    assert!(!store::is_host(""), "nothing at all");
    assert!(!store::is_host("localhost"), "no dot, no host");
    assert!(
        !store::is_host("rd.tdf.sh:8443"),
        "a port is asked for separately"
    );
    assert!(
        !store::is_host("https://rd.tdf.sh"),
        "a whole address is not a host"
    );
    assert!(
        !store::is_host("rd.tdf.sh /"),
        "nor anything with a space in it"
    );
    assert!(!store::is_host("rd.tdf.sh\n"), "nor a line ending");
    assert!(
        !store::is_host("ünïcode.test"),
        "nor anything outside ASCII"
    );
}

#[test]
fn what_has_been_read_comes_back_as_it_was_written() {
    let mut read = Read::default();
    read.opened("t3_z1", 1_762_100_000, 7);
    read.mark_read(&post("t3_z2", 3), 1_762_100_500);
    assert!(read.changed(), "there is something to write");
    let kept = read.save();
    let mut again = Read::load(&kept);
    assert!(again.is_read("t3_z1"));
    assert!(again.is_read("t3_z2"));
    assert!(!again.is_read("t3_z3"));
    // What it said then is what it says now: the numbers a row shows new come from here.
    let mark = again.mark("t3_z1").expect("it was read");
    assert_eq!(mark.at, 1_762_100_000);
    assert_eq!(mark.comments, 7);
    assert_eq!(again.unread(&post("t3_z1", 12)), Some(5));
    assert!(again.is_new_comment("t3_z1", 1_762_100_001));
    // A file that isn't one is ignored, and the next save replaces it (2.6).
    let nothing = Read::load("this isn't JSON");
    assert!(nothing.is_empty());
    // Writing what hasn't changed says nothing new.
    again.saved();
    assert!(!again.changed());
}

#[test]
fn read_state_is_kept_for_the_posts_the_file_can_hold() {
    let mut read = Read::default();
    // One more than the bound, each read a second after the last (2.6).
    for at in 0..=MAX_POSTS as i64 {
        read.opened(&format!("t3_{at:05}"), 1_700_000_000 + at, 1);
    }
    assert_eq!(read.len(), MAX_POSTS, "the oldest went first");
    // The oldest by the time it was read, which is the first of them (2.6).
    assert!(!read.is_read("t3_00000"));
    assert!(read.is_read("t3_00001"));
    assert!(read.is_read("t3_05000"), "the newest stays");
    // And what was written is what is read back, inside the bound. Once written, the
    // file has been saved, which is the only difference between the two.
    read.saved();
    let again = Read::load(&read.save());
    assert_eq!(again.len(), MAX_POSTS);
    assert_eq!(again, read);
}

/// A post, as the read state would be told about one: the fixture's first, with an id
/// and a comment count of the test's own.
fn post(id: &str, comments: u64) -> oscar_rag::api::Post {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/");
    let body = std::fs::read(format!("{path}listing.json")).expect("the fixture is there");
    let mut page: serde_json::Value = serde_json::from_slice(&body).expect("the fixture is JSON");
    let mut one = core::mem::take(&mut page["posts"][0]);
    one["id"] = serde_json::json!(id);
    one["link_id"] = serde_json::json!(id.trim_start_matches("t3_"));
    one["comments"] = serde_json::json!(comments);
    oscar_rag::api::post(&one).expect("the fixture post is a post")
}

/// What was being written, said the way the window would say it.
fn writing(text: &str) -> Draft {
    Draft {
        text: text.to_string(),
        ..Default::default()
    }
}

fn drafts(bytes: &str) -> Drafts {
    Drafts::parse(bytes.as_bytes())
}

/// Two replies being written at once: several windows can be open, one per parent (1.8).
fn two() -> Drafts {
    let mut kept = Drafts::default();
    kept.put("t1_c1", writing("First."));
    kept.put("t1_c2", writing("Second."));
    kept
}

#[test]
fn what_was_being_written_comes_back_as_it_was_written() {
    let mut kept = Drafts::default();
    kept.put("t1_c1", writing("> quoted\n\nAnswering."));
    let post = Draft {
        text: String::new(),
        title: Some("A parser in 400 lines".to_string()),
        group: Some("rust".to_string()),
        link: true,
        url: Some("https://example.test/parser".to_string()),
    };
    kept.put(store::NEW, post.clone());
    assert!(kept.changed());
    let again = Drafts::parse(&kept.bytes());
    assert_eq!(
        again.get("t1_c1").map(|d| d.text.as_str()),
        Some("> quoted\n\nAnswering.")
    );
    assert_eq!(again.get(store::NEW), Some(&post));
    // An empty reply is nothing to keep — that's what emptying the text does. A post
    // with nothing typed in its body but a title in it is still being written (1.8).
    let mut nothing = Drafts::default();
    nothing.put("t1_c1", writing(""));
    assert_eq!(nothing.get("t1_c1"), None);
    assert_eq!(nothing.bytes(), b"{}".as_slice());
}

#[test]
fn a_reply_comes_back_for_the_thing_it_was_answering() {
    let mut kept = Drafts::default();
    kept.put("t1_c1", writing("First."));
    kept.put("t1_c2", writing("Second."));
    let again = Drafts::parse(&kept.bytes());
    assert_eq!(again.get("t1_c1").map(|d| d.text.as_str()), Some("First."));
    assert_eq!(again.get("t1_c2").map(|d| d.text.as_str()), Some("Second."));
    // Sending is what takes one away, and emptying the text is the same (1.8).
    let mut sent = two();
    sent.drop("t1_c1");
    assert_eq!(sent.get("t1_c1"), None);
    assert!(sent.get("t1_c2").is_some());
    let mut emptied = two();
    emptied.put("t1_c2", writing(""));
    assert_eq!(emptied.get("t1_c2"), None);
}

#[test]
fn the_drafts_are_kept_to_the_bound_and_the_last_one_written_is_the_last_to_go() {
    let mut kept = Drafts::default();
    for at in 0..(MAX_DRAFTS + 10) {
        kept.put(&format!("t1_{at}"), writing("words"));
    }
    let again = Drafts::parse(&kept.bytes());
    let said = (0..(MAX_DRAFTS + 10))
        .filter(|at| again.get(&format!("t1_{at}")).is_some())
        .collect::<Vec<_>>();
    assert_eq!(said.len(), MAX_DRAFTS);
    // What was touched last is what's kept, not the lowest number (2.6).
    assert_eq!(said.first().unwrap(), &10);
    assert_eq!(said.last().unwrap(), &(MAX_DRAFTS + 9));
}

#[test]
fn a_draft_too_long_is_not_kept_and_never_was_written() {
    let mut kept = Drafts::default();
    // Text alone as long as a whole draft may be, so with its own JSON it's past it (2.6).
    kept.put("t1_c1", writing(&"a".repeat(MAX_DRAFT)));
    assert_eq!(kept.get("t1_c1"), None);
    // The same, read from a file written by something that didn't check.
    let again = drafts(&format!(
        "{{\"t1_c1\":{{\"text\":\"{}\"}}}}",
        "a".repeat(MAX_DRAFT + 1)
    ));
    assert_eq!(again.get("t1_c1"), None);
}

#[test]
fn a_file_that_isnt_drafts_says_nothing() {
    for words in [
        "",
        "not json",
        "[]",
        "null",
        "{\"new\": 4}",
        "{\"new\": {}}",
    ] {
        let said = drafts(words);
        assert_eq!(said.get(store::NEW), None, "{words:?}");
        assert_eq!(said.bytes(), b"{}".as_slice(), "{words:?}");
    }
}

#[test]
fn a_group_that_isn_t_one_is_kept_as_no_group() {
    // A draft written before a group was renamed, or said in a way that can't be one.
    let said = drafts("{\"new\":{\"text\":\"words\",\"group\":\"not a group\",\"title\":\"T\"}}");
    let draft = said.get(store::NEW).expect("the words are kept");
    assert_eq!(draft.text, "words");
    assert_eq!(draft.title.as_deref(), Some("T"));
    assert_eq!(draft.group, None);
}

#[test]
fn what_has_been_written_is_not_new_again() {
    let mut kept = Drafts::default();
    assert!(!kept.changed());
    kept.put("t1_c1", writing("words"));
    assert!(kept.changed());
    kept.saved();
    assert!(!kept.changed());
    // Taking it away is a change too: the file has to say it isn't there.
    kept.drop("t1_c1");
    assert!(kept.changed());
}
