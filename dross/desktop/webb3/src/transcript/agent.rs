//! webb3's own tools for agents, as the web client's `AgentTools.tsx` has them. spawn_agent, send_message, wait_tasks,
//! stop_task, the messages to the user and the board, and the resident's report, say and call_user show as cards in the
//! conversation, as does Claude Code's SendMessage. The rest, reads, notes, wake-ups and To-dos, stay rows, as a line of
//! words with lists rather than text when opened, never JSON unless asked for. What the server answered is the call's
//! `data`; older calls without it fall back to what the call was given.
use alloc::{string::{String, ToString}, vec::Vec};
use super::{Builder, LINK, FLAG, QUIET, mono, plain, title_text};
use crate::api::{ToolCall, rows};
use crate::markdown::CODE_BACKGROUND;
use crate::rules::{self, Age};
use crate::{m, tags, words};
use oscar_text::{Span, clean};
use oscar_ui::widgets::Block;
use serde_json::Value;

const ACTIONS: [&str; 10] = ["spawn_agent", "send_message", "wait_tasks", "stop_task", "message_user", "ask_user", "post", "report", "say", "call_user"];

fn text_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str().map(str::trim).filter(|t| !t.is_empty())
}
fn number_of(value: &Value, key: &str) -> Option<i64> {
    value.get(key)?.as_i64()
}

/// Claude Code's own SendMessage, to one of its subagents or another session.
fn is_claude_message(call: &ToolCall) -> bool {
    call.name == "SendMessage" && call.kind != "mcp" && call.given.get("message").is_some_and(Value::is_string)
}

/// Calls shown as cards of their own, outside a run of tools.
pub fn is_agent_action(call: &ToolCall) -> bool {
    is_claude_message(call) || call.webb3_tool().is_some_and(|name| ACTIONS.contains(&name))
}

fn harness_name(harness: &str) -> String {
    match harness {
        "claude" => String::from("Claude"),
        "codex" => String::from("Codex"),
        "pi" => String::from("Pi"),
        other => other.to_string(),
    }
}

/// `alpha-claude` as `alpha · Claude`.
fn place_of(agent: &str) -> String {
    match agent.rsplit_once('-') {
        Some((machine, harness)) => format!("{machine} · {}", harness_name(harness)),
        None => agent.to_string(),
    }
}

/// `#5 Title`, `#5`, the title, or else what's given.
fn task_name(value: &Value, fallback: &str) -> String {
    let number = number_of(value, "number").filter(|n| *n != 0);
    let title = text_of(value, "title");
    match (number, title) {
        (Some(number), Some(title)) => format!("#{number} {title}"),
        (Some(number), None) => format!("#{number}"),
        (None, Some(title)) => title.to_string(),
        (None, None) => fallback.to_string(),
    }
}

/// `#9` for a task argument that's a number, or else the words or id given.
fn task_ref(task: Option<&str>) -> String {
    let task = task.unwrap_or("");
    let digits = task.strip_prefix('#').unwrap_or(task);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        return format!("#{digits}");
    }
    for prefix in ["claude:", "codex:", "pi:"] {
        if let Some(id) = task.strip_prefix(prefix) {
            let end = id.floor_char_boundary(8);
            return format!("{prefix}{}…", &id[..end]);
        }
    }
    task.to_string()
}

/// `A12` for a To-do argument that's a number, or else the words given.
fn todo_ref(todo: Option<&Value>) -> String {
    match todo {
        Some(Value::Number(number)) => format!("A{number}"),
        Some(Value::String(text)) => {
            let text = text.trim();
            if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) { format!("A{text}") } else { text.to_string() }
        }
        _ => String::new(),
    }
}

/// A task line of the tools' text, for calls without data: `#5 "Count files" · alpha-claude · proj · idle · now`. The number
/// and title, the machine and harness, the project, and what it's doing.
fn task_line(line: &str) -> Option<(String, String, String, String)> {
    let rest = line.strip_prefix('#')?;
    let digits = rest.find(|c: char| !c.is_ascii_digit())?;
    let (number, rest) = rest.split_at(digits);
    if number.is_empty() {
        return None;
    }
    let rest = rest.strip_prefix(" \"")?;
    let (title, rest) = rest.rsplit_once("\" · ")?;
    let fields: Vec<&str> = rest.split(" · ").collect();
    if fields.len() < 4 || fields[0].contains(char::is_whitespace) {
        return None;
    }
    let what = fields[2..fields.len() - 1].join(" · ");
    Some((format!("#{number} {title}"), fields[0].to_string(), fields[1].to_string(), what))
}

/// A wake-up's time, as this client tells times: in UTC, which is how the server writes them.
fn wake_time(iso: &str) -> String {
    match iso.strip_suffix('Z').and_then(|t| t.split_once('T')) {
        Some((day, time)) => format!("{day} {} UTC", time.get(..5).unwrap_or(time)),
        None => iso.to_string(),
    }
}

/// Text from before read_task read prompts back plainly: webb3's tags around messages become who they came from, and
/// notes go.
fn without_tags(text: &str) -> String {
    let source = tags::Source { webb3: true, ..tags::Source::default() };
    let mut out = String::new();
    for segment in tags::segments(text, source) {
        match segment {
            tags::Segment::Text(words) => out.push_str(&words),
            tags::Segment::Tag(tag) if tag.name == "webb3-note" => {}
            tags::Segment::Tag(tag) => match tag.attr("name") {
                Some(name) => {
                    out.push_str(&format!("(from {name}) "));
                    out.push_str(tag.body.trim());
                }
                None => out.push_str(tag.body.trim()),
            },
        }
    }
    out.trim().to_string()
}

fn in_minutes(minutes: i64) -> rules::Age {
    if minutes < 120 {
        Age::Minutes(minutes)
    } else if minutes < 2880 {
        Age::Hours((minutes + 30) / 60)
    } else {
        Age::Days((minutes + 720) / 1440)
    }
}

