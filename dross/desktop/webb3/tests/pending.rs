//! Sends on their way, with the web client's own cases (web/test/pending.test.mjs).
use oscar_webb3::{
    api::{Command, Item, Session},
    pending::{SendStatus, from_agent, send_row, shown_messages, shown_waiting, stop_pending, waiting_sends},
};
use serde_json::{Value, json};

fn send(id: &str, at: i64, content: Value, fields: Value) -> Value {
    let mut value = json!({"id": id, "kind": "send", "state": "accepted", "clientMessageId": format!("c-{id}"), "payload": {"content": content}, "createdAt": at});
    for (key, field) in fields.as_object().unwrap() {
        value[key] = field.clone();
    }
    value
}
fn text(words: &str) -> Value {
    json!({"type": "text", "text": words})
}
fn image(blob: &str) -> Value {
    json!({"type": "image", "mediaType": "image/png", "blob": blob})
}
fn shrunk(blob: &str) -> Value {
    json!({"type": "image", "mediaType": "image/png", "blob": blob, "originalSize": [2010, 1088]})
}
fn shown(id: &str, at: i64, content: Value, fields: Value) -> Value {
    let mut value = json!({"id": id, "ord": 1, "seq": 1, "kind": "userMessage", "origin": "human", "createdAt": at, "content": content});
    for (key, field) in fields.as_object().unwrap() {
        value[key] = field.clone();
    }
    value
}
/// The ids of the sends still waiting.
fn waiting(sends: Vec<Value>, thread: Vec<Value>) -> Vec<String> {
    let commands: Vec<Command> = sends.iter().filter_map(Command::parse).collect();
    let items: Vec<Item> = thread.iter().filter_map(Item::parse).collect();
    let messages = shown_messages(items.iter(), &commands, None);
    waiting_sends(&commands, &messages).into_iter().map(|c| c.id.clone()).collect()
}
fn on_show(sends: Vec<Value>, thread: Vec<Value>) -> Vec<String> {
    let commands: Vec<Command> = sends.iter().filter_map(Command::parse).collect();
    let items: Vec<Item> = thread.iter().filter_map(Item::parse).collect();
    let messages = shown_messages(items.iter(), &commands, None);
    shown_waiting(waiting_sends(&commands, &messages)).into_iter().map(|c| c.id.clone()).collect()
}

#[test]
fn a_screenshot_pi_shrank_is_its_sends_copy() {
    let sends = || vec![send("a", 1000, json!([image("631b"), text("let's not show this")]), json!({}))];
    let thread = vec![shown("8f9d", 3900, json!([text("let's not show this"), shrunk("1539")]), json!({}))];
    assert!(waiting(sends(), thread).is_empty());
    assert_eq!(waiting(sends(), vec![]), ["a"]);
    assert_eq!(waiting(sends(), vec![shown("x", 3900, json!([text("let's not show this"), image("ffff")]), json!({}))]), ["a"]);
}

#[test]
fn the_same_words_sent_twice_are_two_sends_until_each_has_its_message() {
    let sends = || vec![send("one", 200_000, json!([text("yes")]), json!({})), send("two", 201_000, json!([text("yes")]), json!({}))];
    let t1 = shown("t1", 200_100, json!([text("yes")]), json!({}));
    assert_eq!(waiting(sends(), vec![t1.clone()]), ["two"]);
    assert!(waiting(sends(), vec![t1, shown("t2", 201_100, json!([text("yes")]), json!({}))]).is_empty());
    // A "yes" from minutes before either send is neither.
    assert_eq!(waiting(sends(), vec![shown("old", 1, json!([text("yes")]), json!({}))]), ["one", "two"]);
}

#[test]
fn a_message_carrying_a_sends_id_is_that_sends_and_a_message_another_send_claimed_is_not_reused() {
    let sends = vec![
        send("one", 1000, json!([text("same")]), json!({})),
        send("two", 2000, json!([text("same")]), json!({})),
        send("done", 500, json!([text("same")]), json!({"state": "applied", "resultItemId": "t0"})),
    ];
    let thread = vec![shown("t0", 600, json!([text("same")]), json!({})), shown("t2", 2100, json!([text("same")]), json!({"clientMessageId": "c-two"}))];
    assert_eq!(waiting(sends, thread), ["one"]);
}

#[test]
fn failed_and_expired_sends_stay_to_retry_and_applied_ones_are_gone() {
    let sends = vec![
        send("f", 1000, json!([text("x")]), json!({"state": "failed"})),
        send("e", 1100, json!([text("y")]), json!({"state": "expired"})),
        send("ok", 1200, json!([text("z")]), json!({"state": "applied"})),
    ];
    assert_eq!(waiting(sends, vec![]), ["f", "e"]);
}

