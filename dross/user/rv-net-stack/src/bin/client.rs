//! Network capability client. Receives no MMIO, IRQ, DMA, account or System cap.
//! Runs the tests it is told to against `peer.py`, each with every byte checked.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::network::{Address, Endpoint, Network, NetworkError, ReadResult, TcpStream, stream_rights as sr},
    sys, thread,
};
dross_rt::main!(main);
const ECHO_BYTES: usize = 65_573;
/// Prime, so a lost or repeated run of bytes can't line up with the pattern again.
const PERIOD: usize = 65_521;
const CHUNK: usize = 16 * 1024;
const RIGHTS: u32 = sr::READ | sr::WRITE | sr::OBSERVE | sr::INFO | sr::SHUTDOWN_SEND;
fn main(boot: Handle) -> i32 {
    match run(boot) {
        Ok(()) => 0,
        Err(error) => {
            println!("rv-net-client: {error}");
            1
        }
    }
}
#[derive(Debug)]
enum Failure {
    Sys(dross_rt::Error),
    Network(NetworkError),
    Check(&'static str),
}
impl core::fmt::Display for Failure {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Sys(e) => write!(f, "syscall {e:?}"),
            Self::Network(e) => write!(f, "network {e:?}"),
            Self::Check(reason) => f.write_str(reason),
        }
    }
}
impl From<dross_rt::Error> for Failure {
    fn from(e: dross_rt::Error) -> Self {
        Self::Sys(e)
    }
}
impl From<NetworkError> for Failure {
    fn from(e: NetworkError) -> Self {
        Self::Network(e)
    }
}
fn pattern() -> Vec<u8> {
    let mut bytes = Vec::with_capacity(PERIOD + CHUNK);
    bytes.extend((0..PERIOD).map(|i| (i.wrapping_mul(73) ^ (i >> 8)) as u8));
    bytes.extend_from_within(..CHUNK);
    bytes
}
fn header(mode: u8, seconds: u32) -> [u8; 16] {
    let mut bytes = [0; 16];
    bytes[..4].copy_from_slice(b"RVTP");
    bytes[4] = mode;
    bytes[8..12].copy_from_slice(&seconds.to_le_bytes());
    bytes
}
/// Connects, waiting out what `connect_tcp` reports until an address and route exist.
fn connect(network: &mut Network, peer: Endpoint, end: Deadline) -> Result<TcpStream, Failure> {
    loop {
        match network.connect_tcp(peer, RIGHTS, end) {
            Ok(stream) => return Ok(stream),
            Err(NetworkError::Unreachable | NetworkError::Unavailable)
                if !end.has_elapsed() =>
            {
                thread::sleep(Duration::from_millis(200));
            }
            Err(error) => return Err(error.into()),
        }
    }
}
/// The address a connection to `peer` would use now. The connection goes no further than asking.
fn source(network: &mut Network, peer: Endpoint, end: Deadline) -> Result<Option<[u8; 16]>, Failure> {
    let mut tcp = network.begin_connect(peer, RIGHTS, end)?;
    Ok(match tcp.info(end)?.local.map(|local| local.address) {
        Some(Address::V6 { octets, .. }) => Some(octets),
        _ => None,
    })
}
fn link_local(address: [u8; 16]) -> bool {
    address[0] == 0xfe && address[1] & 0xc0 == 0x80
}
/// Until SLAAC has finished DAD, the only address there is to use is link-local: asks by way of a port nothing
/// listens on, so that the peer sees only the connection that counts.
fn wait_for_global_source(network: &mut Network, address: [u8; 16], port: u16) -> Result<(), Failure> {
    let end = Deadline::from_now(Duration::from_secs(20));
    let probe = Endpoint::v6(address, 0, port.wrapping_add(1).max(1));
    loop {
        match source(network, probe, end) {
            Ok(Some(ours)) if !link_local(ours) && ours != [0; 16] => return Ok(()),
            Ok(_) | Err(Failure::Network(NetworkError::Unreachable | NetworkError::Unavailable)) => {}
            Err(error) => return Err(error),
        }
        if end.has_elapsed() {
            return Err(Failure::Check("no global IPv6 source address"));
        }
        thread::sleep(Duration::from_millis(100));
    }
}
fn echo(network: &mut Network, peer: Endpoint) -> Result<(), Failure> {
    let end = Deadline::from_now(Duration::from_secs(30));
    let mut tcp = connect(network, peer, end)?;
    if let Some(Address::V6 { octets, .. }) = tcp.info(end)?.local.map(|local| local.address) {
        println!("rv-net-client: IPv6 source {}", core::net::Ipv6Addr::from(octets));
    }
    tcp.write_all(&header(b'E', 0), end).map_err(|e| e.error)?;
    let payload: Vec<u8> = (0..ECHO_BYTES)
        .map(|i| (i.wrapping_mul(73) ^ (i >> 8)) as u8)
        .collect();
    let mut sent = 0;
    let mut received = 0;
    let mut shutdown = false;
    loop {
        if end.has_elapsed() {
            return Err(Failure::Check("TCP transfer deadline"));
        }
        let mut progress = false;
        if sent < payload.len() {
            let limit = (sent + 4096).min(payload.len());
            match tcp.write(&payload[sent..limit], end) {
                Ok(n) => {
                    sent += n;
                    progress = true;
                }
                Err(NetworkError::WouldBlock) => {}
                Err(e) => return Err(e.into()),
            }
        } else if !shutdown {
            tcp.shutdown_send(end)?;
            shutdown = true;
        }
        match tcp.read(4096, end) {
            Ok(ReadResult::Data(data)) => {
                let n = data.len();
                if received + n > payload.len() || data.bytes() != &payload[received..received + n]
                {
                    return Err(Failure::Check("exact binary echo"));
                }
                received += n;
                progress = true;
            }
            Ok(ReadResult::Eof) => break,
            Err(NetworkError::WouldBlock) => {}
            Err(e) => return Err(e.into()),
        }
        if !progress {
            thread::sleep(Duration::from_millis(1));
        }
    }
    if sent != ECHO_BYTES || received != ECHO_BYTES || !shutdown {
        return Err(Failure::Check("complete binary echo before EOF"));
    }
    println!("rv-net-client: external TCP {ECHO_BYTES}-byte binary echo through native Network capability PASS");
    Ok(())
}
/// Kilobits per second.
fn rate(bytes: u64, began: u64) -> u64 {
    let took = sys::clock().saturating_sub(began).max(1);
    (bytes as u128 * 8_000_000 / took as u128) as u64
}
fn send_pattern(mut tcp: TcpStream, seconds: u32) -> Result<u64, Failure> {
    let bytes = pattern();
    let began = sys::clock();
    let stop = began + seconds as u64 * 1_000_000_000;
    let mut count = 0u64;
    let mut tick = began + 10_000_000_000;
    while sys::clock() < stop {
        let end = Deadline::from_now(Duration::from_secs(30));
        let at = (count % PERIOD as u64) as usize;
        tcp.write_all(&bytes[at..at + CHUNK], end).map_err(|e| e.error)?;
        count += CHUNK as u64;
        if sys::clock() >= tick {
            println!("rv-net-client: up {count} bytes {} Mb/s", rate(count, began) / 1000);
            tick += 10_000_000_000;
        }
    }
    let took = rate(count, began);
    let end = Deadline::from_now(Duration::from_secs(30));
    tcp.shutdown_send(end)?;
    let mut reply = Vec::new();
    while reply.len() < 8 {
        match tcp.read_wait(8 - reply.len(), end)? {
            ReadResult::Data(data) => reply.extend_from_slice(data.bytes()),
            ReadResult::Eof => return Err(Failure::Check("peer closed before its count")),
        }
    }
    if u64::from_le_bytes(reply[..8].try_into().unwrap()) != count {
        return Err(Failure::Check("peer checked a different upload count"));
    }
    println!("rv-net-client: up PASS {count} bytes {}.{:03} Mb/s", took / 1000, took % 1000);
    Ok(count)
}
fn receive_pattern(mut tcp: TcpStream) -> Result<u64, Failure> {
    let bytes = pattern();
    let began = sys::clock();
    let mut count = 0u64;
    let mut tick = began + 10_000_000_000;
    loop {
        let end = Deadline::from_now(Duration::from_secs(30));
        match tcp.read_wait(CHUNK, end)? {
            ReadResult::Data(data) => {
                let at = (count % PERIOD as u64) as usize;
                let data = data.bytes();
                if data != &bytes[at..at + data.len()] {
                    return Err(Failure::Check("download bytes differ from the pattern"));
                }
                count += data.len() as u64;
            }
            ReadResult::Eof => break,
        }
        if sys::clock() >= tick {
            println!("rv-net-client: down {count} bytes {} Mb/s", rate(count, began) / 1000);
            tick += 10_000_000_000;
        }
    }
    let took = rate(count, began);
    tcp.write_all(&count.to_le_bytes(), Deadline::from_now(Duration::from_secs(30)))
        .map_err(|e| e.error)?;
    println!("rv-net-client: down PASS {count} bytes {}.{:03} Mb/s", took / 1000, took % 1000);
    Ok(count)
}
fn transfer(network: &mut Network, peer: Endpoint, direction: &str, seconds: u32) -> Result<(), Failure> {
    let end = Deadline::from_now(Duration::from_secs(30));
    let mut joins = Vec::new();
    let results = alloc::sync::Arc::new(dross_rt::Lock::new(Vec::new()));
    if matches!(direction, "up" | "both") {
        let mut tcp = connect(network, peer, end)?;
        tcp.write_all(&header(b'U', seconds), end).map_err(|e| e.error)?;
        let results = results.clone();
        joins.push(thread::spawn_joinable(thread::ANY_CPU, move || {
            let result = send_pattern(tcp, seconds);
            results.with(|r| r.push(result));
        })?);
    }
    if matches!(direction, "down" | "both") {
        let mut tcp = connect(network, peer, end)?;
        tcp.write_all(&header(b'D', seconds), end).map_err(|e| e.error)?;
        let results = results.clone();
        joins.push(thread::spawn_joinable(thread::ANY_CPU, move || {
            let result = receive_pattern(tcp);
            results.with(|r| r.push(result));
        })?);
    }
    if joins.is_empty() {
        return Err(Failure::Check("transfer direction"));
    }
    let threads = joins.len();
    for join in joins {
        join.join()?;
    }
    results.with(|r| {
        if r.len() != threads {
            return Err(Failure::Check("a transfer thread did not report"));
        }
        for result in r.drain(..) {
            result?;
        }
        Ok(())
    })?;
    println!("rv-net-client: bidirectional transfer {direction} {seconds} s PASS");
    Ok(())
}
fn ipv6(text: &str) -> Option<[u8; 16]> {
    text.parse::<core::net::Ipv6Addr>().ok().map(|a| a.octets())
}
/// `peer-ipv6` values name an address and a scope, as `fe80::1 1`, and each gets an echo.
fn run(boot: Handle) -> Result<(), Failure> {
    let seed = Bootstrap::read(boot)?;
    if seed.handles.len() != 1 {
        return Err(Failure::Check("only a Network capability is accepted"));
    }
    let network = seed
        .handle("network")
        .ok_or(Failure::Check("Network capability"))?;
    let port = seed
        .value_u64("peer-port")
        .and_then(|p| u16::try_from(p).ok())
        .filter(|&p| p != 0)
        .ok_or(Failure::Check("peer port"))?;
    let mut network = Network::new(unsafe { OwnedHandle::from_raw(network) })?;
    let info = network.describe(Deadline::from_now(Duration::from_secs(20)))?;
    if info.rights != dross_rt::protocol::network::CONNECT {
        return Err(Failure::Check("connect-only Network grant"));
    }
    let v4 = seed
        .value("peer-ipv4")
        .map(|text| rv_net::diagnostic::parse_ipv4(text).ok_or(Failure::Check("peer IPv4")))
        .transpose()?
        .map(|ip| Endpoint::v4(ip, port));
    for key in ["peer-ipv6-link", "peer-ipv6"] {
        if let Some(text) = seed.value(key) {
            let address = ipv6(text).ok_or(Failure::Check("peer IPv6"))?;
            let scope = u32::from(key == "peer-ipv6-link");
            if key == "peer-ipv6" {
                wait_for_global_source(&mut network, address, port)?;
            }
            echo(&mut network, Endpoint::v6(address, scope, port))?;
            println!("rv-net-client: IPv6 {key} {text} echo PASS");
        }
    }
    if let Some(peer) = v4 {
        if seed.value("transfer").is_none() {
            echo(&mut network, peer)?;
        }
    }
    if let Some(direction) = seed.value("transfer") {
        let seconds = seed
            .value_u64("transfer-s")
            .and_then(|s| u32::try_from(s).ok())
            .ok_or(Failure::Check("transfer seconds"))?;
        let peer = match seed.value("transfer-ipv6") {
            Some(text) => Endpoint::v6(ipv6(text).ok_or(Failure::Check("peer IPv6"))?, 0, port),
            None => v4.ok_or(Failure::Check("transfer peer"))?,
        };
        for direction in direction.split(',') {
            transfer(&mut network, peer, direction, seconds)?;
        }
    }
    Ok(())
}