/// A call in words, for its row: "Your tasks", "Read task #9", "Wrote note about-you.md".
pub fn agent_title(call: &ToolCall, intl: &oscar_intl::Intl) -> String {
    let given = &call.given;
    let data = &call.data;
    let output = call.output_text();
    let line = task_line(tags::first_line(&output));
    let task_field = data.get("task").filter(|t| t.is_object());
    let named = match (task_field, &line) {
        (Some(task), _) => task_name(task, &task_ref(text_of(given, "task"))),
        (None, Some((name, ..))) => name.clone(),
        (None, None) => task_ref(text_of(given, "task")),
    };
    // A To-do the call changed, by what the server answered: "A12 Renew the cert".
    let todo = match (text_of(data, "ref"), text_of(data, "title")) {
        (Some(reference), Some(title)) => format!("{reference} {title}"),
        _ => todo_ref(given.get("todo")),
    };
    let query = text_of(given, "query");
    let machine = text_of(given, "machine");
    let project = text_of(given, "project");
    let path = || text_of(data, "path").or(text_of(given, "path")).unwrap_or("");
    let scout = || text_of(data, "scout").or(text_of(given, "scout")).unwrap_or("");
    let file = || data.pointer("/file/name").and_then(Value::as_str);
    let say = |message: oscar_ui::Msg| intl.format(&message);
    let name = call.webb3_tool().unwrap_or(&call.name);
    match name {
        "list_inbox" => say(m::tool_inbox_items()),
        "get_inbox_item" => say(m::tool_read_inbox_item()),
        "respond_inbox" => say(m::tool_respond_inbox()),
        "run_inbox_proposal" => say(m::tool_run_proposal()),
        "retry_start" => say(m::tool_retry_start()),
        "list_tasks" => {
            let status = text_of(given, "status");
            let mut title = say(if given.get("mine").is_some_and(|mine| mine.as_bool() == Some(true)) {
                m::tool_your_tasks()
            } else {
                match status {
                    Some("all") => m::tool_all_tasks(),
                    Some("finished") => m::tool_finished_tasks(),
                    Some("needs_you") => m::tool_tasks_need_you(),
                    _ => m::tool_active_tasks(),
                }
            });
            if let Some(machine) = machine {
                title.push_str(&say(m::tool_on(machine)));
            }
            if let Some(harness) = text_of(given, "harness") {
                title.push_str(&say(m::tool_in(harness_name(harness).as_str())));
            }
            if let Some(project) = project {
                title.push_str(&say(m::tool_in(project)));
            }
            if let Some(query) = query {
                title.push_str(&say(m::tool_matching(query)));
            }
            title
        }
        "rename_task" => match text_of(given, "title") {
            Some(title) => say(m::tool_rename(named.as_str(), title)),
            None => say(m::tool_clear_name(named.as_str())),
        },
        "read_task" => say(m::tool_read(named.as_str())),
        "acknowledge_task_delivery" => say(m::tool_acknowledged()),
        "acknowledge_apple_crash" => say(m::tool_crash_check()),
        "classify_final" => say(m::tool_classified()),
        "recover_task_delivery" => say(m::tool_recover_delivery()),
        "list_machines" => say(m::tool_machines()),
        "list_projects" => match machine {
            Some(machine) => say(m::tool_projects_on(machine)),
            None => say(m::tool_projects()),
        },
        "find_in_task" => {
            let what = match text_of(given, "pattern") {
                Some(pattern) => Some(say(m::tool_quoted(pattern))),
                None => text_of(given, "path").or(text_of(given, "tool")).or(text_of(given, "kind")).map(str::to_string),
            };
            match what {
                Some(what) => say(m::tool_searched_for(named.as_str(), what.as_str())),
                None => say(m::tool_searched(named.as_str())),
            }
        }
        "read_items" => say(m::tool_read_items(named.as_str())),
        "search" => say(m::tool_searched_tasks(query.unwrap_or(""))),
        "get_transcript" => say(m::tool_transcript(named.as_str())),
        "share_file" => {
            let from_path = text_of(given, "path").and_then(|p| p.rsplit(['/', '\\']).next());
            match file().or(text_of(given, "name")).or(from_path) {
                Some(name) => say(m::tool_shared(name)),
                None => say(m::tool_shared_file()),
            }
        }
        "list_files" => match query {
            Some(query) => say(m::tool_files_matching(query)),
            None => say(m::tool_files()),
        },
        "get_file" => say(m::tool_file(file().unwrap_or(""))),
        "download_file" => match file() {
            Some(name) => say(m::tool_saved(name)),
            None => say(m::tool_saved_file()),
        },
        "read_board" if text_of(given, "thread").is_some() => say(m::tool_board_thread()),
        "read_board" => match query {
            Some(query) => say(m::tool_board_matching(query)),
            None => say(m::tool_board()),
        },
        "notes_list" => match text_of(given, "prefix") {
            Some(prefix) => say(m::tool_notes_in(prefix)),
            None => say(m::tool_notes()),
        },
        "notes_read" => say(m::tool_read_note(path())),
        "notes_write" => say(m::tool_wrote_note(path())),
        "notes_search" => say(m::tool_searched_notes(query.unwrap_or(""))),
        "notes_delete" => say(m::tool_deleted_note(path())),
        "wake_me" => {
            if let Some(at) = text_of(data, "at").or(text_of(given, "at")) {
                say(m::tool_wake_at(wake_time(at).as_str()))
            } else if let Some(minutes) = number_of(given, "inMinutes") {
                say(m::tool_wake_in(say(words::age(in_minutes(minutes))).as_str()))
            } else {
                say(m::tool_wake())
            }
        }
        "cancel_wake" => say(m::tool_cancel_wake()),
        "list_wakes" => say(m::tool_wakes()),
        "list_todos" => {
            let mut title = match text_of(given, "status") {
                None | Some("open") => say(m::tool_open_todos()),
                Some("all") => say(m::tool_all_todos()),
                Some(status) => say(m::tool_todos_status(status)),
            };
            if let Some(project) = project {
                title.push_str(&say(m::tool_in(project)));
            }
            if let Some(waiting) = text_of(given, "waitingOn") {
                title.push_str(&say(m::tool_waiting_on(waiting)));
            }
            if let Some(query) = query {
                title.push_str(&say(m::tool_matching(query)));
            }
            title
        }
        "get_todo" => say(m::tool_todo(todo.as_str())),
        "review_todos" => match project {
            Some(project) => say(m::tool_reviewed_todos_in(project)),
            None => say(m::tool_reviewed_todos()),
        },
        "add_todo" => match (text_of(data, "ref"), text_of(data, "title")) {
            (Some(_), Some(_)) => say(m::tool_added_todo(todo.as_str())),
            _ => {
                let quoted = say(m::tool_quoted(text_of(given, "title").unwrap_or("")));
                say(m::tool_added_todo(quoted.as_str()))
            }
        },
        "update_todo" => say(m::tool_updated_todo(todo.as_str())),
        "resolve_todo" => say(m::tool_closed_todo(todo.as_str())),
        "merge_todos" => {
            let from = data.pointer("/duplicate/ref").and_then(Value::as_str).map_or_else(|| todo_ref(given.get("todo")), str::to_string);
            let into = match data.get("into") {
                Some(into) if into.is_object() => format!("{} {}", text_of(into, "ref").unwrap_or(""), text_of(into, "title").unwrap_or("")).trim().to_string(),
                _ => todo_ref(given.get("into")),
            };
            say(m::tool_merged_todo(from.as_str(), into.as_str()))
        }
        "scout_health" => say(m::tool_scout_health()),
        "publish_scout_health" => say(m::tool_publish_scout_health()),
        "list_scouts" => say(m::tool_scouts()),
        "pause_scout" => say(m::tool_paused_scout(scout())),
        "resume_scout" => say(m::tool_resumed_scout(scout())),
        "create_scout" => say(m::tool_created_scout(text_of(given, "title").or(text_of(given, "name")).unwrap_or(""))),
        "update_scout" => say(m::tool_changed_scout(scout())),
        "remove_scout" => say(m::tool_removed_scout(scout())),
        other => other.to_string(),
    }
}

