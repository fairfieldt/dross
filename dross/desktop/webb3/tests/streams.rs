//! Text as it's written, with the web client's own cases (web/test/streams.test.mjs).
use oscar_webb3::{
    api::{Delta, Item},
    streams::{Stream, Streams, replaces},
};
use serde_json::{Value, json};

fn delta(stream: &str, kind: &str, text: &str, off: Option<i64>) -> Delta {
    let mut value = json!({"session": "test", "stream": stream, "kind": kind, "text": text});
    if let Some(off) = off {
        value["off"] = json!(off);
    }
    Delta::parse(&value).unwrap()
}
fn item(fields: Value) -> Item {
    Item::parse(&fields).unwrap()
}
fn message(id: &str, status: &str, text: &str) -> Item {
    item(json!({"id": id, "ord": 1, "seq": 1, "kind": "agentMessage", "status": status, "content": [{"type": "text", "text": text}]}))
}
/// What the delta would make of a stream of its own.
fn stream_of(delta: &Delta) -> Stream {
    let mut streams = Streams::default();
    streams.receive(delta);
    streams.get(&delta.stream).unwrap().clone()
}

const WORDS: &str = "The opening words";

#[test]
fn native_ids_keep_equal_text_in_unrelated_codex_items_from_retiring_the_stream() {
    let stream = stream_of(&delta("reply", "text", WORDS, None));
    assert!(replaces(&message("reply", "completed", WORDS), &stream, Some("codex")));
    assert!(!replaces(&message("earlier", "completed", WORDS), &stream, Some("codex")));
    for status in ["pending", "running"] {
        assert!(!replaces(&message("reply", status, WORDS), &stream, Some("codex")));
    }
    let thinking = item(json!({"id": "reply", "ord": 1, "seq": 1, "kind": "reasoning", "status": "completed", "text": WORDS}));
    assert!(!replaces(&thinking, &stream, Some("codex")));
}

#[test]
fn claude_block_ids_retire_partial_or_redacted_streams_without_matching_unrelated_text() {
    let with_id = |status: &str, stream: &str, kind: &str| {
        item(json!({"id": "transcript-uuid", "ord": 1, "seq": 1, "kind": kind, "status": status, "streamId": stream, "content": [{"type": "text", "text": WORDS}]}))
    };
    let tail = stream_of(&delta("msg_1:1", "text", "words", None));
    assert!(replaces(&with_id("completed", "msg_1:1", "agentMessage"), &tail, Some("claude")));
    assert!(!replaces(&with_id("completed", "msg_1:1", "agentMessage"), &stream_of(&delta("msg_other:1", "text", WORDS, None)), Some("claude")));
    assert!(!replaces(&with_id("running", "msg_1:1", "agentMessage"), &tail, Some("claude")));
    let redacted = item(json!({"id": "t", "ord": 1, "seq": 1, "kind": "reasoning", "status": "completed", "streamId": "msg_1:0", "text": "", "redacted": true}));
    assert!(replaces(&redacted, &stream_of(&delta("msg_1:0", "reasoning", WORDS, None)), Some("claude")));
}

#[test]
fn claude_and_pi_replace_only_a_complete_matching_block_of_the_same_kind() {
    let saved = message("transcript-id", "completed", WORDS);
    for harness in ["claude", "pi"] {
        let harness = Some(harness);
        assert!(replaces(&saved, &stream_of(&delta("reply", "text", WORDS, None)), harness));
        assert!(!replaces(&saved, &stream_of(&delta("reply", "text", "The opening", None)), harness));
        assert!(!replaces(&saved, &stream_of(&delta("reply", "text", "opening words", None)), harness));
        assert!(!replaces(&saved, &stream_of(&delta("reply", "text", "", None)), harness));
        assert!(!replaces(&saved, &stream_of(&delta("reply", "reasoning", WORDS, None)), harness));
        assert!(!replaces(&message("transcript-id", "running", WORDS), &stream_of(&delta("reply", "text", WORDS, None)), harness));
        assert!(replaces(&message("transcript-id", "completed", &format!("\n{WORDS}  ")), &stream_of(&delta("reply", "text", WORDS, None)), harness));
        let summary = item(json!({"id": "thinking", "ord": 1, "seq": 1, "kind": "reasoning", "status": "completed", "summary": ["First", "Second"]}));
        assert!(replaces(&summary, &stream_of(&delta("reply", "reasoning", "First\n\nSecond", None)), harness));
    }
    assert!(!replaces(&saved, &stream_of(&delta("reply", "text", WORDS, None)), None));
}

