//! The rules, from the vectors of PARITY.md section 5.10: `windows/Webb.Core.Tests/Program.cs` and `TaskHierarchyChecks.cs`.
use oscar_webb3::{
    api::{InboxItem, Permission, Session},
    rules::*,
    words,
};
use oscar_intl::Intl;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const NOW: i64 = 1_000_000_000;

/// A session from fields over the base: `state idle, headSeq 10, lastActivityAt now-100`.
fn base(fields: Value) -> Session {
    let mut value = json!({"id": "s", "state": "idle", "headSeq": 10, "lastActivityAt": NOW - 100});
    for (key, field) in fields.as_object().unwrap() {
        value[key] = field.clone();
    }
    Session::parse(&value).unwrap()
}
fn tasks() -> TaskFilter {
    TaskFilter::default()
}
fn group_is(fields: Value) -> Group {
    group_of(&base(fields), &tasks(), NOW)
}
fn query(text: &str) -> TaskFilter {
    TaskFilter { query: text.into(), ..TaskFilter::default() }
}
const WEEK: i64 = 7 * 24 * 3600 * 1000;

// Grouping.

#[test]
fn tasks_it_started_keep_a_task_working() {
    assert_eq!(group_is(json!({"tasksRunning": 1})), Group::Working);
}
#[test]
fn a_finished_task_is_done() {
    assert_eq!(group_is(json!({})), Group::Done);
}
#[test]
fn a_task_awaiting_input_needs_you() {
    assert_eq!(group_is(json!({"state": "awaitingInput"})), Group::NeedsYou);
}
#[test]
fn a_task_launched_by_another_is_agent_created() {
    assert_eq!(group_is(json!({"launchedBy": "parent"})), Group::AgentCreated);
}
#[test]
fn an_open_question_needs_you_whatever_was_reviewed() {
    assert_eq!(group_is(json!({"openAsks": 1, "finalItemId": "f", "reviewed": true})), Group::NeedsYou);
}
#[test]
fn a_running_task_is_working_whatever_was_reviewed() {
    assert_eq!(group_is(json!({"state": "running", "finalItemId": "f", "reviewed": true})), Group::Working);
}
#[test]
fn a_reply_owed_is_working() {
    assert_eq!(group_is(json!({"reviewed": false, "replyOwed": true})), Group::Working);
}
#[test]
fn a_reply_that_stopped_is_stopped() {
    assert_eq!(group_is(json!({"replyOwed": true, "replyStopped": true})), Group::Stopped);
}
#[test]
fn an_interrupted_task_in_an_unknown_state_is_stopped_and_not_working() {
    let session = base(json!({"state": "unknown", "headSeq": 557, "replyOwed": true, "replyStopped": true}));
    assert_eq!(group_of(&session, &tasks(), NOW), Group::Stopped);
    assert!(!session.is_working());
}
#[test]
fn an_unseen_final_reply_is_done_with_its_dot() {
    let session = base(json!({"reviewed": false}));
    assert_eq!(group_of(&session, &tasks(), NOW), Group::Done);
    assert!(unread(&session, Some(NOW), NOW));
    assert_eq!(group_is(json!({"reviewed": true})), Group::Done);
}
#[test]
fn a_week_old_task_is_older_unless_filtering() {
    let old = json!({"createdAt": 1, "lastActivityAt": NOW - WEEK - 1});
    assert_eq!(group_is(old.clone()), Group::Older);
    assert_eq!(group_of(&base(old), &query("x"), NOW), Group::Done);
    // Exactly a week isn't more than a week.
    assert_eq!(group_is(json!({"createdAt": 1, "lastActivityAt": NOW - WEEK})), Group::Done);
    // The last prompt counts as well as the last activity.
    assert_eq!(group_is(json!({"promptedAt": NOW, "lastActivityAt": 1})), Group::Done);
    // An agent isn't an older task, and without a clock nothing is.
    assert_eq!(group_is(json!({"createdAt": 1, "lastActivityAt": 1, "ext": {"agent": true}})), Group::Done);
    assert_eq!(group_of(&base(json!({"lastActivityAt": 1})), &tasks(), 0), Group::Done);
}
#[test]
fn an_agent_with_a_time_to_wake_is_not_working() {
    let waiting = base(json!({"state": "running", "ext": {"agent": true, "waitingUntil": 1234}}));
    assert!(waiting.is_agent() && !waiting.is_working());
    assert_eq!(waiting.waiting_until(), Some(1234));
}
#[test]
fn a_time_to_wake_that_is_not_a_number_does_not_count() {
    let odd = base(json!({"state": "running", "ext": {"waitingUntil": false}}));
    assert!(odd.is_working());
    assert_eq!(odd.waiting_until(), None);
}
#[test]
fn replies_and_questions_from_the_wire_are_read() {
    assert!(base(json!({"replyOwed": true})).reply_owed);
    assert!(base(json!({"openAsks": 2})).needs_user());
}
#[test]
fn agent_made_means_it_was_not_asked_for() {
    assert!(base(json!({"launchedBy": "x"})).agent_made());
    assert!(base(json!({"spawnedByAgent": true, "userAsked": false})).agent_made());
    assert!(!base(json!({"spawnedByAgent": true, "userAsked": true})).agent_made());
    assert!(!base(json!({"spawnedByAgent": true})).agent_made());
}
#[test]
fn is_agent_is_anything_truthy() {
    for agent in [json!(true), json!("webb"), json!(1), json!({"name": "x"}), json!([])] {
        assert!(base(json!({"ext": {"agent": agent}})).is_agent(), "{agent}");
    }
    for agent in [json!(false), json!(""), json!(0), Value::Null] {
        assert!(!base(json!({"ext": {"agent": agent}})).is_agent(), "{agent}");
    }
    assert!(!base(json!({})).is_agent());
}
#[test]
fn an_agent_in_agents_mode_is_not_agent_created() {
    let filter = TaskFilter { mode: Mode::Agents, ..TaskFilter::default() };
    assert_eq!(group_of(&base(json!({"launchedBy": "x"})), &filter, NOW), Group::Done);
}
#[test]
fn a_stopped_reply_is_not_hidden_as_agent_created() {
    assert_eq!(group_is(json!({"launchedBy": "x", "replyOwed": true, "replyStopped": true})), Group::Stopped);
    assert_eq!(group_is(json!({"launchedBy": "x", "state": "awaitingInput"})), Group::NeedsYou);
}