/// The title already confirms reading. Errors and what isn't familiar stay visible.
fn acknowledged(call: &ToolCall) -> bool {
    if call.webb3_tool() != Some("acknowledge_task_delivery") || call.error.is_some() || call.data.get("error").is_some() {
        return false;
    }
    let text = call.output_text();
    text_of(&call.data, "status") == Some("acknowledged") || text == "Reading acknowledged." || text == "Reading acknowledged. Requested work remains separate."
}

/// What a reading comes to, in a count: "3 tasks", or "none".
fn count(message: fn(i64) -> oscar_ui::Msg, list: Option<&Vec<Value>>, none: oscar_ui::Msg, intl: &oscar_intl::Intl) -> Option<String> {
    let list = list?;
    Some(if list.is_empty() { intl.format(&none) } else { intl.format(&message(list.len() as i64)) })
}

fn inbox_operation_summary(data: &Value, intl: &oscar_intl::Intl) -> Option<String> {
    let failed = |key: &str| data.get(key).is_some_and(|d| text_of(d, "error").is_some() || text_of(d, "state") == Some("failed"));
    if failed("delivery") || failed("execution") {
        return Some(intl.format(&m::tool_needs_attention()));
    }
    if data.get("responseRecorded").and_then(Value::as_bool) == Some(true) {
        return Some(intl.format(&m::tool_response_recorded()));
    }
    (data.get("proposalRequested").and_then(Value::as_bool) == Some(true)).then(|| intl.format(&m::tool_proposal_requested()))
}

/// The result in a few words, on the closed row.
fn agent_summary(call: &ToolCall, intl: &oscar_intl::Intl) -> Option<String> {
    if acknowledged(call) {
        return None;
    }
    let data = &call.data;
    if let Some(message) = data.pointer("/error/message").and_then(Value::as_str) {
        return Some(message.to_string());
    }
    let given = &call.given;
    let tool = call.webb3_tool().unwrap_or("");
    let array = |key: &str| data.get(key).and_then(Value::as_array);
    let has_data = !data.is_null();
    let found = match tool {
        "list_inbox" => return data.get("counts").map(|c| intl.format(&m::tool_need_response(number_of(c, "responseRequired").unwrap_or(0)))),
        "get_inbox_item" => return data.pointer("/item/classification").and_then(Value::as_str).map(str::to_string),
        "respond_inbox" | "run_inbox_proposal" => return inbox_operation_summary(data, intl),
        "list_tasks" => match (data.pointer("/ordinaryCounts/total").and_then(Value::as_i64), array("tasks")) {
            (Some(total), _) => Some(intl.format(&m::tool_count_active_tasks(total))),
            (None, Some(tasks)) if tasks.is_empty() => Some(intl.format(&m::tool_none())),
            (None, Some(tasks)) => {
                let more = text_of(data, "nextCursor").is_some();
                Some(intl.format(&if more { m::tool_count_tasks_more(tasks.len() as i64) } else { m::tool_count_tasks(tasks.len() as i64) }))
            }
            _ => None,
        },
        "read_task" => match array("turns") {
            Some(turns) if turns.is_empty() => Some(intl.format(&m::tool_nothing_new())),
            Some(turns) => Some(intl.format(&m::tool_count_turns(turns.len() as i64))),
            None => task_line(tags::first_line(&call.output_text())).map(|line| line.3),
        },
        "list_machines" => array("machines").map(|machines| {
            let names: Vec<&str> = machines.iter().filter_map(|m| text_of(m, "displayName").or(text_of(m, "name"))).collect();
            names.join(", ")
        }),
        "list_projects" => array("projects").map(|projects| intl.format(&m::tool_count_projects(projects.len() as i64))),
        "search" | "notes_search" => count(m::tool_count_matches, array("hits"), m::tool_nothing_found(), intl),
        "get_transcript" => return None,
        "list_files" => count(m::tool_count_files, array("files"), m::tool_none(), intl),
        "read_board" => count(m::tool_count_posts, array("posts"), m::tool_none(), intl),
        "notes_list" => count(m::tool_count_notes, array("notes"), m::tool_none(), intl),
        "notes_read" | "notes_write" => number_of(data, "version").map(|version| {
            if version != 0 { intl.format(&m::tool_version(version)) } else { intl.format(&m::tool_new()) }
        }),
        "notes_delete" => return (data.get("forgot").and_then(Value::as_bool) == Some(true)).then(|| intl.format(&m::tool_versions_erased())),
        "wake_me" => return text_of(given, "why").map(|why| tags::first_line(why).to_string()),
        "cancel_wake" => match data.get("canceled").and_then(Value::as_bool) {
            Some(true) => return None,
            Some(false) => Some(intl.format(&m::tool_none_waiting())),
            None => None,
        },
        "list_wakes" => count(m::tool_count_wakes, array("wakes"), m::tool_none(), intl),
        "list_todos" => data.pointer("/counts/total").and_then(Value::as_i64).map(|total| {
            if total != 0 { intl.format(&m::tool_count_todos(total)) } else { intl.format(&m::tool_none()) }
        }),
        "review_todos" => array("entries").map(|entries| {
            let duplicates = array("duplicates").map_or(0, Vec::len);
            let mut found = Vec::new();
            if !entries.is_empty() {
                found.push(intl.format(&m::tool_count_check(entries.len() as i64)));
            }
            if duplicates != 0 {
                found.push(intl.format(&m::tool_count_duplicates(duplicates as i64)));
            }
            if found.is_empty() { intl.format(&m::tool_nothing_to_reconcile()) } else { found.join(", ") }
        }),
        "get_todo" | "update_todo" => text_of(data, "status").map(str::to_string),
        "resolve_todo" if has_data => text_of(given, "outcome").map(str::to_string),
        "list_scouts" => count(m::tool_count_scouts, array("scouts"), m::tool_none(), intl),
        "pause_scout" if has_data => return text_of(given, "why").map(|why| tags::first_line(why).to_string()),
        "resume_scout" if has_data && call.output_text().starts_with("Resumed") => return None,
        "create_scout" | "update_scout" => number_of(data, "everyMinutes").filter(|n| *n != 0).map(|minutes| intl.format(&m::tool_every(minutes))),
        _ => None,
    };
    if found.is_some() {
        return found;
    }
    // Writes whose title says it all: no summary once they succeed.
    if matches!(tool, "add_todo" | "merge_todos") && has_data {
        return None;
    }
    let output = call.output_text();
    let line = tags::first_line(&output);
    if line.is_empty() {
        return None;
    }
    if line.len() > 90 {
        return Some(format!("{}…", &line[..line.floor_char_boundary(90)]));
    }
    Some(line.to_string())
}