#[test]
fn tool_output_is_retired_by_its_own_item_or_call_id() {
    let tool = |id: &str, call: &str| item(json!({"id": id, "ord": 1, "seq": 1, "kind": "toolCall", "status": "running", "call": {"callId": call, "tool": {"kind": "exec", "name": "Bash"}, "title": "t"}}));
    let output = stream_of(&delta("reply", "output", WORDS, None));
    assert!(replaces(&tool("tool-item", "reply"), &output, Some("claude")));
    assert!(replaces(&tool("reply", ""), &output, Some("codex")));
    assert!(!replaces(&tool("tool-item", "other"), &output, Some("codex")));
    assert!(!replaces(&tool("tool-item", "reply"), &stream_of(&delta("reply", "text", WORDS, None)), Some("claude")));
}

const REPLY: &str = "Yes—**everything you called out is in scope**, and I just verified both tasks are running.

**#1329 — webb3 system/UI fixes**
- Skip routine harness permission prompts by default.
- No redundant launch approval when you already requested the work.
- Readable rendering for **all** our MCP tools.
- No raw XML in iOS push notifications.
- Internal events must not appear as messages from you.

**#1332 — your GitHub-issues Scout**
- Set up the actual monitoring using Scouts, coordinated with #1329.

I’ll report what’s actually deployed and verified.";

/// A client's stream state, driven as the transcript drives it.
struct Client {
    harness: Option<&'static str>,
    streams: Streams,
    saved: Vec<Item>,
}
impl Client {
    fn new(harness: &'static str) -> Self {
        Self { harness: Some(harness), streams: Streams::default(), saved: Vec::new() }
    }
    /// What's replaced doesn't come back.
    fn drop_replaced(&mut self) {
        let harness = self.harness;
        let gone: Vec<String> = self.streams.open().iter().filter(|s| self.saved.iter().any(|it| !it.unfinished() && replaces(it, s, harness))).map(|s| s.id.clone()).collect();
        self.streams.end(gone.iter().map(String::as_str));
    }
    fn delta(&mut self, delta: &Delta) {
        self.streams.receive(delta);
        self.drop_replaced();
    }
    fn snapshot(&mut self, open: &[Delta]) {
        self.streams.snapshot(open);
        self.drop_replaced();
    }
    fn ended(&mut self, ids: &[&str]) {
        self.streams.end(ids.iter().copied());
    }
    fn items(&mut self, items: Vec<Item>) {
        for item in items {
            self.streams.retire(&item, self.harness);
            self.saved.push(item);
        }
    }
    /// What shows below the items.
    fn shown(&self) -> Vec<String> {
        self.streams.open().iter().filter(|s| s.shown()).map(|s| s.text.clone()).collect()
    }
    fn is_prefix(&self, full: &str, at: &str) {
        let shown = self.shown();
        assert!(shown.len() <= 1, "{at}: {} of them", shown.len());
        if let Some(text) = shown.first() {
            assert!(full.starts_with(text.as_str()), "{at}: shows {text:?}");
        }
    }
}

/// A text in UTF-16 units, as the server cuts it.
fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}
/// The reply in chunks with the server's offsets.
fn chunks(text: &str, stream: &str, size: usize) -> Vec<Delta> {
    let all = units(text);
    let mut out = Vec::new();
    let mut off = 0;
    while off < all.len() {
        let mut end = (off + size).min(all.len());
        // Whole scalars: JSON can't carry half of one.
        while end < all.len() && (0xdc00..0xe000).contains(&all[end]) {
            end += 1;
        }
        out.push(delta(stream, "text", &String::from_utf16(&all[off..end]).unwrap(), Some(off as i64)));
        off = end;
    }
    out
}
fn up_to(text: &str, end: i64) -> String {
    String::from_utf16(&units(text)[..end as usize]).unwrap()
}

