//! The network thread against a server that misbehaves: what the window hears, and what the server sees.
use oscar_http::host::HostNetwork;
use oscar_ui::FileEntry;
use oscar_webb3::{
    FileProblem, Files, Net, News, Request,
    endpoints::{Answer as Said, Api},
    http::{Client, MAX_EVENT, Patience},
    rules::{Mode, TaskFilter},
    net::image_path,
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc::{Receiver, channel},
    },
    thread,
    time::{Duration, Instant},
};

/// Longer than anything here should take.
const LONG: Duration = Duration::from_secs(20);
const LIST_STREAM: &str = "GET /api/events?list=1";

type Answer = Arc<dyn Fn(&str, &mut TcpStream) + Send + Sync>;
type Routes = Arc<Mutex<Vec<(String, Answer)>>>;

/// A connection's request, and when it ended.
#[derive(Clone)]
struct Seen {
    line: String,
    head: String,
    body: String,
    closed: Arc<Mutex<Option<Instant>>>,
}

#[derive(Clone)]
struct Server {
    address: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    routes: Routes,
    open: Arc<AtomicUsize>,
    most_open: Arc<AtomicUsize>,
}

fn read_request(socket: &mut TcpStream) -> Option<(String, String, String)> {
    let mut bytes = Vec::new();
    let mut piece = [0; 65536];
    loop {
        if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&bytes[..end]).into_owned();
            let length = head
                .lines()
                .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                .unwrap_or(0);
            if bytes.len() >= end + 4 + length {
                let body = String::from_utf8_lossy(&bytes[end + 4..end + 4 + length]).into_owned();
                return Some((head.lines().next().unwrap().to_string(), head.clone(), body));
            }
        }
        let count = socket.read(&mut piece).ok()?;
        if count == 0 {
            return None;
        }
        bytes.extend_from_slice(&piece[..count]);
    }
}

impl Server {
    fn bind(listener: TcpListener) -> Self {
        let server = Self {
            address: listener.local_addr().unwrap().to_string(),
            seen: Default::default(),
            routes: Default::default(),
            open: Default::default(),
            most_open: Default::default(),
        };
        let shared = server.clone();
        thread::spawn(move || {
            for socket in listener.incoming() {
                let mut socket = socket.unwrap();
                let shared = shared.clone();
                thread::spawn(move || {
                    let Some((line, head, body)) = read_request(&mut socket) else { return };
                    let closed = Arc::new(Mutex::new(None));
                    shared.seen.lock().unwrap().push(Seen { line: line.clone(), head, body: body.clone(), closed: closed.clone() });
                    let open = shared.open.fetch_add(1, Ordering::SeqCst) + 1;
                    shared.most_open.fetch_max(open, Ordering::SeqCst);
                    let route = shared.routes.lock().unwrap().iter().find(|(start, _)| line.starts_with(start.as_str())).map(|(_, a)| a.clone());
                    match route {
                        Some(answer) => answer(&body, &mut socket),
                        None => json_answer(&mut socket, 200, "{}"),
                    }
                    shared.open.fetch_sub(1, Ordering::SeqCst);
                    *closed.lock().unwrap() = Some(Instant::now());
                });
            }
        });
        // Whatever a test is about, it has a list stream that says hello, unless it says otherwise.
        server.route(LIST_STREAM, hold_stream);
        server
    }
    fn new() -> Self {
        Self::bind(TcpListener::bind("127.0.0.1:0").unwrap())
    }
    /// The newest route for a beginning of a request line comes first.
    fn route(&self, start: &str, answer: impl Fn(&str, &mut TcpStream) + Send + Sync + 'static) {
        self.routes.lock().unwrap().insert(0, (start.to_string(), Arc::new(answer)));
    }
    fn client(&self) -> Client<HostNetwork> {
        Client { connector: HostNetwork, address: self.address.clone(), key: "k".into() }
    }
    fn start(&self) -> (Net, Receiver<News>) {
        self.start_with(Patience::default())
    }
    fn start_with(&self, patience: Patience) -> (Net, Receiver<News>) {
        let (tell, news) = channel();
        let net = Net::start_with(self.client(), patience, move |n| {
            let _ = tell.send(n);
        });
        (net, news)
    }
    fn count(&self, start: &str) -> usize {
        self.seen.lock().unwrap().iter().filter(|s| s.line.starts_with(start)).count()
    }
    fn lines(&self) -> Vec<String> {
        self.seen.lock().unwrap().iter().map(|s| s.line.clone()).collect()
    }
    fn last(&self, start: &str) -> Seen {
        self.seen.lock().unwrap().iter().rfind(|s| s.line.starts_with(start)).expect("the request").clone()
    }
    fn wait_for(&self, start: &str, count: usize) {
        let begun = Instant::now();
        while self.count(start) < count {
            assert!(begun.elapsed() < LONG, "no {count} of {start}: {:?}", self.lines());
            thread::sleep(Duration::from_millis(1));
        }
    }
}

fn json_answer(socket: &mut TcpStream, status: u16, body: &str) {
    let _ = write!(socket, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n{body}", body.len());
}

fn chunk(socket: &mut TcpStream, text: &str) -> std::io::Result<()> {
    write!(socket, "{:x}\r\n{text}\r\n", text.len())
}

const STREAM_HEAD: &str = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";

/// Says hello, then stays open until the client goes.
fn hold_stream(_: &str, socket: &mut TcpStream) {
    let _ = write!(socket, "{STREAM_HEAD}");
    let _ = chunk(socket, "event: hello\ndata: {}\n\n");
    until_closed(socket);
}

fn until_closed(socket: &mut TcpStream) {
    let mut bytes = [0; 64];
    while matches!(socket.read(&mut bytes), Ok(count) if count != 0) {}
}

/// News up to and including what `found` picks out.
fn until<T>(news: &Receiver<News>, what: &str, mut found: impl FnMut(&News) -> Option<T>) -> T {
    let begun = Instant::now();
    loop {
        let left = LONG.checked_sub(begun.elapsed()).unwrap_or_else(|| panic!("no {what}"));
        let item = news.recv_timeout(left).unwrap_or_else(|_| panic!("no {what}"));
        if let Some(value) = found(&item) {
            return value;
        }
    }
}

fn failure(news: &Receiver<News>) -> String {
    until(news, "a failure", |n| match n {
        News::Failed(why) => Some(why.clone()),
        News::SignedOut => panic!("signed out"),
        _ => None,
    })
}

fn folders(machine: &str) -> Request {
    Request::Folders(machine.to_string())
}

fn folders_news(news: &Receiver<News>, machine: &str) {
    until(news, "the folders", |n| matches!(n, News::Folders(m, _) if m == machine).then_some(()));
}

#[test]
fn a_refused_connection_goes_offline_then_recovers_when_the_server_comes_back() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let (tell, news) = channel();
    let client = Client { connector: HostNetwork, address: address.to_string(), key: "k".into() };
    let mut net = Net::start(client, move |n| {
        let _ = tell.send(n);
    });
    let why = until(&news, "going offline", |n| match n {
        News::Offline(why) => Some(why.clone()),
        _ => None,
    });
    assert!(why.contains("can't connect"), "{why}");
    net.request(folders("m"));
    assert!(failure(&news).contains("can't connect"));
    let server = Server::bind(TcpListener::bind(address).unwrap());
    until(&news, "hello", |n| matches!(n, News::Stale).then_some(()));
    net.request(folders("m"));
    folders_news(&news, "m");
    assert_eq!(server.count("GET /api/machines/m/folders"), 1);
}