// Matching.

fn hidden(fields: Value) -> Session {
    let mut value = json!({"machineDefaultHidden": true, "machineId": "m", "title": "Fix it"});
    for (key, field) in fields.as_object().unwrap() {
        value[key] = field.clone();
    }
    base(value)
}

#[test]
fn a_hidden_machine_shows_when_asked_for() {
    assert!(!matches(&hidden(json!({})), &tasks()));
    assert!(matches(&hidden(json!({})), &query("fix")));
    assert!(matches(&hidden(json!({})), &TaskFilter { machine: "m".into(), ..TaskFilter::default() }));
    assert!(matches(&hidden(json!({"ext": {"agent": true}})), &TaskFilter { mode: Mode::Agents, ..TaskFilter::default() }));
}
#[test]
fn an_agent_in_the_task_list_shows_only_for_a_query() {
    let agent = base(json!({"ext": {"agent": true}, "title": "Webb"}));
    assert!(!matches(&agent, &tasks()));
    assert!(matches(&agent, &query("webb")));
    assert!(!matches(&base(json!({})), &TaskFilter { mode: Mode::Agents, ..TaskFilter::default() }));
}
#[test]
fn a_task_with_nothing_in_it_does_not_show() {
    assert!(!matches(&base(json!({"headSeq": 0})), &tasks()));
}
#[test]
fn a_child_shows_only_if_an_agent_started_it_and_not_among_agents() {
    assert!(!matches(&base(json!({"parentId": "p"})), &tasks()));
    assert!(matches(&base(json!({"parentId": "p", "spawnedByAgent": true})), &tasks()));
    let agents = TaskFilter { mode: Mode::Agents, ..TaskFilter::default() };
    assert!(!matches(&base(json!({"parentId": "p", "spawnedByAgent": true, "ext": {"agent": true}})), &agents));
}
#[test]
fn quotes_find_each_other() {
    let curly = base(json!({"title": "You\u{2019}re going to compare \u{201c}both\u{201d}"}));
    let straight = base(json!({"title": "Don't say \"maybe\""}));
    assert!(matches(&curly, &query("You're")));
    assert!(matches(&curly, &query("\"both\"")));
    assert!(!matches(&straight, &query("You're")));
    assert!(matches(&straight, &query("Don\u{2019}t")));
    assert!(matches(&straight, &query("\u{201c}maybe\u{201d}")));
    assert!(!matches(&curly, &query("Don\u{2019}t")));
}
#[test]
fn a_task_with_no_title_is_not_called_untitled_by_the_filter() {
    assert!(!matches(&base(json!({"title": null})), &query("Untitled")));
}
#[test]
fn a_filter_looks_at_title_folder_project_and_number() {
    assert!(matches(&base(json!({"title": "Release NOTES"})), &query("release notes")));
    assert!(matches(&base(json!({"cwd": "/w/Thing"})), &query("thing")));
    assert!(matches(&base(json!({"project": "Chosen project"})), &query("Chosen project")));
    let numbered = base(json!({"number": 1327, "title": "Write"}));
    assert!(matches(&numbered, &query("#1327")));
    assert!(matches(&numbered, &query("1327")));
    assert!(!matches(&numbered, &query("#99")));
}
#[test]
fn modes_harnesses_and_machines_narrow_the_list() {
    assert!(!matches(&base(json!({"archived": true})), &tasks()));
    let archived = TaskFilter { mode: Mode::Archived, ..TaskFilter::default() };
    assert!(matches(&base(json!({"archived": true})), &archived));
    assert!(matches(&base(json!({"archived": true, "ext": {"agent": true}})), &archived), "agents too");
    assert!(!matches(&base(json!({})), &archived));
    let pi = TaskFilter { harness: "pi".into(), ..TaskFilter::default() };
    assert!(matches(&base(json!({"harness": "pi"})), &pi));
    assert!(!matches(&base(json!({"harness": "claude"})), &pi));
    let machine = TaskFilter { machine: "m".into(), ..TaskFilter::default() };
    assert!(!matches(&base(json!({"machineId": "other"})), &machine));
    assert!(!matches(&base(json!({})), &machine));
}

