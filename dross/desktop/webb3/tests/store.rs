//! What's kept between runs, on a disk that's only memory.
use oscar_webb3::{Disk, Store};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

#[derive(Clone, Default)]
struct Files(Rc<RefCell<BTreeMap<String, Vec<u8>>>>);
impl Files {
    fn get(&self, name: &str) -> Option<Value> {
        self.0.borrow().get(name).map(|bytes| serde_json::from_slice(bytes).unwrap())
    }
    fn put(&self, name: &str, bytes: &[u8]) {
        self.0.borrow_mut().insert(name.to_string(), bytes.to_vec());
    }
    fn open(&self) -> Store {
        Store::open(Box::new(self.clone()))
    }
    fn written(&self) -> usize {
        self.0.borrow().len()
    }
}
impl Disk for Files {
    fn read(&mut self, name: &str, limit: usize) -> Option<Vec<u8>> {
        self.0.borrow().get(name).filter(|bytes| bytes.len() <= limit).cloned()
    }
    fn write(&mut self, name: &str, bytes: Vec<u8>) {
        self.0.borrow_mut().insert(name.to_string(), bytes);
    }
}
const SECOND: u64 = 1_000_000_000;

/// Runs the clock as far as to save everything that's waiting.
fn settle(store: &mut Store) {
    store.schedule(0);
    store.tick(1000 * SECOND);
}

#[test]
fn what_is_kept_comes_back() {
    let files = Files::default();
    let mut store = files.open();
    store.set_draft("task", "half a thought");
    store.set_seen("task", 12);
    store.begin_seen(5);
    store.set_pref("section", json!("#/"));
    settle(&mut store);
    let store = files.open();
    assert_eq!(store.draft("task"), Some("half a thought"));
    assert_eq!(store.seen("task"), Some(12));
    assert_eq!(store.seen_since(), 5);
    assert_eq!(store.pref("section"), Some(&json!("#/")));
}

#[test]
fn nothing_goes_to_disk_until_a_moment_after_a_change() {
    let files = Files::default();
    let mut store = files.open();
    assert_eq!(store.wake_at(), None);
    store.set_draft("task", "a");
    store.schedule(SECOND);
    let due = store.wake_at().unwrap();
    assert_eq!(due, SECOND + 400_000_000);
    store.tick(due - 1);
    assert_eq!(files.written(), 0);
    // A change meanwhile goes with it, and doesn't put it off.
    store.set_draft("task", "ab");
    store.schedule(due - 1);
    assert_eq!(store.wake_at(), Some(due));
    store.tick(due);
    assert_eq!(files.get("drafts.json").unwrap()["drafts"]["task"]["text"], "ab");
    assert_eq!(store.wake_at(), None);
}

#[test]
fn what_has_been_seen_waits_longer_as_it_changes_all_the_time() {
    let files = Files::default();
    let mut store = files.open();
    store.set_seen("task", 1);
    store.schedule(0);
    assert_eq!(store.wake_at(), Some(10 * SECOND));
    store.tick(9 * SECOND);
    assert_eq!(files.written(), 0);
    store.tick(10 * SECOND);
    assert_eq!(files.get("seen.json").unwrap()["tasks"]["task"], 1);
}

#[test]
fn saying_the_same_again_saves_nothing() {
    let files = Files::default();
    let mut store = files.open();
    store.set_draft("task", "a");
    store.set_seen("task", 1);
    store.set_pref("p", json!(1));
    settle(&mut store);
    files.0.borrow_mut().clear();
    store.set_draft("task", "a");
    store.set_seen("task", 1);
    store.set_pref("p", json!(1));
    store.set_draft("other", "");
    store.schedule(0);
    assert_eq!(store.wake_at(), None);
}

#[test]
fn an_empty_draft_is_gone() {
    let files = Files::default();
    let mut store = files.open();
    store.set_draft("task", "a");
    settle(&mut store);
    store.set_draft("task", "");
    assert_eq!(store.draft("task"), None);
    settle(&mut store);
    assert_eq!(files.get("drafts.json").unwrap(), json!({"drafts": {}}));
    assert_eq!(files.open().draft("task"), None);
}

#[test]
fn a_file_that_is_missing_or_corrupt_counts_as_empty() {
    for bad in [&b"not json"[..], b"", b"\xff\xfe", b"[1,2]", b"3", b"{\"drafts\":3,\"tasks\":{},\"since\":\"x\"}"] {
        let files = Files::default();
        for name in ["drafts.json", "seen.json", "prefs.json"] {
            files.put(name, bad);
        }
        let mut store = files.open();
        assert_eq!(store.draft("task"), None);
        assert_eq!(store.seen("task"), None);
        assert_eq!(store.seen_since(), i64::MAX);
        assert_eq!(store.pref("x"), None);
        // And what's new replaces it.
        store.set_draft("task", "fresh");
        settle(&mut store);
        assert_eq!(files.open().draft("task"), Some("fresh"));
    }
}

