//! The network thread on dross, where it waits on the kernel's queue and netd, against `fake_webb3.FaultServer`:
//! `test-qemu.py --webb3-net`. Bootstrap: `network` and `resolver`, `ca` and `epoch` for TLS, values `webb3` (HOST:PORT
//! of the server), `proxy` (HOST:PORT of a SOCKS5 proxy), `closed` (a port nothing listens on) and `silent` (a port that accepts and says nothing). Each step
//! logs `netcheck: ok NAME` or `netcheck: FAIL NAME`, and the last `netcheck: done`. The server checks what it can see.
//! With `fetch` (a path), it only gets that from `webb3`, with `webb3-at` as where to connect, and logs `netcheck: fetched`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::{String, ToString}};
use core::{sync::atomic::{AtomicU64, Ordering}, time::Duration};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{self, Deadline},
    println,
    sync::{Receiver, channel},
    sys, thread,
};
use oscar_http::{native::NativeNetwork, socks::Socks5};
use oscar_tls::{MaybeTls, TlsConnector};
use oscar_webb3::{Net, News, Request, http::{Client, Patience}};

const LONG_MS: u64 = 30_000;
const BIG_REQUEST: usize = 4 << 20;

static BOOT_EPOCH: AtomicU64 = AtomicU64::new(0);
fn now() -> Option<u64> {
    let boot = BOOT_EPOCH.load(Ordering::Relaxed);
    (boot != 0).then(|| boot + sys::clock() / 1_000_000_000)
}

fn read_text(memory: Handle) -> Option<String> {
    let size = sys::mem_size(memory).ok()?;
    let at = sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ).ok()?;
    // SAFETY: mapped readable for `size` bytes just now, and unmapped after this copy.
    let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) }.to_vec();
    let _ = sys::vm_unmap(at, size);
    Some(String::from_utf8(bytes).ok()?.trim_matches(|c: char| c.is_whitespace() || c == '\0').to_string())
}

fn connector(b: &Bootstrap) -> MaybeTls<Socks5<NativeNetwork>> {
    let inner = Socks5 { inner: NativeNetwork::new(b.handle("network"), b.handle("resolver")), proxy: b.value("proxy").map(String::from) };
    let Some(ca) = b.handle("ca") else { return MaybeTls::Plain(inner) };
    BOOT_EPOCH.store(b.value_u64("epoch").unwrap_or(0), Ordering::Relaxed);
    let roots = read_text(ca).expect("certificates");
    MaybeTls::Tls(TlsConnector { inner, config: oscar_tls::config(roots.as_bytes(), now).expect("certificates"), peer: b.value("webb3-at").map(String::from) })
}

/// News until `found` picks something out, or `None` after `ms`.
fn within<T>(news: &Receiver<News>, ms: u64, mut found: impl FnMut(&News) -> Option<T>) -> Option<T> {
    let deadline = Deadline::from_now(deadline::Duration::from_millis(ms));
    loop {
        let Ok(item) = news.recv_until(deadline) else { return None };
        if let Some(value) = found(&item) {
            return Some(value);
        }
    }
}

fn offline(news: &Receiver<News>, ms: u64) -> Option<String> {
    within(news, ms, |n| match n {
        News::Offline(why) => Some(why.clone()),
        _ => None,
    })
}

fn stale(news: &Receiver<News>) -> bool {
    within(news, LONG_MS, |n| matches!(n, News::Stale).then_some(())).is_some()
}

fn task_stale(news: &Receiver<News>, session: &str) -> bool {
    within(news, LONG_MS, |n| matches!(n, News::TaskStale(s) if s == session).then_some(())).is_some()
}

fn folders(news: &Receiver<News>, machine: &str) -> bool {
    within(news, LONG_MS, |n| matches!(n, News::Folders(m, _) if m == machine).then_some(())).is_some()
}

struct Check {
    connector: MaybeTls<Socks5<NativeNetwork>>,
    failures: u32,
}

