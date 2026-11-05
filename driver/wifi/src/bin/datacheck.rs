// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! Native data/EOF witness for the ordinary station; no private power peer.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "common/data_only.rs"]
mod data_only;
#[path = "../proof_fixture.rs"]
mod proof;
use alloc::{format, string::String};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::network::{self, Endpoint, Network, ReadResult, listener_rights, stream_rights},
    sys,
};
dross_rt::main!(main);
fn wait_final_close(stream: &mut network::TcpStream, deadline: Deadline) -> Result<(), String> {
    // Engine readiness.hangup (netd PEER_CLOSED) requires TCP state Close.
    // Retain the factory until our final FIN is acknowledged; a queued FIN
    // must not be discarded when native-only netd closes its OETH peer.
    let info = stream.info(deadline).map_err(|e| format!("final close info: {e:?}"))?;
    if info.error != 0 || info.signals & network::signals::ERROR != 0 {
        return Err(format!("final close error {}", info.error));
    }
    if info.signals & network::signals::PEER_CLOSED != 0 {
        return Ok(());
    }
    let mut watch = stream
        .observe(network::signals::PEER_CLOSED | network::signals::ERROR, 0, deadline)
        .map_err(|e| format!("final close watch: {e:?}"))?;
    loop {
        let event = watch.receive(deadline).map_err(|e| format!("final close wait: {e:?}"))?;
        if event.error != 0 || event.signals & network::signals::ERROR != 0 {
            return Err(format!("final close error {}", event.error));
        }
        if event.signals & network::signals::PEER_CLOSED != 0 {
            return Ok(());
        }
        stream.rearm(&mut watch, deadline).map_err(|e| format!("final close rearm: {e:?}"))?;
    }
}
fn phase(network: &mut Network, ip: [u8; 4], phase: u8) -> Result<(), String> {
    let deadline = Deadline::from_now(Duration::from_secs(120));
    let endpoint = Endpoint::v4(ip, proof::PORTS[phase as usize]);
    let mut listener = network
        .listen_tcp(endpoint, listener_rights::ALL, stream_rights::ALL, 1, deadline)
        .map_err(|e| format!("listen: {e:?}"))?;
    if listener.info(deadline).map_err(|e| format!("listener info: {e:?}"))?.local != Some(endpoint) {
        return Err(format!("wrong local listener"));
    }
    println!(
        "wifi-datacheck: phase{phase} listener ready {}.{}.{}.{}:{}",
        ip[0],
        ip[1],
        ip[2],
        ip[3],
        proof::PORTS[phase as usize]
    );
    let mut stream = listener.accept_wait(stream_rights::ALL, deadline).map_err(|e| format!("accept: {e:?}"))?;
    let info = stream.info(deadline).map_err(|e| format!("stream info: {e:?}"))?;
    if info.local != Some(endpoint) || info.peer.is_none() {
        return Err(format!("wrong accepted endpoint"));
    }
    stream.write_all(&proof::header(phase), deadline).map_err(|e| format!("header write: {e:?}"))?;
    let mut check = proof::Check::new(phase).unwrap();
    loop {
        match stream.read_wait(network::MAX_INLINE, deadline).map_err(|e| format!("read: {e:?}"))? {
            ReadResult::Data(data) => {
                check.accept(data.bytes()).map_err(|_| format!("phase{phase} payload mismatch/overrun"))?;
                stream.write_all(data.bytes(), deadline).map_err(|e| format!("echo write: {e:?}"))?;
            }
            ReadResult::Eof => break,
        }
    }
    if !check.complete() {
        return Err(format!("phase{phase} early EOF at{}", check.count()));
    }
    stream.shutdown_send(deadline).map_err(|e| format!("shutdown send: {e:?}"))?;
    if phase == 1 {
        wait_final_close(&mut stream, deadline)?;
        println!("wifi-datacheck: final TCP close acknowledged before factory release");
    }
    println!(
        "wifi-datacheck: phase{phase} exact{} RX/echo bytes, pattern-fnv{:016x}, local{:?}, peer{:?}; EOF/shutdown",
        check.count(),
        check.checksum(),
        info.local,
        info.peer
    );
    drop(stream);
    drop(listener);
    // No stream or listener capability from this phase survives into the next data phase.
    println!("wifi-datacheck: phase{phase} stream/listener closed");
    Ok(())
}
fn closed_barrier(network: &mut Network, ip: [u8; 4]) -> Result<(), String> {
    let deadline = Deadline::from_now(Duration::from_secs(30));
    let endpoint = Endpoint::v4(ip, proof::BARRIER_PORT);
    let mut listener = network
        .listen_tcp(endpoint, listener_rights::ALL, stream_rights::ALL, 1, deadline)
        .map_err(|e| format!("barrier listen: {e:?}"))?;
    println!("wifi-datacheck: awaiting host closed-connection barrier on{}", proof::BARRIER_PORT);
    let mut stream =
        listener.accept_wait(stream_rights::ALL, deadline).map_err(|e| format!("barrier accept: {e:?}"))?;
    if stream.info(deadline).map_err(|e| format!("barrier info: {e:?}"))?.local != Some(endpoint) {
        return Err(format!("wrong barrier endpoint"));
    }
    let mut bytes = [0; 8];
    let mut at = 0;
    loop {
        match stream.read_wait((bytes.len() - at).max(1), deadline).map_err(|e| format!("barrier read: {e:?}"))? {
            ReadResult::Data(data) => {
                if at + data.len() > bytes.len() {
                    return Err(format!("barrier overrun"));
                }
                bytes[at..at + data.len()].copy_from_slice(data.bytes());
                at += data.len();
            }
            ReadResult::Eof => break,
        }
    }
    if at != 8 || bytes != proof::BARRIER {
        return Err(format!("wrong closed-connection barrier"));
    }
    drop(stream);
    drop(listener);
    println!(
        "wifi-datacheck: host verified/closed original TCP connection; barrier EOF, endpoints closed before next data phase"
    );
    Ok(())
}
struct Native {
    listen: Option<OwnedHandle>,
    netready: Option<OwnedHandle>,
    ready: Option<OwnedHandle>,
    ip: [u8; 4],
}
impl data_only::Backend for Native {
    type Factory = Network;
    type Error = String;
    fn wait_net_ready(&mut self) -> Result<(), String> {
        let ready = self.netready.take().ok_or_else(|| format!("missing netd ready"))?;
        let mut bytes = [0; 64];
        let mut handles = [Handle(0); 64];
        let (n, count) = sys::channel_read(ready.as_handle().as_raw(), &mut bytes, &mut handles, sys::after_ms(15000))
            .map_err(|e| format!("netd ready: {e:?}"))?;
        for handle in &handles[..count] {
            let _ = sys::close(*handle);
        }
        if !data_only::valid_net_ready(&bytes[..n], count) {
            return Err(format!("invalid netd ready message"));
        }
        println!("wifi-datacheck: netd ready; describing sole LISTEN factory");
        Ok(())
    }
    fn open_factory(&mut self) -> Result<Network, String> {
        let handle = self.listen.take().ok_or_else(|| format!("missing native listen factory"))?;
        let mut network = Network::new(handle).map_err(|e| format!("factory: {e:?}"))?;
        if network
            .describe(Deadline::from_now(Duration::from_secs(5)))
            .map_err(|e| format!("factory rights: {e:?}"))?
            .rights
            != network::LISTEN
        {
            return Err(format!("factory must grant LISTEN only"));
        }
        Ok(network)
    }
    fn phase(&mut self, factory: &mut Network, number: u8) -> Result<(), String> {
        phase(factory, self.ip, number)
    }
    fn barrier(&mut self, factory: &mut Network) -> Result<(), String> {
        closed_barrier(factory, self.ip)
    }
    fn ready(&mut self) -> Result<(), String> {
        println!("wifi-datacheck: PASS two fresh exact8MiB TCP echoes; sole factory closed");
        let ready = self.ready.take().ok_or_else(|| format!("missing data ready"))?;
        sys::channel_write(ready.as_handle().as_raw(), data_only::READY, &[])
            .map_err(|e| format!("data ready: {e:?}"))?;
        Ok(())
    }
}
fn run(b: &Bootstrap) -> Result<(), String> {
    if let Some(pci) = b.handle("pci") {
        sys::close(pci).map_err(|e| format!("unused PCI close: {e:?}"))?;
    }
    let ip = b
        .value("ip")
        .ok_or_else(|| format!("missing Wi-Fi ip"))?
        .parse::<core::net::Ipv4Addr>()
        .map_err(|_| format!("invalid Wi-Fi ip"))?
        .octets();
    let listen = b.handle("listen").ok_or_else(|| format!("missing native listen factory"))?;
    let netready = b.handle("netready").ok_or_else(|| format!("missing netd ready"))?;
    let ready = b.handle("ready").ok_or_else(|| format!("missing data ready"))?;
    // Bootstrap transfers these sole endpoint slots; it has no owning Drop.
    let mut native = Native {
        listen: Some(unsafe { OwnedHandle::from_raw(listen) }),
        netready: Some(unsafe { OwnedHandle::from_raw(netready) }),
        ready: Some(unsafe { OwnedHandle::from_raw(ready) }),
        ip,
    };
    data_only::run(&mut native)
}
fn main(handle: Handle) -> i32 {
    let b = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(_) => return 1,
    };
    let _ = sys::close(handle);
    match run(&b) {
        Ok(()) => 0,
        Err(e) => {
            println!("wifi-datacheck: failed {e}");
            1
        }
    }
}