#[test]
fn a_send_claude_joined_into_another_ones_message_is_delivered() {
    let sends = vec![
        send("user", 200_000, json!([text("I already did the certificate thing")]), json!({})),
        send("peer", 201_000, json!([text("<webb3-message task=\"1385\">Build 9.</webb3-message>")]), json!({})),
        send("again", 202_000, json!([text("I already did the certificate thing")]), json!({})),
    ];
    let thread = vec![shown(
        "10d4",
        260_000,
        json!([text("I already did the certificate thing\n"), text("<webb3-message task=\"1385\">Build 9.</webb3-message>")]),
        json!({"clientMessageId": "c-peer", "mergedClientMessageIds": ["c-user"]}),
    )];
    assert_eq!(waiting(sends, thread), ["again"]);
}

#[test]
fn another_agents_send_waits_unseen_unless_it_failed() {
    let mut sends = vec![
        send("mine", 1, json!([text("mine")]), json!({})),
        send("answer", 2, json!([text("<webb3-user-answer>yes</webb3-user-answer>")]), json!({"composed": true})),
        send("event", 3, json!([text("<webb3-user-completed>done</webb3-user-completed>")]), json!({"sender": "webb3", "composed": true})),
        send("vm", 4, json!([text("start")]), json!({"sender": "vm"})),
    ];
    for (at, state) in ["queued", "sent", "accepted"].iter().enumerate() {
        sends.push(send(&format!("peer-{state}"), 5 + at as i64, json!([text(&format!("peer {state}"))]), json!({"sender": "claude:t12", "composed": true, "state": state})));
    }
    sends.push(send("report", 9, json!([text("report")]), json!({"sender": "notice:pi:t13", "composed": true, "state": "queued"})));
    sends.push(send("peer-failed", 10, json!([text("lost")]), json!({"sender": "codex:t14", "composed": true, "state": "failed"})));
    sends.push(send("report-expired", 11, json!([text("late")]), json!({"sender": "notice:pi:t13", "composed": true, "state": "expired"})));
    assert_eq!(on_show(sends, vec![]), ["mine", "answer", "event", "vm", "peer-failed", "report-expired"]);
    // Only the sender decides, never the text.
    let says = Command::parse(&send("x", 1, json!([text("<webb3-message task=\"1\">hi</webb3-message>")]), json!({}))).unwrap();
    assert!(!from_agent(&says));
    let says = Command::parse(&send("x", 1, json!([]), json!({"sender": "notice:pi:t13"}))).unwrap();
    assert!(from_agent(&says));
}

#[test]
fn a_delivered_agent_message_stays_its_own_sends_copy() {
    let sends = vec![send("peer", 1000, json!([text("ok")]), json!({"sender": "claude:t12", "composed": true})), send("mine", 1001, json!([text("ok")]), json!({}))];
    assert_eq!(on_show(sends, vec![shown("u1", 1500, json!([text("ok")]), json!({}))]), ["mine"]);
}

#[test]
fn an_identified_attempt_outside_the_command_window_cannot_consume_an_unrelated_same_text_failure() {
    let failed = send("mine", 1000, json!([text("same words")]), json!({"state": "failed"}));
    let delivered = shown("history", 1100, json!([text("same words")]), json!({"clientMessageId": "other-send"}));
    assert_eq!(waiting(vec![failed], vec![delivered]), ["mine"]);
}

#[test]
fn a_held_agent_send_stays_visible_even_beside_identical_historical_text() {
    let held = send("held", 100, json!([text("Preserve the handoff")]), json!({"state": "held", "sender": "claude:t12", "composed": true}));
    let old = shown("old", 100, json!([text("Preserve the handoff")]), json!({}));
    assert_eq!(on_show(vec![held], vec![old]), ["held"]);
}

fn running(activity: &str, harness: &str) -> Session {
    Session::parse(&json!({"id": "a", "state": "running", "activity": activity, "harness": harness, "control": {"can": {"unsend": true, "sendNow": true}}})).unwrap()
}
fn row(send: &Value, others: Vec<Value>, session: &Session, error: Option<&str>) -> oscar_webb3::pending::SendRow {
    let mut commands: Vec<Command> = others.iter().filter_map(Command::parse).collect();
    let this = Command::parse(send).unwrap();
    commands.push(this.clone());
    send_row(&this, &commands, session, error)
}
fn accepted() -> Value {
    send("a", 1, json!([text("x")]), json!({"clientMessageId": "cm"}))
}

#[test]
fn a_waiting_send_can_be_sent_now_and_unsent() {
    let row = row(&accepted(), vec![], &running("thinking", "claude"), None);
    assert_eq!(row.status, SendStatus::QueuedForStep);
    assert!(row.send_now && row.unsend && !row.dismiss && !row.cancel_delivery);
}

