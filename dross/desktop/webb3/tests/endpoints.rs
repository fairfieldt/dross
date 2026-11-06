//! What each request sends, and how each reply is read. The server's own routes are in `crates/server/src/main.rs`.
use oscar_webb3::{
    api::{Session, ProposalStart},
    endpoints::*,
    rules::{Mode, TaskFilter},
};
use serde_json::{Value, json};

#[track_caller]
fn sends(call: Api, method: &str, path: &str, body: Option<Value>) {
    let step = call.step();
    assert_eq!((step.method, step.path.as_str()), (method, path));
    assert_eq!(step.body, body);
}

#[test]
fn a_list_of_tasks_is_narrowed_on_the_server() {
    let list = |filter: TaskFilter| sessions_path(&filter);
    assert_eq!(list(TaskFilter::default()), "/api/sessions?archived=false&kind=tasks&limit=200");
    assert_eq!(list(TaskFilter { mode: Mode::Agents, ..TaskFilter::default() }), "/api/sessions?archived=false&kind=agents&limit=200");
    assert_eq!(list(TaskFilter { mode: Mode::Archived, ..TaskFilter::default() }), "/api/sessions?archived=true&limit=200", "both kinds, as on the web");
    let filter = TaskFilter { mode: Mode::Tasks, query: "  a b ".into(), machine: "m:1".into(), harness: "claude".into() };
    assert_eq!(list(filter), "/api/sessions?archived=false&kind=tasks&limit=200&machine=m:1&harness=claude&q=a%20b");
}

#[test]
fn tasks() {
    sends(Api::Auth, "GET", "/api/auth", None);
    sends(Api::Sessions(TaskFilter::default()), "GET", "/api/sessions?archived=false&kind=tasks&limit=200", None);
    sends(Api::Children("a b".into()), "GET", "/api/sessions?parent=a%20b&limit=200", None);
    sends(Api::Session("claude:1".into()), "GET", "/api/sessions/claude:1", None);
    sends(Api::Archive { session: "s".into(), archived: true }, "POST", "/api/sessions/s/archive", Some(json!({"archived": true})));
    sends(Api::Commands("s".into()), "GET", "/api/sessions/s/commands", None);
    sends(Api::Command("c".into()), "GET", "/api/commands/c", None);
    sends(Api::StartRequest("c".into()), "GET", "/api/start-requests/c", None);
    sends(Api::Search("a&b".into()), "GET", "/api/search?q=a%26b", None);
    sends(
        Api::RetryClaudeAuth { command: "c".into(), use_saved_login: true, client_id: "k".into() },
        "POST",
        "/api/commands/c/retry-claude-auth",
        Some(json!({"useSavedLogin": true, "clientMessageId": "k"})),
    );
}

#[test]
fn commands_to_a_task() {
    let options = TaskOptions { model: Some("opus".into()), effort: None, permission_mode: Some("plan".into()), fast_mode: Some(false) };
    sends(
        Api::Configure { session: "s".into(), options: options.clone(), client_id: "k".into() },
        "POST",
        "/api/sessions/s/commands",
        Some(json!({"kind": "configure", "payload": {"model": "opus", "permissionMode": "plan", "fastMode": false}, "clientMessageId": "k"})),
    );
    sends(
        Api::Unsend { session: "s".into(), message: "m".into(), client_id: "k".into() },
        "POST",
        "/api/sessions/s/commands",
        Some(json!({"kind": "unsend", "payload": {"messageId": "m"}, "clientMessageId": "k"})),
    );
    sends(
        Api::SendNow { session: "s".into(), message: "m".into(), client_id: "k".into() },
        "POST",
        "/api/sessions/s/commands",
        Some(json!({"kind": "interrupt", "payload": {"sendNow": "m"}, "clientMessageId": "k"})),
    );
    let message = Message {
        content: vec![
            OutPart::Text("hi".into()),
            OutPart::Image { blob: "b".into(), media_type: "image/png".into(), name: Some("a.png".into()) },
            OutPart::File { blob: "c".into(), media_type: "text/plain".into(), name: None },
        ],
        pastes: vec![Paste { start: 0, end: 2, line_breaks: 1, name: "Pasted".into() }],
        options,
    };
    sends(
        Api::SendMessage { session: "s".into(), message: Box::new(message), client_id: "k".into() },
        "POST",
        "/api/sessions/s/commands",
        Some(json!({"kind": "send", "clientMessageId": "k", "payload": {
            "delivery": "auto", "model": "opus", "permissionMode": "plan", "fastMode": false,
            "content": [{"type": "text", "text": "hi"}, {"type": "image", "blob": "b", "mediaType": "image/png", "name": "a.png"}, {"type": "file", "blob": "c", "mediaType": "text/plain"}],
            "pastes": [{"start": 0, "end": 2, "lineBreaks": 1, "name": "Pasted"}],
        }})),
    );
}