#[test]
fn a_file_with_some_bad_entries_keeps_the_good_ones() {
    let files = Files::default();
    files.put("drafts.json", br#"{"drafts":{"good":{"text":"kept","stamp":3},"none":{"stamp":1},"odd":7,"empty":{"text":""}}}"#);
    files.put("seen.json", br#"{"since":9,"tasks":{"good":4,"odd":"x"}}"#);
    let store = files.open();
    assert_eq!(store.draft("good"), Some("kept"));
    assert_eq!(store.draft("none"), None);
    assert_eq!(store.draft("odd"), None);
    assert_eq!(store.draft("empty"), None);
    assert_eq!((store.seen("good"), store.seen("odd"), store.seen_since()), (Some(4), None, 9));
}

#[test]
fn a_file_too_long_is_not_read() {
    let files = Files::default();
    files.put("prefs.json", format!("{{\"long\":\"{}\"}}", "x".repeat(100 << 10)).as_bytes());
    assert_eq!(files.open().pref("long"), None);
}

#[test]
fn a_preference_too_long_to_read_back_is_not_written() {
    let files = Files::default();
    let mut store = files.open();
    store.set_pref("short", json!("kept"));
    settle(&mut store);
    store.set_pref("long", json!("x".repeat(100 << 10)));
    settle(&mut store);
    assert_eq!(files.open().pref("short"), Some(&json!("kept")));
    // It stays in memory while this runs.
    assert!(store.pref("long").is_some());
}

#[test]
fn only_so_many_drafts_are_kept_with_the_oldest_going_first() {
    let files = Files::default();
    let mut store = files.open();
    for at in 0..205 {
        store.set_draft(&format!("task{at}"), "words");
    }
    assert_eq!(store.draft("task4"), None);
    assert_eq!(store.draft("task5"), Some("words"));
    assert_eq!(store.draft("task204"), Some("words"));
    // Touching one makes it new, and which is which lasts past a restart.
    store.set_draft("task5", "changed");
    settle(&mut store);
    let mut store = files.open();
    store.set_draft("another", "words");
    assert_eq!(store.draft("task5"), Some("changed"));
    assert_eq!(store.draft("task6"), None);
}

#[test]
fn drafts_are_bounded_by_size_too() {
    let mut store = Store::in_memory();
    let long = "é".repeat(50 << 10);
    store.set_draft("cut", &long);
    let kept = store.draft("cut").unwrap();
    assert_eq!(kept.len(), 64 << 10);
    assert!(long.starts_with(kept));
    let big = "x".repeat(60 << 10);
    for at in 0..20 {
        store.set_draft(&format!("big{at}"), &big);
    }
    assert_eq!(store.draft("cut"), None, "the oldest goes when there's too much");
    assert_eq!(store.draft("big19").map(str::len), Some(60 << 10));
}

#[test]
fn only_so_many_seen_tasks_are_kept_with_the_oldest_activity_going_first() {
    let mut store = Store::in_memory();
    for at in 0..5010 {
        store.set_seen(&format!("task{at}"), at);
    }
    assert_eq!(store.seen("task9"), None);
    assert_eq!(store.seen("task10"), Some(10));
    assert_eq!(store.seen("task5009"), Some(5009));
}

#[test]
fn it_began_tracking_only_once() {
    let files = Files::default();
    let mut store = files.open();
    assert_eq!(store.seen_since(), i64::MAX, "with no clock, no time");
    store.begin_seen(100);
    store.begin_seen(200);
    assert_eq!(store.seen_since(), 100);
    settle(&mut store);
    let mut store = files.open();
    store.begin_seen(300);
    assert_eq!(store.seen_since(), 100);
}

#[test]
fn finishing_saves_what_is_waiting_and_only_that() {
    #[derive(Clone, Default)]
    struct Counted(Files, Rc<RefCell<u32>>);
    impl Disk for Counted {
        fn read(&mut self, name: &str, limit: usize) -> Option<Vec<u8>> {
            self.0.read(name, limit)
        }
        fn write(&mut self, name: &str, bytes: Vec<u8>) {
            self.0.write(name, bytes);
        }
        fn finish(&mut self) {
            *self.1.borrow_mut() += 1;
        }
    }
    let disk = Counted::default();
    let mut store = Store::open(Box::new(disk.clone()));
    store.set_draft("task", "a");
    store.schedule(0);
    store.finish();
    assert_eq!(disk.0.get("drafts.json").unwrap()["drafts"]["task"]["text"], "a");
    assert_eq!(disk.0.get("seen.json"), None);
    assert_eq!(*disk.1.borrow(), 1);
    assert_eq!(store.wake_at(), None);
}

#[test]
fn with_no_disk_it_all_still_works_and_nothing_wakes_it() {
    let mut store = Store::in_memory();
    store.set_draft("task", "a");
    store.set_seen("task", 1);
    store.set_pref("p", json!(1));
    store.begin_seen(1);
    store.schedule(0);
    assert_eq!(store.wake_at(), None);
    store.tick(u64::MAX);
    store.finish();
    assert_eq!(store.draft("task"), Some("a"));
}
