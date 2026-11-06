//! A conversation as it happens, driven through what the window reports. PARITY.md sections 2.3 to 2.5. One test to a rule.
mod harness;
use harness::*;
use oscar_ui::{Event, Key, Mods, Role};
use oscar_webb3::{Request, News, api::{Page, Permission, Session}, endpoints::{Answer, Api}, route::Route, transcript::full_date};
use serde_json::json;

fn next(ui: &mut oscar_ui::Ui<oscar_ui::Headless>, app: &mut oscar_webb3::App) -> Vec<Request> {
    // A frame passes: what was written since the last one goes on screen.
    wait(ui, app, 40)
}

#[test]
fn text_shows_as_it_is_written_once_a_frame() {
    let (mut ui, mut app) = working(vec![agent("i1", 1, "Before")]);
    app.news(&mut ui, delta("s1", "text", "Hello", Some(0)));
    pump(&mut ui, &mut app);
    assert!(!says(&mut ui, "Hello"), "not before the frame");
    app.news(&mut ui, delta("s1", "text", " there", Some(5)));
    next(&mut ui, &mut app);
    assert!(shows(&mut ui, "Hello there"));
    assert!(shows(&mut ui, "Before"));
}

#[test]
fn a_repeat_changes_nothing_and_an_overlap_adds_only_what_is_new() {
    let (mut ui, mut app) = working(vec![]);
    app.news(&mut ui, delta("s1", "text", "Hello", Some(0)));
    app.news(&mut ui, delta("s1", "text", "Hello", Some(0)));
    app.news(&mut ui, delta("s1", "text", "lo there", Some(3)));
    next(&mut ui, &mut app);
    assert!(shows(&mut ui, "Hello there"));
}

#[test]
fn offsets_count_utf16_units() {
    let (mut ui, mut app) = working(vec![]);
    // An emoji is two units, and an accented letter one.
    app.news(&mut ui, delta("s1", "text", "😀é", Some(0)));
    app.news(&mut ui, delta("s1", "text", "é and more", Some(2)));
    next(&mut ui, &mut app);
    assert!(shows(&mut ui, "😀é and more"));
}

#[test]
fn text_after_a_gap_is_dropped_and_a_stream_without_its_start_does_not_show() {
    let (mut ui, mut app) = working(vec![]);
    app.news(&mut ui, delta("s1", "text", "Hello", Some(0)));
    app.news(&mut ui, delta("s1", "text", "later", Some(20)));
    app.news(&mut ui, delta("s2", "text", "middle", Some(40)));
    next(&mut ui, &mut app);
    assert!(shows(&mut ui, "Hello"));
    assert!(!says(&mut ui, "later"));
    assert!(!says(&mut ui, "middle"));
}

#[test]
fn a_stream_goes_when_its_item_arrives_and_a_late_word_does_not_bring_it_back() {
    let (mut ui, mut app) = working(vec![]);
    app.news(&mut ui, delta("s1", "text", "Partly", Some(0)));
    next(&mut ui, &mut app);
    let done = item(json!({"id": "i9", "ord": 9, "seq": 9, "kind": "agentMessage", "status": "completed", "streamId": "s1", "content": [{"type": "text", "text": "Partly done"}]}));
    app.news(&mut ui, News::Item("a".into(), done));
    assert!(shows(&mut ui, "Partly done"));
    assert!(!shows(&mut ui, "Partly"));
    app.news(&mut ui, delta("s1", "text", " late", Some(6)));
    next(&mut ui, &mut app);
    assert!(!says(&mut ui, "late"));
    assert_eq!(transcript_text(&mut ui).matches("Partly").count(), 1);
}

#[test]
fn a_running_item_does_not_retire_its_stream() {
    let (mut ui, mut app) = working(vec![]);
    app.news(&mut ui, delta("s1", "text", "Going", Some(0)));
    next(&mut ui, &mut app);
    let running = item(json!({"id": "i9", "ord": 9, "seq": 9, "kind": "agentMessage", "status": "running", "streamId": "s1", "content": [{"type": "text", "text": "Go"}]}));
    app.news(&mut ui, News::Item("a".into(), running));
    next(&mut ui, &mut app);
    assert!(shows(&mut ui, "Going"));
}

#[test]
fn older_claude_items_retire_a_stream_with_the_same_words() {
    let (mut ui, mut app) = working(vec![]);
    app.news(&mut ui, delta("s1", "text", "Same words", Some(0)));
    next(&mut ui, &mut app);
    app.news(&mut ui, News::Item("a".into(), agent("i9", 9, "Same words")));
    next(&mut ui, &mut app);
    assert_eq!(transcript_text(&mut ui).matches("Same words").count(), 1);
}

#[test]
fn a_snapshot_ends_what_it_does_not_list_and_keeps_output() {
    let (mut ui, mut app) = working(vec![]);
    app.news(&mut ui, delta("gone", "text", "Gone", Some(0)));
    app.news(&mut ui, delta("kept", "text", "Kept", Some(0)));
    app.news(&mut ui, delta("out", "output", "out", None));
    next(&mut ui, &mut app);
    let kept = oscar_webb3::api::Delta::parse(&json!({"session": "a", "stream": "kept", "kind": "text", "text": "Kept more", "off": 0})).unwrap();
    app.news(&mut ui, News::Streams { session: "a".into(), streams: vec![kept] });
    next(&mut ui, &mut app);
    assert!(!says(&mut ui, "Gone"));
    assert!(shows(&mut ui, "Kept more"));
    assert!(shows(&mut ui, "Output"), "output has no end of its own to be told of");
}

#[test]
fn streams_ended_says_they_are_finished_and_stays_said() {
    let (mut ui, mut app) = working(vec![]);
    app.news(&mut ui, delta("s1", "text", "Words", Some(0)));
    next(&mut ui, &mut app);
    app.news(&mut ui, News::StreamsEnded { session: "a".into(), streams: vec!["s1".into()] });
    pump(&mut ui, &mut app);
    assert!(!says(&mut ui, "Words"));
    app.news(&mut ui, delta("s1", "text", "Words again", Some(0)));
    next(&mut ui, &mut app);
    assert!(!says(&mut ui, "Words"));
}

#[test]
fn thinking_and_output_stay_closed_until_opened() {
    let (mut ui, mut app) = working(vec![]);
    app.news(&mut ui, delta("t", "reasoning", "Deep thought", Some(0)));
    app.news(&mut ui, delta("o", "output", "lines of output", None));
    next(&mut ui, &mut app);
    assert!(shows(&mut ui, "Thinking"));
    assert!(shows(&mut ui, "Output"));
    assert!(!says(&mut ui, "Deep thought"));
    assert!(!says(&mut ui, "lines of output"));
    use_control(&mut ui, &mut app, "Thinking");
    assert!(shows(&mut ui, "Deep thought"));
    app.news(&mut ui, delta("t", "reasoning", " and more", Some(12)));
    next(&mut ui, &mut app);
    assert!(shows(&mut ui, "Deep thought and more"));
}

#[test]
fn a_new_item_goes_above_what_is_being_written() {
    let (mut ui, mut app) = working(vec![agent("i1", 1, "One")]);
    app.news(&mut ui, delta("s1", "text", "Writing", Some(0)));
    next(&mut ui, &mut app);
    app.news(&mut ui, News::Item("a".into(), tool("t2", 2, "completed")));
    let text = transcript_text(&mut ui);
    let (tool_at, writing) = (text.find("run t2").unwrap(), text.find("Writing").unwrap());
    assert!(tool_at < writing, "{text}");
}

#[test]
fn scrolled_up_the_view_stays_where_it_is_as_text_arrives() {
    let items: Vec<_> = (0..60).map(|n| agent(&format!("i{n}"), n, "A line of text")).collect();
    let (mut ui, mut app) = working(items);
    let scroll_id = app.transcript_scroll();
    ui.update(scroll_id, |scroll, cx| scroll.scroll_to(cx, 200));
    pump(&mut ui, &mut app);
    let before = ui.get(scroll_id).unwrap().offset();
    assert_eq!(before, 200);
    app.news(&mut ui, delta("s1", "text", "More at the end", Some(0)));
    next(&mut ui, &mut app);
    assert_eq!(ui.get(scroll_id).unwrap().offset(), before);
}

#[test]
fn at_the_end_the_view_follows_what_is_written() {
    let items: Vec<_> = (0..60).map(|n| agent(&format!("i{n}"), n, "A line of text")).collect();
    let (mut ui, mut app) = working(items);
    ui.frame().unwrap();
    let scroll = app.transcript_scroll();
    assert!(ui.get(scroll).unwrap().at_end());
    let long = "A growing reply\n\n".repeat(30);
    app.news(&mut ui, delta("s1", "text", &long, Some(0)));
    next(&mut ui, &mut app);
    assert!(ui.get(scroll).unwrap().at_end());
}

