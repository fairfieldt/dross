// SPDX-License-Identifier: GPL-2.0-or-later
//! Sole force-on PMGR owner for the validated I2C/PCIe dependency closure.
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
    assert!(!sessions.is_empty(), "PMGR client admission");
    println!("apple-pmgr: fixed I2C/PCIe domains; force-on only");
    if let Some(ready) = b.handle("ready") {
        sys::channel_write(ready, b"ready", &[]).expect("PMGR ready");
    }
    loop {
        for session in &mut sessions {
            session.poll(&mut engine);
        }
        // Even after every peer disconnects, keep the page and hardware state.
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1));
    }
}