#[test]
fn starting_a_task() {
    let plain = NewSession { machine: "m".into(), harness: "h".into(), folder: "/w".into(), prompt: "p".into(), client_id: "k".into(), ..NewSession::default() };
    sends(Api::StartSession(Box::new(plain.clone())), "POST", "/api/sessions", Some(json!({"machineId": "m", "harness": "h", "cwd": "/w", "prompt": "p", "clientMessageId": "k"})));
    let full = NewSession {
        content: vec![OutPart::Text("t".into())],
        options: TaskOptions { effort: Some("low".into()), ..TaskOptions::default() },
        vm: Some(NewVm { host: "exe".into(), git: "g".into(), terminate: true }),
        ..plain
    };
    sends(
        Api::StartSession(Box::new(full)),
        "POST",
        "/api/sessions",
        Some(json!({"machineId": "m", "harness": "h", "cwd": "/w", "prompt": "p", "clientMessageId": "k", "effort": "low",
                    "content": [{"type": "text", "text": "t"}], "vm": {"host": "exe", "git": "g", "terminate": true}})),
    );
}

#[test]
fn items_with_the_full_query() {
    sends(
        Api::Items { session: "s".into(), query: ItemsQuery { tail: Some(5), item: Some("a b".into()), history: true, ..ItemsQuery::default() } },
        "GET",
        "/api/sessions/s/items?tail=5&item=a%20b&history=true&kinds=userMessage,agentMessage,notice,toolCall,reasoning,plan,compaction",
        None,
    );
    sends(
        Api::Items { session: "s".into(), query: ItemsQuery { after_ord: Some(9), limit: Some(1), kinds: "reasoning".into(), ..ItemsQuery::default() } },
        "GET",
        "/api/sessions/s/items?limit=1&afterOrd=9&kinds=reasoning",
        None,
    );
    sends(
        Api::Items { session: "s".into(), query: ItemsQuery { before_ord: Some(3), after_seq: Some(2), ..ItemsQuery::default() } },
        "GET",
        "/api/sessions/s/items?afterSeq=2&beforeOrd=3&kinds=userMessage,agentMessage,notice,toolCall,reasoning,plan,compaction",
        None,
    );
}

#[test]
fn the_inbox() {
    sends(Api::InboxOf("s".into()), "GET", "/api/inbox?session=s", None);
    sends(Api::InboxItem("i".into()), "GET", "/api/inbox/i", None);
    sends(Api::ClosedInbox { before: None, limit: 30 }, "GET", "/api/inbox?state=closed&limit=30", None);
    sends(Api::ClosedInbox { before: Some("12:a".into()), limit: 30 }, "GET", "/api/inbox?state=closed&limit=30&before=12:a", None);
    sends(Api::MarkSeen(vec!["a".into(), "b".into()]), "POST", "/api/inbox/seen", Some(json!({"ids": ["a", "b"]})));
    sends(
        Api::RunProposal { item: "i".into(), prompt: "p".into(), client_id: "k".into() },
        "POST",
        "/api/inbox/i/run",
        Some(json!({"prompt": "p", "clientMessageId": "k"})),
    );
}

#[test]
fn to_dos() {
    sends(Api::Todos { status: "open".into() }, "GET", "/api/actions?status=open", None);
    sends(Api::Todo("7".into()), "GET", "/api/actions/7", None);
    sends(Api::NewTodo { title: "t".into(), next_step: "n".into() }, "POST", "/api/actions", Some(json!({"title": "t", "nextStep": "n"})));
    sends(Api::UpdateTodo { id: "7".into(), change: json!({"status": "done"}) }, "POST", "/api/actions/7", Some(json!({"status": "done"})));
    sends(
        Api::RunTodo { id: "7".into(), prompt: "p".into(), client_id: "k".into(), target: RunTarget::Task("t".into()) },
        "POST",
        "/api/actions/7/run",
        Some(json!({"prompt": "p", "clientMessageId": "k", "task": "t"})),
    );
    let start = ProposalStart { machine_id: "m".into(), machine_name: None, harness: "h".into(), cwd: "/".into(), model: Some("o".into()), effort: None, permission_mode: None, fast_mode: Some(true) };
    sends(
        Api::RunTodo { id: "7".into(), prompt: "p".into(), client_id: "k".into(), target: RunTarget::Start(Box::new(start)) },
        "POST",
        "/api/actions/7/run",
        Some(json!({"prompt": "p", "clientMessageId": "k", "start": {"machineId": "m", "harness": "h", "cwd": "/", "model": "o", "fastMode": true}})),
    );
}

