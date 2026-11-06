//! The server's JSON, from fixtures with the fields `crates/server/src` sends.
#![recursion_limit = "512"]
use oscar_webb3::api::*;
use serde_json::{Value, json};

#[test]
fn a_whole_session_row_is_read() {
    let session = Session::parse(&json!({
        "id": "claude:1", "harness": "claude", "nativeId": "n", "number": 12, "title": "Fix it",
        "machineId": "m1", "machineName": "reg", "machineDisplayName": "Mine", "machineColor": "teal", "machineDefaultHidden": true,
        "parentId": "p", "parentItemId": "pi", "relation": "subagent", "cwd": "/w", "gitBranch": "main", "model": "opus",
        "project": "dross", "projectRoot": "/w/dross", "state": "running", "activity": "thinking",
        "control": {"via": "daemon", "sendAs": "user", "can": {"send": true, "steer": true, "queue": true, "interrupt": true, "approve": true,
                    "configure": true, "configureFastMode": true, "sendNow": true, "unsend": true}},
        "usage": {"inputTokens": 3}, "ext": {"agent": {"name": "webb"}, "waitingUntil": 5, "effort": "high"},
        "epoch": 2, "headSeq": 9, "createdAt": 100, "lastActivityAt": 300, "promptedAt": 200.0, "archived": true, "children": 4,
        "pendingPermissions": 1, "spawnedByAgent": true, "launchedBy": "x", "launchedByNumber": 8, "userAsked": false, "openAsks": 2,
        "finalItemId": "f", "replyOwed": true, "reviewed": false, "replyStopped": true, "live": true, "subagentsRunning": 5,
        "backgroundTasksRunning": 6, "backgroundTaskDetails": [{"id": "b"}], "tasksRunning": 7, "tasksWaiting": 8, "lifecycle": "waiting",
        "fromTheFuture": {"anything": 1},
    })).unwrap();
    assert_eq!((session.id.as_str(), session.number, session.title.as_str(), session.label().as_str()), ("claude:1", 12, "Fix it", "#12 Fix it"));
    assert_eq!(session.machine, "Mine");
    assert_eq!(session.machine_id.as_deref(), Some("m1"));
    assert_eq!(session.machine_name.as_deref(), Some("reg"));
    assert_eq!(session.machine_color.as_deref(), Some("teal"));
    assert!(session.machine_default_hidden);
    assert_eq!(session.harness.as_deref(), Some("claude"));
    assert_eq!((session.parent_id.as_deref(), session.parent_item_id.as_deref(), session.relation.as_deref()), (Some("p"), Some("pi"), Some("subagent")));
    assert_eq!((session.cwd.as_str(), session.git_branch.as_deref(), session.model.as_deref()), ("/w", Some("main"), Some("opus")));
    assert_eq!((session.project.as_str(), session.project_root.as_deref()), ("dross", Some("/w/dross")));
    assert_eq!((session.state.as_str(), session.activity.as_deref()), ("running", Some("thinking")));
    assert_eq!((session.control.via.as_deref(), session.control.send_as.as_deref()), (Some("daemon"), Some("user")));
    let can = session.control.can;
    assert!(can.send && can.steer && can.queue && can.interrupt && can.approve && can.configure && can.configure_fast_mode && can.send_now && can.unsend);
    assert_eq!(session.usage["inputTokens"], 3);
    assert_eq!(session.ext["agent"]["name"], "webb");
    assert_eq!((session.head_seq, session.epoch), (9, 2));
    assert_eq!((session.created_at, session.last_activity_at, session.prompted_at), (Some(100), Some(300), Some(200)));
    assert_eq!(session.order(), 200);
    assert!(session.archived);
    assert_eq!((session.children, session.pending_permissions, session.open_asks), (4, 1, 2));
    assert!(session.spawned_by_agent);
    assert_eq!(session.user_asked, Some(false));
    assert_eq!((session.launched_by.as_deref(), session.launched_by_number), (Some("x"), Some(8)));
    assert_eq!(session.final_item.as_deref(), Some("f"));
    assert!(!session.reviewed && session.reply_owed && session.reply_stopped && session.live);
    assert_eq!((session.subagents_running, session.background_tasks_running, session.tasks_running, session.tasks_waiting), (5, 6, 7, 8));
    assert_eq!(session.background_task_details, vec![json!({"id": "b"})]);
    assert_eq!(session.lifecycle, Lifecycle::Waiting);
}