// Task numbers.

#[test]
fn numbers_are_found_with_or_without_a_mark() {
    assert_eq!(task_number("1327"), Some(1327));
    assert_eq!(task_number(" #1327 "), Some(1327));
    for not in ["#", "##12", "12a", "\u{663}", "1234567890", ""] {
        assert_eq!(task_number(not), None, "{not}");
    }
}

// Groups in order.

#[test]
fn groups_list_by_the_last_prompt_newest_first() {
    let sessions = [
        base(json!({"id": "a", "promptedAt": 5, "lastActivityAt": NOW - 1})),
        base(json!({"id": "b", "promptedAt": 7})),
        base(json!({"id": "c", "createdAt": 6, "state": "running"})),
        base(json!({"id": "d", "promptedAt": 7, "lastActivityAt": NOW - 2})),
    ];
    let groups = group(&sessions, &tasks(), NOW);
    let ids = |list: &[&Session]| list.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&groups.done), ["b", "d", "a"], "a tie stays as it came, and what it said since doesn't move it");
    assert_eq!(ids(&groups.working), ["c"]);
    assert_eq!(GROUPS.map(|g| groups.of(g).len()), [0, 1, 0, 3, 0, 0]);
}

// Hierarchy.

fn make(id: &str, parent: Option<&str>, state: &str, created: i64) -> Session {
    Session::parse(&json!({"id": id, "title": "A fixture task", "headSeq": 4, "parentId": parent, "state": state, "createdAt": created, "lastActivityAt": 900})).unwrap()
}
fn ids<'a>(rows: &[TreeRow<'a>]) -> Vec<&'a str> {
    rows.iter().filter_map(|r| r.session).map(|s| s.id.as_str()).collect()
}
fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|n| n.to_string()).collect()
}

struct Fixture {
    parent: Session,
    active: Session,
    past: Session,
    nested: Session,
    list: Vec<Session>,
    loaded: BTreeMap<String, Vec<Session>>,
}
fn fixture() -> Fixture {
    let parent = make("parent", None, "idle", 100);
    let active = make("active", Some("parent"), "running", 200);
    let past = make("past", Some("parent"), "ended", 150);
    let nested = make("nested", Some("active"), "awaitingInput", 300);
    let mut independent = make("independent", Some("parent"), "idle", 400);
    independent.spawned_by_agent = true;
    independent.user_asked = Some(true);
    let orphan = make("orphan", Some("missing"), "awaitingApproval", 100);
    let orphan_done = make("orphan-done", Some("missing"), "ended", 100);
    let unrelated = make("same-title", None, "idle", 100);
    let list = vec![parent.clone(), unrelated, independent.clone(), orphan, orphan_done];
    let mut loaded = BTreeMap::new();
    // Not in creation order, as a server might answer.
    loaded.insert("parent".to_string(), vec![independent, active.clone(), past.clone()]);
    loaded.insert("active".to_string(), vec![nested.clone()]);
    Fixture { parent, active, past, nested, list, loaded }
}

