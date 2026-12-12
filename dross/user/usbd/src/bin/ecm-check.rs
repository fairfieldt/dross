//! Checks a USB Ethernet adapter usbd serves, through the network service as any program reaches it, for
//! user/usbd/tests/ohci-qemu.py's `ecm` scenarios. It prints `ok   ...`/`FAIL ...` lines and `ecm-check: STEP name`
//! when a step is done (for the harness to plug or pull a device), and ends with `ecm-check PASS` or `ecm-check FAIL`.
//!
//! - `link`: waits until link `%link` (1, the wired one, or 2) is up with address `%from` (ADDRESS, or ADDRESS/PREFIX
//!   for any address a DHCP server may give in that subnet; the later steps use the one it got), and says how long it took.
//! - `tcp`: to the host's server at `%tcp` (ADDRESS:PORT; ohci-qemu.py's `serve_tcp`), a connection that must leave
//!   from `%from`, `%bytes` sent and checked by the server, then `%bytes` received and checked here; each way timed.
//! - `udp`: `%udp`'s echo server gets datagrams whose frames are whole multiples of 64 bytes (from 64 to 1472, each
//!   needing a zero-length packet after it on a full-speed bulk pipe) and some that aren't, `%rounds` of each; every
//!   one must come back intact.
//! - `wired`: a connection to `%wired-tcp` must leave from `%wired-from` (the other link's fixed address), and link 1
//!   (no router) must not carry the default route.
//! - `replug`: says `STEP pull`, waits for link `%link` to go down, says `STEP plug`, waits for it to come back with
//!   its address, and runs `tcp` again.
//! - `dns`: the network service's resolver (`@resolver`) looks up `%name` (A), through the DNS server the DHCP lease
//!   named, and link `%link` must carry the default route.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::{
        datagram,
        network::{self, Address, Endpoint, Network, ReadResult, stream_rights as sr},
        resolver::{self, QueryType, Resolver},
    },
    sys,
};
dross_rt::main!(main);

const SEED: u8 = 0x5a;
/// UDP payloads whose frames (14 + 20 + 8 + payload) are 64, 128, 256, 512, 1024 and 1472 bytes, then some that
/// aren't a multiple of 64 (the frame of 1514 is the largest).
const ZLP_PAYLOADS: [usize; 6] = [22, 86, 214, 470, 982, 1430];
const OTHER_PAYLOADS: [usize; 4] = [1, 100, 1000, 1472];

fn pattern(at: usize, seed: u8) -> u8 {
    (at ^ (at >> 8) ^ (at >> 16)) as u8 ^ seed
}

/// FNV-1a over the bytes, as the host server sums them.
fn fnv(hash: u32, bytes: &[u8]) -> u32 {
    bytes.iter().fold(hash, |h, &b| (h ^ b as u32).wrapping_mul(0x0100_0193))
}

fn soon(seconds: u64) -> Deadline {
    Deadline::from_now(Duration::from_secs(seconds))
}

fn dotted(a: [u8; 4]) -> String {
    format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3])
}