#[test]
fn a_reply_streamed_in_order_shows_its_whole_prefix_at_every_update() {
    let mut c = Client::new("pi");
    for (at, d) in chunks(REPLY, "7:3:1", 9).iter().enumerate() {
        c.delta(d);
        c.is_prefix(REPLY, &format!("chunk {at}"));
        assert_eq!(c.shown()[0], up_to(REPLY, d.off.unwrap() + units(&d.text).len() as i64));
    }
}

#[test]
fn opening_the_thread_mid_reply_never_shows_it_starting_midway() {
    let parts = chunks(REPLY, "7:3:1", 9);
    let cut = parts.iter().position(|d| d.text.contains("MCP")).unwrap();
    let so_far = up_to(REPLY, parts[cut].off.unwrap());
    let snapshot = delta("7:3:1", "text", &so_far, Some(0));
    for snapshot_first in [true, false] {
        let mut c = Client::new("pi");
        if snapshot_first {
            c.snapshot(std::slice::from_ref(&snapshot));
        }
        for d in &parts[cut - 3..cut + 2] {
            c.delta(d);
            c.is_prefix(REPLY, "joining");
        }
        if !snapshot_first {
            assert!(c.shown().is_empty(), "a stream joined midway stays hidden until its start arrives");
            c.snapshot(std::slice::from_ref(&snapshot));
        }
        c.is_prefix(REPLY, "after");
        for d in &parts[cut + 2..] {
            c.delta(d);
            c.is_prefix(REPLY, "the rest");
        }
        assert_eq!(c.shown(), [REPLY]);
    }
}

#[test]
fn repeated_overlapping_batched_and_gapped_deltas_keep_the_prefix_intact() {
    let parts = chunks(REPLY, "7:3:1", 9);
    let mut c = Client::new("pi");
    for (at, d) in parts.iter().enumerate() {
        if at % 5 == 0 {
            c.delta(&parts[at.saturating_sub(2)]);
        }
        let off = d.off.unwrap();
        if at % 7 == 3 && off >= 4 {
            let from = (off - 4) as usize;
            let to = off as usize + units(&d.text).len();
            if let Ok(text) = String::from_utf16(&units(REPLY)[from..to]) {
                c.delta(&delta("7:3:1", "text", &text, Some(off - 4)));
            }
        }
        if at % 11 == 6 && at + 3 < parts.len() {
            c.delta(&parts[at + 3]);
        }
        c.delta(d);
        c.is_prefix(REPLY, &format!("chunk {at}"));
    }
    // A reconnect's snapshot fills what the gaps dropped.
    c.snapshot(&[delta("7:3:1", "text", REPLY, Some(0))]);
    assert_eq!(c.shown(), [REPLY]);
}

#[test]
fn a_finished_reply_leaves_no_copy_below_the_next_message_even_with_late_deltas() {
    let mut c = Client::new("pi");
    let a = chunks(REPLY, "7:3:1", 9);
    for d in &a[..a.len() - 1] {
        c.delta(d);
    }
    c.ended(&["7:3:1"]);
    c.is_prefix(REPLY, "ended, before its item");
    c.items(vec![message("a1:1", "completed", REPLY)]);
    assert!(c.shown().is_empty());
    c.items(vec![item(json!({"id": "b", "ord": 2, "seq": 2, "kind": "userMessage", "status": "completed", "content": [{"type": "text", "text": "oh and yeah"}]}))]);
    // Late and replayed events for it, singly and from a reconnect's snapshot.
    c.delta(a.last().unwrap());
    for d in &a[a.len() / 2..] {
        c.delta(d);
    }
    c.snapshot(&[]);
    assert!(c.shown().is_empty());
    // The next reply streams on its own.
    let next = "Got it — that suffix should not be there.";
    for d in chunks(next, "7:4:1", 9) {
        c.delta(&d);
        c.delta(&a[5]);
        c.is_prefix(next, "the next reply");
    }
    c.snapshot(&[delta("7:4:1", "text", next, Some(0))]);
    assert_eq!(c.shown(), [next]);
}