#[test]
fn machines() {
    sends(Api::MachineVisibility { machine: "m".into(), default_hidden: true }, "POST", "/api/machines/m/visibility", Some(json!({"defaultHidden": true})));
    sends(Api::MachineColor { machine: "m".into(), color: "teal".into() }, "POST", "/api/machines/m/color", Some(json!({"color": "teal"})));
    sends(Api::MachineDisplayName { machine: "m".into(), name: "".into() }, "POST", "/api/machines/m/display-name", Some(json!({"displayName": ""})));
    sends(Api::MachineRequests, "GET", "/api/machines/requests", None);
    sends(Api::MachineRequest("c".into()), "GET", "/api/machines/requests/c", None);
    sends(Api::DecideMachine { code: "c".into(), add: false }, "POST", "/api/machines/requests/c", Some(json!({"add": false})));
    sends(Api::Dirs { machine: "m".into(), path: "/a b".into() }, "GET", "/api/machines/m/dirs?path=%2Fa%20b", None);
    sends(Api::VmHosts, "GET", "/api/vm-hosts", None);
}

#[test]
fn webb_and_notes() {
    sends(Api::Webb, "GET", "/api/webb", None);
    sends(Api::StartWebb, "POST", "/api/webb/start", Some(json!({})));
    sends(Api::WebbUnread, "GET", "/api/webb/unread", None);
    sends(Api::WebbRead { session: "s".into(), up_to: 7 }, "POST", "/api/webb/read", Some(json!({"session": "s", "upTo": 7})));
    sends(Api::Notes, "GET", "/api/notes", None);
    sends(Api::Note("a/b.md".into()), "GET", "/api/notes?path=a%2Fb.md", None);
    sends(Api::WriteNote { path: "a".into(), content: "c".into(), version: 0 }, "POST", "/api/notes", Some(json!({"path": "a", "content": "c", "version": 0})));
}

#[test]
fn files_and_blobs() {
    sends(Api::Files { query: " a ".into(), kind: "image".into(), before: Some("f".into()), limit: Some(30) }, "GET", "/api/files?q=a&kind=image&before=f&limit=30", None);
    sends(Api::Files { query: "".into(), kind: "".into(), before: None, limit: None }, "GET", "/api/files", None);
    sends(Api::File("f".into()), "GET", "/api/files/f", None);
    for (bytes, data) in [(&b""[..], ""), (b"f", "Zg=="), (b"fo", "Zm8="), (b"foo", "Zm9v"), (b"foob", "Zm9vYg=="), (&[0xff, 0xff, 0xfe], "///+")] {
        sends(Api::Upload { media_type: "a/b".into(), bytes: bytes.to_vec() }, "POST", "/api/blobs", Some(json!({"mediaType": "a/b", "data": data})));
    }
}

#[test]
fn settings() {
    sends(Api::Notify, "GET", "/api/settings/notify", None);
    sends(Api::SetNotify(json!({"preview": "full"})), "POST", "/api/settings/notify", Some(json!({"preview": "full"})));
    sends(Api::WebbDisplay, "GET", "/api/settings/webb", None);
    sends(Api::SetWebbDisplay(json!({"internal": false})), "POST", "/api/settings/webb", Some(json!({"internal": false})));
    sends(Api::Calls, "GET", "/api/settings/calls", None);
    sends(Api::SetCalls(json!({"answerer": "fast"})), "POST", "/api/settings/calls", Some(json!({"answerer": "fast"})));
    sends(Api::Devices, "GET", "/api/devices", None);
    sends(Api::RemoveDevice("d".into()), "DELETE", "/api/devices/d", None);
    sends(Api::TestPush, "POST", "/api/devices/test", Some(json!({})));
    sends(Api::Mcp, "GET", "/api/mcp", None);
    sends(Api::NewMcpToken { name: "n".into(), read_only: true }, "POST", "/api/mcp/tokens", Some(json!({"name": "n", "readOnly": true})));
    sends(Api::RevokeMcpGrant("g".into()), "POST", "/api/mcp/grants/g/revoke", Some(json!({})));
    sends(
        Api::Presence { conn: "c".into(), state: "visible".into(), items: vec!["inbox:a".into()], idle: Some(3), locked: None },
        "PUT",
        "/api/presence",
        Some(json!({"conn": "c", "state": "visible", "items": ["inbox:a"], "idle": 3})),
    );
}