#[test]
fn says_what_it_is_doing_last_and_stops_when_it_is_not() {
    let (mut ui, mut app) = working(vec![agent("i1", 1, "One")]);
    assert!(shows(&mut ui, "Thinking…"));
    assert!(transcript_text(&mut ui).trim_end().ends_with("Thinking…"));
    app.news(&mut ui, live(session("a", 1, "First", "running", json!({"activity": "responding"}))));
    assert!(shows(&mut ui, "Responding…"));
    assert!(!says(&mut ui, "Thinking…"));
    app.news(&mut ui, live(session("a", 1, "First", "idle", json!({}))));
    assert!(!says(&mut ui, "Responding…"));
}

#[test]
fn no_activity_while_it_waits_for_the_user() {
    let (mut ui, _app) = one_task(session("a", 1, "First", "awaitingInput", json!({"subagentsRunning": 1})));
    assert!(!says(&mut ui, "…"));
}

#[test]
fn a_send_shows_at_once_and_goes_when_its_message_arrives() {
    let (mut ui, mut app) = idle(vec![]);
    let field = ui.find(Role::TextField, "Message").unwrap();
    ui.focus(field.id);
    type_text(&mut ui, "Do this");
    pump(&mut ui, &mut app);
    click(&mut ui, "Send");
    let requests = pump(&mut ui, &mut app);
    let [Request::Send { client_id, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    let client_id = client_id.clone();
    assert!(shows(&mut ui, "Do this"));
    assert!(shows(&mut ui, "Sending…"));
    assert!(!controls(&mut ui, &app).contains(&"Unsend".to_string()), "nothing to take back until the server has it");
    // The message comes back with its send's id.
    let message = item(json!({"id": "m", "ord": 9, "seq": 9, "kind": "userMessage", "origin": "human", "status": "completed", "clientMessageId": client_id,
                               "content": [{"type": "text", "text": "Do this"}]}));
    app.news(&mut ui, News::Item("a".into(), message));
    assert!(!says(&mut ui, "Sending…"));
    assert_eq!(transcript_text(&mut ui).matches("Do this").count(), 1);
}

#[test]
fn a_send_with_the_same_words_as_a_new_message_is_its_copy() {
    let (mut ui, mut app) = idle(vec![]);
    app.news(&mut ui, News::Command(command("c1", "cm1", "sent", "Same")));
    pump(&mut ui, &mut app);
    assert!(says(&mut ui, "Sending…"));
    let mut copy = user("m", 9, "Same");
    copy.created_at = Some(1000);
    app.news(&mut ui, News::Item("a".into(), copy));
    assert!(!says(&mut ui, "Sending…"));
}

#[test]
fn a_failed_post_takes_its_row_away() {
    let (mut ui, mut app) = idle(vec![]);
    let field = ui.find(Role::TextField, "Message").unwrap();
    ui.focus(field.id);
    type_text(&mut ui, "Words");
    pump(&mut ui, &mut app);
    click(&mut ui, "Send");
    let requests = pump(&mut ui, &mut app);
    let [Request::Send { client_id, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    app.news(&mut ui, News::SendFailed { session: "a".into(), client_id: client_id.clone(), why: "no".into() });
    assert!(!says(&mut ui, "Sending…"));
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "Words");
}

#[test]
fn a_waiting_send_says_what_it_is_waiting_for_with_send_now_and_unsend() {
    let (mut ui, mut app) = working(vec![]);
    app.news(&mut ui, News::Command(command("c1", "cm1", "accepted", "Next")));
    assert!(shows(&mut ui, "Queued until the current step finishes"));
    assert!(shows(&mut ui, "Send now   Unsend"));
    let requests = use_control(&mut ui, &mut app, "Send now");
    assert!(asks(&requests, |call| matches!(call, Api::SendNow { message, .. } if message == "cm1")), "{requests:?}");
}

#[test]
fn a_queued_send_while_compacting_says_so_and_codex_its_own() {
    let (mut ui, mut app) = one_task(session("a", 1, "First", "running", json!({"activity": "compacting"})));
    app.news(&mut ui, page(vec![], false));
    app.news(&mut ui, News::Command(command("c1", "cm1", "accepted", "Next")));
    assert!(shows(&mut ui, "Queued until compaction finishes"));
    app.news(&mut ui, live(session("a", 1, "First", "running", json!({"activity": "thinking", "harness": "codex"}))));
    assert!(shows(&mut ui, "Waiting for Codex to read this message"));
}

#[test]
fn unsend_puts_the_words_back_in_the_box() {
    let (mut ui, mut app) = working(vec![]);
    app.news(&mut ui, News::Command(command("c1", "cm1", "accepted", "Take back")));
    let requests = use_control(&mut ui, &mut app, "Unsend");
    assert!(asks(&requests, |call| matches!(call, Api::Unsend { message, .. } if message == "cm1")), "{requests:?}");
    app.news(&mut ui, News::Command(command("c1", "cm1", "canceled", "Take back")));
    pump(&mut ui, &mut app);
    assert!(!says(&mut ui, "Take back"));
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "Take back");
}

#[test]
fn an_unsend_that_fails_says_so_and_leaves_the_box_alone() {
    let (mut ui, mut app) = working(vec![]);
    app.news(&mut ui, News::Command(command("c1", "cm1", "accepted", "Stays")));
    use_control(&mut ui, &mut app, "Unsend");
    let call = Api::Unsend { session: "a".into(), message: "cm1".into(), client_id: "x".into() };
    app.news(&mut ui, News::ApiFailed { call, status: Some(500), why: "busy".into() });
    assert!(shows(&mut ui, "Couldn't unsend: busy"));
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "");
}

#[test]
fn a_failed_send_says_why_and_can_be_dismissed_but_not_restored() {
    let (mut ui, mut app) = idle(vec![]);
    let mut failed = command("c1", "cm1", "failed", "Lost");
    failed.error = Some("machine gone".into());
    app.news(&mut ui, News::Command(failed));
    assert!(shows(&mut ui, "Not delivered: machine gone"));
    let requests = use_control(&mut ui, &mut app, "Dismiss");
    assert!(asks(&requests, |call| matches!(call, Api::Unsend { .. })));
    app.news(&mut ui, News::Command(command("c1", "cm1", "canceled", "Lost")));
    pump(&mut ui, &mut app);
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "");
}

#[test]
fn a_held_send_can_have_its_delivery_cancelled() {
    let (mut ui, mut app) = idle(vec![]);
    app.news(&mut ui, News::Command(command("c1", "cm1", "held", "Held")));
    assert!(shows(&mut ui, "Not delivered"));
    let requests = use_control(&mut ui, &mut app, "Cancel delivery");
    assert!(asks(&requests, |call| matches!(call, Api::Unsend { .. })));
}

#[test]
fn another_agents_send_shows_only_if_it_failed() {
    let (mut ui, mut app) = idle(vec![]);
    let mut theirs = command("c1", "cm1", "sent", "From a task");
    theirs.sender = Some("claude:other".into());
    app.news(&mut ui, News::Command(theirs.clone()));
    assert!(!says(&mut ui, "From a task"));
    theirs.state = "failed".into();
    app.news(&mut ui, News::Command(theirs));
    assert!(says(&mut ui, "From a task"));
}

#[test]
fn commands_from_the_server_show_what_was_waiting_on_opening() {
    let (mut ui, mut app) = working(vec![]);
    app.news(&mut ui, News::Answer(Answer::Commands { session: "a".into(), commands: vec![command("c1", "cm1", "accepted", "Queued one")] }));
    assert!(says(&mut ui, "Queued one"));
}

#[test]
fn stop_takes_sends_place_while_it_runs_and_the_box_is_empty() {
    let (mut ui, mut app) = working(vec![]);
    assert!(ui.find(Role::Button, "Stop").is_some());
    assert!(ui.find(Role::Button, "Send").is_none());
    let field = ui.find(Role::TextField, "Message").unwrap();
    ui.focus(field.id);
    type_text(&mut ui, "x");
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::Button, "Stop").is_none());
    assert!(ui.find(Role::Button, "Send").is_some());
}

