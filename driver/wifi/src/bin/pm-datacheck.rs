// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! Exact native TCP proof before/after Wi-Fi rejoin. No ONET, PCI or OETH cap.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "common/pm_control.rs"]
mod pm_control;
#[path = "../proof_fixture.rs"]
mod proof;
use alloc::{format, string::String};
use deck_wifi::pm::Op;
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
        "wifi-pm-datacheck: phase{phase} listener ready {}.{}.{}.{}:{}",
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
    println!(
        "wifi-pm-datacheck: phase{phase} exact{} RX/echo bytes, pattern-fnv{:016x}, local{:?}, peer{:?}; EOF/shutdown",
        check.count(),
        check.checksum(),
        info.local,
        info.peer
    );
    drop(stream);
    drop(listener);
    // No stream or listener capability from this phase survives into Pause.
    println!("wifi-pm-datacheck: phase{phase} stream/listener closed");
    Ok(())
}
fn closed_barrier(network: &mut Network, ip: [u8; 4]) -> Result<(), String> {
    let deadline = Deadline::from_now(Duration::from_secs(30));
    let endpoint = Endpoint::v4(ip, proof::BARRIER_PORT);
    let mut listener = network
        .listen_tcp(endpoint, listener_rights::ALL, stream_rights::ALL, 1, deadline)
        .map_err(|e| format!("barrier listen: {e:?}"))?;
    println!("wifi-pm-datacheck: awaiting host closed-connection barrier on{}", proof::BARRIER_PORT);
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
        "wifi-pm-datacheck: host verified/closed original TCP connection; barrier EOF, endpoints closed before Pause"
    );
    Ok(())
}
fn run(b: &Bootstrap) -> Result<(), String> {
    // Init currently supplies a fresh PCI connection to ordinary native
    // programs. Drop that unused authority without ever opening a function.
    if let Some(pci) = b.handle("pci") {
        sys::close(pci).map_err(|e| format!("unused PCI close: {e:?}"))?;
    }
    let handle = b.handle("listen").ok_or_else(|| format!("missing native listen factory"))?;
    let power = b.handle("power").ok_or_else(|| format!("missing private power"))?;
    let timer = sys::notify_create().map_err(|e| format!("retained fixture timer: {e:?}"))?;
    let ip = b
        .value("ip")
        .ok_or_else(|| format!("missing Wi-Fi ip"))?
        .parse::<core::net::Ipv4Addr>()
        .map_err(|_| format!("invalid Wi-Fi ip"))?
        .octets();
    // The bootstrap moves this sole capability; Bootstrap has no owning Drop.
    let mut network = Network::new(unsafe { OwnedHandle::from_raw(handle) }).map_err(|e| format!("factory: {e:?}"))?;
    if network
        .describe(Deadline::from_now(Duration::from_secs(5)))
        .map_err(|e| format!("factory rights: {e:?}"))?
        .rights
        != network::LISTEN
    {
        return Err(format!("factory must grant LISTEN only"));
    }
    phase(&mut network, ip, 0)?;
    closed_barrier(&mut network, ip)?;
    let paused = pm_control::exchange(power, Op::Pause, 1, 30_000).map_err(|e| format!("pause: {e:?}"))?;
    if pm_control::exchange(power, Op::Pause, 1, 2000).map_err(|e| format!("pause replay: {e:?}"))? != paused {
        return Err(format!("pause replay changed"));
    }
    let running = pm_control::exchange(power, Op::Resume, 2, 70_000).map_err(|e| format!("resume: {e:?}"))?;
    if pm_control::exchange(power, Op::Resume, 2, 2000).map_err(|e| format!("resume replay: {e:?}"))? != running {
        return Err(format!("resume replay changed"));
    }
    phase(&mut network, ip, 1)?;
    sys::close(power).map_err(|e| format!("power close: {e:?}"))?;
    println!("wifi-pm-datacheck: PASS two fresh exact8MiB TCP echoes around private disconnect/rejoin; control closed");
    if let Some(ready) = b.handle("ready") {
        sys::channel_write(ready, b"wifi-pm-datacheck ready\n", &[]).map_err(|e| format!("ready: {e:?}"))?;
        sys::close(ready).map_err(|e| format!("ready close: {e:?}"))?;
    }
    // Keep the sole native factory alive after the finite proof. Otherwise a
    // native-only netd legitimately exits and closes the retained OETH peer.
    // No stream/listener remains, and no further service/device call is made.
    println!("wifi-pm-datacheck: proof complete; factory retained until reset");
    loop {
        let _ = sys::notify_wait(timer, sys::after_ms(1000));
    }
}
fn main(handle: Handle) -> i32 {
    let b = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(_) => return 1,
    };
    match run(&b) {
        Ok(()) => 0,
        Err(e) => {
            println!("wifi-pm-datacheck: failed {e}");
            1
        }
    }
}
