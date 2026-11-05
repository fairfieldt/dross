// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! Native data gates around an external full coordinator; no power endpoint.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "../proof_fixture.rs"]
mod proof;
#[path = "common/system_data.rs"]
mod system_data;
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
fn phase_fn(network: &mut Network, ip: [u8; 4], phase: u8) -> Result<(), String> {
    let deadline = Deadline::from_now(Duration::from_secs(120));
    let endpoint = Endpoint::v4(ip, proof::PORTS[phase as usize]);
    let mut listener = network
        .listen_tcp(endpoint, listener_rights::ALL, stream_rights::ALL, 1, deadline)
        .map_err(|e| format!("listen: {e:?}"))?;
    if listener.info(deadline).map_err(|e| format!("listener info: {e:?}"))?.local != Some(endpoint) {
        return Err(format!("wrong local listener"));
    }
    println!(
        "wifi-system-datacheck: phase{phase} listener ready {}.{}.{}.{}:{}",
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
        println!("wifi-system-datacheck: final TCP close acknowledged before factory release");
    }
    println!(
        "wifi-system-datacheck: phase{phase} exact{} RX/echo bytes, pattern-fnv{:016x}, local{:?}, peer{:?}; EOF/shutdown",
        check.count(),
        check.checksum(),
        info.local,
        info.peer
    );
    drop(stream);
    drop(listener);
    // No stream or listener capability from this phase survives into the next data phase.
    println!("wifi-system-datacheck: phase{phase} stream/listener closed");
    Ok(())
}
fn closed_barrier(network: &mut Network, ip: [u8; 4]) -> Result<(), String> {
    let deadline = Deadline::from_now(Duration::from_secs(30));
    let endpoint = Endpoint::v4(ip, proof::BARRIER_PORT);
    let mut listener = network
        .listen_tcp(endpoint, listener_rights::ALL, stream_rights::ALL, 1, deadline)
        .map_err(|e| format!("barrier listen: {e:?}"))?;
    println!("wifi-system-datacheck: awaiting host closed-connection barrier on{}", proof::BARRIER_PORT);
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
        "wifi-system-datacheck: host verified/closed original TCP connection; barrier EOF, endpoints closed before next data phase"
    );
    Ok(())
}
struct Native {
    listen: Option<OwnedHandle>,
    netready: Option<OwnedHandle>,
    before: Option<OwnedHandle>,
    cycle: Option<OwnedHandle>,
    ready: Option<OwnedHandle>,
    ip: [u8; 4],
}
fn gate(handle: OwnedHandle, expected: &[u8], milliseconds: u64) -> Result<(), String> {
    let mut bytes = [0; 64];
    let mut handles = [Handle(0); 64];
    let (n, count) =
        sys::channel_read(handle.as_handle().as_raw(), &mut bytes, &mut handles, sys::after_ms(milliseconds))
            .map_err(|e| format!("gate receive: {e:?}"))?;
    for handle in &handles[..count] {
        let _ = sys::close(*handle);
    }
    if !system_data::valid_gate(&bytes[..n], count, expected) {
        return Err(format!("unexpected gate acknowledgement"));
    }
    Ok(())
}
fn acknowledge(handle: Option<OwnedHandle>, bytes: &[u8]) -> Result<(), String> {
    let handle = handle.ok_or_else(|| format!("missing acknowledgement peer"))?;
    sys::channel_write(handle.as_handle().as_raw(), bytes, &[]).map_err(|e| format!("acknowledgement: {e:?}"))
}
impl system_data::Backend for Native {
    type Factory = Network;
    type Error = String;
    fn wait_net_ready(&mut self) -> Result<(), String> {
        gate(self.netready.take().ok_or_else(|| format!("missing netd ready"))?, b"ready", 15000)
    }
    fn open_factory(&mut self) -> Result<Network, String> {
        let mut factory = Network::new(self.listen.take().ok_or_else(|| format!("missing native factory"))?)
            .map_err(|e| format!("factory: {e:?}"))?;
        if factory
            .describe(Deadline::from_now(Duration::from_secs(5)))
            .map_err(|e| format!("factory rights: {e:?}"))?
            .rights
            != network::LISTEN
        {
            return Err(format!("factory must grant LISTEN only"));
        }
        Ok(factory)
    }
    fn phase(&mut self, factory: &mut Network, phase: u8) -> Result<(), String> {
        phase_fn(factory, self.ip, phase)
    }
    fn barrier(&mut self, factory: &mut Network) -> Result<(), String> {
        closed_barrier(factory, self.ip)
    }
    fn before_ready(&mut self) -> Result<(), String> {
        acknowledge(self.before.take(), system_data::BEFORE_READY)?;
        println!("wifi-system-datacheck: original TCP fully closed; coordinator start gate delivered");
        Ok(())
    }
    fn wait_coordinator(&mut self) -> Result<(), String> {
        gate(
            self.cycle.take().ok_or_else(|| format!("missing coordinator gate"))?,
            system_data::COORDINATOR_READY,
            system_data::CYCLE_TIMEOUT_MS,
        )?;
        println!("wifi-system-datacheck: exact full coordinator acknowledgement accepted before post-data");
        Ok(())
    }
    fn ready(&mut self) -> Result<(), String> {
        println!("wifi-system-datacheck: PASS full coordinator gate and two fresh exact8MiB TCP echoes");
        acknowledge(self.ready.take(), system_data::READY)
    }
}
fn run(b: &Bootstrap) -> Result<(), String> {
    if let Some(pci) = b.handle("pci") {
        sys::close(pci).map_err(|e| format!("unused PCI close: {e:?}"))?;
    }
    let ip = b
        .value("ip")
        .ok_or_else(|| format!("missing IP"))?
        .parse::<core::net::Ipv4Addr>()
        .map_err(|_| format!("invalid IP"))?
        .octets();
    let handles = ["listen", "netready", "before", "cycle", "ready"]
        .map(|name| b.handle(name).ok_or_else(|| format!("missing {name}")));
    let [listen, netready, before, cycle, ready] = handles;
    let (listen, netready, before, cycle, ready) = (listen?, netready?, before?, cycle?, ready?);
    let timer = sys::notify_create().map_err(|e| format!("retained timer: {e:?}"))?;
    let mut native = Native {
        listen: Some(unsafe { OwnedHandle::from_raw(listen) }),
        netready: Some(unsafe { OwnedHandle::from_raw(netready) }),
        before: Some(unsafe { OwnedHandle::from_raw(before) }),
        cycle: Some(unsafe { OwnedHandle::from_raw(cycle) }),
        ready: Some(unsafe { OwnedHandle::from_raw(ready) }),
        ip,
    };
    let _factory = system_data::run(&mut native)?;
    println!("wifi-system-datacheck: proof complete; original factory retained until reset");
    loop {
        let _ = sys::notify_wait(timer, sys::after_ms(1000));
    }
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
            println!("wifi-system-datacheck: failed {e}");
            1
        }
    }
}