#[test]
fn stop_waits_a_moment_after_a_send() {
    let (mut ui, mut app) = working(vec![]);
    let field = ui.find(Role::TextField, "Message").unwrap();
    ui.focus(field.id);
    type_text(&mut ui, "x");
    pump(&mut ui, &mut app);
    click(&mut ui, "Send");
    let requests = pump(&mut ui, &mut app);
    let [Request::Send { client_id, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    app.news(&mut ui, News::Sent { session: "a".into(), client_id: client_id.clone() });
    app.news(&mut ui, live(session("a", 1, "First", "running", json!({"activity": "thinking"}))));
    ui.frame().unwrap();
    assert!(!ui.find(Role::Button, "Stop").unwrap().enabled, "a double press can't stop it");
    wait(&mut ui, &mut app, 700);
    assert!(ui.find(Role::Button, "Stop").unwrap().enabled);
}

#[test]
fn a_stop_on_its_way_stays_disabled_and_one_that_failed_says_so() {
    let (mut ui, mut app) = working(vec![]);
    click(&mut ui, "Stop");
    let requests = pump(&mut ui, &mut app);
    let [Request::Interrupt { client_id, .. }] = requests.as_slice() else { panic!("{requests:?}") };
    let client_id = client_id.clone();
    let stop = |state: &str, error: Option<&str>| {
        let mut value = json!({"id": "k", "sessionId": "a", "kind": "interrupt", "state": state, "clientMessageId": client_id, "createdAt": 1, "payload": {}});
        if let Some(error) = error {
            value["error"] = json!(error);
        }
        oscar_webb3::api::Command::parse(&value).unwrap()
    };
    app.news(&mut ui, News::Command(stop("sent", None)));
    wait(&mut ui, &mut app, 700);
    assert!(!ui.find(Role::Button, "Stop").unwrap().enabled);
    app.news(&mut ui, News::Command(stop("failed", Some("no agent"))));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Couldn't stop: no agent"));
    assert!(ui.find(Role::Button, "Stop").unwrap().enabled);
}

#[test]
fn thinking_shows_as_a_closed_row_with_its_first_words() {
    let thought = item(json!({"id": "r", "ord": 1, "seq": 1, "kind": "reasoning", "status": "completed", "text": "**Considering** it\nat length"}));
    let (mut ui, mut app) = idle(vec![thought]);
    assert!(shows(&mut ui, "Thinking Considering** it"));
    assert!(!says(&mut ui, "at length"));
    use_control(&mut ui, &mut app, "Thinking Considering** it");
    assert!(says(&mut ui, "at length"));
}

#[test]
fn a_summary_serves_for_thinking_with_no_text_and_redacted_thinking_shows_nothing() {
    let summed = item(json!({"id": "r", "ord": 1, "seq": 1, "kind": "reasoning", "status": "completed", "summary": ["Summed up"]}));
    let redacted = item(json!({"id": "x", "ord": 2, "seq": 2, "kind": "reasoning", "status": "completed", "redacted": true}));
    let (mut ui, _app) = idle(vec![summed, redacted]);
    assert_eq!(transcript_text(&mut ui).matches("Thinking").count(), 1);
    assert!(says(&mut ui, "Summed up"));
}

#[test]
fn a_plan_shows_each_step_and_what_is_done() {
    let plan = item(json!({"id": "p", "ord": 1, "seq": 1, "kind": "plan", "status": "completed",
        "entries": [{"text": "First", "status": "completed"}, {"text": "Second", "status": "inProgress"}, {"text": "Third", "status": "pending"}]}));
    let (mut ui, _app) = idle(vec![plan]);
    assert!(shows(&mut ui, "[x] First"));
    assert!(shows(&mut ui, "[ ] Second"));
    assert!(shows(&mut ui, "[ ] Third"));
}

#[test]
fn compaction_says_so() {
    let (mut ui, _app) = idle(vec![item(json!({"id": "c", "ord": 1, "seq": 1, "kind": "compaction", "status": "completed"}))]);
    assert!(shows(&mut ui, "Context compacted"));
}

#[test]
fn with_a_clock_each_message_says_how_old_it_is_and_when_in_full() {
    let (mut ui, mut app) = opened();
    app.set_clock(clock_now);
    app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", json!({}))], vec![], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let mut old = agent("i1", 1, "Old");
    old.created_at = Some(CLOCK_NOW - 5 * 60_000);
    app.news(&mut ui, page(vec![old], false));
    assert!(shows(&mut ui, "Agent · 5m"));
    let document = ui.describe().into_iter().find(|i| i.role == Role::Document).unwrap().rect;
    ui.input(oscar_ui::Input::Pointer { x: document.x + 20, y: document.y + 10, down: false });
    ui.backend_mut().clock += 700_000_000;
    pump(&mut ui, &mut app);
    assert_eq!(ui.tooltip(), Some(full_date(CLOCK_NOW - 5 * 60_000).as_str()));
}

#[test]
fn a_run_of_tools_shares_one_time_under_its_last() {
    let (mut ui, mut app) = opened();
    app.set_clock(clock_now);
    app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", json!({}))], vec![], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let at = |mut item: oscar_webb3::api::Item| {
        item.created_at = Some(CLOCK_NOW - 120_000);
        item
    };
    app.news(&mut ui, page(vec![at(tool("t1", 1, "completed")), at(tool("t2", 2, "completed"))], false));
    assert_eq!(transcript_text(&mut ui).matches("2m").count(), 1);
    // One more moves it down.
    app.news(&mut ui, News::Item("a".into(), at(tool("t3", 3, "completed"))));
    let text = transcript_text(&mut ui);
    assert_eq!(text.matches("2m").count(), 1);
    assert!(text.find("2m") > text.find("run t3"), "{text}");
}

#[test]
fn a_tool_with_a_diff_opens_on_its_lines() {
    let call = item(json!({"id": "e", "ord": 1, "seq": 1, "kind": "toolCall", "status": "completed",
        "call": {"tool": {"kind": "edit", "name": "Edit"}, "title": "Change a file",
                 "changes": [{"path": "a.rs", "diff": "@@ -1 +1 @@\n-old\n+new"}]}}));
    let (mut ui, mut app) = idle(vec![call]);
    assert!(!says(&mut ui, "+new"));
    use_control(&mut ui, &mut app, "Edit Change a file");
    assert!(shows(&mut ui, "a.rs"));
    assert!(shows(&mut ui, "-old"));
    assert!(shows(&mut ui, "+new"));
}

#[test]
fn answered_questions_show_the_pick_ticked_and_ones_own_words() {
    let call = item(json!({"id": "q", "ord": 1, "seq": 1, "kind": "toolCall", "status": "completed",
        "call": {"tool": {"kind": "ask", "name": "AskUserQuestion"}, "title": "Ask",
                 "input": {"questions": [
                     {"header": "Color", "question": "Which?", "options": [{"label": "Red"}, {"label": "Blue"}]},
                     {"question": "Why?", "options": [{"label": "No"}]}],
                     "answers": {"Which?": "Blue", "Why?": "Because"}}}}));
    let (mut ui, _app) = idle(vec![call]);
    assert!(shows(&mut ui, "Questions"));
    assert!(shows(&mut ui, "Color"));
    assert!(shows(&mut ui, "[ ] Red"));
    assert!(shows(&mut ui, "[x] Blue"));
    assert!(shows(&mut ui, "Because"));
}

#[test]
fn files_the_agent_sent_read_as_a_message() {
    let call = item(json!({"id": "f", "ord": 1, "seq": 1, "kind": "toolCall", "status": "completed",
        "call": {"tool": {"kind": "other", "name": "SendUserFile"}, "title": "SendUserFile",
                 "input": {"caption": "Here it is"}, "output": {"parts": [{"type": "file", "path": "/tmp/report.pdf", "name": "report.pdf"}]}}}));
    let (mut ui, _app) = idle(vec![call]);
    assert!(shows(&mut ui, "Agent"));
    assert!(shows(&mut ui, "Here it is"));
    assert!(shows(&mut ui, "report.pdf"));
    assert!(!says(&mut ui, "SendUserFile"));
}

#[test]
fn the_newest_next_step_takes_an_answer_until_one_is_given() {
    let step = |id: &str, ord: i64| item(json!({"id": id, "ord": ord, "seq": ord, "kind": "toolCall", "status": "completed",
        "call": {"tool": {"kind": "mcp", "name": "mcp__ccd_turn__wrap_up"}, "title": "wrap_up",
                 "input": {"recap": "Finished the work.", "ask": "What next?", "actions": [{"action": "commit"}, {"label": "Nope", "message": "No thanks"}]}}}));
    let (mut ui, mut app) = idle(vec![step("n1", 1), step("n2", 2)]);
    assert_eq!(controls(&mut ui, &app).iter().filter(|c| *c == "Commit").count(), 1);
    let requests = use_control(&mut ui, &mut app, "Nope");
    assert!(matches!(requests.as_slice(), [Request::Send { text, .. }] if text == "No thanks"), "{requests:?}");
    app.news(&mut ui, News::Item("a".into(), user("u", 3, "Something else")));
    assert!(!controls(&mut ui, &app).contains(&"Commit".to_string()));
    assert!(says(&mut ui, "What next?"));
}

#[test]
fn a_started_task_is_a_card_with_its_link_and_prompt_folded() {
    let call = webb3_tool("s", "spawn_agent", "completed", json!({"prompt": "Do the thing\nin detail", "machine": "m2", "harness": "codex"}),
        json!({"task": {"id": "t:9", "number": 9, "title": "Thing", "agent": "alpha-claude", "project": "proj"}, "model": "opus"}));
    let (mut ui, mut app) = idle(vec![call]);
    assert!(shows(&mut ui, "Started task"));
    assert!(shows(&mut ui, "#9 Thing"));
    assert!(shows(&mut ui, "alpha · Claude · proj · opus"));
    assert!(says(&mut ui, "Prompt Do the thing"));
    assert!(!says(&mut ui, "in detail"));
    let requests = use_control(&mut ui, &mut app, "#9 Thing");
    assert_eq!(app.route(), &Route::task("t:9"), "{requests:?}");
}

#[test]
fn a_task_start_that_failed_says_so() {
    let call = webb3_tool("s", "spawn_agent", "failed", json!({"prompt": "P", "title": "T"}), json!({"error": {"message": "No such machine"}}));
    let (mut ui, _app) = idle(vec![call]);
    assert!(shows(&mut ui, "Task start failed"));
    assert!(shows(&mut ui, "No such machine"));
}

#[test]
fn a_message_card_names_who_it_went_to_and_folds_the_rest() {
    let call = webb3_tool("m", "send_message", "completed", json!({"task": "12", "message": "First sentence. Then more words."}), json!({"status": "delivered", "task": "t:12", "number": 12, "title": "Twelve"}));
    let (mut ui, mut app) = idle(vec![call]);
    assert!(shows(&mut ui, "Message to #12 Twelve"));
    assert!(says(&mut ui, "First sentence."));
    assert!(!says(&mut ui, "Then more"));
    use_control(&mut ui, &mut app, "First sentence.");
    assert!(says(&mut ui, "Then more"));
}

#[test]
fn waiting_for_tasks_says_who_woke_and_what_they_said() {
    let call = webb3_tool("w", "wait_tasks", "completed", json!({"tasks": ["1"]}),
        json!({"woke": [{"task": {"id": "t:1", "number": 1, "title": "One"}, "status": "completed", "answer": "All **done**"}]}));
    let (mut ui, _app) = idle(vec![call]);
    assert!(shows(&mut ui, "Waited for"));
    assert!(shows(&mut ui, "#1 One finished"));
    assert!(shows(&mut ui, "All done"));
}

#[test]
fn a_delivered_message_to_the_user_reads_as_the_agents_own() {
    let call = webb3_tool("u", "message_user", "completed", json!({"text": "Hello"}),
        json!({"status": "sent", "item": {"id": "i1", "kind": "message", "text": "Hello **you**", "state": "open"}}));
    let (mut ui, _app) = idle(vec![call]);
    assert!(shows(&mut ui, "Hello you"));
    assert!(shows(&mut ui, "Message to you"));
}

#[test]
fn a_message_with_no_accepted_item_says_it_is_not_confirmed() {
    let call = webb3_tool("u", "message_user", "completed", json!({"text": "Hello"}), json!({"status": "exists"}));
    let (mut ui, _app) = idle(vec![call]);
    assert!(shows(&mut ui, "Not sent"));
}

#[test]
fn webb3_read_tools_are_words_never_json() {
    let call = webb3_tool("l", "list_tasks", "completed", json!({"status": "all", "machine": "m9"}),
        json!({"tasks": [{"id": "t:1", "number": 1, "title": "One", "agent": "m9-claude", "status": "idle"}]}));
    let (mut ui, mut app) = idle(vec![call]);
    assert!(shows(&mut ui, "webb3 All tasks on m9 · 1 task"));
    assert!(!says(&mut ui, "{"));
    use_control(&mut ui, &mut app, "webb3 All tasks on m9 · 1 task");
    assert!(shows(&mut ui, "#1 One · m9 · Claude · idle"));
    // What it was given is there, behind its own chevron.
    assert!(shows(&mut ui, "Input"));
    assert!(!says(&mut ui, "\"status\""));
    use_control(&mut ui, &mut app, "Input");
    assert!(says(&mut ui, "\"status\""));
}

#[test]
fn a_write_shows_what_it_wrote_when_opened() {
    let call = webb3_tool("n", "notes_write", "completed", json!({"path": "a.md", "content": "Remember **this**"}), json!({"path": "a.md", "version": 3}));
    let (mut ui, mut app) = idle(vec![call]);
    assert!(shows(&mut ui, "webb3 Wrote note a.md · version 3"));
    use_control(&mut ui, &mut app, "webb3 Wrote note a.md · version 3");
    assert!(shows(&mut ui, "Remember this"));
}

#[test]
fn background_tasks_say_how_many_and_open_on_their_output() {
    let details = json!([{"id": "b", "title": "build", "command": "make", "cwd": "/src", "output": "\u{1b}[32mok\u{1b}[0m"}]);
    let (mut ui, mut app) = one_task(session("a", 1, "First", "idle", json!({"backgroundTasksRunning": 1, "backgroundTaskDetails": details})));
    app.news(&mut ui, page(vec![], false));
    pump(&mut ui, &mut app);
    assert!(shows(&mut ui, "1 background task running build"));
    use_control(&mut ui, &mut app, "1 background task running build");
    assert!(shows(&mut ui, "make"));
    assert!(shows(&mut ui, "ok"));
}

#[test]
fn an_inbox_question_is_answered_in_the_conversation() {
    let (mut ui, mut app) = opened();
    let question = json!({"id": "q1", "sessionId": "a", "kind": "question", "state": "open", "text": "Pick", "revision": 1,
        "questions": [{"id": "x", "question": "Which one?", "options": [{"label": "This"}, {"label": "That"}]}]});
    app.news(&mut ui, lists(vec![session("a", 1, "First", "awaitingInput", json!({}))], vec![question.clone()], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    click(&mut ui, "Answer");
    assert!(!asks(&pump(&mut ui, &mut app), |call| matches!(call, Api::AnswerInbox { .. })), "not without an answer");
    let choices = ui.describe().into_iter().find(|i| i.role == Role::RadioGroup && i.shown).unwrap();
    ui.invoke(choices.id, oscar_ui::Action::Choose(1));
    pump(&mut ui, &mut app);
    click(&mut ui, "Answer");
    let requests = pump(&mut ui, &mut app);
    let body = requests.iter().find_map(|r| if let Request::Api(Api::AnswerInbox { id, body }) = r { Some((id.clone(), body.clone())) } else { None }).unwrap();
    assert_eq!(body.0, "q1");
    assert_eq!(body.1, json!({"action": "answer", "answers": {"x": ["That"]}}));
    // It stays what's typed until the list says it's gone.
    app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", json!({}))], vec![], vec![], vec![]));
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::Button, "Answer").is_none());
}

#[test]
fn another_tasks_inbox_item_does_not_show_here() {
    let (mut ui, mut app) = opened();
    let question = json!({"id": "q1", "sessionId": "b", "kind": "question", "state": "open", "questions": [{"id": "x", "question": "Other?", "options": [{"label": "Yes"}]}]});
    app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", json!({}))], vec![question], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::Button, "Answer").is_none());
}

#[test]
fn an_inbox_approval_shows_before_and_after_and_can_be_decided() {
    let (mut ui, mut app) = opened();
    let approval = json!({"id": "ap", "sessionId": "a", "kind": "approval", "state": "open", "text": "Change the config", "revision": 2,
        "held": {"tool": "write", "machine": "m1", "disclosure": {"title": "The change", "fields": [{"label": "Path", "before": "/a", "after": "/b", "changed": true}]}}});
    app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", json!({}))], vec![approval], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let value: String = ui.describe().into_iter().filter(|i| i.role == Role::Document).map(|i| i.value).collect();
    let value = value.replace(['\u{2068}', '\u{2069}'], "");
    for words in ["Tool approval", "Change the config", "write · m1", "Path — changed", "/a", "/b"] {
        assert!(value.contains(words), "{words} in {value}");
    }
    click(&mut ui, "Deny");
    let requests = pump(&mut ui, &mut app);
    assert!(asks(&requests, |call| matches!(call, Api::AnswerInbox { id, body } if id == "ap" && *body == json!({"action": "deny"}))), "{requests:?}");
}

#[test]
fn what_was_typed_in_a_card_stays_while_its_item_is_the_same() {
    let (mut ui, mut app) = opened();
    let question = json!({"id": "q1", "sessionId": "a", "kind": "question", "state": "open", "revision": 1, "questions": [{"id": "x", "question": "Why?", "options": []}]});
    let list = |question: &serde_json::Value| lists(vec![session("a", 1, "First", "idle", json!({}))], vec![question.clone()], vec![], vec![]);
    app.news(&mut ui, list(&question));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let field = ui.find(Role::TextField, "Your answer").unwrap();
    ui.focus(field.id);
    type_text(&mut ui, "Because");
    pump(&mut ui, &mut app);
    app.news(&mut ui, list(&question));
    pump(&mut ui, &mut app);
    assert_eq!(ui.find(Role::TextField, "Your answer").unwrap().value, "Because");
}

#[test]
fn an_answer_the_server_refuses_can_be_tried_again() {
    let (mut ui, mut app) = opened();
    let approval = json!({"id": "ap", "sessionId": "a", "kind": "approval", "state": "open", "text": "Do it"});
    app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", json!({}))], vec![approval], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    click(&mut ui, "Allow");
    pump(&mut ui, &mut app);
    assert!(!ui.find(Role::Button, "Allow").unwrap().enabled);
    let call = Api::AnswerInbox { id: "ap".into(), body: json!({"action": "approve"}) };
    app.news(&mut ui, News::ApiFailed { call, status: Some(500), why: "try later".into() });
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::Button, "Allow").unwrap().enabled);
    assert!(has_label(&mut ui, "try later"));
}