#[test]
fn reconnecting_doesnt_wait_for_the_stream_to_try_again() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let (tell, news) = channel();
    let client = Client { connector: HostNetwork, address: address.to_string(), key: "k".into() };
    let mut net = Net::start(client, move |n| {
        let _ = tell.send(n);
    });
    // Enough failures that the next try is a good while off, a few doublings from a second.
    for _ in 0..3 {
        until(&news, "going offline", |n| matches!(n, News::Offline(_)).then_some(()));
    }
    let _server = Server::bind(TcpListener::bind(address).unwrap());
    let asked = Instant::now();
    net.request(Request::Reconnect);
    until(&news, "hello", |n| matches!(n, News::Stale).then_some(()));
    assert!(asked.elapsed() < Duration::from_secs(2), "{:?}", asked.elapsed());
}

#[test]
fn reconnecting_tries_again_with_a_key_that_was_refused() {
    let server = Server::new();
    let refused = Arc::new(AtomicUsize::new(1));
    let first = refused.clone();
    server.route(LIST_STREAM, move |_, s| {
        if first.swap(0, Ordering::SeqCst) == 1 {
            json_answer(s, 401, "");
        } else {
            hold_stream("", s);
        }
    });
    let (mut net, news) = server.start();
    until(&news, "the refusal", |n| matches!(n, News::SignedOut).then_some(()));
    net.request(Request::Reconnect);
    until(&news, "hello", |n| matches!(n, News::Stale).then_some(()));
}

#[test]
fn the_servers_errors_become_news_and_the_next_request_still_runs() {
    let server = Server::new();
    server.route("GET /api/machines/words", |_, s| json_answer(s, 500, "{\"error\":\"it broke\"}"));
    server.route("GET /api/machines/bare", |_, s| json_answer(s, 500, "not json"));
    server.route("GET /api/machines/garbage", |_, s| json_answer(s, 200, "not json"));
    server.route("GET /api/machines/key", |_, s| json_answer(s, 401, ""));
    server.route("GET /api/machines/nonsense", |_, s| {
        let _ = write!(s, "nonsense\r\n\r\n");
    });
    let (mut net, news) = server.start();
    net.request(folders("words"));
    assert_eq!(failure(&news), "500 it broke");
    net.request(folders("bare"));
    assert_eq!(failure(&news), "500 ");
    net.request(folders("garbage"));
    assert_eq!(failure(&news), "not JSON");
    net.request(folders("nonsense"));
    assert_eq!(failure(&news), "bad status line");
    net.request(folders("key"));
    until(&news, "signing out", |n| matches!(n, News::SignedOut).then_some(()));
    net.request(folders("fine"));
    folders_news(&news, "fine");
}