fn ipv4(s: &str) -> Option<[u8; 4]> {
    let mut out = [0; 4];
    let mut parts = s.split('.');
    for b in &mut out {
        *b = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

/// `%from`: an address, or a subnet (ADDRESS/PREFIX) any address of which will do.
#[derive(Clone, Copy)]
struct Source {
    address: [u8; 4],
    prefix: u32,
}

impl Source {
    fn parse(s: &str) -> Option<Source> {
        let (address, prefix) = match s.split_once('/') {
            Some((a, p)) => (a, p.parse().ok().filter(|p| *p <= 32)?),
            None => (s, 32),
        };
        Some(Source { address: ipv4(address)?, prefix })
    }
    fn takes(&self, a: [u8; 4]) -> bool {
        let mask = if self.prefix == 0 { 0 } else { u32::MAX << (32 - self.prefix) };
        u32::from_be_bytes(a) & mask == u32::from_be_bytes(self.address) & mask
    }
    fn exact(a: [u8; 4]) -> Source {
        Source { address: a, prefix: 32 }
    }
    fn text(&self) -> String {
        if self.prefix == 32 { dotted(self.address) } else { format!("{}/{}", dotted(self.address), self.prefix) }
    }
}

fn endpoint(s: &str) -> Option<Endpoint> {
    let (host, port) = s.split_once(':')?;
    Some(Endpoint::v4(ipv4(host)?, port.parse().ok()?))
}

struct Check {
    failed: u32,
}

impl Check {
    fn check(&mut self, what: &str, ok: bool) -> bool {
        println!("{} {what}", if ok { "ok  " } else { "FAIL" });
        self.failed += u32::from(!ok);
        ok
    }
}

fn step(name: &str) {
    println!("ecm-check: STEP {name}");
}

/// The links as the network service reports them, in one line.
fn describe(links: &network::Links) -> String {
    let mut out = String::new();
    for (i, link) in links.iter().enumerate() {
        match link {
            Some(l) => out.push_str(&format!("link {} ({}): {}{}{}{}; ", i + 1, if l.wired { "wired" } else { "second" },
                if l.up { "up" } else { "down" },
                l.address.map(|a| format!(", {}/{}", dotted(a), l.prefix)).unwrap_or_default(),
                if l.default_route { ", default route" } else { "" }, if l.preferred { ", preferred" } else { "" })),
            None => out.push_str(&format!("link {}: none; ", i + 1)),
        }
    }
    out
}

/// Waits until link `link` (1 or 2) is up with an address `from` takes (or, `want_up` false, is down or gone), logging
/// each change. The time it took, and the link's address.
fn wait_link(net: &mut Network, link: usize, from: Source, want_up: bool, seconds: u64) -> Option<(u64, [u8; 4])> {
    let started = sys::clock();
    let mut last = String::new();
    loop {
        if let Ok(links) = net.links(soon(5)) {
            let text = describe(&links);
            if text != last {
                println!("ecm-check: {} ms: {text}", (sys::clock() - started) / 1_000_000);
                last = text;
            }
            let l = links[link - 1];
            let up = l.is_some_and(|l| l.up && l.address.is_some_and(|a| from.takes(a)));
            if up == want_up && (want_up || l.is_none_or(|l| !l.up)) {
                let address = l.and_then(|l| l.address).unwrap_or(from.address);
                return Some(((sys::clock() - started) / 1_000_000, address));
            }
        }
        if sys::clock() - started > seconds * 1_000_000_000 {
            return None;
        }
        dross_rt::thread::sleep(Duration::from_millis(100));
    }
}

/// A connection to `target` that leaves from `from`, trying for up to `seconds`.
fn connect_from(net: &mut Network, target: Endpoint, from: [u8; 4], seconds: u64) -> Result<network::TcpStream, String> {
    let until = sys::clock() + seconds * 1_000_000_000;
    loop {
        let last = match net.connect_tcp(target, sr::ALL, soon(10)) {
            Ok(mut stream) => match stream.info(soon(5)).map(|i| i.local.map(|l| l.address)) {
                Ok(Some(Address::V4(a))) if a == from => return Ok(stream),
                Ok(other) => format!("left from {other:?}"),
                Err(e) => format!("info {e:?}"),
            },
            Err(e) => format!("connect {e:?}"),
        };
        if sys::clock() > until {
            return Err(format!("no connection to {target:?} from {} in {seconds} s: {last}", dotted(from)));
        }
        dross_rt::thread::sleep(Duration::from_millis(500));
    }
}

fn read_exact(stream: &mut network::TcpStream, n: usize, deadline: Deadline) -> Result<Vec<u8>, String> {
    let mut got = Vec::new();
    while got.len() < n {
        match stream.read_wait((n - got.len()).min(network::MAX_INLINE), deadline).map_err(|e| format!("read {e:?}"))? {
            ReadResult::Data(d) => got.extend_from_slice(d.bytes()),
            ReadResult::Eof => return Err(format!("end of stream after {} of {n} bytes", got.len())),
        }
    }
    Ok(got)
}

fn rate(bytes: usize, ns: u64) -> String {
    let kib_s = bytes as u64 * 1_000_000_000 / ns.max(1) / 1024;
    format!("{bytes} bytes in {} ms, {kib_s} KiB/s", ns / 1_000_000)
}

/// Sends `bytes` (the server answers with their FNV-1a), then asks for `bytes` and checks them.
fn tcp(c: &mut Check, net: &mut Network, target: Endpoint, from: [u8; 4], bytes: usize, what: &str) {
    let mut stream = match connect_from(net, target, from, 60) {
        Ok(s) => s,
        Err(e) => {
            c.check(&format!("{what}: {e}"), false);
            return;
        }
    };
    c.check(&format!("{what}: a connection to {target:?} leaves from {}", dotted(from)), true);
    // Upload: 'U' and the length, then the bytes; the server's FNV-1a back.
    let mut request = [0u8; 9];
    request[0] = b'U';
    request[1..].copy_from_slice(&(bytes as u64).to_le_bytes());
    let started = sys::clock();
    let mut hash = 0x811c_9dc5u32;
    let mut sent = request.to_vec();
    let mut at = 0;
    let mut ok = true;
    while at < bytes && ok {
        let n = (bytes - at).min(4096);
        let chunk: Vec<u8> = (at..at + n).map(|i| pattern(i, SEED)).collect();
        hash = fnv(hash, &chunk);
        sent.extend_from_slice(&chunk);
        if let Err(e) = stream.write_all(&sent, soon(60)) {
            c.check(&format!("{what}: upload failed at {at} bytes: {:?}", e.error), false);
            ok = false;
        }
        sent.clear();
        at += n;
    }
    if ok {
        match read_exact(&mut stream, 4, soon(120)) {
            Ok(answer) => {
                let theirs = u32::from_le_bytes(answer[..4].try_into().unwrap());
                let ns = sys::clock() - started;
                c.check(&format!("{what}: sent {} (the server's sum {theirs:#x}, ours {hash:#x})", rate(bytes, ns)),
                    theirs == hash);
            }
            Err(e) => {
                c.check(&format!("{what}: the server's answer: {e}"), false);
                ok = false;
            }
        }
    }
    if !ok {
        return;
    }
    // Download: 'D' and the length; the server's pattern back.
    request[0] = b'D';
    let started = sys::clock();
    if let Err(e) = stream.write_all(&request, soon(10)) {
        c.check(&format!("{what}: download request: {:?}", e.error), false);
        return;
    }
    let mut at = 0;
    let mut bad = None;
    let deadline = soon(300);
    while at < bytes {
        match stream.read_wait((bytes - at).min(network::MAX_INLINE), deadline) {
            Ok(ReadResult::Data(d)) => {
                for (i, &b) in d.bytes().iter().enumerate() {
                    if bad.is_none() && b != pattern(at + i, !SEED) {
                        bad = Some(at + i);
                    }
                }
                at += d.len();
            }
            Ok(ReadResult::Eof) => break,
            Err(e) => {
                c.check(&format!("{what}: download read at {at}: {e:?}"), false);
                return;
            }
        }
    }
    let ns = sys::clock() - started;
    c.check(&format!("{what}: received {}{}", rate(at, ns), bad.map(|b| format!(", first wrong byte at {b}"))
        .unwrap_or_default()), at == bytes && bad.is_none());
    let _ = stream.shutdown_send(soon(5));
}

/// Datagrams of each size to the echo server and back, `rounds` times each.
fn udp(c: &mut Check, sockets: &mut Network, target: Endpoint, rounds: usize) {
    let mut socket = match sockets.open_datagram(Endpoint::v4([0; 4], 0), datagram::rights::ALL, soon(10)) {
        Ok(s) => s,
        Err(e) => {
            c.check(&format!("udp: socket: {e:?}"), false);
            return;
        }
    };
    for (sizes, what) in [(&ZLP_PAYLOADS[..], "frames of 64 * n bytes"), (&OTHER_PAYLOADS[..], "other frames")] {
        let (mut back, mut lost, mut wrong) = (0, 0, 0);
        let started = sys::clock();
        for round in 0..rounds {
            for &size in sizes {
                let tag = (round * 31 + size) as u8;
                let sent: Vec<u8> = (0..size).map(|i| pattern(i, tag)).collect();
                if socket.send_to(target, &sent, soon(5)).is_err() {
                    lost += 1;
                    continue;
                }
                match socket.receive_wait(2048, soon(3)) {
                    Ok(d) if d.bytes() == &sent[..] => back += 1,
                    Ok(_) => wrong += 1,
                    Err(_) => lost += 1,
                }
            }
        }
        let frames: Vec<String> = sizes.iter().map(|s| format!("{}", s + 42)).collect();
        c.check(&format!("udp: {what} ({} bytes): {back} of {} back intact, {lost} lost, {wrong} wrong, in {} ms",
            frames.join(" "), rounds * sizes.len(), (sys::clock() - started) / 1_000_000),
            back == rounds * sizes.len());
    }
}

/// `name`'s IPv4 addresses from the network service's resolver, which asks the DNS server of the link with the default
/// route; that must be link `link`. A lookup that fails is tried again for up to a minute (a bridge's DNS server may
/// have no way out yet: the Raspberry Pi's Wi-Fi comes up some 8 s after its DHCP server).
fn dns(c: &mut Check, net: &mut Network, r: &mut Resolver, link: usize, name: &str) {
    let started = sys::clock();
    let mut tries = 0;
    loop {
        tries += 1;
        let ms = || (sys::clock() - started) / 1_000_000;
        match r.lookup_wait(name, QueryType::A, resolver::rights::ALL, soon(20)) {
            Ok(answers) => {
                let found: Vec<String> = answers.addresses().filter_map(|e| match e.address {
                    Address::V4(a) => Some(dotted(a)),
                    _ => None,
                }).collect();
                c.check(&format!("dns: {name} is {} ({} ms, try {tries})",
                    if found.is_empty() { "nothing".into() } else { found.join(", ") }, ms()), !found.is_empty());
                break;
            }
            Err(e) if ms() < 60_000 => {
                println!("ecm-check: dns: {name}: {e:?} after {} ms; again", ms());
                dross_rt::thread::sleep(Duration::from_secs(2));
            }
            Err(e) => {
                c.check(&format!("dns: {name}: {e:?} after {} ms, {tries} tries", ms()), false);
                break;
            }
        }
    }
    match net.links(soon(5)) {
        Ok(links) => {
            let ok = links.iter().enumerate().all(|(i, l)| l.is_none_or(|l| l.default_route == (i + 1 == link)));
            c.check(&format!("dns: the default route leaves by link {link} ({})", describe(&links)), ok);
        }
        Err(e) => { c.check(&format!("links: {e:?}"), false); }
    }
}

fn main(handle: Handle) -> i32 {
    let b = Bootstrap::read(handle).expect("bootstrap");
    let mut c = Check { failed: 0 };
    let take = |name: &str| b.handle(name).map(|h| unsafe { OwnedHandle::from_raw(h) });
    let Some(mut net) = take("network").and_then(|h| Network::new(h).ok()) else {
        println!("ecm-check: no network");
        return 2;
    };
    let mut sockets = take("datagram").and_then(|h| Network::new(h).ok());
    let mut resolver = take("resolver").and_then(|h| Resolver::new(h).ok());
    let link: usize = b.value("link").and_then(|l| l.parse().ok()).filter(|l| (1..=2).contains(l)).unwrap_or(2);
    let Some(wanted) = b.value("from").and_then(Source::parse) else {
        println!("ecm-check: no %from");
        return 2;
    };
    // The address link `link` got, once `link` has seen it.
    let mut from = wanted.address;
    let bytes: usize = b.value("bytes").and_then(|n| n.parse().ok()).unwrap_or(1 << 20);
    let rounds: usize = b.value("rounds").and_then(|n| n.parse().ok()).unwrap_or(20);
    let target = b.value("tcp").and_then(endpoint);
    let steps = b.value("steps").unwrap_or("link,tcp,udp");
    for name in steps.split(',') {
        match name {
            "link" => {
                let took = wait_link(&mut net, link, wanted, true, 180);
                if let Some((_, a)) = took {
                    from = a;
                }
                c.check(&format!("link {link} up with {} ({} ms after this check started)",
                    if took.is_some() { dotted(from) } else { wanted.text() }, took.map_or(0, |t| t.0)), took.is_some());
            }
            "tcp" => match target {
                Some(t) => tcp(&mut c, &mut net, t, from, bytes, "tcp"),
                None => { c.check("tcp: no %tcp", false); }
            },
            "udp" => match (sockets.as_mut(), b.value("udp").and_then(endpoint)) {
                (Some(s), Some(t)) => udp(&mut c, s, t, rounds),
                _ => { c.check("udp: no @datagram or %udp", false); }
            },
            "wired" => {
                let (Some(t), Some(wired)) = (b.value("wired-tcp").and_then(endpoint), b.value("wired-from").and_then(ipv4))
                else {
                    c.check("wired: no %wired-tcp or %wired-from", false);
                    continue;
                };
                let up = wait_link(&mut net, 1, Source::exact(wired), true, 180);
                c.check(&format!("link 1 up with {}", dotted(wired)), up.is_some());
                tcp(&mut c, &mut net, t, wired, bytes / 4, "wired tcp");
                match net.links(soon(5)) {
                    Ok(links) => {
                        // Link 2 may have no lease yet: `dns` checks that the default route leaves by it.
                        c.check(&format!("link 1, with no router, carries no default route ({})", describe(&links)),
                            !links[0].is_some_and(|l| l.default_route));
                    }
                    Err(e) => { c.check(&format!("links: {e:?}"), false); }
                }
            }
            "replug" => {
                step("pull");
                let down = wait_link(&mut net, link, Source::exact(from), false, 120);
                c.check(&format!("link {link} went down when the adapter was pulled ({} ms)", down.map_or(0, |t| t.0)),
                    down.is_some());
                step("plug");
                let up = wait_link(&mut net, link, Source::exact(from), true, 180);
                c.check(&format!("link {link} came back with {} ({} ms)", dotted(from), up.map_or(0, |t| t.0)),
                    up.is_some());
                if let Some(t) = target {
                    tcp(&mut c, &mut net, t, from, bytes / 4, "tcp after the replug");
                }
            }
            "dns" => match resolver.as_mut() {
                Some(r) => dns(&mut c, &mut net, r, link, b.value("name").unwrap_or("example.com")),
                None => { c.check("dns: no @resolver", false); }
            },
            other => { c.check(&format!("unknown step {other}"), false); }
        }
        step(name);
    }
    println!("ecm-check {}", if c.failed == 0 { "PASS" } else { "FAIL" });
    i32::from(c.failed != 0)
}