#[test]
fn a_permission_that_only_asks_questions_says_it_needs_an_answer() {
    let (mut ui, mut app) = opened();
    let asking = json!({"id": "p1", "sessionId": "a", "tool": "Ask", "state": "pending", "options": [], "questions": [{"id": "q", "question": "Which?", "options": [{"label": "Red"}]}]});
    app.news(&mut ui, lists(vec![session("a", 1, "First", "awaitingApproval", json!({}))], vec![], vec![asking], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Needs an answer"));
    let allowing = json!({"id": "p2", "sessionId": "a", "tool": "Bash", "state": "pending", "summary": "rm", "options": [{"id": "1", "label": "Yes", "kind": "allowOnce"}]});
    app.news(&mut ui, lists(vec![session("a", 1, "First", "awaitingApproval", json!({}))], vec![], vec![allowing], vec![]));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "Needs approval"));
}

#[test]
fn a_permission_with_questions_is_in_the_conversation_and_one_without_above_the_box() {
    let (mut ui, mut app) = opened();
    let asking = json!({"id": "p1", "sessionId": "a", "tool": "Ask", "state": "pending", "options": [], "questions": [{"id": "q", "question": "Which?", "options": [{"label": "Red"}]}]});
    let allowing = json!({"id": "p2", "sessionId": "a", "tool": "Bash", "state": "pending", "summary": "rm", "options": [{"id": "1", "label": "Yes", "kind": "allowOnce"}]});
    app.news(&mut ui, lists(vec![session("a", 1, "First", "awaitingApproval", json!({}))], vec![], vec![asking.clone(), allowing], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let answer = ui.find(Role::Button, "Answer").unwrap().rect;
    let yes = ui.find(Role::Button, "Yes").unwrap().rect;
    let message = ui.find(Role::TextField, "Message").unwrap().rect;
    assert!(yes.y < message.y, "above the box");
    assert!(answer.y < yes.y, "in the conversation");
    let parsed = Permission::parse(&asking).unwrap();
    assert_eq!(parsed.questions.len(), 1);
}

#[test]
fn a_picture_with_its_bytes_opens_larger() {
    let shot = oscar_webb3::api::Item::parse(&json!({"id": "i", "ord": 1, "seq": 1, "kind": "agentMessage", "status": "completed",
        "content": [{"type": "image", "mediaType": "image/png", "blob": "aa00000000000000000000000000000000000000000000000000000000000000"}]})).unwrap();
    let (mut ui, mut app) = idle(vec![shot]);
    let picture = std::sync::Arc::new(oscar_ui::widgets::Picture::new(4, 2, vec![0xff0000; 8]).unwrap());
    app.news(&mut ui, News::Image { blob: "aa00000000000000000000000000000000000000000000000000000000000000".into(), picture: Some(picture) });
    pump(&mut ui, &mut app);
    use_control(&mut ui, &mut app, "Image");
    assert!(ui.dialog_window().is_some(), "the picture opens over the window");
    ui.dialog_window().unwrap().input(oscar_ui::Input::press(Key::Escape, Mods::default()));
    pump(&mut ui, &mut app);
    assert!(ui.dialog_window().is_none());
}

#[test]
fn a_call_reads_as_who_said_what() {
    let call = item(json!({"id": "c", "ord": 1, "seq": 1, "kind": "userMessage", "origin": "system", "sender": "webb3", "status": "completed",
        "content": [{"type": "text", "text": "<webb3-call-ended id=\"x\" state=\"ended\" minutes=\"3\"><summary>Talked about fuses</summary>\nUser: How are they?\nYou, by voice: All fine.</webb3-call-ended>"}]}));
    let (mut ui, mut app) = idle(vec![call]);
    assert!(says(&mut ui, "Call ended"));
    use_control(&mut ui, &mut app, "Call ended");
    assert!(shows(&mut ui, "Talked about fuses"));
    assert!(shows(&mut ui, "You: How are they?"));
    assert!(shows(&mut ui, "Webb: All fine."));
}

#[test]
fn the_newer_envelopes_read_as_what_they_are() {
    let from_webb3 = |id: &str, ord: i64, text: &str| item(json!({"id": id, "ord": ord, "seq": ord, "kind": "userMessage", "origin": "system", "sender": "webb3", "status": "completed",
        "content": [{"type": "text", "text": text}]}));
    let items = vec![
        from_webb3("a", 1, "<webb3-user-answer kind=\"approval\" decision=\"approved\" id=\"i\">Approved: Deploy it</webb3-user-answer>"),
        from_webb3("b", 2, "<webb3-user-answer kind=\"question\" id=\"i2\">Which?\n→ Blue</webb3-user-answer>"),
        from_webb3("c", 3, "<webb3-user-action version=\"1\" subject=\"Renew the cert\" route=\"#/todos/4\" from=\"open\" to=\"done\" at=\"2026-01-01T00:00:00Z\" via=\"web\">changed</webb3-user-action>"),
        from_webb3("d", 4, "<webb3-user-completed todo=\"A7\" status=\"done\">Renew the cert</webb3-user-completed>"),
        from_webb3("e", 5, "<webb3-user-reply id=\"i3\" needs=\"Sign the form\">Signed it</webb3-user-reply>"),
    ];
    let (mut ui, mut app) = idle(items);
    assert!(shows(&mut ui, "You allowed: Deploy it"));
    assert!(shows(&mut ui, "Inbox answer"));
    assert!(says(&mut ui, "Which?"));
    assert!(shows(&mut ui, "Completed Renew the cert"));
    assert!(shows(&mut ui, "You marked To-do A7 done: Renew the cert"));
    assert!(shows(&mut ui, "You replied to Sign the form"));
    assert!(shows(&mut ui, "Signed it"));
    use_control(&mut ui, &mut app, "Completed Renew the cert");
    assert!(shows(&mut ui, "open → done"));
}

#[test]
fn a_long_reply_is_not_cut_short_but_a_very_long_block_is() {
    let paragraphs = (0..800).map(|n| format!("Paragraph number {n} says something.")).collect::<Vec<_>>().join("\n\n");
    let long_block = "word ".repeat(10_000);
    let (mut ui, _app) = idle(vec![agent("i1", 1, &paragraphs), agent("i2", 2, &long_block)]);
    assert!(shows(&mut ui, "Paragraph number 799 says something."));
    let text = transcript_text(&mut ui);
    assert!(text.contains('…'));
    assert!(text.len() < paragraphs.len() + 2 * (16 << 10));
}

#[test]
fn the_header_says_where_it_runs_and_what_it_has_cost() {
    let row = session("a", 7, "Fuses", "running", json!({
        "activity": "thinking", "machineDisplayName": "Bench", "machineColor": "blue", "cwd": "/Users/tom/dev/fuses", "gitBranch": "main", "model": "opus",
        "usage": {"inputTokens": 1000, "cachedInputTokens": 3000, "outputTokens": 500, "costUsd": 1.5}}));
    let (mut ui, _app) = one_task(row);
    assert!(has_label(&mut ui, "#7 Fuses"));
    for words in ["Thinking", "Bench", "Claude", "~/dev/fuses", "main", "opus", "4.0k in 500 out (75% cache hit)", "$1.50"] {
        assert!(has_label(&mut ui, words), "{words}");
    }
}

#[test]
fn the_header_links_to_who_started_it() {
    let row = session("a", 7, "Fuses", "idle", json!({"launchedBy": "p:1", "launchedByNumber": 3}));
    let (mut ui, mut app) = one_task(row);
    click(&mut ui, "Started by #3");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("p:1"));
    let row = session("a", 7, "Fuses", "idle", json!({"parentId": "q:2"}));
    let (mut ui, mut app) = one_task(row);
    click(&mut ui, "Parent session");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("q:2"));
}