/// What a write carried that its row leaves out: a note's text, a wake-up's reason, a To-do's details or evidence.
fn written(call: &ToolCall) -> Option<String> {
    let given = &call.given;
    let joined = |first: &str, second: &str| {
        let parts: Vec<&str> = [text_of(given, first), text_of(given, second)].into_iter().flatten().collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    };
    let one = |key: &str| text_of(given, key).map(str::to_string);
    match call.webb3_tool()? {
        "notes_write" => one("content"),
        "wake_me" | "pause_scout" => one("why"),
        "add_todo" => joined("details", "rationale"),
        "update_todo" => joined("note", "evidence"),
        "resolve_todo" => one("evidence"),
        "merge_todos" => one("note"),
        "create_scout" | "update_scout" => one("instructions"),
        _ => None,
    }
}

fn task_status_word(task: &Value, intl: &oscar_intl::Intl) -> Option<String> {
    if task.pointer("/coordination/failure").is_some_and(|f| !f.is_null()) {
        return Some(intl.format(&m::tool_needs_attention_lower()));
    }
    if let Some(activity) = task.pointer("/coordination/activity").and_then(Value::as_str) {
        let word = match activity {
            "responding" => m::tool_status_responding(),
            "waiting_on_tasks" => m::tool_status_waiting_on_tasks(),
            "available" => m::tool_status_available(),
            "reply_pending" => m::tool_status_reply_pending(),
            "unknown" => m::tool_status_unknown(),
            other => return Some(other.to_string()),
        };
        return Some(intl.format(&word));
    }
    text_of(task, "status").map(|status| status_word(status, intl))
}

fn status_word(status: &str, intl: &oscar_intl::Intl) -> String {
    let word = match status {
        "working" => m::tool_status_working(),
        "needs_approval" => m::notice_needs_approval(),
        "needs_input" => m::notice_has_question(),
        "idle" => m::tool_status_idle(),
        "error" => m::tool_status_error(),
        "ended" => m::notice_finished(),
        "offline" => m::tool_status_offline(),
        other => return other.to_string(),
    };
    intl.format(&word)
}

fn end_word(status: &str, intl: &oscar_intl::Intl) -> String {
    let word = match status {
        "completed" => m::notice_finished(),
        "stopped" => m::tool_end_stopped(),
        "failed" => m::notice_failed(),
        "needs_approval" => m::notice_needs_approval(),
        "needs_input" => m::notice_has_question(),
        "ended" => m::tool_end_ended(),
        "offline" => m::tool_end_offline(),
        other => return other.to_string(),
    };
    intl.format(&word)
}