#[test]
fn send_now_on_its_way_is_not_offered_again_and_one_that_failed_is() {
    let now = |state: &str| json!({"id": "k", "kind": "interrupt", "state": state, "clientMessageId": "n", "payload": {"sendNow": "cm"}, "error": "busy", "createdAt": 2});
    let sending = row(&accepted(), vec![now("sent")], &running("thinking", "claude"), None);
    assert_eq!(sending.status, SendStatus::Sending);
    assert!(!sending.send_now);
    let failed = row(&accepted(), vec![now("failed")], &running("thinking", "claude"), None);
    assert_eq!(failed.status, SendStatus::SendNowFailed(Some("busy".into())));
    assert!(failed.send_now);
}

#[test]
fn an_unsend_on_its_way_says_so_and_offers_nothing_more() {
    let un = |state: &str| json!({"id": "k", "kind": "unsend", "state": state, "clientMessageId": "n", "payload": {"messageId": "cm"}, "error": "no", "createdAt": 2});
    let unsending = row(&accepted(), vec![un("sent")], &running("thinking", "claude"), None);
    assert_eq!(unsending.status, SendStatus::Unsending);
    assert!(!unsending.send_now && !unsending.unsend);
    let failed = row(&accepted(), vec![un("failed")], &running("thinking", "claude"), None);
    assert_eq!(failed.status, SendStatus::CouldntUnsend(Some("no".into())));
    let refused = row(&accepted(), vec![], &running("thinking", "claude"), Some("nope"));
    assert_eq!(refused.status, SendStatus::CouldntUnsend(Some("nope".into())));
}

#[test]
fn a_send_says_what_it_is_waiting_for_by_harness_and_activity() {
    assert_eq!(row(&accepted(), vec![], &running("compacting", "claude"), None).status, SendStatus::QueuedForCompaction);
    assert_eq!(row(&accepted(), vec![], &running("thinking", "codex"), None).status, SendStatus::WaitingForCodex);
    let queued = send("a", 1, json!([text("x")]), json!({"clientMessageId": "cm", "payload": {"content": [text("x")], "delivery": "queue"}}));
    assert_eq!(row(&queued, vec![], &running("thinking", "codex"), None).status, SendStatus::QueuedForStep);
}

#[test]
fn a_send_to_a_task_not_running_is_just_sending_and_can_be_taken_back_only_when_queued() {
    let idle = Session::parse(&json!({"id": "a", "state": "idle", "control": {"can": {"unsend": true, "sendNow": true}}})).unwrap();
    let on_its_way = row(&accepted(), vec![], &idle, None);
    assert_eq!(on_its_way.status, SendStatus::Sending);
    assert!(!on_its_way.send_now && !on_its_way.unsend);
    let queued = send("a", 1, json!([text("x")]), json!({"clientMessageId": "cm", "state": "queued"}));
    assert!(row(&queued, vec![], &idle, None).unsend);
}

#[test]
fn a_failed_send_can_be_dismissed_and_a_held_one_cancelled() {
    let session = running("thinking", "claude");
    let failed = send("a", 1, json!([text("x")]), json!({"clientMessageId": "cm", "state": "failed", "error": "gone"}));
    let failed = row(&failed, vec![], &session, None);
    assert_eq!(failed.status, SendStatus::NotDelivered(Some("gone".into())));
    assert!(failed.dismiss && !failed.cancel_delivery && !failed.unsend);
    let held = send("a", 1, json!([text("x")]), json!({"clientMessageId": "cm", "state": "held"}));
    let held = row(&held, vec![], &session, None);
    assert_eq!(held.status, SendStatus::NotDelivered(None));
    assert!(held.cancel_delivery && !held.dismiss);
}

#[test]
fn a_stop_is_pending_until_acknowledged_or_superseded() {
    let stop = |state: &str| Command::parse(&json!({"id": "k", "kind": "interrupt", "state": state, "createdAt": 5, "payload": {}})).unwrap();
    let session = running("thinking", "claude");
    assert!(stop_pending(&session, &[], &stop("queued")));
    assert!(stop_pending(&session, &[], &stop("sent")));
    assert!(!stop_pending(&session, &[], &stop("accepted")), "an acknowledgment is final");
    let idle = Session::parse(&json!({"id": "a", "state": "idle"})).unwrap();
    assert!(!stop_pending(&idle, &[], &stop("sent")));
    let later = Command::parse(&json!({"id": "s", "kind": "send", "state": "applied", "createdAt": 9, "payload": {}})).unwrap();
    assert!(!stop_pending(&session, &[later], &stop("sent")));
}

#[test]
fn a_command_notice_counts_as_a_message() {
    let sends = vec![send("c", 1000, json!([text("/compact now")]), json!({}))];
    let notice = json!({"id": "n", "ord": 1, "seq": 1, "kind": "notice", "code": "command", "level": "info", "createdAt": 1100,
                        "text": "<command-name>compact</command-name><command-args>now</command-args>"});
    assert!(waiting(sends, vec![notice]).is_empty());
}
