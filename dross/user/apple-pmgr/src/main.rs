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
    // Init waits for `ready` once, at boot; a restart does not announce again.
    if let Some(ready) = b.handle("ready").filter(|_| service.start() <= 1) {
        sys::channel_write(ready, b"ready", &[]).expect("PMGR ready");
    }
    loop {
        if service.stop_requested() {
            println!("apple-pmgr: stopping for a restart; domains stay on");
            return 0;
        }
        if let Some(session) = muted_session.as_mut() {
            session.poll(&mut engine);
        }
        for session in &mut sessions {
            session.poll(&mut engine);
        }
        // Even after every peer disconnects, keep the page and hardware state.
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1));
    }
}