impl Builder<'_> {
    /// A row's words for one of webb3's own tools: what it did, and once it's done, what that came to.
    pub(super) fn agent_row_title(&self, call: &ToolCall) -> String {
        let title = agent_title(call, self.intl);
        match agent_summary(call, self.intl).filter(|_| call.status != "running") {
            Some(summary) => format!("{title} · {summary}"),
            None => title,
        }
    }

    /// One line of a card's head: what kind of thing this is, and a title that may lead somewhere. Whether it's running
    /// shows too, and how old it is.
    fn card_head(&mut self, call: &ToolCall, kind: &str, title: Option<(&str, Option<String>)>) {
        let mut block = Block::plain(clean::block(kind).into_owned());
        let bold = block.text.len();
        block.spans.push(Span { range: 0..bold, bold: true, ..Span::default() });
        if let Some((title, link)) = title.filter(|(t, _)| !t.is_empty()) {
            block.text.push(' ');
            let start = block.text.len();
            block.text.push_str(&clean::block(title));
            if let Some(url) = link {
                let end = block.text.len();
                block.spans.push(Span { range: start..end, underline: true, color: Some(LINK), ..Span::default() });
                block.links.push((start..end, url));
            }
        }
        if call.status == "running" {
            block.text.push_str(" · ");
            let start = block.text.len();
            block.text.push_str(&self.word(&m::running()));
            block.spans.push(Span { range: start..block.text.len(), color: Some(QUIET), ..Span::default() });
        }
        self.add_when(&mut block);
        self.add(block);
    }
    /// A title on a line of its own, which may lead somewhere.
    fn card_title(&mut self, title: &str, link: Option<String>) {
        let mut block = plain(title);
        if let Some(url) = link {
            let end = block.text.len();
            block.spans.push(Span { range: 0..end, underline: true, color: Some(LINK), ..Span::default() });
            block.links.push((0..end, url));
        }
        self.add(block);
    }
    fn card_error(&mut self, call: &ToolCall) {
        let error = call.data.pointer("/error/message").and_then(Value::as_str).map(str::to_string).or_else(|| {
            (call.status == "failed").then(|| Some(call.output_text()).filter(|t| !t.is_empty()).or_else(|| call.error.clone())).flatten()
        });
        if let Some(error) = error {
            self.add(Block { color: Some(FLAG), ..plain(&error) });
        }
    }
    fn card_end(&mut self, call: &ToolCall) {
        self.card_error(call);
        if text_of(&call.data, "status") == Some("held") {
            let word = self.word(&m::tool_waiting_approval());
            self.quiet(&word);
        }
    }
    /// The user's words a resident quoted as asking for the call.
    fn card_request(&mut self, call: &ToolCall) {
        if let Some(request) = text_of(&call.given, "request") {
            self.quiet(&format!("“{request}”"));
        }
    }
    /// A message or report: its first sentence, the rest behind a chevron.
    fn preview(&mut self, text: &str) {
        let (first, more) = tags::first_sentence(text);
        if !more {
            return self.markdown(text);
        }
        let first = title_text(&first, m::notification(), self.intl);
        let (key, open) = self.new_row();
        if open {
            self.add(Block { row: Some(oscar_ui::widgets::BlockRow { key, open: Some(true) }), one_line: true, ..plain(&first) });
            self.inside(|s| s.markdown(text));
        } else {
            self.add(Block { row: Some(oscar_ui::widgets::BlockRow { key, open: Some(false) }), one_line: true, ..plain(&first) });
        }
    }

    /// A call that has a card of its own.
    pub(super) fn agent_action(&mut self, call: &ToolCall) {
        if is_claude_message(call) {
            return self.claude_message(call);
        }
        match call.webb3_tool().unwrap_or("") {
            "spawn_agent" => self.spawn_card(call),
            "send_message" => self.message_card(call),
            "wait_tasks" => self.wait_card(call),
            "message_user" => self.message_user_card(call),
            "ask_user" => self.ask_card(call),
            "post" => self.post_card(call),
            "report" => self.report_card(call),
            "say" => self.said_card(call),
            "call_user" => self.call_card(call),
            _ => self.stop_card(call),
        }
    }

    fn spawn_card(&mut self, call: &ToolCall) {
        let (given, data) = (&call.given, &call.data);
        let task = data.get("task").filter(|t| t.is_object());
        let prompt = text_of(given, "prompt");
        let title = task.and_then(|t| text_of(t, "title")).or(text_of(given, "title")).or(prompt.map(tags::first_line));
        let fallback = self.word(&m::task());
        let title = title.unwrap_or(&fallback).to_string();
        let id = task.and_then(|t| text_of(t, "id")).or(text_of(data, "sessionId"));
        let auth = (text_of(data, "status") == Some("authRequired")).then(|| data.get("authRequired")).flatten();
        let kind = if auth.is_some() {
            m::tool_task_not_started()
        } else if call.status == "failed" || call.error.is_some() || data.get("error").is_some() {
            m::tool_task_start_failed()
        } else if call.status == "running" {
            m::tool_starting_task()
        } else {
            m::tool_started_task()
        };
        let kind = self.word(&kind);
        self.card_head(call, &kind, None);
        let number = task.and_then(|t| number_of(t, "number"));
        let name = match number {
            Some(number) => format!("#{number} {title}"),
            None => title,
        };
        self.card_title(&name, id.map(|id| format!("#/s/{}", crate::route::encoded(id))));
        let place = task.and_then(|t| text_of(t, "agent")).map(place_of).or_else(|| {
            let parts: Vec<String> = [text_of(given, "machine").map(str::to_string), text_of(given, "harness").map(harness_name)].into_iter().flatten().collect();
            (!parts.is_empty()).then(|| parts.join(" · "))
        });
        let project = task.and_then(|t| text_of(t, "project")).map(str::to_string).or_else(|| {
            text_of(given, "project").and_then(|p| p.rsplit(['/', '\\']).find(|part| !part.is_empty())).map(str::to_string)
        });
        let model = text_of(data, "model").or(text_of(given, "model")).map(str::to_string);
        let effort = text_of(data, "effort").or(text_of(given, "effort")).map(str::to_string);
        let meta: Vec<String> = [place, project, model, effort].into_iter().flatten().collect();
        if !meta.is_empty() {
            self.quiet(&meta.join(" · "));
        }
        if let Some(auth) = auth {
            let what = match text_of(auth, "reason") {
                Some("savedLogin") => m::tool_auth_saved(),
                Some("signIn") => m::tool_auth_sign_in(),
                _ => m::tool_auth_retry(),
            };
            let mut words = self.word(&what);
            if let Some(account) = text_of(auth, "account") {
                words.push_str(&format!(" ({account})"));
            }
            self.quiet(&words);
            if let Some(url) = text_of(data, "inboxUrl") {
                let label = self.word(&m::tool_open_inbox());
                self.markdown(&format!("[{label}]({url})"));
            }
        }
        self.card_request(call);
        if let Some(prompt) = prompt {
            let label = self.word(&m::prompt_label());
            self.disclosure(&label, Some(prompt), prompt);
        }
        self.card_error(call);
    }

    fn message_card(&mut self, call: &ToolCall) {
        let (given, data) = (&call.given, &call.data);
        let message = text_of(given, "message").or(text_of(given, "text"));
        let id = data.get("task").and_then(Value::as_str);
        let name = if number_of(data, "number").is_some_and(|n| n != 0) { task_name(data, "") } else { task_ref(text_of(given, "task")) };
        let kind = self.word(&m::tool_message_to());
        let link = id.map(|id| format!("#/s/{}", crate::route::encoded(id)));
        let title = match text_of(data, "agent") {
            Some(agent) if link.is_none() => format!("{name} {}", place_of(agent)),
            _ => name,
        };
        self.card_head(call, &kind, Some((&title, link)));
        if let Some(message) = message {
            self.preview(message);
        }
        // A delivery is shown only when it isn't one yet: unconfirmed, or waiting for Codex to open the thread.
        if call.status == "completed" && data.get("error").is_none() {
            if text_of(data, "status") == Some("sent") {
                let word = self.word(&m::tool_not_confirmed());
                self.quiet(&word);
            } else if let Some(note) = text_of(data, "note").filter(|note| note.contains("Codex")) {
                self.quiet(note);
            }
        }
        self.card_error(call);
    }

    fn claude_message(&mut self, call: &ToolCall) {
        let output = call.output_text();
        let answer: Value = serde_json::from_str(&output).unwrap_or(Value::Null);
        let reply = answer.get("message").and_then(Value::as_str);
        // A session it reached by id is named in the answer: `session local_… ("Title")`.
        let named = reply.and_then(|r| {
            let (_, rest) = r.split_once("session ")?;
            let (_, rest) = rest.split_once(" (\"")?;
            rest.split_once("\")").map(|(title, _)| title)
        });
        let failed = call.status == "failed" || answer.get("success").and_then(Value::as_bool) == Some(false);
        let task = call.peer_task.as_ref();
        let id = call.child_session.as_deref().or(task.map(|t| t.id.as_str()));
        let name = match task {
            Some(task) => {
                let value = serde_json::json!({"number": task.number, "title": task.title});
                task_name(&value, &call.title)
            }
            None => named.unwrap_or(&call.title).to_string(),
        };
        let kind = self.word(&m::tool_message_to());
        self.card_head(call, &kind, Some((&name, id.map(|id| format!("#/s/{}", crate::route::encoded(id))))));
        if let Some(message) = text_of(&call.given, "message") {
            self.preview(message);
        }
        if failed {
            let error = reply.map(str::to_string).or(Some(output).filter(|o| !o.is_empty())).or_else(|| call.error.clone());
            if let Some(error) = error {
                self.add(Block { color: Some(FLAG), ..plain(&error) });
            }
        }
    }

    fn wait_card(&mut self, call: &ToolCall) {
        let (given, data) = (&call.given, &call.data);
        let asked = rows(given, "tasks").len() as i64;
        if call.status == "running" || data.is_null() {
            let running = call.status == "running";
            let kind = match (running, asked) {
                (true, 0) => m::tool_waiting_its_tasks(),
                (true, n) => m::tool_waiting_for(n),
                (false, 0) => m::tool_waited_its_tasks(),
                (false, n) => m::tool_waited_count(n),
            };
            let kind = self.word(&kind);
            self.card_head(call, &kind, None);
            if !running {
                let output = call.output_text();
                let line = tags::first_line(&output);
                if !line.is_empty() {
                    self.quiet(line);
                }
            }
            return self.card_error(call);
        }
        let kind = self.word(&m::tool_waited());
        self.card_head(call, &kind, None);
        if data.get("timedOut").and_then(Value::as_bool) == Some(true) {
            let word = self.word(&m::tool_nothing_yet(number_of(given, "timeoutSec").unwrap_or(60)));
            self.quiet(&word);
        }
        for woke in rows(data, "woke") {
            let task = woke.get("task").unwrap_or(&Value::Null);
            let id = text_of(task, "id");
            let name = task_name(task, id.unwrap_or(""));
            let status = text_of(woke, "status").map_or(String::new(), |status| end_word(status, self.intl));
            let mut block = plain(&name);
            let end = block.text.len();
            if let Some(id) = id {
                block.spans.push(Span { range: 0..end, underline: true, color: Some(LINK), ..Span::default() });
                block.links.push((0..end, format!("#/s/{}", crate::route::encoded(id))));
            }
            if !status.is_empty() {
                block.text.push(' ');
                let start = block.text.len();
                block.text.push_str(&status);
                block.spans.push(Span { range: start..block.text.len(), color: Some(QUIET), ..Span::default() });
            }
            self.add(block);
            if let Some(answer) = text_of(woke, "answer") {
                self.markdown(answer);
            }
        }
        self.card_error(call);
    }

    fn stop_card(&mut self, call: &ToolCall) {
        let task = text_of(&call.given, "task").unwrap_or("");
        let kind = match text_of(&call.data, "status") {
            Some("not_working") => m::tool_not_working(),
            Some("requested") => m::tool_asked_stop(),
            _ if call.status == "running" => m::tool_stopping(),
            _ => m::stopped_title(),
        };
        let kind = self.word(&kind);
        self.card_head(call, &kind, None);
        if !task.is_empty() {
            let name = task_ref(Some(task));
            self.add(plain(&name));
        }
        self.card_request(call);
        self.card_end(call);
    }

    fn post_card(&mut self, call: &ToolCall) {
        let (given, data) = (&call.given, &call.data);
        let post = data.get("post").filter(|p| p.is_object());
        let to: Vec<String> = match post {
            Some(post) => rows(post, "to").iter().filter_map(|t| text_of(t, "name")).map(str::to_string).collect(),
            None => rows(given, "to").iter().filter_map(Value::as_str).map(|t| task_ref(Some(t))).collect(),
        };
        let kind = if to.is_empty() { m::tool_post_board() } else { m::tool_post_to(to.join(", ").as_str()) };
        let kind = self.word(&kind);
        self.card_head(call, &kind, None);
        let subject = post.and_then(|p| text_of(p, "subject")).or(text_of(given, "subject"));
        if let Some(subject) = subject {
            let link = post.and_then(|p| text_of(p, "id")).map(|id| format!("#/board/{}", crate::route::encoded(id)));
            self.card_title(subject, link);
        }
        if let Some(body) = post.and_then(|p| text_of(p, "body")).or(text_of(given, "body")) {
            self.markdown(body);
        }
        self.card_end(call);
    }

    fn report_card(&mut self, call: &ToolCall) {
        let kind = self.word(&m::tool_report_to_webb());
        self.card_head(call, &kind, None);
        if let Some(text) = text_of(&call.given, "text") {
            self.markdown(text);
        }
        if text_of(&call.data, "status") == Some("inbox") {
            let word = self.word(&m::tool_webb_not_running());
            self.quiet(&word);
        }
        self.card_end(call);
    }

    fn said_card(&mut self, call: &ToolCall) {
        let kind = self.word(&m::tool_said_on_call());
        self.card_head(call, &kind, None);
        if let Some(text) = text_of(&call.given, "text") {
            self.markdown(text);
        }
        self.card_end(call);
    }

    fn call_card(&mut self, call: &ToolCall) {
        let status = text_of(&call.data, "status");
        let kind = if status == Some("inbox") {
            m::tool_message_to_you()
        } else if call.status == "running" || status == Some("held") {
            m::tool_call_to_you()
        } else {
            m::tool_called_you()
        };
        let kind = self.word(&kind);
        self.card_head(call, &kind, None);
        if let Some(reason) = text_of(&call.given, "reason") {
            self.markdown(reason);
        }
        if status == Some("inbox") {
            let word = self.word(&m::tool_sent_to_inbox());
            self.quiet(&word);
        }
        self.card_end(call);
    }

    /// A message to the user, in their inbox. Only the server's accepted item is a delivered response.
    fn message_user_card(&mut self, call: &ToolCall) {
        let (given, data) = (&call.given, &call.data);
        let text = text_of(given, "text");
        let resolved = given.get("resolved").and_then(Value::as_bool) == Some(true);
        let needs = text_of(given, "needs").filter(|_| resolved);
        let answered = resolved && text_of(given, "item").is_some();
        let item = data.get("item").filter(|i| i.is_object());
        let id = item.and_then(|i| text_of(i, "id"));
        let status = text_of(data, "status");
        let accepted = call.status == "completed" && data.get("error").is_none() && matches!(status, Some("sent" | "updated")) && id.is_some();
        let body = item.and_then(|i| i.get("text")).and_then(Value::as_str);
        let inbox_link = id.map(|id| format!("#/inbox/{}", crate::route::encoded(id)));
        if let (true, Some("message"), Some(body)) = (accepted, item.and_then(|i| text_of(i, "kind")), body) {
            let label = self.word(&m::agent());
            self.heading(&label, Some(super::AGENT), Some(body.to_string()));
            self.markdown(body);
            let word = self.word(&m::tool_message_to_you());
            let state = item.and_then(|i| text_of(i, "state")).filter(|s| *s != "open");
            let mut block = plain(&word);
            let end = block.text.len();
            if let Some(url) = inbox_link {
                block.spans.push(Span { range: 0..end, underline: true, color: Some(LINK), ..Span::default() });
                block.links.push((0..end, url));
            }
            if let Some(state) = state {
                let done = self.word(&if state == "answered" { m::tool_answered() } else { m::tool_completed() });
                block.text.push_str(" · ");
                block.text.push_str(&done);
            }
            block.color = Some(QUIET);
            return self.add(block);
        }
        let kind = if status == Some("withdrawn") {
            m::tool_withdrawn()
        } else if let Some(needs) = needs {
            m::tool_done_needs(needs)
        } else if answered {
            m::tool_answered_in_task()
        } else {
            m::tool_message_to_you()
        };
        let kind = self.word(&kind);
        self.card_head(call, &kind, None);
        if let Some(text) = text {
            self.preview(text);
        }
        if let Some(url) = inbox_link {
            let word = self.word(&m::inbox());
            self.card_title(&word, Some(url));
        } else if call.status == "completed" {
            let word = self.word(&if status == Some("exists") { m::tool_not_sent() } else { m::tool_delivery_unconfirmed() });
            self.quiet(&word);
        }
        self.card_error(call);
    }

    fn ask_card(&mut self, call: &ToolCall) {
        let kind = self.word(&m::tool_question_for_you());
        self.card_head(call, &kind, None);
        for question in rows(&call.given, "questions") {
            if let Some(title) = text_of(question, "title") {
                self.markdown(title);
            }
            let options: Vec<&str> = rows(question, "options").iter().filter_map(Value::as_str).collect();
            if !options.is_empty() {
                self.quiet(&options.join(" · "));
            }
        }
        self.card_error(call);
    }

    /// A call's body when opened: what it wrote, its result, and what it was given, folded.
    pub(super) fn agent_tool_body(&mut self, call: &ToolCall) {
        if let Some(written) = written(call) {
            self.markdown(&written);
        }
        self.agent_result(call);
        if call.given.as_object().is_some_and(|given| !given.is_empty()) {
            let label = self.word(&m::tool_input());
            if self.row(&label, "", None) {
                let raw = serde_json::to_string_pretty(&call.given).unwrap_or_default();
                self.inside(|s| s.add(Block { background: Some(CODE_BACKGROUND), ..mono(&raw) }));
            }
        }
        if let Some(code) = call.exit.filter(|c| *c != 0) {
            let text = self.word(&m::exit_code(code));
            self.quiet(&text);
        }
    }

    /// One line of a list: a name that may lead somewhere, with what's known of it quietly after.
    fn list_line(&mut self, name: &str, link: Option<String>, detail: &str) {
        let mut block = plain(name);
        let end = block.text.len();
        if let Some(url) = link {
            block.spans.push(Span { range: 0..end, underline: true, color: Some(LINK), ..Span::default() });
            block.links.push((0..end, url));
        }
        if !detail.is_empty() {
            block.text.push_str(" · ");
            let start = block.text.len();
            block.text.push_str(&clean::block(detail));
            block.spans.push(Span { range: start..block.text.len(), color: Some(QUIET), ..Span::default() });
        }
        self.add(block);
    }

    fn agent_result(&mut self, call: &ToolCall) {
        if acknowledged(call) {
            return;
        }
        let data = &call.data;
        let name = call.webb3_tool().unwrap_or("");
        let failed = data.is_null() || data.get("error").is_some();
        if !failed {
            if matches!(name, "list_inbox" | "get_inbox_item" | "respond_inbox" | "run_inbox_proposal") {
                return self.inbox_result(name, data);
            }
            if self.agent_list(call, data) {
                return;
            }
        }
        let output = call.output_text();
        let text = if output.is_empty() { call.error.clone().unwrap_or_default() } else { output };
        if text.is_empty() {
            return;
        }
        // A note reads as the Markdown it is, under its "path · version" line.
        if name == "notes_read" && data.get("error").is_none() {
            return match text.split_once("\n\n") {
                Some((_, rest)) => self.markdown(rest),
                None => self.quiet(&text),
            };
        }
        // Without data, task lines still read as a list.
        if name == "list_tasks" && text.lines().any(|l| task_line(l).is_some()) {
            for (at, line) in text.lines().enumerate() {
                match task_line(line) {
                    Some((task, agent, project, what)) => {
                        let detail: Vec<String> = [place_of(&agent), project, what].into_iter().filter(|p| !p.is_empty()).collect();
                        self.list_line(&task, None, &detail.join(" · "));
                    }
                    None if at > 0 && !line.trim().is_empty() => self.quiet(line),
                    None => {}
                }
            }
            return;
        }
        self.add(plain(&without_tags(&text)));
    }

    fn none_line(&mut self) {
        let word = self.word(&m::tool_none_title());
        self.quiet(&word);
    }

    fn inbox_item_link(&mut self, item: &Value) {
        let id = text_of(item, "id").or(text_of(item, "ref").map(|r| r.strip_prefix("inbox:").unwrap_or(r)));
        if let Some(id) = id {
            let word = self.word(&m::tool_open_inbox_item());
            self.card_title(&word, Some(format!("#/?item=i:{}", crate::route::encoded(id))));
        }
    }

    fn inbox_result(&mut self, name: &str, data: &Value) {
        match name {
            "list_inbox" => {
                for item in rows(data, "items") {
                    self.inbox_item_link(item);
                    let response = item.pointer("/interaction/responseRequired").and_then(Value::as_bool) == Some(true);
                    let word = self.word(&if response { m::tool_needs_your_response() } else { m::tool_notice() });
                    self.quiet(&word);
                    if let Some(text) = text_of(item, "text") {
                        self.markdown(text);
                    }
                }
            }
            "get_inbox_item" if data.get("item").is_some_and(Value::is_object) => {
                let item = &data["item"];
                self.inbox_item_link(item);
                if let Some(text) = text_of(item, "text") {
                    self.markdown(text);
                }
                for task in rows(item, "context") {
                    let id = text_of(task, "id");
                    let name = task_name(task, id.unwrap_or(""));
                    self.card_title(&name, id.map(|id| format!("#/s/{}", crate::route::encoded(id))));
                }
                for question in rows(item, "questions") {
                    if let Some(text) = text_of(question, "question") {
                        self.markdown(text);
                    }
                    for option in rows(question, "options") {
                        let label = text_of(option, "label").unwrap_or("");
                        let line = match text_of(option, "description") {
                            Some(description) => format!("{label} · {description}"),
                            None => label.to_string(),
                        };
                        self.add(plain(&line));
                    }
                    if question.get("allowsText").and_then(Value::as_bool) == Some(true) {
                        let word = self.word(&m::tool_can_write_answer());
                        self.quiet(&word);
                    }
                }
                for reply in rows(item, "replies") {
                    if let Some(label) = text_of(reply, "label") {
                        self.add(plain(label));
                    }
                }
                if let Some(proposal) = item.get("proposal").filter(|p| p.is_object()) {
                    if let Some(label) = text_of(proposal, "label") {
                        self.add(plain(label));
                    }
                    if let Some(prompt) = text_of(proposal, "prompt") {
                        self.markdown(prompt);
                    }
                }
            }
            _ => {
                if let Some(summary) = inbox_operation_summary(data, self.intl) {
                    self.add(plain(&summary));
                }
                if let Some(item) = data.get("item").filter(|i| i.is_object()) {
                    self.inbox_item_link(item);
                }
                for key in ["delivery", "execution"] {
                    if let Some(error) = data.get(key).and_then(|d| text_of(d, "error")) {
                        self.add(Block { color: Some(FLAG), ..plain(error) });
                    }
                }
                if let Some(result) = data.pointer("/execution/result").and_then(Value::as_str) {
                    self.markdown(result);
                }
            }
        }
    }

    /// The list a call's data holds, if it has one for this tool. Whether it did.
    fn agent_list(&mut self, call: &ToolCall, data: &Value) -> bool {
        let list = |key: &str| data.get(key).and_then(Value::as_array);
        let intl = self.intl;
        let age_word = |at: Option<i64>, now: Option<i64>| rules::age(at, now).map(|age| intl.format(&words::age(age)));
        let now = self.context.now;
        match call.webb3_tool().unwrap_or("") {
            "list_tasks" => {
                let Some(tasks) = list("tasks") else { return false };
                let all: Vec<&Value> = tasks.iter().chain(rows(data, "coordinators")).chain(rows(data, "residents")).collect();
                if all.is_empty() {
                    self.none_line();
                }
                for task in all {
                    self.task_line(task);
                }
            }
            "read_task" => {
                let (Some(task), Some(turns)) = (data.get("task").filter(|t| t.is_object()), list("turns")) else { return false };
                self.task_line(task);
                for turn in turns {
                    self.turn(turn);
                }
            }
            "list_files" => {
                let Some(files) = list("files") else { return false };
                if files.is_empty() {
                    self.none_line();
                }
                for file in files {
                    let id = text_of(file, "id").unwrap_or("");
                    let name = text_of(file, "name").unwrap_or(id).to_string();
                    self.card_title(&name, Some(format!("#/files/{}", crate::route::encoded(id))));
                }
            }
            "read_board" => {
                let Some(posts) = list("posts") else { return false };
                if posts.is_empty() {
                    self.none_line();
                }
                let thread = text_of(&call.given, "thread").is_some();
                for post in posts {
                    let from = post.pointer("/from/name").and_then(Value::as_str).unwrap_or("");
                    let to: Vec<&str> = rows(post, "to").iter().filter_map(|t| text_of(t, "name")).collect();
                    let to = if to.is_empty() { intl.format(&m::tool_the_board()) } else { to.join(", ") };
                    let ago = age_word(post.get("createdAt").and_then(Value::as_i64), now).unwrap_or_default();
                    let subject = text_of(post, "subject");
                    let body = text_of(post, "body").unwrap_or("");
                    if thread {
                        let line: Vec<String> = [Some(format!("{from} → {to}")), subject.map(str::to_string), Some(ago).filter(|a| !a.is_empty())].into_iter().flatten().collect();
                        self.quiet(&line.join(" · "));
                        self.markdown(body);
                    } else {
                        let title = subject.unwrap_or_else(|| tags::first_line(body)).to_string();
                        let link = text_of(post, "id").map(|id| format!("#/board/{}", crate::route::encoded(id)));
                        let detail = if ago.is_empty() { format!("{from} → {to}") } else { format!("{from} → {to} · {ago}") };
                        self.list_line(&title, link, &detail);
                    }
                }
            }
            "notes_list" => {
                let Some(notes) = list("notes") else { return false };
                if notes.is_empty() {
                    self.none_line();
                }
                for note in notes {
                    let version = intl.format(&m::tool_version(number_of(note, "version").unwrap_or(0)));
                    let detail = match age_word(note.get("updatedAt").and_then(Value::as_i64), now) {
                        Some(ago) => format!("{version} · {ago}"),
                        None => version,
                    };
                    self.list_line(text_of(note, "path").unwrap_or(""), None, &detail);
                }
            }
            "notes_search" => {
                let Some(hits) = list("hits") else { return false };
                if hits.is_empty() {
                    let word = intl.format(&m::tool_nothing_found_title());
                    self.quiet(&word);
                }
                for hit in hits {
                    self.list_line(text_of(hit, "path").unwrap_or(""), None, text_of(hit, "line").unwrap_or(""));
                }
            }
            "list_wakes" => {
                let Some(wakes) = list("wakes") else { return false };
                if wakes.is_empty() {
                    self.none_line();
                }
                for wake in wakes {
                    let at = text_of(wake, "at").map_or(String::new(), wake_time);
                    self.list_line(&at, None, tags::first_line(text_of(wake, "why").unwrap_or("")));
                }
            }
            "list_todos" => {
                let Some(entries) = list("entries") else { return false };
                if entries.is_empty() {
                    self.none_line();
                }
                for entry in entries {
                    let reference = text_of(entry, "ref").unwrap_or("");
                    let title = format!("{reference} {}", text_of(entry, "title").unwrap_or(""));
                    let detail: Vec<&str> = ["project", "priority", "status"].iter().filter_map(|k| text_of(entry, k)).collect();
                    let link = reference.strip_prefix('A').map(|number| format!("#/todos/{number}"));
                    self.list_line(&title, link, &detail.join(" · "));
                }
            }
            "list_scouts" => {
                let Some(scouts) = list("scouts") else { return false };
                if scouts.is_empty() {
                    self.none_line();
                }
                for scout in scouts {
                    let name = task_name(scout, text_of(scout, "name").unwrap_or(""));
                    let link = text_of(scout, "session").map(|id| format!("#/s/{}", crate::route::encoded(id)));
                    let every = number_of(scout, "everyMinutes").filter(|n| *n != 0).map(|n| intl.format(&m::tool_every(n)));
                    let every = every.or_else(|| (text_of(scout, "kind") == Some("homelab")).then(|| intl.format(&m::tool_in_homelab())));
                    let state = text_of(scout, "state").map(|s| status_word(s, intl));
                    let reported = match age_word(scout.get("lastReportAt").and_then(Value::as_i64), now) {
                        Some(ago) => intl.format(&m::tool_last_report(ago.as_str())),
                        None => intl.format(&m::tool_no_reports()),
                    };
                    let detail: Vec<String> = [every, state, Some(reported)].into_iter().flatten().collect();
                    self.list_line(&name, link, &detail.join(" · "));
                }
            }
            "list_machines" => {
                let Some(machines) = list("machines") else { return false };
                for machine in machines {
                    let name = text_of(machine, "name").unwrap_or("");
                    let shown = text_of(machine, "displayName").unwrap_or(name);
                    let online = machine.get("online").and_then(Value::as_bool) == Some(true);
                    let mut detail: Vec<String> = Vec::new();
                    if shown != name {
                        detail.push(name.to_string());
                    }
                    detail.push(intl.format(&if online { m::tool_online() } else { m::tool_status_offline() }));
                    detail.extend(rows(machine, "harnesses").iter().filter_map(|h| text_of(h, "harness")).map(harness_name));
                    self.list_line(shown, None, &detail.join(" · "));
                }
            }
            _ => return false,
        }
        true
    }

    fn task_line(&mut self, task: &Value) {
        let id = text_of(task, "id").unwrap_or("");
        let name = task_name(task, id);
        let detail: Vec<String> = [
            text_of(task, "agent").map(place_of),
            text_of(task, "project").map(str::to_string),
            task_status_word(task, self.intl),
        ]
        .into_iter()
        .flatten()
        .collect();
        let link = (!id.is_empty()).then(|| format!("#/s/{}", crate::route::encoded(id)));
        self.list_line(&name, link, &detail.join(" · "));
    }

    fn turn(&mut self, turn: &Value) {
        let number = number_of(turn, "turn").unwrap_or(0);
        if let Some(prompt) = text_of(turn, "prompt") {
            let prompt = without_tags(prompt);
            let label = self.word(&m::tool_turn(number));
            let line = tags::first_line(&prompt).to_string();
            if self.row(&label, &line, None) {
                self.inside(|s| s.markdown(&prompt));
            }
        }
        if let Some(failure) = text_of(turn, "failure") {
            self.add(Block { color: Some(FLAG), ..plain(failure) });
        }
        if let Some(answer) = text_of(turn, "answer") {
            return self.markdown(answer);
        }
        if let Some(commentary) = text_of(turn, "commentary") {
            let word = self.word(&m::tool_commentary());
            self.quiet(&word);
            self.markdown(commentary);
        }
        let word = match text_of(turn, "state") {
            Some("in progress") => m::working(),
            Some("failed") => m::tool_failed_no_answer(),
            Some("interrupted") => m::tool_interrupted_no_answer(),
            _ => m::tool_no_answer(),
        };
        let word = self.word(&word);
        self.quiet(&word);
    }
}