#[test]
fn what_needs_you_shows_including_a_task_with_no_parent_here() {
    let f = fixture();
    let tree = Hierarchy::new(&f.list, &f.loaded);
    let groups = tree.group(&tasks(), None, 1000);
    let mut needs: Vec<&str> = groups.needs_you.iter().map(|s| s.id.as_str()).collect();
    needs.sort();
    assert_eq!(needs, ["orphan", "parent"]);
    let done: Vec<&str> = groups.done.iter().map(|s| s.id.as_str()).collect();
    assert!(done.contains(&"independent"));
    assert!(!done.contains(&"past") && !done.contains(&"orphan-done"), "{done:?}");
}
#[test]
fn children_are_in_order_of_creation_not_of_the_answer() {
    let f = fixture();
    let tree = Hierarchy::new(&f.list, &f.loaded);
    let children: Vec<&str> = tree.children("parent").iter().map(|s| s.id.as_str()).collect();
    assert_eq!(children, ["past", "active", "independent"]);
}
#[test]
fn the_same_title_does_not_make_a_parent() {
    let f = fixture();
    assert!(Hierarchy::new(&f.list, &f.loaded).children("same-title").is_empty());
}
#[test]
fn a_parent_with_a_child_needing_you_says_so() {
    let f = fixture();
    assert_eq!(Hierarchy::new(&f.list, &f.loaded).status(&f.parent), TaskStatus::SubagentNeedsYou);
}
#[test]
fn rows_with_nothing_expanded_open_for_attention_and_fold_the_rest() {
    let f = fixture();
    let tree = Hierarchy::new(&f.list, &f.loaded);
    let rows = tree.rows(&f.list[0], &set(&[]), &set(&[]), None, &set(&[]));
    assert_eq!(ids(&rows), ["parent", "active", "nested"]);
    let completed: Vec<&TreeRow> = rows.iter().filter(|r| r.session.is_none()).collect();
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].child_count, 2);
    assert_eq!(rows.iter().find(|r| r.session.is_some_and(|s| s.id == "nested")).unwrap().depth, 2);
}
#[test]
fn opening_completed_shows_that_parents_history() {
    let f = fixture();
    let tree = Hierarchy::new(&f.list, &f.loaded);
    let rows = tree.rows(&f.list[0], &set(&["parent", "active"]), &set(&["parent"]), None, &set(&[]));
    assert_eq!(ids(&rows), ["parent", "active", "nested", "past", "independent"]);
}
#[test]
fn an_idle_parent_with_a_running_child_is_working() {
    let f = fixture();
    let list = vec![f.parent.clone(), f.active.clone(), f.past.clone()];
    let none = BTreeMap::new();
    let tree = Hierarchy::new(&list, &none);
    let groups = tree.group(&tasks(), None, 1000);
    assert_eq!(groups.working.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["parent"]);
    assert_eq!(tree.status(&f.parent), TaskStatus::SubagentsWorking);
}
#[test]
fn a_selected_completed_child_opens_its_parent() {
    let f = fixture();
    let list = vec![f.parent.clone(), f.active.clone(), f.past.clone()];
    let none = BTreeMap::new();
    let tree = Hierarchy::new(&list, &none);
    let rows = tree.rows(&list[0], &set(&[]), &set(&[]), Some("past"), &set(&[]));
    assert!(ids(&rows).contains(&"past"));
    assert!(rows[0].expanded);
}
#[test]
fn the_lists_copy_of_a_child_beats_the_cached_one() {
    let f = fixture();
    let mut ended = f.active.clone();
    ended.state = "ended".into();
    ended.head_seq = 5;
    let list = vec![f.parent.clone(), ended, f.past.clone()];
    let mut loaded = BTreeMap::new();
    loaded.insert("parent".to_string(), vec![f.active.clone(), f.past.clone()]);
    let tree = Hierarchy::new(&list, &loaded);
    assert_eq!(tree.children("parent").iter().find(|s| s.id == "active").unwrap().state, "ended");
    assert!(tree.group(&tasks(), None, 1000).working.is_empty());
}
#[test]
fn an_empty_answer_beats_a_stale_count() {
    let f = fixture();
    let mut stale = f.parent.clone();
    stale.children = 99;
    let list = vec![stale];
    let mut loaded = BTreeMap::new();
    loaded.insert("parent".to_string(), Vec::new());
    assert_eq!(Hierarchy::new(&list, &loaded).child_count(&list[0]), 0);
    let none = BTreeMap::new();
    assert_eq!(Hierarchy::new(&list, &none).child_count(&list[0]), 99, "until it's been asked");
}
#[test]
fn a_cycle_ends() {
    let list = vec![make("a", Some("b"), "running", 1), make("b", Some("a"), "running", 2)];
    let none = BTreeMap::new();
    let tree = Hierarchy::new(&list, &none);
    let rows = tree.rows(&list[0], &set(&["a", "b"]), &set(&[]), None, &set(&[]));
    assert_eq!(rows.len(), 2);
    tree.group(&tasks(), None, 1000);
    tree.status(&list[0]);
}
#[test]
fn an_explicit_collapse_beats_attention_and_selection() {
    let f = fixture();
    let tree = Hierarchy::new(&f.list, &f.loaded);
    let closed = set(&["parent"]);
    let rows = tree.rows(&f.list[0], &set(&[]), &set(&[]), None, &closed);
    assert_eq!(rows.len(), 1);
    assert!(!rows[0].expanded);
    for selected in ["active", "past", "nested"] {
        let rows = tree.rows(&f.list[0], &set(&[]), &set(&["parent"]), Some(selected), &closed);
        assert_eq!(rows.len(), 1, "{selected}");
        assert!(!rows[0].expanded, "{selected}");
    }
}
#[test]
fn an_explicit_collapse_holds_when_a_child_comes_to_wait() {
    let f = fixture();
    for state in ["running", "awaitingInput", "ended"] {
        let mut active = f.active.clone();
        active.state = state.into();
        active.head_seq = 9;
        let list = vec![f.parent.clone(), active, f.past.clone(), f.nested.clone(), make("new-child", Some("parent"), "awaitingApproval", 100)];
        let none = BTreeMap::new();
        let tree = Hierarchy::new(&list, &none);
        let rows = tree.rows(&list[0], &set(&[]), &set(&["parent"]), Some("nested"), &set(&["parent"]));
        assert_eq!(rows.len(), 1, "{state}");
        assert!(!rows[0].expanded, "{state}");
    }
}
#[test]
fn collapse_is_per_parent() {
    let f = fixture();
    let tree = Hierarchy::new(&f.list, &f.loaded);
    let rows = tree.rows(&f.list[0], &set(&[]), &set(&["parent"]), Some("nested"), &set(&["active"]));
    assert!(rows[0].expanded);
    assert!(!rows.iter().find(|r| r.session.is_some_and(|s| s.id == "active")).unwrap().expanded);
}
#[test]
fn clearing_a_collapse_opens_it_again() {
    let f = fixture();
    let tree = Hierarchy::new(&f.list, &f.loaded);
    let rows = tree.rows(&f.list[0], &set(&["parent"]), &set(&["parent"]), Some("nested"), &set(&[]));
    assert!(rows[0].expanded);
    assert!(ids(&rows).contains(&"nested"));
}
#[test]
fn six_hundred_children_make_two_hundred_and_two_rows() {
    let parent = make("parent", None, "idle", 0);
    let many: Vec<Session> = (0..600).map(|i| make(&format!("child-{i}"), Some("parent"), if i % 3 == 0 { "running" } else { "ended" }, i)).collect();
    let list = vec![parent];
    let mut loaded = BTreeMap::new();
    loaded.insert("parent".to_string(), many);
    let tree = Hierarchy::new(&list, &loaded);
    assert_eq!(tree.rows(&list[0], &set(&["parent"]), &set(&[]), None, &set(&[])).len(), 202);
}
#[test]
fn rows_have_stable_keys_with_their_ancestors() {
    let f = fixture();
    let tree = Hierarchy::new(&f.list, &f.loaded);
    let rows = tree.rows(&f.list[0], &set(&["parent", "active"]), &set(&["parent"]), None, &set(&[]));
    let keys: Vec<String> = rows.iter().map(TreeRow::key).collect();
    assert_eq!(keys[0], "s:parent");
    assert_eq!(keys[1], "s:active|under:/parent");
    assert_eq!(keys[2], "s:nested|under:/parent/active");
    assert_eq!(keys[3], "past:/parent");
    assert_eq!(keys[4], "s:past|under:/parent");
    let odd = vec![make("a:b c", None, "idle", 1), make("child", Some("a:b c"), "running", 2)];
    let none = BTreeMap::new();
    let tree = Hierarchy::new(&odd, &none);
    let rows = tree.rows(&odd[0], &set(&["a:b c"]), &set(&[]), None, &set(&[]));
    assert_eq!(rows[1].key(), "s:child|under:/a%3Ab%20c");
}
#[test]
fn a_row_says_who_it_is_under_and_how_many_are_under_it() {
    let f = fixture();
    let tree = Hierarchy::new(&f.list, &f.loaded);
    let rows = tree.rows(&f.list[0], &set(&[]), &set(&[]), None, &set(&[]));
    assert_eq!((rows[0].parent.as_str(), rows[0].child_count, rows[0].depth), ("", 3, 0));
    assert_eq!((rows[1].parent.as_str(), rows[1].child_count, rows[1].depth), ("parent", 1, 1));
}
#[test]
fn something_launched_by_a_task_is_under_it() {
    let parent = make("p", None, "idle", 1);
    let launched = Session::parse(&json!({"id": "l", "headSeq": 1, "launchedBy": "p"})).unwrap();
    let list = vec![parent, launched];
    let none = BTreeMap::new();
    assert_eq!(Hierarchy::new(&list, &none).children("p").len(), 1);
    assert!(belongs_under(&list[1], "p"));
    assert!(!belongs_under(&list[0], "p"));
    let both = Session::parse(&json!({"id": "x", "parentId": "q", "launchedBy": "p"})).unwrap();
    assert!(belongs_under(&both, "q") && !belongs_under(&both, "p"), "a real parent comes first");
}
#[test]
fn a_loaded_parents_answer_is_authoritative() {
    let list = vec![make("p", None, "idle", 1), make("c", Some("p"), "running", 2)];
    let mut loaded = BTreeMap::new();
    loaded.insert("p".to_string(), Vec::new());
    assert!(Hierarchy::new(&list, &loaded).children("p").is_empty());
}

