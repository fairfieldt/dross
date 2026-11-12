//! Ordinary RAM/channels and actual production init; no device or audio API.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "../../../src/routing.rs"]
mod routing;
use alloc::{format, string::String, vec, vec::Vec};
use dross_rt::{Error, Handle, abi::{self, rights}, bootstrap::{self, Bootstrap, Builder}, sys};
dross_rt::main!(main);
const RO: u32 = rights::READ | rights::WAIT | rights::TRANSFER;
const MEMORY: u32 = rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE;
const PAYLOAD: &[u8] = b"inert-bootstrap-v1";
fn info(h: Handle) -> [u64; 6] {
    let mut result = [0; 6];
    sys::raw(abi::sys::OBJECT_INFO, [h.0 as u64, result.as_mut_ptr() as u64, 0, 0, 0, 0]).unwrap();
    result
}
fn restrict(h: Handle, mask: u32) -> Handle {
    let limited = sys::dup(h, mask).unwrap();
    sys::close(h).unwrap();
    limited
}
fn memory(bytes: &[u8]) -> Handle {
    let h = sys::mem_create(4096, 0).unwrap();
    sys::raw(abi::sys::MEM_WRITE, [h.0 as u64, 0, bytes.as_ptr() as u64, bytes.len() as u64, 0, 0]).unwrap();
    restrict(h, MEMORY)
}
fn read(h: Handle, expected: &[u8]) {
    let mut bytes = [0; 64];
    assert_eq!(sys::channel_read(h, &mut bytes, &mut [], sys::after_ms(3000)), Ok((expected.len(), 0)));
    assert_eq!(&bytes[..expected.len()], expected);
}
fn closed(h: Handle) {
    let mut bytes = [0; 16];
    assert_eq!(sys::channel_read(h, &mut bytes, &mut [], sys::after_ms(1000)), Err(Error::PeerClosed));
}
fn canary(h: Handle) {
    assert_eq!((info(h)[0], info(h)[1]), (1, MEMORY as u64));
    let mut byte = 0u8;
    sys::raw(abi::sys::MEM_READ, [h.0 as u64, 0, &mut byte as *mut u8 as u64, 1, 0, 0]).unwrap();
    assert_eq!(byte, 0x6c);
}
fn reuse_unrelated_slot() {
    let old = sys::notify_create().unwrap();
    sys::close(old).unwrap();
    let (replacement, peer) = sys::channel_create().unwrap();
    assert_eq!(replacement, old, "exercise real slot reuse after a refused move");
    sys::channel_write(replacement, b"live", &[]).unwrap();
    read(peer, b"live");
    sys::close(replacement).unwrap();
    sys::close(peer).unwrap();
}
fn pinned_aliases(system: Handle) {
    let (ioport, peer) = sys::channel_create().unwrap();
    let before = info(system);
    let mut boot = Bootstrap {
        handles: vec![("resource/system".into(), system), ("system-alias".into(), system),
                      ("resource/ioport".into(), ioport), ("ioport-alias".into(), ioport)],
        values: vec![],
    };
    for name in ["resource/system", "system-alias", "resource/ioport", "ioport-alias"] {
        assert!(routing::take_bootstrap(&mut boot, name).is_none(), "pinned raw slot moved");
    }
    assert_eq!(boot.handles.len(), 4);
    reuse_unrelated_slot();
    assert_eq!(info(system), before);
    sys::system_memory_info(system).unwrap();
    sys::channel_write(peer, b"io-live", &[]).unwrap();
    read(ioport, b"io-live");
    sys::close(ioport).unwrap();
    sys::close(peer).unwrap();
    sys::log("transfer CPU: pinned System/ioport raw aliases refused before mutation; actual slot reuse preserves System authority and inert I/O-slot liveness PASS");
}
fn reserved_witness(b: Bootstrap) -> i32 {
    assert!(b.handle("forbidden").is_none(), "production init moved its cached System slot");
    let system = b.handle("system").unwrap();
    sys::system_memory_info(system).unwrap();
    reuse_unrelated_slot();
    sys::system_memory_info(system).unwrap();
    sys::log("transfer CPU: actual production init refused cached System move; real reuse and real System authority remain live PASS");
    0
}
fn witness(b: Bootstrap) -> i32 {
    let role = b.value("role").unwrap();
    canary(b.handle("canary").unwrap());
    match role {
        "pinned" => {
            assert!(b.handle("reserved-system").is_none(), "cached System slot moved");
            assert!(b.handle("reserved-ioport").is_none(), "cached I/O slot moved");
            assert_eq!(info(b.handle("system").unwrap())[0], 2); // fake child System
            assert_eq!(info(b.handle("ioport").unwrap())[0], 2); // inert pinned slot
            reuse_unrelated_slot();
        },
        "first" => {
            let h = b.handle("descriptor").expect("first one-shot descriptor missing");
            assert_eq!((info(h)[0], info(h)[1]), (2, RO as u64));
            assert_eq!(sys::dup(h, rights::READ), Err(Error::AccessDenied));
            assert_eq!(sys::channel_write(h, b"forbidden", &[]), Err(Error::AccessDenied));
            read(h, PAYLOAD);
            sys::close(h).unwrap();
        },
        "second" | "failure" => {
            assert!(b.handle("descriptor").is_none(), "consumed source routed twice or exposed a reused raw slot");
            assert!(b.handle("sendfailure").is_none());
            assert!(b.handle("spawnfailure").is_none());
            assert!(b.handle("linuxfailure").is_none());
        },
        "ordinary" => {
            let another = b.handle("again").unwrap();
            assert_ne!(another, b.handle("canary").unwrap());
            canary(another);
            let writer = b.handle("writer").unwrap();
            let first = b.handle("first").unwrap();
            let peer = b.handle("peer").unwrap();
            assert_ne!(writer, first);
            assert_eq!(info(writer)[1], info(first)[1]);
            sys::close(first).unwrap();
            sys::channel_write(writer, b"ordinary-service", &[]).unwrap();
            read(peer, b"ordinary-service");
        },
        _ => panic!("unexpected witness role"),
    }
    sys::channel_write(b.handle("report").unwrap(), role.as_bytes(), &[]).unwrap();
    if role == "failure" { read(b.handle("ack").unwrap(), b"continue"); }
    0
}
fn reused_slot() {
    let (writer, reader) = sys::channel_create().unwrap();
    sys::channel_write(writer, PAYLOAD, &[]).unwrap();
    let reader = restrict(reader, RO);
    let (send, receive) = sys::channel_create().unwrap();
    let mut fillers = Vec::new();
    for _ in 0..16 { fillers.push(sys::notify_create().unwrap()); }
    let mut b = Bootstrap {
        handles: vec![("once".into(), reader), ("alias".into(), reader)],
        values: vec![],
    };
    let owner = routing::take_bootstrap(&mut b, "once").unwrap();
    sys::channel_write(send, b"moved", &[owner.as_handle().as_raw()]).unwrap();
    let _ = owner.into_raw(); // successful send consumed this local slot
    let replacement = sys::notify_create().unwrap();
    assert_eq!(replacement, reader, "exercise actual numeric slot reuse");
    assert!(routing::take_bootstrap(&mut b, "once").is_none());
    assert!(routing::take_bootstrap(&mut b, "alias").is_none());
    assert!(b.handles.is_empty());
    assert!(info(replacement)[0] != 2);
    let mut bytes = [0; 16];
    let mut handles = [Handle(0)];
    assert_eq!(sys::channel_read(receive, &mut bytes, &mut handles, sys::after_ms(1000)), Ok((5, 1)));
    assert_eq!(info(handles[0])[1], RO as u64);
    read(handles[0], PAYLOAD);
    for h in fillers.into_iter().chain([writer, send, receive, replacement, handles[0]]) { sys::close(h).unwrap(); }
    sys::log("transfer CPU: actual slot reuse leaves neither bootstrap name nor raw alias; rights unchanged PASS");
}
fn production_init(init: Handle, self_image: Handle, broker_image: Handle, duplicate_only: bool) {
    let (report, child_report) = sys::channel_create().unwrap();
    // Broker spawn does not promise readiness before subsequent native checks.
    let (broker_report, child_broker_report) = sys::channel_create().unwrap();
    let (once_peer, once) = sys::channel_create().unwrap();
    let (failed_peer, failed) = sys::channel_create().unwrap();
    let (sendfailed_peer, sendfailed) = sys::channel_create().unwrap();
    let (spawnfailed_peer, spawnfailed) = sys::channel_create().unwrap();
    let (linuxfailed_peer, linuxfailed) = sys::channel_create().unwrap();
    let (ack, child_ack) = sys::channel_create().unwrap();
    sys::channel_write(once_peer, PAYLOAD, &[]).unwrap();
    let mut conf = String::from(concat!(
        "channel service\n",
        "channel ordering\nwait ordering 0\n",
        "broker @!module/serviced=image @broker-report=report\n",
    ));
    if !duplicate_only {
        conf.push_str("native-check transfer-witness 0 %role=pinned @!resource/system=reserved-system @!resource/ioport=reserved-ioport @resource/system=system @resource/ioport=ioport @report=report @module/canary=canary\n");
    }
    conf.push_str(concat!(
        "native-check transfer-witness 0 %role=first @!hardware/once=descriptor @report=report @module/canary=canary\n",
        "native-check transfer-witness 0 %role=second @module/canary=canary @!hardware/once=descriptor @report=report\n",
        "native missing-module @!hardware/failure=descriptor\n",
    ));
    //65 attachments force CHANNEL_WRITE rejection after consuming the source
    // name, without depending on an injected allocation or syscall failure.
    conf.push_str("native transfer-witness @!hardware/sendfailure=descriptor");
    for i in 0..64 { conf.push_str(&format!(" @+service=overflow{i}")); }
    conf.push_str(concat!(
        "\nnative invalid-image @!hardware/spawnfailure=descriptor\n",
        "start invalid-image @!hardware/linuxfailure=descriptor\n",
        "native-check transfer-witness 0 %role=failure @!hardware/failure=descriptor @!hardware/sendfailure=sendfailure @!hardware/spawnfailure=spawnfailure @!hardware/linuxfailure=linuxfailure @report=report @ack=ack @module/canary=canary\n",
        "native-check transfer-witness 0 %role=ordinary @+service=writer @service=first @service=peer @module/canary=canary @module/canary=again @report=report\n",
    ));
    if duplicate_only { conf = conf.replace("@!", "@"); }
    let conf = memory(conf.as_bytes());
    let (fake_system, system_peer) = sys::channel_create().unwrap();
    let (fake_ioport, ioport_peer) = sys::channel_create().unwrap();
    let seed = Builder::default()
        .handle("resource/system", fake_system)
        .handle("resource/ioport", fake_ioport)
        .handle("module/init.conf", conf)
        .handle("module/transfer-witness", sys::dup(self_image, rights::ALL).unwrap())
        .handle("module/serviced", sys::dup(broker_image, rights::ALL).unwrap())
        .handle("module/canary", memory(&[0x6c]))
        .handle("module/invalid-image", memory(b"not-an-ELF"))
        .handle("hardware/once", restrict(once, RO))
        .handle("hardware/failure", restrict(failed, RO))
        .handle("hardware/sendfailure", restrict(sendfailed, RO))
        .handle("hardware/spawnfailure", restrict(spawnfailed, RO))
        .handle("hardware/linuxfailure", restrict(linuxfailed, RO))
        .handle("report", child_report)
        .handle("broker-report", child_broker_report)
        .handle("ack", child_ack)
        .value("hypervisor", "1");
    let child = bootstrap::spawn(init, "transfer-production-init", seed, u64::MAX).unwrap();
    read(broker_report, b"broker-image");
    if !duplicate_only { read(report, b"pinned"); }
    read(report, b"first");
    closed(once_peer);
    read(report, b"second");
    read(report, b"failure");
    // The failure witness is blocked awaiting our ACK, so closing the failed
    // move cannot be attributed to production init's eventual process exit.
    assert_eq!(sys::process_wait(child, sys::clock()), Err(Error::TimedOut));
    closed(failed_peer);
    closed(sendfailed_peer);
    closed(spawnfailed_peer);
    closed(linuxfailed_peer);
    sys::channel_write(ack, b"continue", &[]).unwrap();
    read(report, b"ordinary");
    assert_eq!(sys::process_wait(child, sys::after_ms(3000)), Ok(1)); // deliberate missing module
    for h in [child, report, broker_report, once_peer, failed_peer, sendfailed_peer, spawnfailed_peer, linuxfailed_peer, ack, system_peer, ioport_peer] { sys::close(h).unwrap(); }
    sys::log("transfer CPU: exact production init moves nonduplicable RO descriptor once; second handoff refused; preparation/send/spawn failures close owned move while init lives; ordinary duplicates/services unchanged PASS");
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    if b.value("role") == Some("reserved") { return reserved_witness(b); }
    if b.value("role").is_some() { return witness(b); }
    pinned_aliases(b.handle("system").unwrap());
    reused_slot();
    production_init(b.handle("module/init-under-test").unwrap(), b.handle("module/self").unwrap(), b.handle("module/broker-image").unwrap(), b.value("route") == Some("duplicate"));
    sys::log("transfer CPU: PASS; inert descriptors only, no audio/device/118 operations");
    0
}
