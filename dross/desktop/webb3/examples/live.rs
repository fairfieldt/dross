//! Checks what the client sends against a real server, with real agents: `live HOST:PORT MACHINE HARNESS FOLDER`, with
//! the key on standard input. Starts two small tasks and answers them: send, stop, an inbox question and a permission.
use oscar_webb3::{
    Net, News, Request,
    api::{InboxItem, ItemBody, Lifecycle, Part, Permission},
    endpoints::{Answer, Api, NewSession},
    http::{Client, uuid4},
};
use serde_json::json;
use std::{
    io::Read,
    sync::mpsc::{Receiver, channel},
    time::{Duration, Instant},
};

const STEP: Duration = Duration::from_secs(240);

fn id() -> String {
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom").unwrap().read_exact(&mut bytes).unwrap();
    uuid4(bytes)
}

/// Waits for news this says is what it's after, and returns what it found.
fn until<T>(news: &Receiver<News>, what: &str, mut found: impl FnMut(News) -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        let left = STEP.checked_sub(start.elapsed()).unwrap_or_else(|| panic!("FAIL: no {what} in {STEP:?}"));
        match news.recv_timeout(left) {
            Ok(News::Failed(why) | News::SendFailed { why, .. } | News::SendRefused { why, .. } | News::ApiFailed { why, .. }) => panic!("FAIL: {what}: {why}"),
            Ok(item) => {
                if let Some(value) = found(item) {
                    println!("ok   {what} after {:.1} s", start.elapsed().as_secs_f32());
                    return value;
                }
            }
            Err(_) => panic!("FAIL: no {what} in {STEP:?}"),
        }
    }
}

fn says(parts: &[Part], words: &str) -> bool {
    parts.iter().any(|part| matches!(part, Part::Text(text) if text.to_lowercase().contains(words)))
}

fn agent_says(news: &Receiver<News>, session: &str, what: &str, words: &str) {
    until(news, what, |item| match item {
        News::Item(from, item) if from == session => match item.body {
            ItemBody::Agent { parts } if says(&parts, words) => Some(()),
            _ => None,
        },
        _ => None,
    });
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, address, machine, harness, folder] = args.as_slice() else {
        panic!("live HOST:PORT MACHINE HARNESS FOLDER");
    };
    let mut key = String::new();
    std::io::stdin().read_to_string(&mut key).unwrap();
    let client = Client { connector: oscar_http::host::HostNetwork, address: address.clone(), key: key.trim().to_string() };
    let (tell, news) = channel();
    let mut net = Net::start(client.clone(), move |item| {
        let _ = tell.send(item);
    });
    until(&news, "the event stream", |item| matches!(item, News::Stale).then_some(()));

    // A new task.
    net.request(Request::Folders(machine.clone()));
    until(&news, "folders", |item| matches!(item, News::Folders(..)).then_some(()));
    net.request(Request::Api(Api::StartSession(Box::new(NewSession {
        machine: machine.clone(),
        harness: harness.clone(),
        folder: folder.clone(),
        prompt: "Oscar client test. Reply with only the word ready, then wait for my next message.".into(),
        client_id: id(),
        ..NewSession::default()
    }))));
    let session = until(&news, "a started task", |item| match item {
        News::Answer(Answer::Command(command)) => {
            if command.session_id.is_none() {
                std::thread::sleep(Duration::from_millis(500));
                net.request(Request::Api(Api::Command(command.id)));
            }
            command.session_id
        }
        _ => None,
    });
    println!("task {session}");
    net.request(Request::Watch(Some(session.clone())));
    net.request(Request::Open(session.clone()));
    let mut ready_seen = false;
    until(&news, "the first reply, by page or item", |item| match item {
        News::Page { session: from, page, .. } if from == session => {
            ready_seen |= page.items.iter().any(|i| matches!(&i.body, ItemBody::Agent { parts } if says(parts, "ready")));
            ready_seen.then_some(())
        }
        News::Item(from, item) if from == session => {
            matches!(&item.body, ItemBody::Agent { parts } if says(parts, "ready")).then_some(())
        }
        _ => None,
    });
    wait_idle(&mut net, &news, &session);

    // Send.
    net.request(Request::Send { session: session.clone(), text: "Reply with only the word second.".into(), client_id: id() });
    agent_says(&news, &session, "a reply to a message sent", "second");
    wait_idle(&mut net, &news, &session);

    // Stop.
    net.request(Request::Send {
        session: session.clone(),
        text: "Run the shell command `sleep 200` and then reply with only the word finished.".into(),
        client_id: id(),
    });
    until(&news, "the task working", |item| match item {
        News::Item(from, item) if from == session => matches!(item.body, ItemBody::Tool { .. }).then_some(()),
        _ => None,
    });
    net.request(Request::Interrupt { session: session.clone(), client_id: id() });
    let started = Instant::now();
    wait_idle(&mut net, &news, &session);
    assert!(started.elapsed() < Duration::from_secs(120), "FAIL: stop took {:?}", started.elapsed());
    println!("ok   stop took {:.1} s", started.elapsed().as_secs_f32());

    // An inbox question and its answer.
    net.request(Request::Send {
        session: session.clone(),
        text: "Use your ask_user tool to ask the user this question: \"Oscar client test, it answers itself: pick one\", with the options Red and Blue. When the answer comes back as a message, reply with only the word that was picked.".into(),
        client_id: id(),
    });
    let item = find_inbox(&mut net, &news);
    println!("     question from {:?}: {:?}", item.from, item.questions.first().map(|q| &q.text));
    net.request(Request::Seen { id: item.id.clone(), revision: item.revision });
    let question = item.questions.first().expect("FAIL: no question").id.clone();
    net.request(Request::Reply { id: item.id.clone(), body: json!({"action": "answer", "answers": {question: ["Blue"]}}) });
    until(&news, "an answered question", |item| matches!(item, News::Replied(_)).then_some(()));
    agent_says(&news, &session, "the agent hearing the answer", "blue");
    wait_idle(&mut net, &news, &session);

    // A permission, in a task that has to ask.
    let command = serde_json::to_value(json!({
        "machineId": machine, "harness": harness, "cwd": folder, "model": null, "effort": null,
        "permissionMode": "default", "clientMessageId": id(),
        "prompt": "Oscar client test. Run the shell command `date > /tmp/oscar-client-test` once, then reply with only the word wrote.",
    })).unwrap();
    client.json("POST", "/api/sessions", Some(&command)).expect("FAIL: start a task that asks");
    let permission = find_permission(&mut net, &news);
    println!("     permission for {}: {}", permission.tool, permission.summary);
    let asking = permission.session.clone();
    net.request(Request::Watch(Some(asking.clone())));
    net.request(Request::Permission { id: permission.id.clone(), decision: "allowOnce".into(), answers: Default::default(), client_id: id() });
    agent_says(&news, &asking, "the agent going on after being allowed", "wrote");

    println!("ALL OK; tasks {session} {asking}");
}

