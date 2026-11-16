// SPDX-License-Identifier: GPL-2.0-or-later
//! Sole force-on PMGR owner, with a private post-deny muted ADMAC transaction.
#![no_std]
#![no_main]
extern crate alloc;
use apple_pmgr::{
    NODES,
    engine::{Engine, Fault, Registers},
    service::Session,
    wire::Authority,
};
use bootinfo::apple_pmgr::{BASE, PAGE_BYTES, TOPOLOGY};
use dross_abi::{io, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);

struct Mmio {
    at: u64,
}
impl Registers for Mmio {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn read(&mut self, node: usize) -> Result<u32, Fault> {
        let node = NODES.get(node).ok_or(Fault::Hardware)?;
        io::device_fence();
        let value = io::read32(self.at + node.offset as u64);
        io::device_fence();
        Ok(value)
    }
    fn write(&mut self, node: usize, value: u32) -> Result<(), Fault> {
        if node == apple_pmgr::Domain::Gpio.node() {
            return Err(Fault::ReadOnly);
        }
        let node = NODES.get(node).ok_or(Fault::Hardware)?;
        io::device_fence();
        io::write32(self.at + node.offset as u64, value);
        io::device_fence();
        Ok(())
    }
    fn wait(&mut self) {
        core::hint::spin_loop();
    }
}

/// The gated domains' power-state registers, in the same PMGR page (gate.rs writes only GATED's offsets).
struct GateIo {
    at: u64,
}
impl apple_pmgr::gate::Io for GateIo {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn read(&mut self, offset: u16) -> u32 {
        io::device_fence();
        let value = io::read32(self.at + offset as u64);
        io::device_fence();
        value
    }
    fn write(&mut self, offset: u16, value: u32) {
        io::device_fence();
        io::write32(self.at + offset as u64, value);
        io::device_fence();
    }
    fn wait(&mut self) {
        core::hint::spin_loop();
    }
}

/// How long after its start the owner powers off the unused domains.
const GATE_AFTER_MS: u64 = 120_000;

fn gate_unused(at: u64) {
    use apple_pmgr::gate::Outcome;
    let report = apple_pmgr::gate::power_off_unused(&mut GateIo { at });
    let count = |o| report.iter().filter(|(_, r)| *r == o).count();
    println!(
        "apple-pmgr: unused domains: {} powered off, {} already off, {} held, {} still on",
        count(Outcome::PoweredOff), count(Outcome::AlreadyOff), count(Outcome::Held), count(Outcome::TimedOut)
    );
    for (gated, outcome) in report.iter().filter(|(_, o)| matches!(o, Outcome::Held | Outcome::TimedOut)) {
        println!("apple-pmgr: {} {outcome:?}", gated.label);
    }
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("PMGR owner bootstrap");
    // Under an init `service` line a stop just exits: the forced-on domains stay
    // on in hardware, and the next run claims the page again (DRIVER-RESTART.md).
    let service = dross_rt::service::Service::from(&b);
    let hardware =
        Bootstrap::read(b.handle("hardware").expect("PMGR capsule")).expect("PMGR inventory");
    assert!(
        hardware.value_u64("chip") == Some(0x8112)
            && hardware.value("topology") == Some(TOPOLOGY)
            && hardware.value_u64("base") == Some(BASE)
            && hardware.value_u64("size") == Some(PAGE_BYTES)
            && hardware.handles.len() == 1,
        "fixed PMGR capsule"
    );
    let memory = sys::mem_physical(
        hardware.handle("mmio").expect("PMGR page"),
        BASE,
        PAGE_BYTES,
    )
    .expect("PMGR authority");
    let at = sys::vm_map(memory, 0, PAGE_BYTES, 0, vm::READ | vm::WRITE).expect("PMGR mapping");
    let mut engine = Engine::new(Mmio { at });
    let muted = b.handle("muted");
    let boot_epoch = b.value_u64("boot-epoch").unwrap_or(0);
    let mut muted_session = muted.map(|channel| {
        apple_pmgr::muted_service::Session::new(
            channel,
            boot_epoch,
            apple_pmgr::muted_service::NativeBackend {
                channel,
                boot: boot_epoch,
                diagnostic: Default::default(),
                guard_pmgr: if b.value("sio-guard")==Some("v1") {hardware.handle("mmio")}else{None},
                deny: b.handle("deny"),
                transport: b.handle("transport"),
            },
        )
        .expect("private muted channel")
    });
    let mut sessions = alloc::vec::Vec::new();
    let mut channels = alloc::vec::Vec::new();
    for (name, authority) in [
        ("audio", Authority::Audio),
        ("wifi", Authority::Wifi),
        ("observe", Authority::Observe),
    ] {
        if let Some(channel) = b.handle(name) {
            assert!(!channels.contains(&channel), "PMGR endpoint aliases");
            channels.push(channel);
            sessions.push(Session::new(channel, authority).expect("PMGR endpoint"));
        }
    }
    assert!(
        !sessions.is_empty() || muted.is_some(),
        "PMGR client admission"
    );
    if let Some(c) = muted {
        assert!(!channels.contains(&c), "muted endpoint alias");
    }

    println!("apple-pmgr: fixed I2C/PCIe domains; force-on only");
    // The domains nothing in Dross uses go off once the boot has settled, as Linux powers off unused domains at
    // the end of its boot (a restart finds them already off).
    let mut gate_at = Some(sys::after_ms(GATE_AFTER_MS));
    // Init waits for `ready` once, at boot; a restart does not announce again.
    if let Some(ready) = b.handle("ready").filter(|_| service.start() <= 1) {
        sys::channel_write(ready, b"ready", &[]).expect("PMGR ready");
    }
    // Sleep until a client writes (or init asks to stop) instead of polling: each bound channel
    // signals on every message. The 1 s wake covers a muted request that arrived while another
    // was being answered.
    let wake = sys::notify_create().expect("PMGR wake");
    for channel in channels.iter().chain(muted.iter()).chain(service.stop_channel().iter()) {
        sys::channel_bind(*channel, wake, 1).expect("PMGR wake binding");
    }
    loop {
        if service.stop_requested() {
            println!("apple-pmgr: stopping for a restart; domains stay on");
            return 0;
        }
        if let Some(session) = muted_session.as_mut() {
            session.poll(&mut engine);
        }
        if gate_at.is_some_and(|when| sys::clock() >= when) {
            gate_at = None;
            gate_unused(at);
        }
        // Every queued request, so none waits for the next signal.
        while sessions.iter_mut().fold(false, |any, session| session.poll(&mut engine) | any) {}
        // Even after every peer disconnects, keep the page and hardware state.
        let _ = sys::notify_wait(wake, sys::after_ms(1000));
    }
}