#[test]
fn a_reply_that_ends_while_disconnected_goes_away_when_the_snapshot_omits_it() {
    let mut c = Client::new("pi");
    for d in &chunks(REPLY, "7:3:1", 9)[..10] {
        c.delta(d);
    }
    c.snapshot(&[]);
    c.items(vec![message("a1:1", "completed", REPLY)]);
    assert!(c.shown().is_empty());
}

#[test]
fn pi_text_split_over_content_parts_is_retired_with_its_turn() {
    let mut c = Client::new("pi");
    c.delta(&delta("7:3:1", "text", "Lighting lives in ", Some(0)));
    c.delta(&delta("7:3:2", "text", "`src/light.c`.", Some(0)));
    c.items(vec![message("a2:1", "completed", "Lighting lives in `src/light.c`.")]);
    assert_eq!(c.shown().len(), 2, "neither part matches the joined item");
    c.ended(&["7:3:1", "7:3:2"]);
    assert!(c.shown().is_empty());
}

#[test]
fn streams_already_in_the_transcript_are_not_revived_by_a_snapshot() {
    let mut c = Client::new("pi");
    c.items(vec![message("a1:1", "completed", "First message.")]);
    c.snapshot(&[delta("7:3:1", "text", "First message.", Some(0))]);
    assert!(c.shown().is_empty());
}

#[test]
fn completion_after_the_last_saved_item_retires_an_unsaved_codex_fragment_immediately() {
    let mut c = Client::new("codex");
    let text = "The Windows 52 source pin is ready. I’ll build the signed package from that exact commit on the host;";
    c.delta(&delta("unsaved-attempt", "text", text, Some(0)));
    c.items(vec![item(json!({"id": "build", "ord": 1, "seq": 1, "kind": "toolCall", "status": "completed", "call": {"callId": "build", "tool": {"kind": "exec", "name": "Bash"}, "title": "t"}}))]);
    c.ended(&["unsaved-attempt"]);
    assert!(c.shown().is_empty());
    c.delta(&delta("unsaved-attempt", "text", text, Some(0)));
    assert!(c.shown().is_empty(), "late tokens can't resurrect a completed item");
}

#[test]
fn an_authoritative_empty_reconnect_snapshot_retires_a_fragment_without_another_item() {
    let mut c = Client::new("codex");
    c.delta(&delta("reply", "text", WORDS, Some(0)));
    c.snapshot(&[]);
    assert!(c.shown().is_empty());
}

#[test]
fn output_with_no_offsets_only_grows_and_a_snapshot_leaves_it() {
    let mut streams = Streams::default();
    streams.receive(&delta("o", "output", "one", None));
    streams.receive(&delta("o", "output", " two", None));
    assert_eq!(streams.get("o").unwrap().text, "one two");
    assert!(streams.snapshot(&[]).0.is_empty());
    assert!(streams.get("o").is_some());
}

#[test]
fn an_earlier_start_takes_the_stream_back_to_it() {
    let mut streams = Streams::default();
    streams.receive(&delta("s", "text", "world", Some(6)));
    assert!(!streams.get("s").unwrap().shown());
    streams.receive(&delta("s", "text", "hello wo", Some(0)));
    let stream = streams.get("s").unwrap();
    assert!(stream.shown());
    assert_eq!(stream.text, "hello world");
}

#[test]
fn offsets_in_the_middle_of_a_pair_do_not_panic() {
    let mut streams = Streams::default();
    streams.receive(&delta("s", "text", "😀😀", Some(0)));
    streams.receive(&delta("s", "text", "xxxx", Some(1)));
    assert_eq!(streams.get("s").unwrap().text, "xxxx");
    // It goes on counting from what it has.
    streams.receive(&delta("s", "text", "y", Some(4)));
    assert_eq!(streams.get("s").unwrap().text, "xxxxy");
}