// Status.

fn status_of(fields: Value) -> TaskStatus {
    task_status(&base(fields))
}

#[test]
fn raw_states_become_what_a_row_says() {
    assert_eq!(status_of(json!({"state": "awaitingApproval"})), TaskStatus::NeedsApproval);
    assert_eq!(status_of(json!({"state": "awaitingInput"})), TaskStatus::WaitingForYou);
    assert_eq!(status_of(json!({"state": "running", "pendingPermissions": 1})), TaskStatus::NeedsApproval);
    assert_eq!(status_of(json!({"state": "error"})), TaskStatus::Error);
    assert_eq!(status_of(json!({"state": "running"})), TaskStatus::Working);
    assert_eq!(status_of(json!({"state": "running", "activity": "thinking"})), TaskStatus::Thinking);
    assert_eq!(status_of(json!({"state": "running", "activity": "responding"})), TaskStatus::Responding);
    assert_eq!(status_of(json!({"state": "running", "activity": "waiting"})), TaskStatus::WaitingForTask);
    assert_eq!(status_of(json!({"state": "running", "activity": "compacting"})), TaskStatus::Compacting);
    assert_eq!(status_of(json!({"tasksRunning": 1, "tasksWaiting": 2})), TaskStatus::WaitingOnTasks(3));
    assert_eq!(status_of(json!({"backgroundTasksRunning": 2})), TaskStatus::BackgroundTasks(2));
    assert_eq!(status_of(json!({"subagentsRunning": 2})), TaskStatus::SubagentsRunning(2));
    assert_eq!(status_of(json!({"ext": {"agent": true}})), TaskStatus::Waiting);
    assert_eq!(status_of(json!({})), TaskStatus::None);
}
#[test]
fn a_time_to_wake_is_said_as_a_time() {
    let status = status_of(json!({"state": "running", "ext": {"waitingUntil": 2_000_000_000_000i64}}));
    assert_eq!(status, TaskStatus::WaitingUntil(2_000_000_000_000));
    let intl = Intl::new(&["en"]);
    let said = intl.format(&words::status(status).unwrap());
    assert_eq!(said.replace(['\u{2068}', '\u{2069}'], ""), "Waiting until 03:33 UTC");
}
#[test]
fn every_status_has_words() {
    let intl = Intl::new(&["en"]);
    let say = |status| intl.format(&words::status(status).unwrap()).replace(['\u{2068}', '\u{2069}'], "");
    assert_eq!(say(TaskStatus::NeedsApproval), "Needs approval");
    assert_eq!(say(TaskStatus::WaitingForYou), "Waiting for you");
    assert_eq!(say(TaskStatus::SubagentNeedsYou), "Subagent needs you");
    assert_eq!(say(TaskStatus::SubagentsWorking), "Subagents working");
    assert_eq!(say(TaskStatus::WaitingOnTasks(1)), "Waiting on 1 task");
    assert_eq!(say(TaskStatus::WaitingOnTasks(2)), "Waiting on 2 tasks");
    assert_eq!(say(TaskStatus::BackgroundTasks(1)), "1 background task");
    assert_eq!(say(TaskStatus::SubagentsRunning(2)), "2 subagents working");
    assert!(words::status(TaskStatus::None).is_none());
    assert_eq!(intl.format(&words::group(Group::NeedsYou)), "Needs you");
    assert_eq!(intl.format(&words::group(Group::AgentCreated)), "Agent-created tasks");
}
#[test]
fn colors_follow_what_a_row_says() {
    let plain = base(json!({}));
    assert_eq!(status_color(&plain, TaskStatus::SubagentNeedsYou), 0xa16207);
    assert_eq!(status_color(&plain, TaskStatus::SubagentsWorking), 0x15803d);
    assert_eq!(status_color(&plain, TaskStatus::None), 0x5b6370);
    assert_eq!(status_color(&base(json!({"openAsks": 1})), TaskStatus::None), 0xa16207);
    assert_eq!(status_color(&base(json!({"state": "error"})), TaskStatus::Error), 0xb91c1c);
    assert_eq!(status_color(&base(json!({"state": "running"})), TaskStatus::Working), 0x15803d);
    assert_eq!(machine_color(Some("purple")), 0x7e22ce);
    assert_eq!(machine_color(Some("#123456")), 0x123456);
    for bad in ["not-a-color", "#12345", "#12345g", ""] {
        assert_eq!(machine_color(Some(bad)), 0x5b6370, "{bad}");
    }
    assert_eq!(machine_color(None), 0x5b6370);
}

