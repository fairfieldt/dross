//! Network capability client. Receives no MMIO, IRQ, DMA, account or System cap.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::network::{Endpoint, Network, ReadResult, stream_rights as sr},
};
dross_rt::main!(main);
const BYTES: usize = 65_573;
fn main(boot: Handle) -> i32 {
    match run(boot) {
        Ok(()) => {
            println!(
                "rv-net-client: external TCP 65573-byte binary echo through native Network capability PASS"
            );
            0
        }
        Err(error) => {
            println!("rv-net-client: {error}");
            1
        }
    }
}
#[derive(Debug)]
enum Failure {
    Sys(dross_rt::Error),
    Network(dross_rt::protocol::network::NetworkError),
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
impl From<dross_rt::protocol::network::NetworkError> for Failure {
    fn from(e: dross_rt::protocol::network::NetworkError) -> Self {
        Self::Network(e)
    }
}
fn run(boot: Handle) -> Result<(), Failure> {
    let seed = Bootstrap::read(boot)?;
    if seed.handles.len() != 1 {
        return Err(Failure::Check("only a Network capability is accepted"));
    }
    let network = seed
        .handle("network")
        .ok_or(Failure::Check("Network capability"))?;
    let ip = seed
        .value("peer-ipv4")
        .and_then(rv_net::diagnostic::parse_ipv4)
        .ok_or(Failure::Check("peer IPv4"))?;
    let port = seed
        .value_u64("peer-port")
        .and_then(|p| u16::try_from(p).ok())
        .filter(|&p| p != 0)
        .ok_or(Failure::Check("peer port"))?;
    let end = Deadline::from_now(Duration::from_secs(20));
    let mut network = Network::new(unsafe { OwnedHandle::from_raw(network) })?;
    let info = network.describe(end)?;
    if info.rights != dross_rt::protocol::network::CONNECT {
        return Err(Failure::Check("connect-only Network grant"));
    }
    let mut tcp = network.connect_tcp(
        Endpoint::v4(ip, port),
        sr::READ | sr::WRITE | sr::OBSERVE | sr::INFO | sr::SHUTDOWN_SEND,
        end,
    )?;
    let payload: alloc::vec::Vec<u8> = (0..BYTES)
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
                Err(dross_rt::protocol::network::NetworkError::WouldBlock) => {}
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
            Err(dross_rt::protocol::network::NetworkError::WouldBlock) => {}
            Err(e) => return Err(e.into()),
        }
        if !progress {
            dross_rt::thread::sleep(Duration::from_millis(1));
        }
    }
    if sent != BYTES || received != BYTES || !shutdown {
        return Err(Failure::Check("complete binary echo before EOF"));
    }
    Ok(())
}