#[test]
fn the_menu_copies_the_link_and_the_conversation_and_archives() {
    let (mut ui, mut app) = idle(vec![user("u", 1, "Hi"), agent("i", 2, "Hello")]);
    app.set_origin("https://webb3.test".into());
    let command = |ui: &mut oscar_ui::Ui<oscar_ui::Headless>, app: &mut oscar_webb3::App, number: u32| {
        app.handle(ui, Event::Command(number));
        pump(ui, app)
    };
    command(&mut ui, &mut app, 0x5740_0002);
    assert_eq!(ui.clipboard(), "https://webb3.test#/s/a");
    command(&mut ui, &mut app, 0x5740_0003);
    assert_eq!(ui.clipboard(), "**You**\n\nHi\n\n**Claude**\n\nHello");
    let requests = command(&mut ui, &mut app, 0x5740_0004);
    assert!(asks(&requests, |call| matches!(call, Api::Archive { session, archived: true } if session == "a")), "{requests:?}");
}

#[test]
fn coming_back_to_a_task_finds_its_place() {
    let (mut ui, mut app) = opened();
    let tasks = vec![session("a", 1, "First", "idle", json!({})), session("b", 2, "Second", "idle", json!({}))];
    app.news(&mut ui, lists(tasks, vec![], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let items: Vec<_> = (0..80).map(|n| agent(&format!("i{n}"), n, "A line of text")).collect();
    app.news(&mut ui, page(items.clone(), false));
    pump(&mut ui, &mut app);
    let scroll = app.transcript_scroll();
    ui.update(scroll, |scroll, cx| scroll.scroll_to(cx, 300));
    pump(&mut ui, &mut app);
    app.open_task(&mut ui, "b");
    pump(&mut ui, &mut app);
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    app.news(&mut ui, page(items, false));
    pump(&mut ui, &mut app);
    pump(&mut ui, &mut app);
    assert_eq!(ui.get(scroll).unwrap().offset(), 300);
}

#[test]
fn a_task_left_at_its_end_comes_back_at_its_end() {
    let (mut ui, mut app) = opened();
    let tasks = vec![session("a", 1, "First", "idle", json!({})), session("b", 2, "Second", "idle", json!({}))];
    app.news(&mut ui, lists(tasks, vec![], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let items: Vec<_> = (0..80).map(|n| agent(&format!("i{n}"), n, "A line of text")).collect();
    app.news(&mut ui, page(items.clone(), false));
    pump(&mut ui, &mut app);
    app.open_task(&mut ui, "b");
    pump(&mut ui, &mut app);
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    app.news(&mut ui, page(items, false));
    pump(&mut ui, &mut app);
    let scroll = app.transcript_scroll();
    assert!(ui.get(scroll).unwrap().at_end());
}

#[test]
fn a_link_with_an_item_opens_there_and_says_if_it_is_not_there() {
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", json!({}))], vec![], vec![], vec![]));
    app.go(&mut ui, Route::Task { id: "a".into(), item: Some("i3".into()) });
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::OpenAt { session: "a".into(), item: "i3".into() }), "{requests:?}");
    let items: Vec<_> = (0..80).map(|n| agent(&format!("i{n}"), n, "A line of text")).collect();
    app.news(&mut ui, News::Page { session: "a".into(), page: Page { epoch: 1, head_seq: 5, items, found: Some(true), ..Page::default() }, older: false });
    pump(&mut ui, &mut app);
    pump(&mut ui, &mut app);
    let scroll = app.transcript_scroll();
    let offset = ui.get(scroll).unwrap().offset();
    assert!(offset < 200, "at the start, not the end: {offset}");
    // Asked of what's open, it goes without asking anyone.
    let requests = {
        app.go(&mut ui, Route::Task { id: "a".into(), item: Some("i70".into()) });
        pump(&mut ui, &mut app)
    };
    assert!(requests.is_empty(), "{requests:?}");
    assert!(ui.get(scroll).unwrap().offset() > offset);
    // And one that isn't in the task says so.
    let (mut ui, mut app) = opened();
    app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", json!({}))], vec![], vec![], vec![]));
    app.go(&mut ui, Route::Task { id: "a".into(), item: Some("gone".into()) });
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Page { session: "a".into(), page: Page { epoch: 1, head_seq: 5, items: vec![agent("i", 1, "One")], found: Some(false), ..Page::default() }, older: false });
    pump(&mut ui, &mut app);
    assert!(shows(&mut ui, "That message isn't in this task."));
}

#[test]
fn scrolling_near_the_top_asks_for_earlier_messages_once() {
    let items: Vec<_> = (10..90).map(|n| agent(&format!("i{n}"), n, "A line of text")).collect();
    let (mut ui, mut app) = one_task(session("a", 1, "First", "idle", json!({})));
    app.news(&mut ui, page(items, true));
    pump(&mut ui, &mut app);
    let scroll = app.transcript_scroll();
    ui.update(scroll, |scroll, cx| scroll.scroll_to(cx, 100));
    assert_eq!(pump(&mut ui, &mut app), vec![Request::Older("a".into(), 10)]);
    ui.update(scroll, |scroll, cx| scroll.scroll_to(cx, 50));
    assert_eq!(pump(&mut ui, &mut app), vec![]);
    // What's in view stays when they come.
    let held = ui.get(app.transcript()).unwrap().first_visible().unwrap();
    let earlier: Vec<_> = (0..10).map(|n| agent(&format!("i{n}"), n, "An earlier line")).collect();
    app.news(&mut ui, News::Page { session: "a".into(), page: Page { epoch: 1, head_seq: 5, items: earlier, ..Page::default() }, older: true });
    pump(&mut ui, &mut app);
    assert_eq!(ui.get(app.transcript()).unwrap().first_visible().unwrap().key, held.key);
    assert!(says(&mut ui, "An earlier line"));
    assert!(!says(&mut ui, "Earlier messages"));
}

#[test]
fn find_goes_through_the_messages_and_marks_what_it_finds() {
    let (mut ui, mut app) = idle(vec![user("u", 1, "Where are the fuses?"), tool("t", 2, "completed"), agent("i", 3, "The **fuses** are fine."), agent("j", 4, "Nothing here.")]);
    // From the message box, as it is when a task opens.
    assert!(ui.find(Role::TextField, "Message").unwrap().focused);
    ui.input(oscar_ui::Input::press(Key::Character('f'), Mods(Mods::SUPER)));
    pump(&mut ui, &mut app);
    let field = ui.find(Role::TextField, "Find in conversation").unwrap();
    assert!(field.focused);
    assert_eq!(ui.find(Role::TextField, "Message").unwrap().value, "", "it isn't typed");
    type_text(&mut ui, "FUSES");
    pump(&mut ui, &mut app);
    wait(&mut ui, &mut app, 200);
    assert!(has_label(&mut ui, "1 of 2"));
    let document = ui.get(app.transcript()).unwrap();
    assert!(document.text_rect("fuses").is_some());
    click(&mut ui, "Next");
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "2 of 2"));
    click(&mut ui, "Next");
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "1 of 2"), "around again");
    click(&mut ui, "Close");
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::TextField, "Find in conversation").is_none());
    assert!(ui.find(Role::TextField, "Message").unwrap().focused, "the keyboard goes back");
}