// The unread dot.

#[test]
fn unread_goes_by_what_was_seen_and_when_this_client_began() {
    let at = |t: i64| base(json!({"lastActivityAt": t}));
    assert!(unread(&at(10), Some(5), 100), "newer than when it was last opened");
    assert!(!unread(&at(5), Some(5), 0));
    assert!(unread(&at(10), None, 5), "newer than when this began");
    assert!(!unread(&at(5), None, 10));
    assert!(!unread(&base(json!({"lastActivityAt": 10, "state": "running"})), Some(0), 0), "not while it's working");
    assert!(unread(&base(json!({"lastActivityAt": 1, "reviewed": false})), Some(10), 10), "its final reply is unseen");
}

// Merging a list with what came meanwhile.

#[test]
fn a_fetch_does_not_undo_what_the_stream_said_since() {
    let s = |id: &str, state: &str| base(json!({"id": id, "state": state}));
    let merged = merge_fetched(vec![s("a", "idle"), s("b", "idle")], vec![s("b", "running"), s("c", "running")]);
    let got: Vec<(&str, &str)> = merged.iter().map(|m| (m.id.as_str(), m.state.as_str())).collect();
    assert_eq!(got, [("a", "idle"), ("b", "running"), ("c", "running")]);
}

// What the message box can do.

