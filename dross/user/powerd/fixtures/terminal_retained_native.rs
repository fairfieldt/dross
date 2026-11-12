// SPDX-License-Identifier: GPL-2.0-or-later
//! CPU ONLY. Actual init/powerd/client and actual AGX Endpoint/Broker with an
//! explicitly synthetic backend. Channels/Notify stand in for all Apple grants.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use dross_abi::{rights, vm};
use dross_rt::{
    Error, Handle,
    bootstrap::{self, Bootstrap, Builder},
    deadline::{Deadline, Duration},
    owned::{Channel, Message},
    sys,
};
use powerd::retained::{self, Reply, Request, Route, Status};
// Paths are materialized by the immutable runner, never hardware source copies.
#[path = "../../apple-agxd/tests/broker_backend.rs"]
mod backend;
#[path = "../../apple-agxd/src/broker.rs"]
mod broker;
#[path = "../../apple-agxd/src/rpc.rs"]
mod rpc;
#[path = "../../apple-agxd/src/service.rs"]
mod service;
#[path = "../../apple-agxd/src/terminal_owner.rs"]
mod terminal_owner;
dross_rt::main!(main);
fn sleep(ms: u64) {
    dross_rt::thread::sleep(Duration::from_millis(ms));
}
fn park() -> ! {
    loop {
        sleep(1000)
    }
}
fn send(h: Handle, b: &[u8]) {
    sys::channel_write(h, b, &[]).unwrap();
}
fn recv(h: Handle, ms: u64) -> Vec<u8> {
    let mut b = [0; 128];
    let (n, h) = sys::channel_read(h, &mut b, &mut [], sys::after_ms(ms)).unwrap();
    assert_eq!(h, 0);
    b[..n].into()
}
fn memory(s: &str) -> Handle {
    let n = (s.len() as u64).next_multiple_of(4096).max(4096);
    let h = sys::mem_create(n, 0).unwrap();
    let at = sys::vm_map(h, 0, n, 0, vm::READ | vm::WRITE).unwrap();
    unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), at as *mut u8, s.len()) };
    sys::vm_unmap(at, n).unwrap();
    h
}
fn text(h: Handle) -> String {
    let n = sys::mem_size(h).unwrap();
    let at = sys::vm_map(h, 0, n, 0, vm::READ).unwrap();
    let b = unsafe { core::slice::from_raw_parts(at as *const u8, n as usize) };
    String::from_utf8(b[..b.iter().position(|v| *v == 0).unwrap_or(b.len())].into()).unwrap()
}
fn smc(b: Bootstrap) -> ! {
    assert!(
        b.handle("restart").is_none(),
        "retained graph must have no SMC reset route"
    );
    let report = b.handle("mailbox").unwrap();
    let case = recv(report, 2000);
    send(report, b"S");
    if case != b"readiness-timeout" {
        send(b.handle("ready").unwrap(), b"ready");
    }
    // State queries are opaque read-only protocol frames. Never synthesize a
    // reset response; no command/write service or raw MMIO is instantiated.
    let state = b.handle("power").unwrap();
    loop {
        let mut bytes = [0; 128];
        match sys::channel_read(state, &mut bytes, &mut [], sys::after_ms(20)) {
            Ok((n, 0)) => {
                assert_ne!(&bytes[..n.min(4)], b"SRQ1");
            }
            Err(Error::TimedOut | Error::ShouldWait) => {}
            other => panic!("state route {other:?}"),
        }
    }
}
fn agx(mut b: Bootstrap) -> i32 {
    let report = b.handle("hardware").unwrap();
    let case = recv(report, 2000);
    let case = core::str::from_utf8(&case).unwrap();
    if case == "owner-death-before" {
        send(report, b"D");
        return 7;
    }
    let raw = b.handle("terminal-retained").unwrap();
    let mut endpoint = terminal_owner::Endpoint::from_boot(&mut b)
        .unwrap()
        .unwrap();
    let mut cpu = backend::Cpu::new();
    cpu.unknown_create = true;
    let mut broker = broker::Broker::new(cpu, broker::Native).ok().unwrap();
    let (factory, server) = Channel::pair().unwrap();
    broker.add_factory(server).ok().unwrap();
    factory
        .try_send(Message::try_from_bytes(&[11, 0, 0, 0, 0, 0, 0, 0]).unwrap())
        .unwrap();
    broker.step(sys::clock());
    let mut opened = factory
        .receive(Deadline::from_now(Duration::from_secs(1)))
        .unwrap();
    let child = broker::Native::adopt(opened.take_handle(0).unwrap())
        .ok()
        .unwrap();
    let packet = apple_agx_service::wire::encode_request(&apple_agx_service::wire::RequestPacket {
        request_id: 9,
        request: apple_agx_service::wire::Request::VmCreate {
            kernel_start: (1 << 39) - (32 << 30),
            kernel_end: 1 << 39,
        },
    })
    .unwrap();
    let (reader, writer) = Channel::pair().unwrap();
    let mut call = Message::try_from_bytes(&packet.channel_bytes().unwrap()).unwrap();
    call.try_push_handle(writer.into_untyped()).unwrap();
    child.try_send(call).unwrap();
    for _ in 0..3 {
        broker.step(sys::clock());
    }
    assert!(!broker.backend_mut().all_released());
    let pins = broker.backend_mut().pins.clone();
    let realms: Vec<_> = broker.peers().map(|p| p.realm).collect();
    send(report, b"A");
    if case == "owner-timeout" {
        park();
    }
    if case == "late-proof" {
        sleep(2400);
    }
    let synthetic = matches!(case, "wrong-epoch" | "wrong-route" | "peer-loss-after");
    if synthetic {
        let mut bytes = [0; 32];
        let (n, h) = sys::channel_read(raw, &mut bytes, &mut [], sys::after_ms(3000)).unwrap();
        let r = retained::decode(&bytes[..n], h, Route::Agx).unwrap();
        broker.terminal_seal(Some(r.epoch)).unwrap();
        if case == "peer-loss-after" {
            sys::close(raw).unwrap();
        } else {
            send(
                raw,
                &Reply {
                    epoch: if case == "wrong-epoch" {
                        r.epoch + 1
                    } else {
                        r.epoch
                    },
                    status: Status::CustodySealed,
                }
                .encode(if case == "wrong-route" {
                    Route::Supervisor
                } else {
                    Route::Agx
                }),
            );
        }
    } else {
        while !endpoint.step(&mut broker) {
            sleep(1);
        }
    }
    send(report, b"C");
    assert_eq!(
        broker.terminal_epoch(),
        Some(
            if matches!(
                case,
                "private-eof" | "private-malformed" | "private-attachment"
            ) {
                None
            } else {
                Some(1)
            }
        )
    );
    broker.backend_mut().quiescent = true;
    for realm in realms {
        assert_eq!(broker.owner_release_after_quiescence(realm), Err(-16));
    }
    let admitted = broker.admitted();
    let retained = broker.retained_rpc_bytes();
    factory
        .try_send(Message::try_from_bytes(&[11, 0, 0, 0, 0, 0, 0, 0]).unwrap())
        .unwrap();
    for _ in 0..3 {
        broker.step(u64::MAX);
    }
    assert_eq!(broker.admitted(), admitted);
    assert_eq!(broker.retained_rpc_bytes(), retained);
    assert!(factory.receive(Deadline::IMMEDIATE).is_err());
    assert!(
        pins.iter()
            .all(|p| p.load(core::sync::atomic::Ordering::Acquire))
    );
    // Even an accidental frame drop cannot destroy backend/realm resources.
    drop(broker);
    assert!(pins.iter().all(|p| alloc::sync::Arc::strong_count(p) >= 2));
    core::mem::forget((endpoint, reader, child, factory, b));
    sleep(2600);
    send(report, b"R");
    park();
}
fn private_faults(b: &Bootstrap, system: Handle) -> ! {
    let own = b.handle("module/model").unwrap();
    for case in ["private-eof", "private-malformed", "private-attachment"] {
        let (report, hardware) = sys::channel_create().unwrap();
        let (private, owner) = sys::channel_create().unwrap();
        let (_factory, factory) = sys::channel_create().unwrap();
        send(report, case.as_bytes());
        let child = bootstrap::spawn(
            own,
            "private-owner-cpu",
            Builder::default()
                .value("program", "apple-agxd")
                .handle("hardware", hardware)
                .handle("factory", factory)
                .handle("terminal-retained", owner),
            u64::MAX,
        )
        .unwrap();
        assert_eq!(recv(report, 1000), b"A");
        let (attachment_peer, attachment) = sys::channel_create().unwrap();
        if case == "private-attachment" {
            sys::channel_write(private, b"bad", &[attachment]).unwrap();
        } else if case == "private-eof" {
            sys::close(private).unwrap();
        } else {
            send(private, b"bad");
        }
        assert_eq!(recv(report, 1000), b"C");
        assert_eq!(recv(report, 3000), b"R");
        assert_eq!(sys::process_wait(child, 0), Err(Error::TimedOut));
        if case == "private-attachment" {
            assert!(
                matches!(
                    sys::channel_read(attachment_peer, &mut [0; 1], &mut [], 0),
                    Err(Error::TimedOut | Error::ShouldWait)
                ),
                "unexpected authority must remain retained"
            );
        }
        if case == "private-malformed" {
            assert!(matches!(
                sys::channel_read(private, &mut [0; 32], &mut [], 0),
                Err(Error::TimedOut | Error::ShouldWait)
            ));
        }
    }
    dross_rt::println!(
        "terminal CPU: owner-private-faults PASS; unknown epoch retained; no false receipt; no DMA/firmware proof"
    );
    sys::log_written();
    sys::system_exit(system, 0)
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    match b.value("program") {
        Some("apple-smc") => smc(b),
        Some("apple-agxd") => return agx(b),
        Some(_) => park(),
        None => {}
    }
    let case = text(b.handle("module/case").unwrap());
    let case = case.trim();
    let system = b.handle("resource/system").unwrap();
    let own = b.handle("module/model").unwrap();
    if case == "owner-private-faults" {
        private_faults(&b, system);
    }
    let (smc_report, mail) = sys::channel_create().unwrap();
    let (agx_report, hardware) = sys::channel_create().unwrap();
    let (_factory, factory) = sys::channel_create().unwrap();
    send(smc_report, case.as_bytes());
    send(agx_report, case.as_bytes());
    let mut conf = String::from(
        "channel state\nchannel ctl\nchannel smc-ready\nchannel power-ready\nnative apple-smc @cpu-mailbox=mailbox @cpu-sram=sram @cpu-gpio=gpio @state=power @smc-ready=ready %chip=33042 %board=apple,j413\nwait smc-ready 80\nnative powerd @state=smc @ctl=terminal-control @power-ready=ready\nwait power-ready 80\nnative apple-agxd @cpu-hardware=hardware @cpu-factory=factory %mode=serve\nnative power-terminalcheck @ctl=control\n",
    );
    if case == "unsupported-usb" {
        conf.push_str("native apple-usbd\n");
    }
    if case == "unsupported-fs" {
        conf.push_str("native fsd\n");
    }
    let mut seed = Builder::default()
        .value("apple-smc-chip", "33042")
        .value("apple-smc-board", "apple,j413")
        .handle("resource/system", sys::dup(system, rights::ALL).unwrap())
        .handle("module/init.conf", memory(&conf))
        .handle("module/apple-smc", sys::dup(own, rights::ALL).unwrap())
        .handle("module/apple-agxd", sys::dup(own, rights::ALL).unwrap())
        .handle(
            "module/powerd",
            sys::dup(b.handle("module/powerd").unwrap(), rights::ALL).unwrap(),
        )
        .handle(
            "module/power-terminalcheck",
            sys::dup(b.handle("module/requester").unwrap(), rights::ALL).unwrap(),
        )
        .handle("cpu-mailbox", mail)
        .handle("cpu-sram", sys::notify_create().unwrap())
        .handle("cpu-gpio", sys::notify_create().unwrap())
        .handle("cpu-hardware", hardware)
        .handle("cpu-factory", factory);
    for name in ["apple-usbd", "fsd"] {
        seed = seed.handle(
            &alloc::format!("module/{name}"),
            sys::dup(own, rights::ALL).unwrap(),
        );
    }
    let init = bootstrap::spawn(
        b.handle("module/production-init").unwrap(),
        "production-init",
        seed,
        u64::MAX,
    )
    .unwrap();
    assert_eq!(recv(smc_report, 2000), b"S");
    let mut ledger = Vec::new();
    let until = sys::after_ms(5600);
    while sys::clock() < until {
        let mut bytes = [0; 8];
        match sys::channel_read(
            agx_report,
            &mut bytes,
            &mut [],
            sys::after_ms(20).min(until),
        ) {
            Ok((n, 0)) => ledger.extend_from_slice(&bytes[..n]),
            Err(Error::TimedOut | Error::ShouldWait | Error::PeerClosed) => {}
            other => panic!("owner ledger {other:?}"),
        }
    }
    assert_eq!(sys::process_wait(init, 0), Err(Error::TimedOut));
    let expected: &[u8] = match case {
        "owner-death-before" => b"D",
        "readiness-timeout" | "unsupported-usb" | "unsupported-fs" | "owner-timeout" => b"A",
        _ => b"ACR",
    };
    assert_eq!(ledger, expected);
    dross_rt::println!(
        "terminal CPU: {case} PASS; init retained; owner ledger={ledger:?}; no SMC restart route; no DMA/firmware proof"
    );
    sys::log_written();
    sys::system_exit(system, 0)
}
