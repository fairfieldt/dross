//! The files the program keeps between runs (2.6): what it says about itself, and what it
//! says about what has been read. These are bytes in and bytes out, so a model can be
//! restarted against a directory of a test's own making without a file being opened.

use oscar_rag::{
    read::{MAX_POSTS, Read},
    request::{Sort, Top},
    store::{self, Settings},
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