#[test]
fn escape_closes_find_and_what_it_opened_closes_again() {
    let (mut ui, mut app) = idle(vec![agent("i", 1, "The fuses are fine.")]);
    ui.input(oscar_ui::Input::press(Key::Character('f'), Mods(Mods::CTRL)));
    pump(&mut ui, &mut app);
    type_text(&mut ui, "fuses");
    pump(&mut ui, &mut app);
    wait(&mut ui, &mut app, 200);
    ui.input(oscar_ui::Input::press(Key::Escape, Mods::default()));
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::TextField, "Find in conversation").is_none());
    assert!(ui.find(Role::TextField, "Message").unwrap().focused);
}

#[test]
fn a_find_hit_shows_what_is_folded_around_it() {
    let text = "<webb3-message name=\"Builder\" id=\"t9\">The hidden words here</webb3-message>";
    let peer = item(json!({"id": "m", "ord": 1, "seq": 1, "kind": "userMessage", "origin": "peer", "sender": "claude:t9", "status": "completed", "content": [{"type": "text", "text": text}]}));
    let (mut ui, mut app) = idle(vec![peer]);
    assert!(!says(&mut ui, "hidden words"));
    ui.input(oscar_ui::Input::press(Key::Character('f'), Mods(Mods::SUPER)));
    pump(&mut ui, &mut app);
    type_text(&mut ui, "hidden");
    pump(&mut ui, &mut app);
    wait(&mut ui, &mut app, 200);
    assert!(says(&mut ui, "hidden words"));
    click(&mut ui, "Close");
    pump(&mut ui, &mut app);
    assert!(!says(&mut ui, "hidden words"), "it closes again with the bar");
}

#[test]
fn find_says_when_it_finds_nothing() {
    let (mut ui, mut app) = idle(vec![agent("i", 1, "Words")]);
    app.handle(&mut ui, Event::UnhandledKey { key: Key::Character('f'), mods: Mods(Mods::SUPER) });
    pump(&mut ui, &mut app);
    type_text(&mut ui, "absent");
    pump(&mut ui, &mut app);
    wait(&mut ui, &mut app, 200);
    assert!(has_label(&mut ui, "No matches"));
}

#[test]
fn find_looks_through_earlier_pages_too_and_opens_what_it_finds_there() {
    let (mut ui, mut app) = one_task(session("a", 1, "First", "idle", json!({})));
    app.news(&mut ui, page(vec![agent("i9", 9, "The word is here")], true));
    pump(&mut ui, &mut app);
    app.handle(&mut ui, Event::UnhandledKey { key: Key::Character('f'), mods: Mods(Mods::SUPER) });
    pump(&mut ui, &mut app);
    type_text(&mut ui, "word");
    pump(&mut ui, &mut app);
    let requests = wait(&mut ui, &mut app, 200);
    assert!(asks(&requests, |call| matches!(call, Api::Items { session, query } if session == "a" && query.before_ord == Some(9) && query.kinds == "userMessage,agentMessage")), "{requests:?}");
    assert!(has_label(&mut ui, "1 of 1+"));
    let earlier = Page { epoch: 1, head_seq: 5, items: vec![agent("i2", 2, "An earlier word")], has_more: false, ..Page::default() };
    app.news(&mut ui, News::Answer(Answer::Items { session: "a".into(), page: earlier }));
    pump(&mut ui, &mut app);
    assert!(has_label(&mut ui, "1 of 2"));
    click(&mut ui, "Next");
    let requests = pump(&mut ui, &mut app);
    assert!(requests.contains(&Request::OpenAt { session: "a".into(), item: "i2".into() }), "{requests:?}");
}

