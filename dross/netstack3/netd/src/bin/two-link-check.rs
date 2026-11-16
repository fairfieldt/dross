//! Two links through one netd, for a VM whose harness takes links down and up between steps. Each step logs
//! `two-link-check: STEP name` when done, for the harness to act on:
//! - wired: a connection from the wired address echoes.
//! - wifi: with wired down, new connections leave from the Wi-Fi address, the wired one has stopped, and a name
//!   resolves.
//! - wired-again: with wired back, new connections leave from it again and the Wi-Fi connection still echoes.
//! - then, with Wi-Fi down, its connection stops and the wired one goes on: `two-link-check: PASS`.
//! `%target` is an echo server (IPv4:port) off both networks; `%wired` and `%wifi` are the addresses DHCP gives each.
//! Without `%wired`, there is no wired link at all, and the steps are: wifi-only (a connection and a lookup by the
//! second link), wifi-down (it stopped with its link) and then, with Wi-Fi back, PASS.
//! With `%listen=PORT` it only echoes, one connection at a time, for a harness that connects in to each address.
#![no_std]
#![no_main]
extern crate alloc;
#[allow(dead_code)]
#[path = "../seed.rs"]
mod seed;
use alloc::{format, string::String};
use dross_rt::{
    Handle,
    deadline::{Deadline, Duration},
    protocol::{
        network::{self, Address, Endpoint, Network, ReadResult, TcpStream, listener_rights as lr, stream_rights as sr},
        resolver::{self, QueryType, Resolver},
    },
    sys,
};
dross_rt::main!(main);