#[test]
fn an_ended_task_can_be_messaged_and_resumes() {
    let ended = composer(&base(json!({"state": "ended", "harness": "claude", "live": false, "control": null})), false);
    assert!(ended.resume && ended.can_send && ended.fast_mode_available);
    assert!(!ended.can_interrupt);
    assert!(!ended.configurable, "not without knowing what the machine offers");
    assert!(composer(&base(json!({"harness": "claude"})), true).configurable);
}
#[test]
fn a_subagent_or_a_task_with_no_harness_does_not_resume() {
    assert!(!composer(&base(json!({"harness": "claude", "relation": "subagent"})), true).resume);
    assert!(!composer(&base(json!({"harness": null})), true).can_send);
}
#[test]
fn a_live_task_goes_by_what_its_machine_allows() {
    let live = |can: Value, state: &str| composer(&base(json!({"harness": "claude", "live": true, "state": state, "control": {"can": can}})), true);
    assert!(!live(json!({}), "running").resume);
    assert!(!live(json!({"send": false}), "running").can_send);
    assert!(live(json!({"send": true}), "running").can_send);
    assert!(live(json!({"configure": true}), "running").configurable);
    assert!(!live(json!({}), "running").configurable);
    assert!(live(json!({"configureFastMode": true}), "running").fast_mode_available);
    for state in ["running", "awaitingApproval", "awaitingInput"] {
        assert!(live(json!({"interrupt": true}), state).can_interrupt, "{state}");
    }
    assert!(!live(json!({"interrupt": true}), "idle").can_interrupt);
    assert!(!live(json!({}), "running").can_interrupt);
}

// The Inbox.

fn item(fields: Value) -> InboxItem {
    let mut value = json!({"id": "i", "kind": "message", "state": "open", "createdAt": 1});
    for (key, field) in fields.as_object().unwrap() {
        value[key] = field.clone();
    }
    InboxItem::parse(&value).unwrap()
}
fn permission(id: &str, state: &str, created: i64) -> Permission {
    Permission::parse(&json!({"id": id, "state": state, "createdAt": created})).unwrap()
}