#[test]
fn auth_keys_say_who_they_are_for_and_are_not_cached() {
    let no_store = ("Cache-Control", "no-store".to_string());
    let owner = ("X-Webb3-Auth-Owner", "o".to_string());
    assert_eq!(Api::AuthKeys.step().headers, vec![no_store.clone()]);
    let save = Api::SaveAuthKey { provider: "codex".into(), owner: "o".into(), credential: "secret".into() }.step();
    assert_eq!((save.method, save.path.as_str()), ("POST", "/api/settings/auth-keys/codex"));
    assert_eq!(save.body, Some(json!({"credential": "secret"})));
    assert_eq!(save.headers, vec![no_store.clone(), owner.clone()]);
    let remove = Api::RemoveAuthKey { provider: "codex".into(), owner: "o".into() }.step();
    assert_eq!((remove.method, remove.body), ("DELETE", None));
    assert_eq!(remove.headers, vec![no_store, owner]);
}

#[test]
fn the_board() {
    sends(Api::Board("".into()), "GET", "/api/board", None);
    sends(Api::BoardThread("t".into()), "GET", "/api/board/t", None);
    sends(
        Api::PostBoard { to: vec!["x".into()], subject: "s".into(), body: "b".into(), reply_to: Some("r".into()) },
        "POST",
        "/api/board",
        Some(json!({"to": ["x"], "subject": "s", "body": "b", "inReplyTo": "r"})),
    );
}

#[test]
fn replies_are_read_into_what_was_asked_for() {
    let session = json!({"id": "s"});
    assert!(matches!(Api::Session("s".into()).answer(&session), Some(Answer::Session(s)) if s.id == "s"));
    assert_eq!(Api::Session("s".into()).answer(&json!({"no": "id"})), None, "not what it asked for");
    let children = Api::Children("p".into()).answer(&json!({"sessions": [session, {"bad": 1}]}));
    assert!(matches!(children, Some(Answer::Children { parent, sessions }) if parent == "p" && sessions.len() == 1));
    let commands = Api::Commands("s".into()).answer(&json!({"commands": [{"id": "c"}]}));
    assert!(matches!(commands, Some(Answer::Commands { session, commands }) if session == "s" && commands.len() == 1));
    assert!(matches!(Api::Note("a".into()).answer(&json!({"note": {"path": "a", "content": "x"}})), Some(Answer::Note(n)) if n.content.as_deref() == Some("x")));
    assert_eq!(Api::Note("a".into()).answer(&json!({"note": null})), Some(Answer::NoteGone("a".into())));
    assert_eq!(Api::Note("a".into()).answer(&json!({"note": {"no path": 1}})), None);
    assert_eq!(Api::Note("a".into()).answer(&json!({})), None);
    assert!(matches!(Api::Notes.answer(&json!({"notes": [{"path": "a"}]})), Some(Answer::Notes(n)) if n.len() == 1));
    assert!(matches!(Api::WebbUnread.answer(&Value::Null), Some(Answer::WebbUnread(None))));
    assert!(matches!(Api::RunProposal { item: "i".into(), prompt: "p".into(), client_id: "k".into() }.answer(&json!({"run": null})), Some(Answer::Run { id, run: None }) if id == "i"));
    assert!(matches!(Api::ClosedInbox { before: None, limit: 1 }.answer(&json!({"items": []})), Some(Answer::ClosedInbox { first: true, .. })));
    assert!(matches!(Api::Files { query: "".into(), kind: "".into(), before: Some("f".into()), limit: None }.answer(&json!({"files": [], "more": false})), Some(Answer::Files { first: false, .. })));
    assert!(matches!(Api::TestPush.answer(&json!({"sent": 2})), Some(Answer::PushSent(2))));
    assert!(matches!(Api::NewMcpToken { name: "n".into(), read_only: false }.answer(&json!({"id": "i", "token": "t"})), Some(Answer::McpToken { .. })));
    let done = Api::MarkSeen(vec!["a".into()]);
    assert_eq!(done.answer(&Value::Null), Some(Answer::Done(done.clone())));
    let session = Session::parse(&json!({"id": "s", "archived": true})).unwrap();
    assert_eq!(Api::Archive { session: "s".into(), archived: true }.answer(&json!({"id": "s", "archived": true})), Some(Answer::Session(session)));
}