impl Check {
    fn start(&self, address: &str, key: &str, patience: Patience) -> (Net, Receiver<News>) {
        let (tell, news) = channel();
        let client = Client { connector: self.connector.clone(), address: address.to_string(), key: key.to_string() };
        let net = Net::start_with(client, patience, move |item| {
            let _ = tell.send(item);
        });
        (net, news)
    }
    fn report(&mut self, name: &str, ok: bool, detail: &str) {
        if ok {
            println!("netcheck: ok {name}");
        } else {
            self.failures += 1;
            println!("netcheck: FAIL {name}: {detail}");
        }
    }
    /// A new client's list stream gets nowhere, saying so within `least_ms..=most_ms`.
    fn goes_offline(&mut self, name: &str, address: &str, least_ms: u64, most_ms: u64, patience: Patience, says: &str) {
        let begun = sys::clock();
        let (net, news) = self.start(address, "k", patience);
        let why = offline(&news, LONG_MS).unwrap_or_default();
        let took = (sys::clock() - begun) / 1_000_000;
        let said_once = why.matches("can't connect").count() <= 1;
        self.report(name, why.contains(says) && said_once && (least_ms..=most_ms).contains(&took), &format!("{why} after {took} ms"));
        drop(net);
    }
    /// Asks for the folders of a machine, which the server answers according to its name.
    fn fails(&mut self, net: &mut Net, news: &Receiver<News>, machine: &str, says: &str) {
        net.request(Request::Folders(machine.to_string()));
        let why = within(news, LONG_MS, |n| match n {
            News::Failed(why) => Some(why.clone()),
            _ => None,
        });
        let why = why.as_deref().unwrap_or("nothing");
        self.report(machine, why != "nothing" && why.contains(says), why);
    }