#[test]
fn a_session_row_with_nothing_in_it_has_its_defaults() {
    let session = Session::parse(&json!({"id": "s", "control": null, "ext": null, "harness": null})).unwrap();
    assert_eq!(session.state, "unknown");
    assert!(session.reviewed, "a server that doesn't say means it's been seen");
    assert_eq!(session.control, Control::default());
    assert_eq!(session.harness, None);
    assert_eq!(session.user_asked, None);
    assert_eq!(session.order(), 0);
    assert_eq!(session.label(), "Untitled");
    assert!(Session::parse(&json!({"title": "no id"})).is_none());
    // The order falls back, from the prompt to the start to the last thing done.
    assert_eq!(Session::parse(&json!({"id": "s", "createdAt": 5, "lastActivityAt": 9})).unwrap().order(), 5);
    assert_eq!(Session::parse(&json!({"id": "s", "lastActivityAt": 9})).unwrap().order(), 9);
}

#[test]
fn a_machine_keeps_its_versions_and_what_it_offers() {
    let machine = Machine::parse(&json!({
        "id": "m", "name": "reg", "displayName": "Mine", "os": "linux", "daemonVersion": "1.2",
        "harnesses": {"claude": "2.1", "codex": "1.0"}, "connected": true, "lastSeenAt": 5, "color": "#123456", "defaultHidden": true,
        "vm": {"host": "exe", "state": "ready", "terminate": true, "error": null},
        "models": {"claude": {"models": [{"id": "opus", "name": "Opus", "resolved": "claude-opus", "efforts": ["low", "high"], "defaultEffort": "high", "supportsFastMode": true}, {"name": "no id"}],
                              "defaultModel": "opus", "defaultEffort": "low", "permissionModes": [{"id": "default", "name": "Ask"}],
                              "defaultPermissionMode": "default", "defaultFastMode": false}},
    })).unwrap();
    assert_eq!((machine.name.as_str(), machine.registered_name.as_str(), machine.display_name.as_deref()), ("Mine", "reg", Some("Mine")));
    assert_eq!((machine.os.as_deref(), machine.daemon_version.as_deref()), (Some("linux"), Some("1.2")));
    assert!(machine.online && machine.default_hidden);
    assert_eq!((machine.last_seen_at, machine.color.as_deref()), (Some(5), Some("#123456")));
    assert_eq!(machine.harnesses.get("claude").map(String::as_str), Some("2.1"));
    assert_eq!(machine.harnesses.keys().cloned().collect::<Vec<_>>(), ["claude", "codex"]);
    assert_eq!(machine.vm, Some(Vm { host: Some("exe".into()), state: "ready".into(), terminate: true, error: None }));
    let models = &machine.models["claude"];
    assert_eq!(models.models.len(), 1, "the one with no id is skipped");
    let opus = &models.models[0];
    assert_eq!((opus.id.as_str(), opus.name.as_deref(), opus.resolved.as_deref()), ("opus", Some("Opus"), Some("claude-opus")));
    assert_eq!((opus.efforts.as_slice(), opus.default_effort.as_deref(), opus.supports_fast_mode), (&["low".to_string(), "high".to_string()][..], Some("high"), true));
    assert_eq!((models.default_model.as_deref(), models.default_effort.as_deref()), (Some("opus"), Some("low")));
    assert_eq!(models.permission_modes, vec![PermissionMode { id: "default".into(), name: "Ask".into() }]);
    assert_eq!((models.default_permission_mode.as_deref(), models.default_fast_mode), (Some("default"), Some(false)));

    let plain = Machine::parse(&json!({"id": "m", "name": "reg", "displayName": null, "harnesses": null, "vm": null, "models": null})).unwrap();
    assert_eq!(plain.name, "reg");
    assert!(plain.harnesses.is_empty() && plain.models.is_empty() && plain.vm.is_none());
    assert_eq!(Machine::parse(&json!({"id": "m", "name": "reg", "displayName": ""})).unwrap().name, "reg");
}

const BLOB: &str = "aa00000000000000000000000000000000000000000000000000000000000000";