#[test]
fn the_badge_counts_what_is_new_or_waits_on_you() {
    let counted = [
        item(json!({})),
        item(json!({"seenAt": 1, "requiresResponse": true})),
        item(json!({"seenAt": 1, "kind": "question"})),
        item(json!({"seenAt": 1, "needs": "plug"})),
        item(json!({"seenAt": 1, "proposal": {"prompt": "p"}})),
        item(json!({"state": "notified"})),
    ];
    assert_eq!(badge_count(&counted, &[]), 6);
    let not = [
        item(json!({"seenAt": 1})),
        item(json!({"seenAt": 1, "needs": ""})),
        item(json!({"seenAt": 1, "proposal": {"prompt": "p"}, "run": {"state": "applied"}})),
        item(json!({"state": "notified", "seenAt": 1})),
        item(json!({"state": "answered"})),
        item(json!({"state": "dismissed", "kind": "question"})),
    ];
    assert_eq!(badge_count(&not, &[]), 0);
    assert_eq!(badge_count(&[], &[permission("a", "pending", 1), permission("b", "answered", 1)]), 1);
}
#[test]
fn a_proposal_waits_until_its_run_lands() {
    assert!(waits_on_user(&item(json!({"seenAt": 1, "proposal": {"prompt": "p"}, "run": {"state": "sent"}}))));
    assert!(!waits_on_user(&item(json!({"seenAt": 1, "proposal": {"prompt": "p"}, "run": {"state": "accepted"}}))));
    assert!(!waits_on_user(&item(json!({"state": "answered", "kind": "question"}))));
}
#[test]
fn the_dot_is_for_what_has_not_been_seen() {
    assert!(shows_unread_dot(&item(json!({}))));
    assert!(shows_unread_dot(&item(json!({"state": "notified"}))));
    assert!(!shows_unread_dot(&item(json!({"seenAt": 1}))));
    assert!(!shows_unread_dot(&item(json!({"state": "answered"}))));
}
#[test]
fn what_shows_is_seen_only_with_the_inbox_in_front() {
    let shown = [item(json!({"id": "a"})), item(json!({"id": "a"})), item(json!({"id": "b", "seenAt": 1})), item(json!({"id": "c", "state": "notified"}))];
    assert_eq!(unseen_shown_ids(&shown, true, true), ["a"]);
    assert!(unseen_shown_ids(&shown, false, true).is_empty());
    assert!(unseen_shown_ids(&shown, true, false).is_empty());
}
#[test]
fn going_to_the_inbox_opens_what_was_open_or_the_newest_need() {
    let items = [item(json!({"id": "a", "createdAt": 1})), item(json!({"id": "b", "createdAt": 3})), item(json!({"id": "c", "state": "answered", "createdAt": 9}))];
    let permissions = [permission("p", "pending", 2)];
    let enter = |chosen: Option<&str>| entry_selection(chosen, &items, &permissions);
    assert_eq!(enter(None), None);
    assert_eq!(enter(Some("i:a")).as_deref(), Some("i:a"));
    assert_eq!(enter(Some("p:p")).as_deref(), Some("p:p"));
    assert_eq!(enter(Some("t:7")).as_deref(), Some("t:7"), "something else stays");
    assert_eq!(enter(Some("c:a")).as_deref(), Some("i:a"), "open again");
    assert_eq!(enter(Some("i:gone")).as_deref(), Some("i:b"));
    assert_eq!(enter(Some("c:c")).as_deref(), Some("i:b"));
    assert_eq!(entry_selection(Some("i:gone"), &[], &[]), None);
    assert_eq!(inbox_key(&items[0]), "i:a");
    assert_eq!(inbox_key(&items[2]), "c:c");
}

// Times.

#[test]
fn ages_are_short_and_from_the_clock() {
    let now = 10_000_000_000_000;
    let ago = |seconds: i64| age(Some(now - seconds * 1000), Some(now));
    assert_eq!(ago(59), Some(Age::Now));
    assert_eq!(ago(90), Some(Age::Minutes(2)));
    assert_eq!(ago(300), Some(Age::Minutes(5)));
    assert_eq!(ago(2 * 3600), Some(Age::Hours(2)));
    assert_eq!(ago(47 * 3600), Some(Age::Hours(47)));
    assert_eq!(ago(3 * 86400), Some(Age::Days(3)));
    assert!(matches!(ago(100 * 86400), Some(Age::On(_))));
    assert_eq!(age(Some(now + 5000), Some(now)), Some(Age::Now), "a clock a little behind");
    assert_eq!(age(None, Some(now)), None);
    assert_eq!(age(Some(0), Some(now)), None);
    assert_eq!(age(Some(now), None), None, "no clock, no age");
    let intl = Intl::new(&["en"]);
    let say = |a| intl.format(&words::age(a)).replace(['\u{2068}', '\u{2069}'], "");
    assert_eq!(say(Age::Now), "now");
    assert_eq!(say(Age::Minutes(5)), "5m");
    assert_eq!(say(Age::Hours(2)), "2h");
    assert_eq!(say(Age::Days(3)), "3d");
    assert_eq!(say(Age::On(utc_time(0))), "1970-01-01");
}
#[test]
fn dates_come_out_right() {
    assert_eq!(utc_time(0), UtcTime { year: 1970, month: 1, day: 1, hour: 0, minute: 0 });
    assert_eq!(utc_time(2_000_000_000_000), UtcTime { year: 2033, month: 5, day: 18, hour: 3, minute: 33 });
    assert_eq!(utc_time(1_709_164_800_000 + 86_399_000), UtcTime { year: 2024, month: 2, day: 29, hour: 23, minute: 59 });
    assert_eq!(utc_time(-1).year, 1969);
    assert_eq!(words::clock(utc_time(2_000_000_000_000)), "03:33 UTC");
}