fn log(text: &str) {
    sys::log(&format!("two-link-check: {text}"));
}
fn ipv4(s: &str) -> Result<[u8; 4], String> {
    let mut out = [0; 4];
    let mut parts = s.split('.');
    for b in &mut out {
        *b = parts.next().and_then(|p| p.parse().ok()).ok_or_else(|| format!("bad address {s}"))?;
    }
    Ok(out)
}
fn soon(seconds: u64) -> Deadline {
    Deadline::from_now(Duration::from_secs(seconds))
}
fn dotted(a: [u8; 4]) -> String {
    format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3])
}
/// A connection and the address it leaves from.
fn connect(net: &mut Network, target: Endpoint) -> Result<(TcpStream, [u8; 4]), String> {
    let mut stream = net.connect_tcp(target, sr::ALL, soon(5)).map_err(|e| format!("connect {e:?}"))?;
    let info = stream.info(soon(5)).map_err(|e| format!("info {e:?}"))?;
    match info.local.map(|l| l.address) {
        Some(Address::V4(a)) => Ok((stream, a)),
        other => Err(format!("local address {other:?}")),
    }
}
fn echo(stream: &mut TcpStream, tag: u8) -> Result<(), String> {
    let sent = [tag; 64];
    stream.write_all(&sent, soon(5)).map_err(|e| format!("write {:?}", e.error))?;
    let mut got = alloc::vec::Vec::new();
    while got.len() < sent.len() {
        match stream.read_wait(network::MAX_INLINE, soon(5)).map_err(|e| format!("read {e:?}"))? {
            ReadResult::Data(d) => got.extend_from_slice(d.bytes()),
            ReadResult::Eof => return Err("end of stream".into()),
        }
    }
    if got != sent { Err("echo differs".into()) } else { Ok(()) }
}
/// Connects until a connection leaves from `want`.
fn from(net: &mut Network, target: Endpoint, want: [u8; 4], seconds: u64) -> Result<TcpStream, String> {
    let until = sys::clock() + seconds * 1_000_000_000;
    let mut last;
    loop {
        match connect(net, target) {
            Ok((stream, local)) if local == want => return Ok(stream),
            Ok((_, local)) => last = format!("left from {}", dotted(local)),
            Err(e) => last = e,
        }
        if sys::clock() > until {
            return Err(format!("no connection from {} in {seconds} s: {last}", dotted(want)));
        }
        dross_rt::thread::sleep(Duration::from_millis(500));
    }
}
fn lookup(dns: &mut Resolver, name: &str) -> Result<(), String> {
    let answers = dns
        .lookup_wait(name, QueryType::A, resolver::rights::ALL, soon(10))
        .map_err(|e| format!("DNS {name}: {e:?}"))?;
    let address = answers.addresses().map(|e| e.address).find(|a| matches!(a, Address::V4(_)));
    log(&format!("{name} is {address:?}"));
    address.map(|_| ()).ok_or_else(|| format!("DNS {name}: no IPv4 address"))
}
/// Until a connection stops echoing.
fn stops(stream: &mut TcpStream, what: &str) -> Result<(), String> {
    let until = sys::clock() + 60_000_000_000;
    let mut tag = 6;
    loop {
        if let Err(e) = echo(stream, tag) {
            log(&format!("{what} stopped: {e}"));
            return Ok(());
        }
        if sys::clock() > until {
            return Err(format!("{what} still echoes with its link down"));
        }
        tag = tag.wrapping_add(1);
        dross_rt::thread::sleep(Duration::from_millis(500));
    }
}
/// No wired link: the second carries everything.
fn second_only(net: &mut Network, dns: &mut Resolver, target: Endpoint, wifi: [u8; 4], name: &str) -> Result<(), String> {
    let mut b = from(net, target, wifi, 90)?;
    echo(&mut b, 1)?;
    lookup(dns, name)?;
    log(&format!("Wi-Fi connection from {} with no wired link", dotted(wifi)));
    log("STEP wifi-only");
    stops(&mut b, "Wi-Fi connection")?;
    log("STEP wifi-down");
    let mut c = from(net, target, wifi, 90)?;
    echo(&mut c, 2)?;
    lookup(dns, name)
}
/// Echoes whatever each connection sends until it ends, for ever.
fn listen(net: &mut Network, port: u16) -> Result<(), String> {
    let mut listener = net
        .listen_tcp(Endpoint::v4([0; 4], port), lr::ALL, sr::ALL, 4, soon(5))
        .map_err(|e| format!("listen {e:?}"))?;
    log(&format!("listening on {port}"));
    loop {
        let mut stream = match listener.accept_wait(sr::ALL, Deadline::from_now(Duration::from_secs(3600))) {
            Ok(s) => s,
            Err(e) => {
                log(&format!("accept {e:?}"));
                continue;
            }
        };
        loop {
            match stream.read_wait(network::MAX_INLINE, soon(30)) {
                Ok(ReadResult::Data(d)) => {
                    if let Err(e) = stream.write_all(d.bytes(), soon(30)) {
                        log(&format!("echo write {:?}", e.error));
                        break;
                    }
                }
                Ok(ReadResult::Eof) => break,
                Err(e) => {
                    log(&format!("echo read {e:?}"));
                    break;
                }
            }
        }
    }
}
fn run(boot: Handle) -> Result<(), String> {
    let mut seed = seed::Seed::read(boot).map_err(|e| format!("seed {e:?}"))?;
    let mut net = Network::new(seed.take("network").ok_or("no network")?).map_err(|e| format!("network {e:?}"))?;
    if let Some(port) = seed.value("listen") {
        return listen(&mut net, port.parse().map_err(|_| "bad %listen")?);
    }
    let mut dns = Resolver::new(seed.take("resolver").ok_or("no resolver")?).map_err(|e| format!("resolver {e:?}"))?;
    let (host, port) = seed.value("target").and_then(|t| t.split_once(':')).ok_or("no %target")?;
    let target = Endpoint::v4(ipv4(host)?, port.parse().map_err(|_| "bad port")?);
    let wifi = ipv4(seed.value("wifi").ok_or("no %wifi")?)?;
    let name = seed.value("name").unwrap_or("example.com");
    let Some(wired) = seed.value("wired") else {
        return second_only(&mut net, &mut dns, target, wifi, name);
    };
    let wired = ipv4(wired)?;

    if seed.value("late-wired") == Some("1") {
        let mut wifi_stream = from(&mut net, target, wifi, 90)?;
        echo(&mut wifi_stream, 10)?;
        lookup(&mut dns, name)?;
        log("STEP wifi-before-wired");
        let mut wired_stream = from(&mut net, target, wired, 90)?;
        echo(&mut wired_stream, 11)?;
        echo(&mut wifi_stream, 12)?;
        lookup(&mut dns, name)?;
        return Ok(());
    }
    let mut a = from(&mut net, target, wired, 90)?;
    echo(&mut a, 1)?;
    log(&format!("wired connection from {}", dotted(wired)));
    log("STEP wired");

    let mut b = from(&mut net, target, wifi, 90)?;
    echo(&mut b, 2)?;
    match echo(&mut a, 3) {
        Err(e) => log(&format!("wired connection stopped: {e}")),
        Ok(()) => return Err("the wired connection still echoes with wired down".into()),
    }
    lookup(&mut dns, name)?;
    log(&format!("Wi-Fi connection from {}", dotted(wifi)));
    log("STEP wifi");

    let mut c = from(&mut net, target, wired, 90)?;
    echo(&mut c, 4)?;
    echo(&mut b, 5).map_err(|e| format!("the Wi-Fi connection after wired returned: {e}"))?;
    log("wired is preferred again; the Wi-Fi connection goes on");
    log("STEP wired-again");

    stops(&mut b, "Wi-Fi connection")?;
    echo(&mut c, 100).map_err(|e| format!("the wired connection after Wi-Fi went down: {e}"))?;
    let (_, local) = connect(&mut net, target)?;
    if local != wired {
        return Err(format!("a new connection left from {}", dotted(local)));
    }
    Ok(())
}
fn main(boot: Handle) -> i32 {
    match run(boot) {
        Ok(()) => {
            log("PASS");
            0
        }
        Err(e) => {
            log(&format!("FAILED {e}"));
            1
        }
    }
}