#[test]
fn a_whole_inbox_item_is_read() {
    let item = InboxItem::parse(&json!({
        "id": "i", "revision": 3, "sessionId": "s", "kind": "question", "text": "Which?", "urgency": "high", "state": "open",
        "createdAt": 10, "seenAt": 11, "closedAt": 12, "answeredVia": "thread", "answer": {"reply": "fine", "answers": {"q": ["a"]}},
        "requiresResponse": true, "notification": {"a": 1}, "callId": "c", "callHistory": {"state": "ended", "transcript": []},
        "from": {"id": "s", "number": 5, "title": "Task", "harness": "claude", "machineName": "m"},
        "needs": "plug", "replies": ["Yes", "No"],
        "held": {"tool": "Bash", "machine": "m", "disclosure": {"title": "T", "fields": [{"label": "L", "before": "b", "after": "a", "changed": true}]}},
        "proposal": {"label": "Go", "prompt": "Do it", "title": "A title", "start": {"machineId": "m", "machineName": "n", "harness": "claude", "cwd": "/w", "model": "opus", "effort": "low", "permissionMode": "plan", "fastMode": true}},
        "run": {"clientMessageId": "c", "commandId": "k", "kind": "start", "state": "accepted", "error": "e", "task": {"id": "t", "number": 2, "title": "T", "state": "idle", "machine": "m", "harness": "pi", "live": true, "missing": false, "lastActivityAt": 4, "decision": {"kind": "question", "item": "i", "text": "x"}}, "at": 9},
        "handoff": {"state": "sent", "error": null},
        "questions": [{"id": "q", "header": "H", "question": "Colour?", "multiSelect": true, "other": true, "secret": true,
            "images": [{"blob": BLOB, "mediaType": "image/png", "alt": "A"}, {"blob": "../bad", "mediaType": "image/png"}, {"blob": BLOB, "mediaType": "text/html"}],
            "options": [{"label": "Red", "description": "D", "image": {"blob": BLOB, "mediaType": "image/webp", "alt": ""}}, {"description": "no label"}]}],
    })).unwrap();
    assert_eq!((item.revision, item.session_id.as_deref(), item.kind.as_str(), item.text.as_str()), (3, Some("s"), "question", "Which?"));
    assert_eq!((item.urgency.as_str(), item.state.as_str()), ("high", "open"));
    assert_eq!((item.created_at, item.seen_at, item.closed_at), (10, Some(11), Some(12)));
    assert!(item.seen());
    assert_eq!(item.answered_via.as_deref(), Some("thread"));
    assert_eq!(item.reply_text(), Some("fine"));
    assert!(item.requires_response);
    assert_eq!(item.notification["a"], 1);
    assert_eq!(item.call_id.as_deref(), Some("c"));
    assert_eq!(item.call_history["state"], "ended");
    assert_eq!(item.from_name().as_deref(), Some("#5 Task"));
    assert_eq!(item.needs.as_deref(), Some("plug"));
    assert_eq!(item.replies, ["Yes", "No"]);
    let held = item.held.as_ref().unwrap();
    assert_eq!((held.tool.as_deref(), held.machine.as_deref()), (Some("Bash"), Some("m")));
    let disclosure = held.disclosure.as_ref().unwrap();
    assert_eq!(disclosure.title, "T");
    assert_eq!(disclosure.fields, vec![HeldField { label: "L".into(), before: "b".into(), after: "a".into(), changed: true }]);
    let proposal = item.proposal.as_ref().unwrap();
    assert_eq!((proposal.label.as_str(), proposal.prompt.as_str(), proposal.title.as_deref()), ("Go", "Do it", Some("A title")));
    let start = proposal.start.as_ref().unwrap();
    assert_eq!((start.machine_id.as_str(), start.machine_name.as_deref(), start.harness.as_str(), start.cwd.as_str()), ("m", Some("n"), "claude", "/w"));
    assert_eq!((start.model.as_deref(), start.effort.as_deref(), start.permission_mode.as_deref(), start.fast_mode), (Some("opus"), Some("low"), Some("plan"), Some(true)));
    let run = item.run.as_ref().unwrap();
    assert!(run.landed() && !run.in_flight());
    assert_eq!((run.client_message_id.as_str(), run.command_id.as_str(), run.kind.as_str(), run.error.as_deref(), run.at), ("c", "k", "start", Some("e"), 9));
    let task = run.task.as_ref().unwrap();
    assert_eq!((task.id.as_str(), task.number, task.title.as_deref(), task.state.as_deref()), ("t", Some(2), Some("T"), Some("idle")));
    assert_eq!((task.machine.as_deref(), task.harness.as_deref(), task.live, task.missing, task.last_activity_at), (Some("m"), Some("pi"), Some(true), Some(false), Some(4)));
    assert_eq!(task.decision, Some(ProposalDecision { kind: "question".into(), item: Some("i".into()), text: Some("x".into()) }));
    assert_eq!(item.handoff, Some(Handoff { state: Some("sent".into()), error: None }));
    let question = &item.questions[0];
    assert_eq!((question.id.as_str(), question.header.as_deref(), question.text.as_str()), ("q", Some("H"), "Colour?"));
    assert!(question.multi && question.other && question.secret && question.takes_text());
    assert_eq!(question.images.len(), 1, "bad pictures don't break it");
    assert_eq!((question.images[0].blob.as_str(), question.images[0].media_type.as_str(), question.images[0].alt.as_str()), (BLOB, "image/png", "A"));
    assert_eq!(question.options.len(), 1);
    assert_eq!((question.options[0].label.as_str(), question.options[0].description.as_deref()), ("Red", Some("D")));
    assert_eq!(question.options[0].image.as_ref().unwrap().media_type, "image/webp");
}