#[test]
fn webbs_thread_hides_what_settings_says_and_keeps_what_the_user_said() {
    let row = session("a", 1, "Webb", "idle", json!({"ext": {"agent": {"name": "webb"}}}));
    let (mut ui, mut app) = one_task(row);
    let requests = pump(&mut ui, &mut app);
    let _ = requests;
    let thought = item(json!({"id": "r", "ord": 2, "seq": 2, "kind": "reasoning", "status": "completed", "text": "Thought"}));
    let wake = item(json!({"id": "w", "ord": 3, "seq": 3, "kind": "userMessage", "origin": "system", "sender": "webb3", "status": "completed", "content": [{"type": "text", "text": "<webb3-wake id=\"1\">time</webb3-wake>"}]}));
    app.news(&mut ui, page(vec![user("u", 1, "Hello"), thought, wake, tool("t", 4, "completed")], false));
    pump(&mut ui, &mut app);
    assert!(says(&mut ui, "Thinking") && says(&mut ui, "Wake-up") && says(&mut ui, "run t"), "all shows until Settings says");
    let display = oscar_webb3::api::WebbDisplay::parse(&json!({"internal": true, "categories": {"thinking": false, "tools": false, "events": true}}));
    app.news(&mut ui, News::Answer(Answer::WebbDisplay(display)));
    pump(&mut ui, &mut app);
    assert!(says(&mut ui, "Hello"));
    assert!(says(&mut ui, "Wake-up"));
    assert!(!says(&mut ui, "Thinking"));
    assert!(!says(&mut ui, "run t"));
    // Thinking as it's written hides too.
    app.news(&mut ui, delta("s", "reasoning", "More", Some(0)));
    wait(&mut ui, &mut app, 40);
    assert!(!says(&mut ui, "Thinking"));
    // A change of mind brings it back, and what isn't for this thread doesn't count.
    let requests = {
        app.news(&mut ui, News::Settings("webb-read".into()));
        pump(&mut ui, &mut app)
    };
    assert!(!asks(&requests, |call| matches!(call, Api::WebbDisplay)));
    let requests = {
        app.news(&mut ui, News::Settings("webb-display".into()));
        pump(&mut ui, &mut app)
    };
    assert!(asks(&requests, |call| matches!(call, Api::WebbDisplay)));
    app.news(&mut ui, News::Answer(Answer::WebbDisplay(oscar_webb3::api::WebbDisplay::parse(&json!({"internal": true})))));
    pump(&mut ui, &mut app);
    assert!(says(&mut ui, "run t"));
}

#[test]
fn another_tasks_display_is_not_filtered() {
    let (mut ui, mut app) = idle(vec![tool("t", 1, "completed")]);
    let display = oscar_webb3::api::WebbDisplay::parse(&json!({"internal": false}));
    app.news(&mut ui, News::Answer(Answer::WebbDisplay(display)));
    pump(&mut ui, &mut app);
    assert!(says(&mut ui, "run t"));
}

#[test]
fn a_reply_can_be_reviewed_with_more_after_it() {
    let items = vec![agent("reply", 1, "All done"), tool("t", 2, "completed")];
    let row = session("a", 1, "First", "idle", json!({"reviewed": false, "finalItemId": "reply"}));
    let (mut ui, mut app) = one_task(row);
    app.news(&mut ui, page(items, false));
    pump(&mut ui, &mut app);
    wait(&mut ui, &mut app, 200);
    let requests = wait(&mut ui, &mut app, 900);
    assert!(requests.contains(&Request::Reviewed { session: "a".into(), item: "reply".into() }), "{requests:?}");
}

#[test]
fn a_reply_scrolled_past_is_not_reviewed() {
    let mut items = vec![agent("reply", 1, "All done")];
    items.extend((2..80).map(|n| agent(&format!("i{n}"), n, "More words")));
    let row = session("a", 1, "First", "idle", json!({"reviewed": false, "finalItemId": "reply"}));
    let (mut ui, mut app) = one_task(row);
    app.news(&mut ui, page(items, false));
    pump(&mut ui, &mut app);
    wait(&mut ui, &mut app, 200);
    let requests = wait(&mut ui, &mut app, 900);
    assert!(requests.is_empty(), "{requests:?}");
    let scroll = app.transcript_scroll();
    ui.update(scroll, |scroll, cx| scroll.scroll_to(cx, 0));
    pump(&mut ui, &mut app);
    wait(&mut ui, &mut app, 200);
    let requests = wait(&mut ui, &mut app, 900);
    assert!(requests.contains(&Request::Reviewed { session: "a".into(), item: "reply".into() }), "{requests:?}");
    let parsed = Session::parse(&session("a", 1, "F", "idle", json!({}))).unwrap();
    assert!(parsed.reviewed);
}

/// Every tool an agent can get, as `web/test/agent-tools.json` lists them. Each must read as words.
const AGENT_TOOLS: [&str; 56] = [
    "acknowledge_apple_crash", "acknowledge_task_delivery", "add_todo", "ask_user", "call_user", "cancel_wake", "classify_final", "create_scout", "download_file",
    "find_in_task", "get_file", "get_inbox_item", "get_todo", "get_transcript", "list_files", "list_inbox", "list_machines", "list_projects", "list_scouts", "list_tasks",
    "list_todos", "list_wakes", "merge_todos", "message_user", "notes_delete", "notes_list", "notes_read", "notes_search", "notes_write", "pause_scout", "post",
    "publish_scout_health", "read_board", "read_items", "read_task", "recover_task_delivery", "remove_scout", "rename_task", "report", "resolve_todo", "respond_inbox",
    "resume_scout", "retry_start", "review_todos", "run_inbox_proposal", "say", "scout_health", "search", "send_message", "share_file", "spawn_agent", "stop_task",
    "update_scout", "update_todo", "wait_tasks", "wake_me",
];

fn tool_call(name: &str, server: &str, input: serde_json::Value, data: serde_json::Value, output: Option<&str>) -> oscar_webb3::api::ToolCall {
    let mut call = json!({"callId": name, "tool": {"kind": "mcp", "name": format!("mcp__{server}__{name}"), "server": server}, "title": name, "input": input, "data": data});
    if let Some(output) = output {
        call["output"] = json!({"parts": [{"type": "text", "text": output}]});
    }
    let item = item(json!({"id": name, "ord": 1, "seq": 1, "kind": "toolCall", "status": "completed", "call": call}));
    match item.body {
        oscar_webb3::api::ItemBody::Tool(call) => call,
        _ => unreachable!(),
    }
}
fn title_of(name: &str, input: serde_json::Value, data: serde_json::Value) -> String {
    let intl = oscar_intl::Intl::new(&["en"]);
    let title = oscar_webb3::transcript::agent_title(&tool_call(name, "webb3", input, data, None), &intl);
    title.replace(['\u{2068}', '\u{2069}'], "")
}

#[test]
fn every_agent_tool_has_a_card_or_a_title_of_its_own() {
    let intl = oscar_intl::Intl::new(&["en"]);
    for name in AGENT_TOOLS {
        for server in ["webb3", "plugin_webb3_webb3"] {
            let call = tool_call(name, server, json!({}), serde_json::Value::Null, None);
            if !oscar_webb3::transcript::is_agent_action(&call) {
                let title = oscar_webb3::transcript::agent_title(&call, &intl);
                assert_ne!(title, name, "{name} has no title");
                assert!(!title.contains(['{', '}']), "{name}: {title}");
            }
        }
    }
}

#[test]
fn every_agent_tool_shows_something_with_no_data_and_never_its_raw_input() {
    let calls: Vec<_> = AGENT_TOOLS.iter().map(|name| webb3_tool(name, name, "completed", json!({"secret": "UNSHOWN"}), serde_json::Value::Null)).collect();
    let (mut ui, app) = idle(calls);
    let text = transcript_text(&mut ui);
    assert!(!text.contains("UNSHOWN") && !text.contains('{'), "{text}");
    for name in AGENT_TOOLS {
        assert!(ui.get(app.transcript()).unwrap().section_rect(name).is_some(), "{name} shows nothing");
    }
}