#[test]
fn a_body_cut_short_is_a_failure() {
    let server = Server::new();
    server.route("GET /api/machines/sized", |_, s| {
        let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{{\"folders\":");
    });
    server.route("GET /api/machines/chunked", |_, s| {
        let _ = write!(s, "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n40\r\n{{\"folders\":");
    });
    server.route("GET /api/machines/reset", |_, s| {
        let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nx");
        let _ = s.shutdown(Shutdown::Both);
    });
    let (mut net, news) = server.start();
    for machine in ["sized", "chunked", "reset"] {
        net.request(folders(machine));
        assert!(failure(&news).contains("short"), "{machine}");
    }
}

#[test]
fn a_gateway_error_is_asked_again_only_if_that_is_safe() {
    let server = Server::new();
    let tries = Arc::new(AtomicUsize::new(0));
    let counted = tries.clone();
    server.route("GET /api/machines/flaky", move |_, s| {
        if counted.fetch_add(1, Ordering::SeqCst) < 2 {
            json_answer(s, 502, "");
        } else {
            json_answer(s, 200, "{\"folders\":[]}");
        }
    });
    server.route("GET /api/machines/down", |_, s| json_answer(s, 503, ""));
    server.route("POST /api/sessions/t/commands", |_, s| json_answer(s, 502, ""));
    let (mut net, news) = server.start();
    net.request(folders("flaky"));
    folders_news(&news, "flaky");
    assert_eq!(tries.load(Ordering::SeqCst), 3);
    net.request(folders("down"));
    assert_eq!(failure(&news), "503 ");
    assert_eq!(server.count("GET /api/machines/down"), 3);
    net.request(Request::Send { session: "t".into(), text: "hi".into(), client_id: "c".into() });
    until(&news, "the send failing", |n| matches!(n, News::SendFailed { .. }).then_some(()));
    assert_eq!(server.count("POST /api/sessions/t/commands"), 1);
}

#[test]
fn a_silent_server_times_out_without_holding_up_what_follows() {
    let server = Server::new();
    server.route("GET /api/machines/silent", |_, s| until_closed(s));
    server.route("GET /api/machines/stalled", |_, s| {
        let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nx");
        until_closed(s);
    });
    let patience = Patience { read: Duration::from_millis(200), ..Patience::default() };
    let (mut net, news) = server.start_with(patience);
    for machine in ["silent", "stalled"] {
        let begun = Instant::now();
        net.request(folders(machine));
        assert_eq!(failure(&news), "timed out");
        assert!(begun.elapsed() >= Duration::from_millis(200), "{:?}", begun.elapsed());
        assert!(begun.elapsed() < Duration::from_secs(5), "{:?}", begun.elapsed());
        // Given up on means closed.
        let seen = server.last(&format!("GET /api/machines/{machine}"));
        let closing = Instant::now();
        while seen.closed.lock().unwrap().is_none() {
            assert!(closing.elapsed() < LONG);
            thread::sleep(Duration::from_millis(1));
        }
    }
    net.request(folders("fine"));
    folders_news(&news, "fine");
}

#[test]
fn a_silent_stream_goes_offline_and_tries_again() {
    let server = Server::new();
    server.route(LIST_STREAM, |_, s| {
        let _ = write!(s, "{STREAM_HEAD}");
        let _ = s.flush();
        until_closed(s);
    });
    let patience = Patience { stream: Duration::from_millis(200), ..Patience::default() };
    let (_net, news) = server.start_with(patience);
    let why = until(&news, "going offline", |n| match n {
        News::Offline(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(why, "timed out");
    server.wait_for(LIST_STREAM, 2);
}

#[test]
fn a_stream_that_ends_comes_back_with_no_error_and_keep_alives_hold_it() {
    let server = Server::new();
    server.route(LIST_STREAM, |_, s| {
        let _ = write!(s, "{STREAM_HEAD}");
        let _ = chunk(s, "event: hello\ndata: {}\n\n");
        for _ in 0..6 {
            thread::sleep(Duration::from_millis(250));
            let _ = chunk(s, ": keep-alive\n\n");
        }
        let _ = chunk(s, "");
    });
    // Less than the keep-alives add up to, and well over one of them even with other tests running.
    let patience = Patience { stream: Duration::from_secs(1), ..Patience::default() };
    let (_net, news) = server.start_with(patience);
    for _ in 0..2 {
        until(&news, "hello", |n| match n {
            News::Stale => Some(()),
            News::Offline(why) => panic!("{why}"),
            _ => None,
        });
    }
}

#[test]
fn a_refused_key_on_a_stream_signs_out_and_it_stays_closed() {
    let server = Server::new();
    server.route(LIST_STREAM, |_, s| json_answer(s, 401, ""));
    let (mut net, news) = server.start();
    until(&news, "signing out", |n| matches!(n, News::SignedOut).then_some(()));
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(server.count(LIST_STREAM), 1);
    net.request(folders("m"));
    folders_news(&news, "m");
}

#[test]
fn leaving_a_task_closes_its_stream_at_once() {
    let server = Server::new();
    server.route("GET /api/events?sessions=", hold_stream);
    let (mut net, news) = server.start();
    net.request(Request::Watch(Some("a".into())));
    until(&news, "the task's hello", |n| matches!(n, News::TaskStale(s) if s == "a").then_some(()));
    let first = server.last("GET /api/events?sessions=a");
    let begun = Instant::now();
    net.request(Request::Watch(Some("b".into())));
    until(&news, "the next task's hello", |n| matches!(n, News::TaskStale(s) if s == "b").then_some(()));
    while first.closed.lock().unwrap().is_none() {
        assert!(begun.elapsed() < Duration::from_secs(1), "the old stream stayed open");
        thread::sleep(Duration::from_millis(1));
    }
    let second = server.last("GET /api/events?sessions=b");
    assert!(second.closed.lock().unwrap().is_none());
    net.request(Request::Watch(None));
    let begun = Instant::now();
    while second.closed.lock().unwrap().is_none() {
        assert!(begun.elapsed() < Duration::from_secs(1), "the stream stayed open");
        thread::sleep(Duration::from_millis(1));
    }
    assert!(server.last(LIST_STREAM).closed.lock().unwrap().is_none());
}

#[test]
fn leaving_a_task_while_its_stream_is_waiting_to_reconnect_stops_that() {
    let server = Server::new();
    server.route("GET /api/events?sessions=", |_, s| json_answer(s, 500, ""));
    let (mut net, news) = server.start();
    net.request(Request::Watch(Some("a".into())));
    until(&news, "going offline", |n| matches!(n, News::Offline(_)).then_some(()));
    net.request(Request::Watch(None));
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(server.count("GET /api/events?sessions="), 1);
}

#[test]
fn news_for_a_task_after_leaving_it_stops() {
    let server = Server::new();
    server.route("GET /api/events?sessions=", |_, s| {
        let _ = write!(s, "{STREAM_HEAD}");
        let _ = chunk(s, "event: hello\ndata: {}\n\n");
        loop {
            thread::sleep(Duration::from_millis(1));
            if chunk(s, "event: reset\ndata: {}\n\n").is_err() {
                return;
            }
        }
    });
    let (mut net, news) = server.start();
    net.request(Request::Watch(Some("a".into())));
    until(&news, "a reset", |n| matches!(n, News::TaskReset(_)).then_some(()));
    net.request(Request::Watch(None));
    net.request(folders("m"));
    folders_news(&news, "m");
    thread::sleep(Duration::from_millis(50));
    while news.try_recv().is_ok() {}
    thread::sleep(Duration::from_millis(50));
    assert!(news.try_recv().is_err(), "more news from a closed stream");
}

#[test]
fn dropping_it_closes_everything_at_once_and_starts_nothing_more() {
    let server = Server::new();
    server.route("GET /api/machines/slow", |_, s| until_closed(s));
    server.route("GET /api/events?sessions=", hold_stream);
    server.route("GET /api/blobs/", |_, s| until_closed(s));
    let (mut net, news) = server.start();
    net.request(Request::Watch(Some("a".into())));
    net.request(Request::Image("p".into()));
    net.request(Request::Image("q".into()));
    net.request(folders("slow"));
    net.request(folders("queued"));
    server.wait_for("GET /api/machines/slow", 1);
    server.wait_for("GET /api/blobs/", 1);
    server.wait_for("GET /api/events?sessions=", 1);
    let begun = Instant::now();
    drop(net);
    while server.open.load(Ordering::SeqCst) != 0 {
        assert!(begun.elapsed() < Duration::from_secs(1), "still open: {:?}", server.lines());
        thread::sleep(Duration::from_millis(1));
    }
    thread::sleep(Duration::from_millis(100));
    assert_eq!(server.count("GET /api/machines/queued"), 0);
    assert_eq!(server.count("GET /api/blobs/"), 1);
    while let Ok(item) = news.try_recv() {
        assert!(matches!(item, News::Stale | News::TaskStale(_)), "{item:?}");
    }
    assert!(news.recv_timeout(Duration::from_secs(1)).is_err(), "the network thread still has its callback");
}

#[test]
fn requests_run_one_at_a_time_in_order_while_streams_and_pictures_go_on() {
    let server = Server::new();
    let (go, gate) = channel::<()>();
    let gate = Arc::new(Mutex::new(gate));
    server.route("GET /api/machines/first", move |_, s| {
        gate.lock().unwrap().recv().unwrap();
        json_answer(s, 200, "{\"folders\":[]}");
    });
    server.route("GET /api/blobs/", |_, s| json_answer(s, 404, ""));
    server.route("GET /api/events?sessions=", hold_stream);
    let (mut net, news) = server.start();
    net.request(folders("first"));
    net.request(Request::Send { session: "t".into(), text: "one".into(), client_id: "1".into() });
    net.request(Request::Send { session: "t".into(), text: "two".into(), client_id: "2".into() });
    net.request(Request::Interrupt { session: "t".into(), client_id: "3".into() });
    server.wait_for("GET /api/machines/first", 1);
    // A slow request holds up only the requests after it.
    net.request(Request::Watch(Some("a".into())));
    until(&news, "the task's hello", |n| matches!(n, News::TaskStale(_)).then_some(()));
    net.request(Request::Image("p".into()));
    until(&news, "the picture", |n| matches!(n, News::Image { blob, picture: None } if blob == "p").then_some(()));
    assert_eq!(server.count("POST"), 0);
    go.send(()).unwrap();
    folders_news(&news, "first");
    for _ in 0..2 {
        until(&news, "sending", |n| matches!(n, News::Sent { .. }).then_some(()));
    }
    server.wait_for("POST", 3);
    let posts: Vec<Value> = server
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.line.starts_with("POST"))
        .map(|s| serde_json::from_str(&s.body).unwrap())
        .collect();
    let ids: Vec<&str> = posts.iter().map(|p| p["clientMessageId"].as_str().unwrap()).collect();
    assert_eq!(ids, ["1", "2", "3"]);
    assert_eq!(posts[1]["payload"]["content"][0]["text"], "two");
    // One each: the list stream, the task's, the slow request or what followed it, and a picture.
    assert!(server.most_open.load(Ordering::SeqCst) <= 4);
}

#[test]
fn a_request_too_big_for_the_sockets_goes_whole_while_the_streams_go_on() {
    const SIZE: usize = 8 << 20;
    let server = Server::new();
    let (go, gate) = channel::<()>();
    let gate = Arc::new(Mutex::new(gate));
    // This reads nothing until told, so the client has to wait to write.
    server.routes.lock().unwrap().clear();
    server.route(LIST_STREAM, hold_stream);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (body_seen, stream_address) = (seen.clone(), server.address.clone());
    thread::spawn(move || {
        for socket in listener.incoming() {
            let mut socket = socket.unwrap();
            let mut first = [0; 512];
            let count = socket.peek(&mut first).unwrap();
            if String::from_utf8_lossy(&first[..count]).starts_with("POST") {
                gate.lock().unwrap().recv().unwrap();
                let (_, _, body) = read_request(&mut socket).unwrap();
                body_seen.lock().unwrap().push(body);
                json_answer(&mut socket, 200, "{}");
            } else {
                let mut to = TcpStream::connect(&stream_address).unwrap();
                let mut back = to.try_clone().unwrap();
                let mut from = socket.try_clone().unwrap();
                thread::spawn(move || {
                    let _ = std::io::copy(&mut from, &mut to);
                });
                thread::spawn(move || {
                    let _ = std::io::copy(&mut back, &mut socket);
                });
            }
        }
    });
    let (tell, news) = channel();
    let mut net = Net::start(Client { connector: HostNetwork, address, key: "k".into() }, move |n| {
        let _ = tell.send(n);
    });
    until(&news, "hello", |n| matches!(n, News::Stale).then_some(()));
    let text = "x".repeat(SIZE);
    net.request(Request::Send { session: "t".into(), text: text.clone(), client_id: "c".into() });
    // It can't all have gone, and the stream still answers.
    thread::sleep(Duration::from_millis(100));
    net.request(Request::Watch(Some("a".into())));
    go.send(()).unwrap();
    until(&news, "sending", |n| matches!(n, News::Sent { .. }).then_some(()));
    let body: Value = serde_json::from_str(&seen.lock().unwrap()[0]).unwrap();
    assert_eq!(body["payload"]["content"][0]["text"].as_str().unwrap().len(), SIZE);
    assert_eq!(body["payload"]["content"][0]["text"], json!(text));
}

#[test]
fn a_large_event_comes_whole_across_chunks_and_an_oversized_one_is_dropped() {
    let server = Server::new();
    let item = json!({"id": "i", "ord": 1, "seq": 1, "kind": "agentMessage", "content": [{"type": "text", "text": "y".repeat(MAX_EVENT - 200)}]}).to_string();
    assert!(item.len() < MAX_EVENT);
    let huge = "z".repeat(MAX_EVENT + 1);
    server.route("GET /api/events?sessions=", move |_, s| {
        let _ = write!(s, "{STREAM_HEAD}");
        let _ = chunk(s, "event: hello\ndata: {}\n\n");
        let _ = chunk(s, &format!("event: item\ndata: {huge}\n\n"));
        let text = format!("event: item\ndata: {item}\n\n");
        for piece in text.as_bytes().chunks(10_007) {
            let _ = chunk(s, str::from_utf8(piece).unwrap());
            let _ = s.flush();
        }
        until_closed(s);
    });
    let (mut net, news) = server.start();
    net.request(Request::Watch(Some("a".into())));
    until(&news, "hello", |n| matches!(n, News::TaskStale(_)).then_some(()));
    let seq = until(&news, "the event", |n| match n {
        News::Item(_, item) => Some(item.seq),
        News::Offline(why) => panic!("{why}"),
        _ => None,
    });
    assert_eq!(seq, 1);
    assert!(news.recv_timeout(Duration::from_millis(100)).is_err());
}

#[test]
fn a_stream_that_never_stops_holds_up_nothing() {
    let server = Server::new();
    server.route(LIST_STREAM, |_, s| {
        let _ = write!(s, "{STREAM_HEAD}");
        let _ = chunk(s, "event: hello\ndata: {}\n\n");
        let noise = format!(": {}\n", "n".repeat(60_000));
        while chunk(s, &noise).is_ok() {}
    });
    let (mut net, news) = server.start();
    until(&news, "hello", |n| matches!(n, News::Stale).then_some(()));
    let begun = Instant::now();
    net.request(folders("m"));
    folders_news(&news, "m");
    assert!(begun.elapsed() < Duration::from_secs(5), "{:?}", begun.elapsed());
    let begun = Instant::now();
    drop(net);
    while server.open.load(Ordering::SeqCst) != 0 {
        assert!(begun.elapsed() < Duration::from_secs(5), "still open");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn pictures_come_newest_first_and_forgetting_takes_the_rest_away() {
    let server = Server::new();
    let (go, gate) = channel::<()>();
    let gate = Arc::new(Mutex::new(gate));
    server.route("GET /api/blobs/", move |_, s| {
        gate.lock().unwrap().recv().unwrap();
        json_answer(s, 404, "");
    });
    let (mut net, news) = server.start();
    net.request(Request::Image("a0".to_string()));
    server.wait_for("GET /api/blobs/", 1);
    for name in ["a1", "a2", "a3"] {
        net.request(Request::Image(name.to_string()));
    }
    thread::sleep(Duration::from_millis(50));
    assert_eq!(server.count("GET /api/blobs/"), 1, "one at a time");
    let got = |news: &Receiver<News>| until(news, "a picture", |n| match n {
        News::Image { blob, .. } => Some(blob.clone()),
        _ => None,
    });
    let first = server.last("GET /api/blobs/").line;
    assert!(first.contains(&image_path("a0")), "{first}");
    go.send(()).unwrap();
    assert_eq!(got(&news), "a0");
    go.send(()).unwrap();
    assert_eq!(got(&news), "a3");
    server.wait_for("GET /api/blobs/", 3);
    net.request(Request::ForgetImages);
    go.send(()).unwrap();
    assert_eq!(got(&news), "a2");
    thread::sleep(Duration::from_millis(100));
    assert_eq!(server.count("GET /api/blobs/"), 3, "a forgotten picture was fetched");
}

/// Files in memory, for the network thread to read.
struct MemoryFiles(Vec<(&'static str, Vec<u8>)>);
impl Files for MemoryFiles {
    fn list(&mut self, folder: &str) -> Option<Vec<FileEntry>> {
        (folder.is_empty()).then(|| self.0.iter().map(|(name, _)| FileEntry { name: name.to_string(), is_directory: false }).collect())
    }
    fn size(&mut self, path: &str) -> Result<u64, FileProblem> {
        self.0.iter().find(|(name, _)| *name == path).map(|(_, bytes)| bytes.len() as u64).ok_or(FileProblem::Unreadable)
    }
    fn read(&mut self, path: &str, limit: usize) -> Result<Vec<u8>, FileProblem> {
        let (_, bytes) = self.0.iter().find(|(name, _)| *name == path).ok_or(FileProblem::Unreadable)?;
        if bytes.len() > limit { Err(FileProblem::TooLarge) } else { Ok(bytes.clone()) }
    }
}
/// A small picture the decoder can read.
fn png_bytes() -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, 2, 2);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().unwrap().write_image_data(&[255; 12]).unwrap();
    out
}

#[test]
fn a_file_goes_up_as_base64_with_progress_and_nothing_waits_for_it() {
    let server = Server::new();
    let (go, wait) = channel::<()>();
    let wait = Arc::new(Mutex::new(wait));
    server.route("POST /api/blobs", move |_, s| {
        wait.lock().unwrap().recv().unwrap();
        json_answer(s, 200, "{\"blob\":\"b1\",\"mediaType\":\"text/plain\"}");
    });
    server.route("GET /api/machines/m/folders", |_, s| json_answer(s, 200, "{\"folders\":[\"/a\"]}"));
    let (mut net, news) = server.start();
    let bytes = vec![b'x'; 1 << 20];
    net.set_files(Box::new(MemoryFiles(vec![("a.txt", bytes.clone())])));
    net.request(Request::Upload { owner: "t".into(), path: "a.txt".into(), media_type: "text/plain".into() });
    // It's said to be going, and everything else still goes.
    until(&news, "progress", |n| matches!(n, News::Uploading { owner, path, sent, total } if owner == "t" && path == "a.txt" && *sent > 0 && sent <= total).then_some(()));
    net.request(folders("m"));
    until(&news, "the folders", |n| matches!(n, News::Folders(m, _) if m == "m").then_some(()));
    go.send(()).unwrap();
    let blob = until(&news, "the blob", |n| match n {
        News::Uploaded { owner, path, blob } if owner == "t" && path == "a.txt" => Some(blob.clone()),
        _ => None,
    });
    assert_eq!(blob, "b1");
    let sent: Value = serde_json::from_str(&server.last("POST /api/blobs").body).unwrap();
    assert_eq!(sent["mediaType"], "text/plain");
    assert_eq!(sent["data"].as_str().unwrap().len(), (bytes.len() as f64 / 3.0).ceil() as usize * 4);
}

#[test]
fn an_upload_that_cant_be_read_or_is_refused_says_so() {
    let server = Server::new();
    server.route("POST /api/blobs", |_, s| json_answer(s, 400, "{\"error\":\"each file must be 25 MB or less\"}"));
    let (mut net, news) = server.start();
    net.set_files(Box::new(MemoryFiles(vec![("a.bin", vec![1, 2, 3])])));
    net.request(Request::Upload { owner: "t".into(), path: "gone.bin".into(), media_type: "application/octet-stream".into() });
    let why = until(&news, "the failure", |n| match n {
        News::UploadFailed { path, why, .. } if path == "gone.bin" => Some(why.clone()),
        _ => None,
    });
    assert_eq!(why, "", "the window says which file");
    net.request(Request::Upload { owner: "t".into(), path: "a.bin".into(), media_type: "application/octet-stream".into() });
    let why = until(&news, "the refusal", |n| match n {
        News::UploadFailed { path, why, .. } if path == "a.bin" => Some(why.clone()),
        _ => None,
    });
    assert!(why.contains("25 MB"), "{why}");
}

#[test]
fn a_file_is_looked_at_by_what_it_is_not_what_it_is_called() {
    let server = Server::new();
    let (mut net, news) = server.start();
    let large_picture: Vec<u8> = b"\xff\xd8\xff".iter().copied().chain(core::iter::repeat_n(0, 5 << 20)).collect();
    net.set_files(Box::new(MemoryFiles(vec![
        ("real.png", png_bytes()),
        ("fake.png", b"not a picture".to_vec()),
        ("notes.txt", b"words".to_vec()),
        ("huge.jpg", large_picture),
    ])));
    let attached = |news: &Receiver<News>, wanted: &'static str| until(news, wanted, |n| match n {
        News::Attached(attached) if attached.path == wanted => Some(attached.clone()),
        _ => None,
    });
    let ask = |net: &mut Net, path: &str| net.request(Request::Attach { owner: "t".into(), path: path.into() });
    ask(&mut net, "real.png");
    let real = attached(&news, "real.png");
    assert_eq!(real.media_type, "image/png");
    assert!(real.picture.is_some());
    ask(&mut net, "fake.png");
    let fake = attached(&news, "fake.png");
    assert_eq!(fake.media_type, "application/octet-stream");
    assert_eq!(fake.picture, None);
    ask(&mut net, "notes.txt");
    assert_eq!(attached(&news, "notes.txt").media_type, "text/plain");
    ask(&mut net, "huge.jpg");
    until(&news, "too large", |n| matches!(n, News::AttachFailed { path, problem: FileProblem::TooLarge, .. } if path == "huge.jpg").then_some(()));
    ask(&mut net, "missing");
    until(&news, "unreadable", |n| matches!(n, News::AttachFailed { path, problem: FileProblem::Unreadable, .. } if path == "missing").then_some(()));
    net.request(Request::ListFiles(String::new()));
    let names = until(&news, "the list", |n| match n {
        News::FilesListed { folder, entries } if folder.is_empty() => Some(entries.len()),
        _ => None,
    });
    assert_eq!(names, 4);
}

#[test]
fn a_send_says_whether_it_was_refused_or_just_not_answered() {
    let server = Server::new();
    server.route("POST /api/sessions/refused/commands", |_, s| json_answer(s, 409, "{\"error\":\"not now\"}"));
    server.route("POST /api/sessions/broken/commands", |_, s| json_answer(s, 503, "{\"error\":\"later\"}"));
    server.route("POST /api/sessions/fine/commands", |_, s| json_answer(s, 200, "{\"id\":\"c\"}"));
    let (mut net, news) = server.start();
    let send = |session: &str| Request::SendMessage { session: session.into(), payload: json!({"content": [{"type": "text", "text": "hi"}], "delivery": "auto"}), client_id: "c1".into() };
    net.request(send("refused"));
    let why = until(&news, "the refusal", |n| match n {
        News::SendRefused { session, why, .. } if session == "refused" => Some(why.clone()),
        _ => None,
    });
    assert_eq!(why, "not now");
    net.request(send("broken"));
    until(&news, "the failure", |n| matches!(n, News::SendFailed { session, .. } if session == "broken").then_some(()));
    net.request(send("fine"));
    until(&news, "the send", |n| matches!(n, News::Sent { session, client_id } if session == "fine" && client_id == "c1").then_some(()));
    let sent: Value = serde_json::from_str(&server.last("POST /api/sessions/fine/commands").body).unwrap();
    assert_eq!(sent, json!({"kind": "send", "clientMessageId": "c1", "payload": {"content": [{"type": "text", "text": "hi"}], "delivery": "auto"}}));
}

#[test]
fn lists_come_together_and_any_failure_is_the_whole_refresh_failing() {
    let server = Server::new();
    server.route("GET /api/sessions?", |_, s| json_answer(s, 200, "{\"sessions\":[]}"));
    server.route("GET /api/inbox", |_, s| json_answer(s, 200, "{\"items\":[]}"));
    server.route("GET /api/permissions", |_, s| json_answer(s, 200, "{\"permissions\":[]}"));
    server.route("GET /api/machines", |_, s| json_answer(s, 200, "{\"machines\":[{\"id\":\"m\",\"name\":\"m\",\"online\":true}]}"));
    let (mut net, news) = server.start();
    net.request(Request::Refresh(Default::default()));
    let listed = until(&news, "the lists", |n| match n {
        News::Lists { machines, .. } => Some(machines.len()),
        _ => None,
    });
    assert_eq!(listed, 1);
    server.route("GET /api/permissions", |_, s| json_answer(s, 500, "{\"error\":\"no\"}"));
    net.request(Request::Refresh(Default::default()));
    assert_eq!(failure(&news), "500 no");
    assert_eq!(server.count("GET /api/machines"), 1);
}

#[test]
fn a_request_of_the_api_hears_what_it_asked_for() {
    let server = Server::new();
    server.route("GET /api/notes", |_, s| json_answer(s, 200, "{\"notes\":[{\"path\":\"a.md\"}]}"));
    server.route("POST /api/notes", |_, s| json_answer(s, 200, "{\"note\":{\"path\":\"a.md\",\"version\":2}}"));
    server.route("DELETE /api/devices/d", |_, s| json_answer(s, 200, "{}"));
    let (mut net, news) = server.start();
    net.request(Request::Api(Api::Notes));
    let notes = until(&news, "the notes", |n| match n {
        News::Answer(Said::Notes(notes)) => Some(notes.clone()),
        _ => None,
    });
    assert_eq!(notes[0].path, "a.md");
    net.request(Request::Api(Api::WriteNote { path: "a.md".into(), content: "new".into(), version: 1 }));
    let version = until(&news, "the note", |n| match n {
        News::Answer(Said::NoteSaved(note)) => Some(note.version),
        _ => None,
    });
    assert_eq!(version, 2);
    assert_eq!(server.last("POST /api/notes").body, "{\"content\":\"new\",\"path\":\"a.md\",\"version\":1}");
    net.request(Request::Api(Api::RemoveDevice("d".into())));
    until(&news, "the removal", |n| matches!(n, News::Answer(Said::Done(Api::RemoveDevice(d))) if d == "d").then_some(()));
    server.wait_for("DELETE /api/devices/d", 1);
}

#[test]
fn a_request_of_the_api_that_fails_says_which_and_why() {
    let server = Server::new();
    server.route("POST /api/notes", |_, s| json_answer(s, 409, "{\"error\":\"it changed\"}"));
    server.route("GET /api/webb", |_, s| json_answer(s, 200, "not json"));
    server.route("GET /api/mcp", |_, s| json_answer(s, 401, ""));
    server.route("GET /api/files/f", |_, s| json_answer(s, 200, "{\"not\":\"a file\"}"));
    let (mut net, news) = server.start();
    let failed = |news: &Receiver<News>| until(news, "a failure", |n| match n {
        News::ApiFailed { call, status, why } => Some((call.clone(), *status, why.clone())),
        _ => None,
    });
    let write = Api::WriteNote { path: "a".into(), content: "c".into(), version: 1 };
    net.request(Request::Api(write.clone()));
    assert_eq!(failed(&news), (write, Some(409), "it changed".to_string()));
    net.request(Request::Api(Api::Webb));
    assert_eq!(failed(&news), (Api::Webb, None, "not JSON".to_string()));
    net.request(Request::Api(Api::File("f".into())));
    assert_eq!(failed(&news), (Api::File("f".into()), None, "not the answer asked for".to_string()));
    // A key that's gone says so too, whatever the request was.
    net.request(Request::Api(Api::Mcp));
    assert_eq!(failed(&news).1, Some(401));
    until(&news, "signing out", |n| matches!(n, News::SignedOut).then_some(()));
}

#[test]
fn a_status_from_in_front_of_the_server_has_no_words() {
    // As nginx answers for a path its listener doesn't pass: webb3-server's own errors are JSON with words.
    const NGINX_404: &str = "<html>\r\n<head><title>404 Not Found</title></head>\r\n<body>\r\n<center><h1>404 Not Found</h1></center>\r\n<hr><center>nginx</center>\r\n</body>\r\n</html>\r\n";
    let server = Server::new();
    server.route("GET /api/files ", |_, s| {
        let _ = write!(s, "HTTP/1.1 404 Not Found\r\nServer: nginx\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{NGINX_404}", NGINX_404.len());
    });
    server.route("GET /api/files/f ", |_, s| json_answer(s, 404, "{\"error\":\"file not found\"}"));
    let (mut net, news) = server.start();
    let failed = |news: &Receiver<News>| until(news, "a failure", |n| match n {
        News::ApiFailed { status, why, .. } => Some((*status, why.clone())),
        _ => None,
    });
    net.request(Request::Api(Api::Files { query: String::new(), kind: String::new(), before: None, limit: None }));
    assert_eq!(failed(&news), (Some(404), String::new()));
    net.request(Request::Api(Api::File("f".into())));
    assert_eq!(failed(&news), (Some(404), "file not found".to_string()));
}

#[test]
fn a_credential_goes_with_its_headers_and_is_not_kept() {
    let server = Server::new();
    server.route("POST /api/settings/auth-keys/codex", |_, s| json_answer(s, 428, "{}"));
    let (mut net, news) = server.start();
    net.request(Request::Api(Api::SaveAuthKey { provider: "codex".into(), owner: "me".into(), credential: "secret".into() }));
    let call = until(&news, "the failure", |n| match n {
        News::ApiFailed { call, status: Some(428), .. } => Some(call.clone()),
        _ => None,
    });
    assert!(!format!("{call:?}").contains("secret"));
    let sent = server.last("POST /api/settings/auth-keys/codex");
    assert_eq!(sent.body, "{\"credential\":\"secret\"}");
    assert!(sent.head.contains("X-Webb3-Auth-Owner: me"), "{}", sent.head);
    assert!(sent.head.contains("Cache-Control: no-store"), "{}", sent.head);
    assert!(sent.head.contains("Cookie: webb3_session=k"), "{}", sent.head);
}

#[test]
fn a_403_is_about_what_was_asked_and_not_the_key() {
    let server = Server::new();
    server.route("GET /api/machines/m", |_, s| json_answer(s, 403, "{\"error\":\"not for you\"}"));
    server.route("GET /api/settings/auth-keys", |_, s| json_answer(s, 403, "{\"error\":\"not for you\"}"));
    let fails = std::sync::Arc::new(AtomicUsize::new(0));
    let seen = fails.clone();
    server.route(LIST_STREAM, move |body, s| {
        if seen.fetch_add(1, Ordering::SeqCst) == 0 {
            json_answer(s, 403, "");
        } else {
            hold_stream(body, s);
        }
    });
    let (mut net, news) = server.start();
    let refused = |news: &Receiver<News>| until(news, "a refusal", |n| match n {
        News::Refused(why) => Some(why.clone()),
        News::SignedOut => panic!("a 403 isn't a dead key"),
        _ => None,
    });
    assert_eq!(refused(&news), "");
    // The stream goes on being tried, unlike one with a dead key.
    until(&news, "hello", |n| match n {
        News::Stale => Some(()),
        News::SignedOut => panic!("a 403 isn't a dead key"),
        _ => None,
    });
    net.request(folders("m"));
    assert_eq!(refused(&news), "not for you");
    net.request(Request::Api(Api::AuthKeys));
    let status = until(&news, "the failure", |n| match n {
        News::ApiFailed { status, .. } => Some(*status),
        News::SignedOut => panic!("a 403 isn't a dead key"),
        _ => None,
    });
    assert_eq!(status, Some(403));
}

#[test]
fn the_list_stream_says_what_changed() {
    let server = Server::new();
    server.route(LIST_STREAM, |_, s| {
        let _ = write!(s, "{STREAM_HEAD}");
        for event in [
            "event: action\ndata: {\"id\":\"t\"}\n\n",
            "event: note\ndata: {\"path\":\"a.md\"}\n\n",
            "event: post\ndata: {\"id\":\"p\"}\n\n",
            "event: file\ndata: {}\n\n",
            "event: settings\ndata: {\"key\":\"webb-display\"}\n\n",
            "event: action\ndata: not json\n\n",
            "event: brand-new\ndata: {}\n\n",
            "event: hello\ndata: {}\n\n",
        ] {
            let _ = chunk(s, event);
        }
        until_closed(s);
    });
    let (_net, news) = server.start();
    let heard: Vec<News> = std::iter::from_fn(|| news.recv_timeout(LONG).ok()).take_while(|n| !matches!(n, News::Stale)).collect();
    assert_eq!(heard, vec![News::Todo("t".into()), News::Note("a.md".into()), News::Post("p".into()), News::File, News::Settings("webb-display".into())]);
}

#[test]
fn the_task_stream_says_what_a_task_is_doing() {
    let server = Server::new();
    server.route("GET /api/events?sessions=", |_, s| {
        let _ = write!(s, "{STREAM_HEAD}");
        for event in [
            "event: session\ndata: {\"id\":\"a\",\"state\":\"running\"}\n\n",
            "event: delta\ndata: {\"session\":\"a\",\"stream\":\"x\",\"kind\":\"text\",\"text\":\"hi\",\"off\":0}\n\n",
            "event: streams\ndata: {\"streams\":[{\"session\":\"a\",\"stream\":\"x\",\"kind\":\"text\",\"text\":\"hi\"}]}\n\n",
            "event: streamsEnded\ndata: {\"streams\":[\"x\"]}\n\n",
            "event: command\ndata: {\"id\":\"c\",\"kind\":\"send\",\"state\":\"queued\"}\n\n",
            "event: hello\ndata: {}\n\n",
        ] {
            let _ = chunk(s, event);
        }
        until_closed(s);
    });
    let (mut net, news) = server.start();
    net.request(Request::Watch(Some("a".into())));
    let mut heard = Vec::new();
    while let Ok(item) = news.recv_timeout(LONG) {
        if matches!(item, News::TaskStale(_)) {
            break;
        }
        if !matches!(item, News::Stale) {
            heard.push(item);
        }
    }
    assert!(matches!(&heard[0], News::Session(s) if s.id == "a" && s.state == "running"));
    assert!(matches!(&heard[1], News::Delta(d) if d.stream == "x" && d.text == "hi" && d.off == Some(0)));
    assert!(matches!(&heard[2], News::Streams { session, streams } if session == "a" && streams.len() == 1));
    assert!(matches!(&heard[3], News::StreamsEnded { session, streams } if session == "a" && streams == &["x".to_string()]));
    assert!(matches!(&heard[4], News::Command(c) if c.id == "c" && c.state == "queued"));
}

#[test]
fn an_answer_the_server_refuses_says_why_and_what_it_was_for() {
    let server = Server::new();
    server.route("POST /api/inbox/q", |_, socket| json_answer(socket, 400, r#"{"error":"That was already answered."}"#));
    server.route("POST /api/inbox/seen", |_, socket| json_answer(socket, 409, r#"{"error":"This item changed. Read it again."}"#));
    server.route("POST /api/permissions/p", |_, socket| json_answer(socket, 400, r#"{"error":"already allowed"}"#));
    let (mut net, news) = server.start();
    let refused = |news: &Receiver<News>| until(news, "a refusal", |n| match n {
        News::AnswerFailed { id, status, why } => Some((id.clone(), *status, why.clone())),
        _ => None,
    });
    net.request(Request::Reply { id: "q".into(), body: json!({"action": "skip"}) });
    assert_eq!(refused(&news), ("q".to_string(), Some(400), "That was already answered.".to_string()));
    net.request(Request::Seen { id: "n".into(), revision: 3 });
    assert_eq!(refused(&news), ("n".to_string(), Some(409), "This item changed. Read it again.".to_string()));
    net.request(Request::Permission { id: "p".into(), decision: "deny".into(), answers: Default::default(), client_id: "c".into() });
    assert_eq!(refused(&news), ("p".to_string(), Some(400), "already allowed".to_string()));
}

#[test]
fn an_answer_that_goes_through_is_news_and_the_inbox_is_looked_at_again() {
    let server = Server::new();
    let (mut net, news) = server.start();
    net.request(Request::Reply { id: "q".into(), body: json!({"action": "skip"}) });
    until(&news, "the reply", |n| matches!(n, News::Replied(id) if id == "q").then_some(()));
    until(&news, "the inbox changing", |n| matches!(n, News::InboxChanged).then_some(()));
    net.request(Request::Permission { id: "p".into(), decision: "deny".into(), answers: Default::default(), client_id: "c".into() });
    until(&news, "the permission", |n| matches!(n, News::PermissionAnswered(id) if id == "p").then_some(()));
    until(&news, "the inbox changing", |n| matches!(n, News::InboxChanged).then_some(()));
}

#[test]
fn the_inbox_alone_can_be_asked_for() {
    let server = Server::new();
    server.route("GET /api/inbox", |_, socket| json_answer(socket, 200, r#"{"items":[{"id":"q","kind":"question","text":"?"}]}"#));
    server.route("GET /api/permissions", |_, socket| json_answer(socket, 200, r#"{"permissions":[{"id":"p","sessionId":"s","tool":"Bash"}]}"#));
    let (mut net, news) = server.start();
    net.request(Request::Api(Api::Inbox));
    net.request(Request::Api(Api::Permissions));
    let items = until(&news, "the items", |n| match n {
        News::Answer(Said::Inbox(items)) => Some(items.clone()),
        _ => None,
    });
    assert_eq!(items[0].id, "q");
    let permissions = until(&news, "the permissions", |n| match n {
        News::Answer(Said::Permissions(list)) => Some(list.clone()),
        _ => None,
    });
    assert_eq!(permissions[0].id, "p");
    assert_eq!(server.count("GET /api/sessions"), 0, "nothing else");
}

#[test]
fn a_refresh_lists_the_tasks_of_its_filter() {
    let server = Server::new();
    server.route("GET /api/sessions?", |_, s| json_answer(s, 200, "{\"sessions\":[{\"id\":\"a\"}]}"));
    let (mut net, news) = server.start();
    net.request(Request::Refresh(TaskFilter { mode: Mode::Agents, query: "x".into(), ..TaskFilter::default() }));
    let count = until(&news, "the lists", |n| match n {
        News::Lists { sessions, .. } => Some(sessions.len()),
        _ => None,
    });
    assert_eq!(count, 1);
    assert_eq!(server.last("GET /api/sessions?").line, "GET /api/sessions?archived=false&kind=agents&limit=200&q=x HTTP/1.1");
    for later in ["GET /api/inbox ", "GET /api/permissions ", "GET /api/machines "] {
        assert_eq!(server.count(later), 1, "{later}");
    }
}