#[test]
fn an_item_with_almost_nothing_has_its_defaults() {
    let item = InboxItem::parse(&json!({"id": "i", "from": null, "held": null, "proposal": null, "run": null, "handoff": null, "needs": null, "questions": null, "replies": null})).unwrap();
    assert_eq!((item.kind.as_str(), item.state.as_str(), item.urgency.as_str()), ("message", "open", "normal"));
    assert_eq!(item.from_name(), None);
    assert!(!item.seen());
    assert!(item.needs.is_none() && item.held.is_none() && item.proposal.is_none() && item.run.is_none() && item.handoff.is_none());
    assert!(item.questions.is_empty() && item.replies.is_empty());
    assert_eq!(item.reply_text(), None);
    let named = |from: Value| InboxItem::parse(&json!({"id": "i", "from": from})).unwrap().from_name();
    assert_eq!(named(json!({"number": 5})).as_deref(), Some("#5"));
    assert_eq!(named(json!({"title": "Task"})).as_deref(), Some("Task"));
    assert_eq!(named(json!({"id": "x", "title": ""})), None);
    let offered = InboxItem::parse(&json!({"id": "i", "proposal": {"prompt": "p"}, "run": {"state": "sent"}})).unwrap();
    assert_eq!(offered.proposal.unwrap().label, "Send");
    assert!(offered.run.as_ref().unwrap().in_flight());
    assert_eq!(offered.run.unwrap().kind, "send");
    assert!(InboxItem::parse(&json!({"kind": "message"})).is_none());
}

#[test]
fn a_page_of_closed_items_has_a_cursor() {
    let page = InboxPage::parse(&json!({"items": [{"id": "a"}, {"no": "id"}], "next": "12:a"}));
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.next.as_deref(), Some("12:a"));
    assert_eq!(InboxPage::parse(&json!({"items": [], "next": null})).next, None);
}

#[test]
fn a_permission_has_its_options_and_questions() {
    let permission = Permission::parse(&json!({
        "id": "p", "sessionId": "s", "tool": "Bash", "summary": "rm", "input": {"command": "rm"}, "state": "pending", "createdAt": 3,
        "options": [{"id": "1", "label": "Yes", "kind": "allowOnce"}, {"id": "2", "label": "No kind"}],
        "questions": [{"id": "q", "question": "Why?", "options": []}],
    })).unwrap();
    assert_eq!((permission.session.as_str(), permission.tool.as_str(), permission.summary.as_str()), ("s", "Bash", "rm"));
    assert_eq!(permission.input["command"], "rm");
    assert_eq!(permission.options, vec![PermissionOption { id: "1".into(), label: "Yes".into(), kind: "allowOnce".into() }]);
    assert_eq!(permission.questions.len(), 1);
    assert!(permission.questions[0].takes_text());
    assert_eq!(permission.created_at, 3);
    let plain = Permission::parse(&json!({"id": "p", "options": []})).unwrap();
    assert_eq!(plain.state, "pending");
    assert!(plain.options.is_empty());
}