    fn run(&mut self, server: &str, closed: &str, silent: &str) {
        // QEMU's user network can take over a second to open a connection: see `trace.txt` in the measurements.
        let quick = Patience {
            connect: Duration::from_secs(3),
            handshake: Duration::from_secs(1),
            read: Duration::from_secs(3),
            stream: Duration::from_secs(1),
        };
        let host = server.rsplit_once(':').unwrap().0;
        let plain = matches!(self.connector, MaybeTls::Plain(_));

        // Connections that can't be made: each goes offline, saying why.
        self.goes_offline("a name with no address", "nosuch.test:80", 0, 5_000, Patience::default(), "can't connect");
        self.goes_offline("a refused port", &format!("{host}:{closed}"), 0, 5_000, Patience::default(), "can't connect");
        self.goes_offline("a name nobody answers for", "silent.test:80", 0, 11_000, Patience::default(), "can't connect");
        // With TLS, a server that takes the connection and then says nothing can't be connected to. Without, nothing has
        // anything to say until the stream's own time is up.
        let (least, most, says) = if plain { (900, 6_000, "timed out") } else { (3_900, 8_000, "can't connect") };
        self.goes_offline("a silent port", &format!("{host}:{silent}"), least, most, quick, says);

        // Failures of a working server are news, and the next request runs.
        let (mut net, news) = self.start(server, "k", Patience { read: Duration::from_secs(3), ..Patience::default() });
        let hello = stale(&news);
        self.report("the list stream", hello, "no hello");
        self.fails(&mut net, &news, "error", "500 it broke");
        self.fails(&mut net, &news, "cut", if plain { "short" } else { "TLS" });
        self.fails(&mut net, &news, "reset", "");
        self.fails(&mut net, &news, "silent", "timed out");
        net.request(Request::Folders("fine".to_string()));
        let fine = folders(&news, "fine");
        self.report("the next request after those", fine, "no folders");

        // A request far bigger than the socket's buffers, to a server slow to read it: it waits, and the rest goes on.
        let text: String = (0..BIG_REQUEST).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
        net.request(Request::Send { session: "big".to_string(), text, client_id: "big".to_string() });
        net.request(Request::Watch(Some("during".to_string())));
        let during = task_stale(&news, "during");
        self.report("a stream while a big request goes", during, "no hello");
        let sent = within(&news, LONG_MS, |n| match n {
            News::Sent { .. } => Some(true),
            News::SendFailed { .. } => Some(false),
            _ => None,
        });
        self.report("the big request", sent == Some(true), "not sent");

        // Leaving a task closes its stream. The server sees when.
        net.request(Request::Watch(Some("leaving".to_string())));
        let opened = task_stale(&news, "leaving");
        net.request(Request::Watch(Some("next".to_string())));
        let next = task_stale(&news, "next");
        self.report("opening another task", opened && next, "no hello");

        // A stream that never stops holds up nothing. Leaving it closes it with data unread, which resets its sender.
        net.request(Request::Watch(Some("flood".to_string())));
        let flooding = task_stale(&news, "flood");
        net.request(Request::Folders("fine".to_string()));
        let beside = folders(&news, "fine");
        self.report("a request beside a flood", flooding && beside, "no folders");
        net.request(Request::Watch(Some("after".to_string())));
        let after = task_stale(&news, "after");
        self.report("leaving a flood", after, "no hello");

        net.request(Request::Image("gone".to_string()));
        let gone = within(&news, LONG_MS, |n| match n {
            News::Image { blob, picture } if blob == "gone" => Some(picture.is_none()),
            _ => None,
        });
        self.report("a picture refused", gone == Some(true), "no news of it");
        net.request(Request::Image("good".to_string()));
        let shown = within(&news, LONG_MS, |n| match n {
            News::Image { blob, picture } if blob == "good" => Some(picture.is_some()),
            _ => None,
        });
        self.report("a picture", shown == Some(true), "not shown");

        // A stream with no keep-alives is given up on, with requests still going.
        let (mut watcher, watched) = self.start(server, "silent-stream", quick);
        let gave_up = offline(&watched, 10_000);
        self.report("a silent stream", gave_up.as_deref() == Some("timed out"), gave_up.as_deref().unwrap_or("nothing"));
        watcher.request(Request::Folders("fine".to_string()));
        let alongside = folders(&watched, "fine");
        self.report("a request alongside it", alongside, "no folders");
        drop(watcher);

        let (refused, refused_news) = self.start(server, "wrong", Patience::default());
        let signed_out = within(&refused_news, LONG_MS, |n| matches!(n, News::SignedOut).then_some(())).is_some();
        self.report("a refused key", signed_out, "not signed out");
        drop(refused);

        // Everything going at once, and then it's all dropped. The server sees whether all of that closes, and that
        // what's queued is never asked for. This program is still running then.
        net.request(Request::Folders("hold".to_string()));
        net.request(Request::Folders("queued".to_string()));
        net.request(Request::Image("hold".to_string()));
        net.request(Request::Watch(Some("hold".to_string())));
        task_stale(&news, "hold");
        thread::sleep(deadline::Duration::from_secs(1));
        println!("netcheck: dropping");
        drop(net);
        thread::sleep(deadline::Duration::from_secs(4));
    }
}

fn fetch(mut connector: MaybeTls<Socks5<NativeNetwork>>, address: &str, path: &str) -> i32 {
    let request = oscar_http::Request { method: "GET", path, headers: &[], body: None };
    let patience = Duration::from_secs(60);
    let timeouts = oscar_http::Timeouts { connect: patience, read: patience, write: patience };
    let started = sys::clock();
    let fetched = oscar_http::send(&mut connector, address, &request, timeouts).and_then(|mut response| {
        let status = response.status();
        response.read_to_end(16 << 20).map(|body| (status, body.len()))
    });
    let took_ms = (sys::clock() - started) / 1_000_000;
    match fetched {
        Ok((status, bytes)) => {
            println!("netcheck: fetched {status} {bytes} bytes in {took_ms} ms");
            i32::from(status != 200)
        }
        Err(why) => {
            println!("netcheck: FAIL fetch: {why}");
            1
        }
    }
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("netcheck bootstrap");
    let _ = sys::close(bootstrap);
    if let Some(path) = b.value("fetch") {
        return fetch(connector(&b), b.value("webb3").unwrap_or(""), path);
    }
    let mut check = Check { connector: connector(&b), failures: 0 };
    check.run(b.value("webb3").unwrap_or(""), b.value("closed").unwrap_or("1"), b.value("silent").unwrap_or("1"));
    println!("netcheck: done, {} failed", check.failures);
    i32::from(check.failures != 0)
}