/// Refreshes until the task isn't working.
fn wait_idle(net: &mut Net, news: &Receiver<News>, session: &str) {
    let start = Instant::now();
    while start.elapsed() < STEP {
        std::thread::sleep(Duration::from_secs(2));
        net.request(Request::Refresh(Default::default()));
        let done = until(news, "lists", |item| match item {
            News::Lists { sessions, .. } => Some(sessions.iter().any(|s| s.id == session && s.lifecycle != Lifecycle::Working && s.control.can.send)),
            _ => None,
        });
        if done {
            return;
        }
    }
    panic!("FAIL: still working after {STEP:?}");
}

fn find_inbox(net: &mut Net, news: &Receiver<News>) -> InboxItem {
    let start = Instant::now();
    while start.elapsed() < STEP {
        std::thread::sleep(Duration::from_secs(2));
        net.request(Request::Refresh(Default::default()));
        let found = until(news, "lists", |item| match item {
            News::Lists { inbox, .. } => Some(inbox.into_iter().find(|i| {
                i.kind == "question" && i.questions.iter().any(|q| q.text.contains("Oscar client test")) && !i.questions.is_empty()
            })),
            _ => None,
        });
        if let Some(item) = found {
            return item;
        }
    }
    panic!("FAIL: no question in the inbox after {STEP:?}");
}

fn find_permission(net: &mut Net, news: &Receiver<News>) -> Permission {
    let start = Instant::now();
    while start.elapsed() < STEP {
        std::thread::sleep(Duration::from_secs(2));
        net.request(Request::Refresh(Default::default()));
        let found = until(news, "lists", |item| match item {
            News::Lists { permissions, .. } => Some(permissions.into_iter().find(|p| p.summary.contains("oscar-client-test") || p.tool == "Bash")),
            _ => None,
        });
        if let Some(permission) = found {
            return permission;
        }
    }
    panic!("FAIL: no permission asked for after {STEP:?}");
}