#[test]
fn a_todo_has_its_links_and_proposal() {
    let todo = TodoItem::parse(&json!({
        "id": "t", "number": 12, "ref": "A12", "kind": "commitment", "title": "Do", "details": "More", "project": "p", "priority": "high", "status": "open",
        "origin": "o", "rationale": "r", "waitingOn": "w", "requestedBy": "u", "handoff": {"state": "delivered"}, "dueAt": 9, "owner": "me", "nextStep": "n",
        "tasks": ["x"], "blockedBy": ["y"], "taskInfo": [{"id": "x", "number": 1}], "evidence": [{"a": 1}], "history": [{"b": 2}], "duplicateOf": "z", "createdBy": "c",
        "createdAt": 1, "updatedAt": 2,
        "proposal": {"sendPrompt": "s", "startPrompt": "b", "tasks": [{"id": "x"}], "start": {"machineId": "m", "harness": "pi", "cwd": "/"}, "blockedBy": ["A1"], "lastRun": {"state": "sent"}},
    })).unwrap();
    assert_eq!((todo.number, todo.reference.as_str(), todo.title.as_str(), todo.details.as_str()), (12, "A12", "Do", "More"));
    assert_eq!((todo.kind.as_str(), todo.project.as_str(), todo.priority.as_str(), todo.status.as_str()), ("commitment", "p", "high", "open"));
    assert_eq!((todo.origin.as_str(), todo.rationale.as_str(), todo.waiting_on.as_str(), todo.requested_by.as_str()), ("o", "r", "w", "u"));
    assert_eq!(todo.handoff.as_ref().unwrap().state.as_deref(), Some("delivered"));
    assert_eq!((todo.due_at, todo.owner.as_str(), todo.next_step.as_str()), (Some(9), "me", "n"));
    assert_eq!((todo.tasks.as_slice(), todo.blocked_by.as_slice()), (&["x".to_string()][..], &["y".to_string()][..]));
    assert_eq!(todo.task_info[0].number, Some(1));
    assert_eq!((todo.evidence.len(), todo.history.len(), todo.duplicate_of.as_deref(), todo.created_by.as_str()), (1, 1, Some("z"), "c"));
    assert_eq!((todo.created_at, todo.updated_at), (1, 2));
    let proposal = todo.proposal.as_ref().unwrap();
    assert_eq!((proposal.send_prompt.as_str(), proposal.start_prompt.as_str()), ("s", "b"));
    assert_eq!(proposal.tasks[0].id, "x");
    assert_eq!(proposal.start.as_ref().unwrap().harness, "pi");
    assert_eq!(proposal.blocked_by, ["A1"]);
    assert!(proposal.last_run.as_ref().unwrap().in_flight());
    assert!(todo.is_open());
    for status in ["done", "dropped", "duplicate"] {
        assert!(!TodoItem::parse(&json!({"id": "t", "status": status})).unwrap().is_open());
    }
    let list = TodoList::parse(&json!({"actions": [{"id": "a"}, {"title": "no id"}], "projects": ["p"]}));
    assert_eq!((list.todos.len(), list.projects.as_slice()), (1, &["p".to_string()][..]));
}

#[test]
fn webb_says_how_it_is() {
    let status = WebbStatus::parse(&json!({
        "configured": true, "machine": "m", "online": true, "session": "s", "calls": true, "unread": {"session": "s", "count": 2, "upTo": 7},
        "scouts": [{"id": "s1", "name": "night", "title": "Night", "machineName": "m", "machineDisplayName": "Mine", "state": "idle", "live": true,
                    "lastActivityAt": 5, "paused": true, "everyMinutes": 30, "nextRunAt": 9}, {"name": "no id"}],
    }));
    assert!(status.configured && status.online && status.calls);
    assert_eq!((status.machine.as_deref(), status.session.as_deref()), (Some("m"), Some("s")));
    assert_eq!(status.unread, Some(WebbUnread { session: "s".into(), count: 2, up_to: 7 }));
    assert_eq!(status.scouts.len(), 1);
    let scout = &status.scouts[0];
    assert_eq!((scout.name.as_str(), scout.title.as_deref(), scout.machine_name.as_deref(), scout.machine_display_name.as_deref()), ("night", Some("Night"), Some("m"), Some("Mine")));
    assert!(scout.live && scout.paused);
    assert_eq!((scout.state.as_str(), scout.last_activity_at, scout.every_minutes, scout.next_run_at), ("idle", Some(5), Some(30), Some(9)));
    let empty = WebbStatus::parse(&json!({"configured": false, "machine": null, "online": false, "session": null, "scouts": [], "calls": false, "unread": null}));
    assert_eq!((empty.session, empty.unread), (None, None));
}

#[test]
fn an_unread_count_that_makes_no_sense_is_none() {
    assert_eq!(WebbUnread::parse(&Value::Null), None);
    assert_eq!(WebbUnread::parse(&json!({"session": "", "count": 1, "upTo": 1})), None);
    assert_eq!(WebbUnread::parse(&json!({"session": "s", "count": -1, "upTo": 1})), None);
    assert_eq!(WebbUnread::parse(&json!({"session": "s", "count": 1, "upTo": -2})), None);
    assert!(WebbUnread::parse(&json!({"session": "s", "count": 0, "upTo": -1})).is_some());
}

#[test]
fn notes_may_come_without_their_text() {
    let note = Note::parse(&json!({"path": "a.md", "version": 2, "updatedAt": 3, "updatedBy": "webb", "length": 4})).unwrap();
    assert_eq!((note.path.as_str(), note.version, note.updated_at, note.updated_by.as_str()), ("a.md", 2, 3, "webb"));
    assert_eq!(note.content, None);
    assert_eq!(Note::parse(&json!({"path": "a.md", "content": "words"})).unwrap().content.as_deref(), Some("words"));
    assert!(Note::parse(&json!({"version": 1})).is_none());
}

#[test]
fn the_display_setting_hides_what_it_says() {
    let display = WebbDisplay::parse(&json!({"internal": true, "categories": {"tools": false, "thinking": true}}));
    assert!(!display.shows("tools") && display.shows("thinking") && display.shows("events"));
    let off = WebbDisplay::parse(&json!({"internal": false, "categories": {"tools": true}}));
    assert!(!off.shows("tools") && !off.shows("events"));
    assert_eq!(off.hidden, Vec::<String>::new(), "its own choices are kept");
    assert!(WebbDisplay::parse(&json!({})).shows("reports"));
    assert_eq!(WEBB_CATEGORIES.len(), 6);
}

