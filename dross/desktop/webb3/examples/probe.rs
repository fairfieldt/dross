//! Checks the client's networking against a real server, with no window:
//! `probe HOST:PORT [SECONDS] [start MACHINE HARNESS FOLDER PROMPT]`, with the key on standard input.
use oscar_webb3::{Net, News, Request, api::Lifecycle, endpoints::{Answer, Api, NewSession}, http::{Client, uuid4}};
use std::{io::Read, sync::mpsc, time::{Duration, Instant}};

fn random() -> [u8; 16] {
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom").unwrap().read_exact(&mut bytes).unwrap();
    bytes
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut key = String::new();
    std::io::stdin().read_to_string(&mut key).unwrap();
    let seconds = args.get(2).map_or(20, |s| s.parse().unwrap());
    let (tell, news) = mpsc::channel();
    let mut net = Net::start(Client { connector: oscar_http::host::HostNetwork, address: args[1].clone(), key: key.trim().to_string() }, move |n| {
        let _ = tell.send(n);
    });
    let end = Instant::now() + Duration::from_secs(seconds);
    let (mut opened, mut started) = (None::<String>, false);
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        let Ok(item) = news.recv_timeout(left) else { break };
        match item {
            News::Stale => {
                println!("stale: refreshing");
                net.request(Request::Refresh(Default::default()));
            }
            News::Changed => println!("changed"),
            News::Lists { sessions, inbox, permissions, machines } => {
                let waiting = sessions.iter().filter(|s| s.lifecycle == Lifecycle::Waiting).count();
                println!("lists: {} tasks ({waiting} waiting), {} inbox, {} permissions, {} machines ({} online)",
                    sessions.len(), inbox.len(), permissions.len(), machines.len(), machines.iter().filter(|m| m.online).count());
                if opened.is_none()
                    && args.get(3).is_none_or(|a| a != "start")
                    && let Some(first) = sessions.iter().find(|s| s.lifecycle == Lifecycle::Working).or(sessions.first())
                {
                    println!("opening {}", first.number);
                    opened = Some(first.id.clone());
                    net.request(Request::Open(first.id.clone()));
                    net.request(Request::Watch(Some(first.id.clone())));
                }
                if args.get(3).is_some_and(|a| a == "start") && !started {
                    started = true;
                    net.request(Request::Api(Api::StartSession(Box::new(NewSession {
                        machine: args[4].clone(),
                        harness: args[5].clone(),
                        folder: args[6].clone(),
                        prompt: args[7].clone(),
                        client_id: uuid4(random()),
                        ..NewSession::default()
                    }))));
                }
            }
            News::Session(session) => println!("session {} {:?}", session.number, session.lifecycle),
            News::Item(_, item) => println!("item seq {} {}", item.seq, kind(&item.body)),
            News::TaskStale(_) => println!("task stream connected"),
            News::Page { page, older, .. } => {
                let bytes: usize = page.items.iter().map(|i| kind(&i.body).len()).sum();
                println!("page: epoch {} head {} more {} older {older}: {} items ({bytes})", page.epoch, page.head_seq, page.has_more, page.items.len());
                let counts = page.items.iter().fold([0; 5], |mut c, i| {
                    c[match i.body {
                        oscar_webb3::api::ItemBody::User { .. } => 0,
                        oscar_webb3::api::ItemBody::Agent { .. } => 1,
                        oscar_webb3::api::ItemBody::Tool { .. } => 2,
                        oscar_webb3::api::ItemBody::Notice { .. } => 3,
                        _ => 4,
                    }] += 1;
                    c
                });
                println!("  user {} agent {} tool {} notice {} other {}", counts[0], counts[1], counts[2], counts[3], counts[4]);
            }
            News::Answer(Answer::Command(command)) => match command.session_id {
                Some(session) => {
                    println!("started {session}");
                    opened = Some(session.clone());
                    net.request(Request::Open(session.clone()));
                    net.request(Request::Watch(Some(session)));
                }
                None => {
                    std::thread::sleep(Duration::from_millis(500));
                    net.request(Request::Api(Api::Command(command.id)));
                }
            },
            News::Sent { .. } => println!("sent"),
            News::Folders(_, folders) => println!("folders: {}", folders.len()),
            other => println!("{other:?}"),
        }
    }
}

fn kind(body: &oscar_webb3::api::ItemBody) -> &'static str {
    match body {
        oscar_webb3::api::ItemBody::User { .. } => "user",
        oscar_webb3::api::ItemBody::Agent { .. } => "agent",
        oscar_webb3::api::ItemBody::Tool { .. } => "tool",
        oscar_webb3::api::ItemBody::Notice { .. } => "notice",
        _ => "other",
    }
}
