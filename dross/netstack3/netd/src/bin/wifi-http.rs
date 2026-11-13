//! Wi-Fi data-path check: through a broker view of the Wi-Fi netd, resolve
//! example.com and fetch it over HTTP, retrying until the link and DHCP lease
//! are up or the deadline passes.
#![no_std]
#![no_main]
extern crate alloc;
#[allow(dead_code)]
#[path = "../seed.rs"]
mod seed;
use alloc::{format, vec::Vec};
use dross_rt::{
    Handle,
    deadline::{Deadline, Duration},
    protocol::{
        directory,
        network::{self, Address, Endpoint, Network, ReadResult, stream_rights as sr},
        resolver::{self, QueryType, Resolver},
        schema::PROTOCOL_NETWORK,
    },
    sys,
};
dross_rt::main!(main);

const HOST: &str = "example.com";

fn log(text: &str) {
    sys::log(&format!("wifi-http: {text}"));
}

fn attempt(network: &mut Network, resolver: &mut Resolver) -> Result<(), alloc::string::String> {
    let deadline = Deadline::from_now(Duration::from_secs(10));
    let answers = resolver
        .lookup_wait(HOST, QueryType::A, resolver::rights::ALL, deadline)
        .map_err(|e| format!("DNS {e:?}"))?;
    let Some(Address::V4(ip)) = answers.addresses().map(|e| e.address).find(|a| matches!(a, Address::V4(_))) else {
        return Err("DNS: no IPv4 address".into());
    };
    log(&format!("DNS {HOST} -> {}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]));
    let mut stream = network
        .connect_tcp(Endpoint::v4(ip, 80), sr::ALL, deadline)
        .map_err(|e| format!("TCP connect {e:?}"))?;
    let request = format!("GET / HTTP/1.1\r\nHost: {HOST}\r\nUser-Agent: dross-wifi-check\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes(), deadline).map_err(|e| format!("TCP write {e:?}"))?;
    let mut body = Vec::new();
    loop {
        match stream.read_wait(network::MAX_INLINE, deadline).map_err(|e| format!("TCP read {e:?}"))? {
            ReadResult::Data(data) => body.extend_from_slice(data.bytes()),
            ReadResult::Eof => break,
        }
        if body.len() > 1 << 20 {
            break;
        }
    }
    let status = body.split(|&b| b == b'\r').next().unwrap_or(&[]);
    let marker = body.windows(14).any(|w| w == b"Example Domain");
    log(&format!(
        "HTTP {} bytes, status {:?}, page title found {marker}",
        body.len(),
        core::str::from_utf8(status).unwrap_or("?")
    ));
    if status.starts_with(b"HTTP/1.1 200") && marker { Ok(()) } else { Err("unexpected HTTP response".into()) }
}

fn run(boot: Handle) -> Result<(), alloc::string::String> {
    let mut seed = seed::Seed::read(boot).map_err(|e| format!("seed {e:?}"))?;
    let view = seed.take("view").ok_or("no view")?;
    let mut resolver = Resolver::new(seed.take("resolver").ok_or("no resolver")?).map_err(|e| format!("resolver {e:?}"))?;
    let mut directory = directory::Client::new(view);
    // The Wi-Fi netd registers with the broker only once its driver says hello.
    let until = sys::clock() + 60_000_000_000;
    let connection = loop {
        match directory.connect("net/connect", PROTOCOL_NETWORK, directory::ENDPOINT_RIGHTS,
                                Deadline::from_now(Duration::from_secs(10))) {
            Ok(c) => break c,
            Err(directory::ClientError::Status(_)) if sys::clock() < until => {
                dross_rt::thread::sleep(Duration::from_millis(1000));
            }
            Err(e) => return Err(format!("broker {e:?}")),
        }
    };
    let mut network = Network::new(connection.endpoint).map_err(|e| format!("network {e:?}"))?;
    let until = sys::clock() + 120_000_000_000;
    let mut tries = 0;
    loop {
        tries += 1;
        match attempt(&mut network, &mut resolver) {
            Ok(()) => {
                log(&format!("PASS after {tries} attempts"));
                return Ok(());
            }
            Err(e) if sys::clock() < until => {
                if tries % 5 == 1 {
                    log(&format!("attempt {tries}: {e}"));
                }
                dross_rt::thread::sleep(Duration::from_millis(2000));
            }
            Err(e) => return Err(e),
        }
    }
}

fn main(boot: Handle) -> i32 {
    match run(boot) {
        Ok(()) => 0,
        Err(e) => {
            log(&format!("FAIL {e}"));
            1
        }
    }
}