#[test]
fn shared_files_list_with_a_flag_for_more() {
    let list = SharedFileList::parse(&json!({"more": true, "files": [
        {"id": "f", "name": "a.png", "mediaType": "image/png", "kind": "image", "bytes": 12, "sha256": "ab", "uploader": "u", "machine": "m", "sessionId": "s", "taskNumber": 3, "note": "n", "createdAt": 9},
        {"name": "no id"}]}));
    assert!(list.more);
    assert_eq!(list.files.len(), 1);
    let file = &list.files[0];
    assert_eq!((file.id.as_str(), file.name.as_str(), file.media_type.as_str(), file.kind.as_str()), ("f", "a.png", "image/png", "image"));
    assert_eq!((file.bytes, file.sha256.as_str(), file.uploader.as_str(), file.created_at), (12, "ab", "u", 9));
    assert_eq!((file.machine.as_deref(), file.session_id.as_deref(), file.task_number, file.note.as_deref()), (Some("m"), Some("s"), Some(3), Some("n")));
    assert_eq!(BlobUpload::parse(&json!({"blob": "b", "mediaType": "image/png"})).unwrap().blob, "b");
}

#[test]
fn settings_read_what_each_page_shows() {
    let notify = NotifySettings::parse(&json!({"quietStart": "22:00", "quietEnd": null, "timezone": "Europe/Oslo", "delaySeconds": 30, "preview": "full"}));
    assert_eq!((notify.quiet_start.as_deref(), notify.quiet_end.as_deref(), notify.timezone.as_str(), notify.delay_seconds, notify.preview.as_str()), (Some("22:00"), None, "Europe/Oslo", 30, "full"));
    assert_eq!(NotifySettings::parse(&json!({})).preview, "task");

    let calls = CallSettings::parse(&json!({"answerer": "fast", "model": "m", "effort": "low", "fastMode": true, "calls": true, "unavailable": "u", "efforts": ["low"], "lastError": {"at": 4, "message": "bad"}}));
    assert_eq!((calls.answerer.as_str(), calls.model.as_str(), calls.effort.as_str()), ("fast", "m", "low"));
    assert!(calls.fast_mode && calls.calls);
    assert_eq!((calls.unavailable.as_deref(), calls.efforts.len()), (Some("u"), 1));
    assert_eq!(calls.last_error, Some((4, "bad".to_string())));

    let keys = AuthKeys::parse(&json!({"ownerId": "o", "storageAvailable": true, "codex": {"configured": true, "expiresAt": 5, "fallbackAvailable": true}, "claude": {"configured": false}})).unwrap();
    assert_eq!((keys.owner_id.as_str(), keys.storage_available), ("o", true));
    assert_eq!(keys.codex, AuthKey { configured: true, expires_at: Some(5), fallback_available: true });
    assert!(!keys.claude.configured);
    assert_eq!(keys.github, None);
    assert!(AuthKeys::parse(&json!({"ownerId": "", "codex": {}, "claude": {}})).is_none());
    assert!(AuthKeys::parse(&json!({"ownerId": "o", "claude": {}})).is_none());

    let devices = DeviceList::parse(&json!({"sending": true, "devices": [{"id": "d", "name": "Phone", "platform": "ios", "apnsEnv": "prod", "alerts": true, "calls": true, "createdAt": 1, "lastSeenAt": 2, "failures": 3, "live": true, "permission": "ok", "appVersion": "9"}]}));
    assert!(devices.sending);
    let device = &devices.devices[0];
    assert_eq!((device.id.as_str(), device.name.as_str(), device.platform.as_str(), device.last_seen_at, device.failures), ("d", "Phone", "ios", Some(2), 3));
    assert!(device.alerts && device.calls && device.live);
    assert_eq!((device.permission.as_deref(), device.app_version.as_deref()), (Some("ok"), Some("9")));

    let mcp = McpInfo::parse(&json!({"mcpUrl": "u", "public": true, "instructions": "i", "grants": [{"id": "g", "name": "n", "scope": "read control", "kind": "token", "createdAt": 1, "lastUsedAt": null}]}));
    assert_eq!((mcp.url.as_str(), mcp.public, mcp.instructions.as_str()), ("u", true, "i"));
    assert_eq!((mcp.grants[0].scope.as_str(), mcp.grants[0].kind.as_str(), mcp.grants[0].last_used_at), ("read control", "token", None));

    assert_eq!(PresenceTiming::parse(&json!({"heartbeat": 5, "ttl": 9})), PresenceTiming { heartbeat: 5, ttl: 9 });
    assert_eq!(PresenceTiming::parse(&json!({})), PresenceTiming { heartbeat: 30, ttl: 75 });
}