#[test]
fn a_task_by_number_reads_as_words() {
    assert_eq!(title_of("read_task", json!({"task": "1329"}), serde_json::Value::Null), "Read #1329");
    assert_eq!(title_of("scout_health", json!({}), serde_json::Value::Null), "Scout health summary");
    assert_eq!(title_of("publish_scout_health", json!({}), serde_json::Value::Null), "Recorded Scout check metadata");
    assert_eq!(title_of("acknowledge_apple_crash", json!({}), serde_json::Value::Null), "Acknowledged crash check");
    assert_eq!(title_of("wake_me", json!({"inMinutes": 180}), serde_json::Value::Null), "Wake-up in 3h");
    assert_eq!(title_of("list_tasks", json!({"query": "fuses", "mine": true}), serde_json::Value::Null), "Your tasks matching “fuses”");
    assert_eq!(title_of("add_todo", json!({"title": "Renew"}), json!({"ref": "A12", "title": "Renew the cert"})), "Added To-do A12 Renew the cert");
    assert_eq!(title_of("merge_todos", json!({"todo": 3, "into": 4}), serde_json::Value::Null), "Merged To-do A3 into A4");
}

#[test]
fn an_acknowledgment_says_only_its_title_but_keeps_what_it_was_given() {
    for output in ["Reading acknowledged.", "Reading acknowledged. Requested work remains separate."] {
        let saved = item(json!({"id": "k", "ord": 1, "seq": 1, "kind": "toolCall", "status": "completed",
            "call": {"callId": "k", "tool": {"kind": "mcp", "name": "mcp__webb3__acknowledge_task_delivery", "server": "webb3"}, "title": "ack",
                     "input": {"deliveryId": "d"}, "output": {"parts": [{"type": "text", "text": output}]}}}));
        let (mut ui, mut app) = idle(vec![saved]);
        assert!(shows(&mut ui, "webb3 Acknowledged reading a handoff"));
        use_control(&mut ui, &mut app, "webb3 Acknowledged reading a handoff");
        assert!(!says(&mut ui, "Reading acknowledged"));
        assert!(says(&mut ui, "Input"));
    }
}

#[test]
fn inbox_tools_show_content_and_receipts_without_raw_values() {
    let detail = json!({"item": {"ref": "inbox:ask", "id": "ask", "text": "Review **the build**.", "classification": "question",
        "questions": [{"id": "q", "question": "Which build?", "allowsText": true, "options": [{"label": "Existing", "description": "Keep this build", "value": "opaque-value"}]}]}});
    let (mut ui, mut app) = idle(vec![webb3_tool("g", "get_inbox_item", "completed", json!({}), detail)]);
    use_control(&mut ui, &mut app, "webb3 Read Inbox item · question");
    assert!(says(&mut ui, "Which build?"));
    assert!(says(&mut ui, "Existing · Keep this build"));
    assert!(says(&mut ui, "You can write an answer."));
    assert!(says(&mut ui, "Open Inbox item"));
    assert!(!says(&mut ui, "opaque-value"));
    let response = json!({"responseRecorded": true, "item": {"ref": "inbox:ask"}, "delivery": {"state": "failed", "error": "Task unavailable"}});
    let (mut ui, mut app) = idle(vec![webb3_tool("r", "respond_inbox", "completed", json!({}), response)]);
    use_control(&mut ui, &mut app, "webb3 Respond to Inbox item · Needs attention");
    assert!(says(&mut ui, "Task unavailable"));
    let work = json!({"ordinaryCounts": {"total": 1}, "tasks": [{"id": "child", "title": "Build", "status": "working"}],
                      "coordinators": [{"id": "webb", "title": "Webb", "status": "idle", "coordination": {"activity": "waiting_on_tasks"}}], "residents": []});
    let (mut ui, mut app) = idle(vec![webb3_tool("l", "list_tasks", "completed", json!({}), work)]);
    use_control(&mut ui, &mut app, "webb3 Active tasks · 1 active task");
    assert!(says(&mut ui, "waiting on tasks"));
    assert!(!says(&mut ui, "idle"));
}

#[test]
fn machines_show_friendly_names_with_the_registered_ones() {
    let data = json!({"machines": [{"id": "stable-id", "name": "registered-worker", "displayName": "Friendly worker", "online": true, "harnesses": [{"harness": "codex"}]}]});
    let (mut ui, mut app) = idle(vec![webb3_tool("m", "list_machines", "completed", json!({}), data)]);
    use_control(&mut ui, &mut app, "webb3 Machines · Friendly worker");
    assert!(says(&mut ui, "Friendly worker · registered-worker · online · Codex"));
}

#[test]
fn a_message_the_server_did_not_send_says_so() {
    let (mut ui, _app) = idle(vec![webb3_tool("u", "message_user", "completed", json!({"text": "Paused."}), json!({"status": "exists", "approval": "r1"}))]);
    assert!(says(&mut ui, "Not sent"));
    assert!(!says(&mut ui, "Delivery unconfirmed"));
    let (mut ui, _app) = idle(vec![webb3_tool("u", "message_user", "completed", json!({"text": "Paused."}), serde_json::Value::Null)]);
    assert!(says(&mut ui, "Delivery unconfirmed"));
}

fn shaped(ui: &oscar_ui::Ui<oscar_ui::Headless>, app: &oscar_webb3::App) -> u64 {
    ui.get(app.transcript()).unwrap().shaped()
}

#[test]
fn a_growing_paragraph_shapes_only_itself_however_long_the_conversation() {
    let items: Vec<_> = (0..300).map(|n| agent(&format!("i{n}"), n, "Words")).collect();
    let (mut ui, mut app) = working(items);
    app.news(&mut ui, delta("s", "text", "One paragraph.\n\nAnother", Some(0)));
    next(&mut ui, &mut app);
    let before = shaped(&ui, &app);
    app.news(&mut ui, delta("s", "text", " growing", Some(23)));
    next(&mut ui, &mut app);
    assert_eq!(shaped(&ui, &app), before + 1);
}

#[test]
fn many_deltas_in_a_frame_are_drawn_once() {
    let (mut ui, mut app) = working(vec![]);
    app.news(&mut ui, delta("s", "text", "One", Some(0)));
    next(&mut ui, &mut app);
    let before = shaped(&ui, &app);
    for at in 0..20 {
        app.news(&mut ui, delta("s", "text", "x", Some(3 + at)));
    }
    pump(&mut ui, &mut app);
    assert_eq!(shaped(&ui, &app), before);
    next(&mut ui, &mut app);
    assert_eq!(shaped(&ui, &app), before + 1);
}

#[test]
fn a_reply_that_lands_keeps_what_was_shaped_while_it_was_written() {
    let (mut ui, mut app) = working(vec![]);
    let words = "One paragraph here.\n\nAnother paragraph there.\n\nAnd a third.";
    app.news(&mut ui, delta("s", "text", words, Some(0)));
    next(&mut ui, &mut app);
    let before = shaped(&ui, &app);
    let reply = item(json!({"id": "r", "ord": 1, "seq": 1, "kind": "agentMessage", "status": "completed", "streamId": "s", "content": [{"type": "text", "text": words}]}));
    app.news(&mut ui, News::Item("a".into(), reply));
    ui.frame().unwrap();
    assert!(shaped(&ui, &app) <= before + 1, "only its heading, which says more once it's whole");
    assert_eq!(transcript_text(&mut ui).matches("Another paragraph").count(), 1);
    assert!(ui.get(app.transcript()).unwrap().section_rect("r").is_some());
}

#[test]
fn a_row_open_on_what_is_being_thought_stays_open_on_the_item() {
    let (mut ui, mut app) = working(vec![]);
    app.news(&mut ui, delta("t", "reasoning", "Deep thought", Some(0)));
    next(&mut ui, &mut app);
    use_control(&mut ui, &mut app, "Thinking");
    assert!(shows(&mut ui, "Deep thought"));
    let done = item(json!({"id": "t2", "ord": 1, "seq": 1, "kind": "reasoning", "status": "completed", "streamId": "t", "text": "Deep thought"}));
    app.news(&mut ui, News::Item("a".into(), done));
    assert!(shows(&mut ui, "Deep thought"));
}

#[test]
fn the_header_fits_the_smallest_window_however_long_what_it_says() {
    let (mut ui, mut app) = opened();
    ui.backend_mut().pending.push_back(oscar_ui::BackendEvent::Resize { width: oscar_webb3::MIN_WIDTH, height: oscar_webb3::MIN_HEIGHT });
    pump(&mut ui, &mut app);
    let row = session("a", 7, &"A very long title ".repeat(10), "running", json!({
        "machineDisplayName": "A machine with a long name", "cwd": format!("/srv/{}", "deep/".repeat(40)), "gitBranch": "feature/".repeat(10), "model": "a-model-name-of-some-length"}));
    app.news(&mut ui, lists(vec![row], vec![], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    for info in ui.describe() {
        if info.shown && matches!(info.role, Role::Label) && info.rect.w != 0 {
            assert!(info.rect.x + info.rect.w as i32 <= oscar_webb3::MIN_WIDTH as i32, "{} at {:?}", info.name, info.rect);
        }
    }
    let send = ui.find(Role::TextField, "Message").unwrap().rect;
    assert!(send.y + send.h as i32 <= oscar_webb3::MIN_HEIGHT as i32, "{send:?}");
}