#[test]
fn machine_requests_and_folders() {
    let request = MachineRequest::parse(&json!({"code": "c", "name": "n", "os": "linux", "arch": "x86", "state": "pending", "createdAt": 1, "expiresAt": 2, "replaces": true})).unwrap();
    assert_eq!((request.code.as_str(), request.name.as_str(), request.os.as_deref(), request.arch.as_deref(), request.state.as_str()), ("c", "n", Some("linux"), Some("x86"), "pending"));
    assert_eq!((request.created_at, request.expires_at, request.replaces), (1, 2, true));
    let dirs = TaskDirs::parse(&json!({"path": "/w", "dirs": ["a", "b"]}));
    assert_eq!((dirs.path.as_str(), dirs.dirs.len()), ("/w", 2));
    assert_eq!(folders(&json!({"folders": ["/a", {"path": "/b"}, 3]})), ["/a", "/b"]);
}

#[test]
fn streams_commands_search_and_the_board() {
    let delta = Delta::parse(&json!({"session": "s", "stream": "x", "turnId": "t", "kind": "text", "text": "hi", "off": 4})).unwrap();
    assert_eq!((delta.session.as_str(), delta.stream.as_str(), delta.turn_id.as_deref(), delta.kind.as_str(), delta.text.as_str(), delta.off), ("s", "x", Some("t"), "text", "hi", Some(4)));
    assert_eq!(Delta::parse(&json!({"stream": "x", "kind": "output", "text": "o"})).unwrap().off, None);
    assert!(Delta::parse(&json!({"kind": "text"})).is_none());

    let command = Command::parse(&json!({"id": "c", "sessionId": "s", "machineId": "m", "kind": "send", "state": "applied", "error": "e", "clientMessageId": "k", "payload": {"a": 1}, "result": "r", "resultItemId": "i", "sender": "webb3", "createdAt": 5})).unwrap();
    assert_eq!((command.id.as_str(), command.session_id.as_deref(), command.machine_id.as_deref(), command.kind.as_str(), command.state.as_str()), ("c", Some("s"), Some("m"), "send", "applied"));
    assert_eq!((command.error.as_deref(), command.client_message_id.as_deref(), command.result.as_deref(), command.result_item_id.as_deref(), command.sender.as_deref(), command.created_at), (Some("e"), Some("k"), Some("r"), Some("i"), Some("webb3"), Some(5)));
    assert_eq!(command.payload["a"], 1);
    assert_eq!(command.claude_auth(), None);
    let held = |result: &str| Command::parse(&json!({"id": "c", "kind": "startSession", "state": "held", "result": result})).unwrap().claude_auth();
    assert_eq!(held(r#"{"claudeAuth":{"reason":"signIn","account":"a"}}"#), Some(ClaudeAuth { reason: "signIn".into(), account: Some("a".into()) }));
    assert_eq!(held(r#"{"claudeAuth":{"reason":"something"}}"#), None);
    assert_eq!(held("not json"), None);
    assert_eq!(commands(&json!({"commands": [{"id": "a"}, {"no": "id"}]})).len(), 1);

    let hit = SearchHit::parse(&json!({"sessionId": "s", "itemId": "i", "snippet": "a \u{1}b\u{2} c", "title": "T", "harness": "pi", "lastActivityAt": 1, "kind": "agentMessage", "ord": 2})).unwrap();
    assert_eq!((hit.session_id.as_str(), hit.item_id.as_str(), hit.plain_snippet().as_str()), ("s", "i", "a b c"));
    assert_eq!((hit.title.as_deref(), hit.harness.as_deref(), hit.last_activity_at, hit.kind.as_deref(), hit.ord), (Some("T"), Some("pi"), Some(1), Some("agentMessage"), Some(2)));

    let thread = posts(&json!({"posts": [{"id": "p", "threadId": "t", "replyTo": "r", "subject": "S", "body": "B", "createdAt": 3,
        "from": {"kind": "user", "name": "You"}, "to": [{"kind": "task", "id": "x", "name": "#1"}], "attachments": [{"blob": "b", "name": "n", "mediaType": "m", "size": 4}]}]}));
    assert_eq!((thread[0].id.as_str(), thread[0].thread_id.as_str(), thread[0].reply_to.as_deref(), thread[0].subject.as_str(), thread[0].body.as_str()), ("p", "t", Some("r"), "S", "B"));
    assert_eq!((thread[0].from.name.as_str(), thread[0].to[0].id.as_deref(), thread[0].attachments[0].size, thread[0].created_at), ("You", Some("x"), 4, 3));
}

#[test]
fn an_items_page_says_when_it_is_incomplete() {
    let page = Page::parse(&json!({"epoch": 1, "headSeq": 2, "hasMore": true, "items": [], "projecting": true, "presentationHidden": true, "item": {"found": false}}));
    assert!(page.has_more && page.projecting && page.presentation_hidden);
    assert_eq!(page.found, Some(false));
    let plain = Page::parse(&json!({"epoch": 1, "headSeq": 2, "items": []}));
    assert!(!plain.projecting && !plain.presentation_hidden);
    assert_eq!(plain.found, None);
}

#[test]
fn every_kind_of_item_reads_with_its_status_and_times() {
    use oscar_webb3::api::{Item, ItemBody};
    let thought = Item::parse(&json!({"id": "r", "ord": 1, "seq": 2, "kind": "reasoning", "status": "completed", "streamId": "s", "createdAt": 5, "completedAt": 6, "summary": ["One", "Two"]})).unwrap();
    assert_eq!(thought.body, ItemBody::Reasoning { text: "One\n\nTwo".into() });
    assert_eq!((thought.status.as_str(), thought.stream_id.as_deref(), thought.created_at, thought.completed_at), ("completed", Some("s"), Some(5), Some(6)));
    let written = Item::parse(&json!({"id": "r", "kind": "reasoning", "text": "Own words", "summary": ["Not this"]})).unwrap();
    assert_eq!(written.body, ItemBody::Reasoning { text: "Own words".into() });
    let plan = Item::parse(&json!({"id": "p", "kind": "plan", "entries": [{"text": "Do", "status": "pending"}]})).unwrap();
    assert_eq!(plan.body, ItemBody::Plan { entries: vec![("Do".into(), "pending".into())] });
    assert_eq!(Item::parse(&json!({"id": "c", "kind": "compaction"})).unwrap().body, ItemBody::Compaction);
    assert_eq!(Item::parse(&json!({"id": "n", "kind": "notice", "level": "error", "text": "t", "code": "x"})).unwrap().body, ItemBody::Notice { text: "t".into(), code: "x".into(), level: "error".into() });
    assert!(Item::parse(&json!({"id": "x", "kind": "fromTheFuture"})).is_none());
}

#[test]
fn a_tool_keeps_what_its_card_reads() {
    use oscar_webb3::api::{Item, ItemBody};
    let item = Item::parse(&json!({"id": "t", "kind": "toolCall", "status": "failed", "peerTask": {"id": "x", "number": 4, "title": "Four"},
        "call": {"callId": "c", "tool": {"kind": "mcp", "name": "mcp__plugin_webb3_webb3__spawn_agent", "server": "plugin_webb3_webb3"}, "title": "t",
                 "input": {"prompt": "p"}, "data": {"status": "held"}, "error": "no", "output": {"parts": [{"type": "text", "text": "one"}, {"type": "text", "text": "two"}]}}})).unwrap();
    let ItemBody::Tool(call) = item.body else { panic!("a tool") };
    assert_eq!(call.webb3_tool(), Some("spawn_agent"));
    assert_eq!(call.call_id, "c");
    assert_eq!(call.given, json!({"prompt": "p"}));
    assert_eq!(call.data, json!({"status": "held"}));
    assert_eq!(call.error.as_deref(), Some("no"));
    assert_eq!(call.output_text(), "one\ntwo");
    assert_eq!(call.peer_task.unwrap().number, Some(4));
}

#[test]
fn what_a_message_says_is_kept_apart_from_how_it_shows() {
    use oscar_webb3::api::{Item, ItemBody};
    let item = Item::parse(&json!({"id": "u", "kind": "userMessage", "clientMessageId": "cm", "mergedClientMessageIds": ["a", "b"], "peer": {"name": "Pat"}, "peerTask": {"id": "x"},
        "content": [{"type": "text", "text": " one "}, {"type": "text", "text": "two "}, {"type": "image", "blob": "b1", "mediaType": "image/png"}, {"type": "image", "blob": "b2", "mediaType": "image/gif", "originalSize": [1, 2]}]})).unwrap();
    let ItemBody::User(message) = item.body else { panic!("a message") };
    assert_eq!(message.client_id.as_deref(), Some("cm"));
    assert_eq!(message.merged_ids, ["a", "b"]);
    assert_eq!(message.peer_name.as_deref(), Some("Pat"));
    assert_eq!(message.said.text, "one \ntwo");
    assert_eq!(message.said.blobs, ["b1"]);
    assert_eq!(message.said.copies, 1);
}
