// SPDX-License-Identifier: GPL-2.0-or-later
//! Sole force-on PMGR owner, with a private post-deny muted ADMAC transaction.
#![no_std]
#![no_main]
extern crate alloc;
use admac_muted_plan::Plan;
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
    let muted = b.handle("muted");
    let mut muted_used = false;
    let mut muted_owner: Option<apple_pmgr::muted_native::Native> = None;
    let boot_epoch = b.value_u64("boot-epoch").unwrap_or(0);
    if muted.is_some() {
        assert!(
            boot_epoch != 0 && b.handle("deny").is_some() && b.handle("transport").is_some(),
            "muted private bootstrap"
        );
    }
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
    if let Some(ready) = b.handle("ready") {
        sys::channel_write(ready, b"ready", &[]).expect("PMGR ready");
    }
    loop {
        if !muted_used {
            if let Some(channel) = muted {
                let mut bytes = [0; 32];
                let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
                match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
                    Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => {}
                    received => {
                        muted_used = true;
                        if let Ok((length, count)) = received {
                            // Unexpected attachments stay in this process's
                            // table; rejection never closes uncertain resources.
                            if let Some(request) = apple_pmgr::muted::Request::decode(
                                &bytes[..length],
                                count,
                                boot_epoch,
                                sys::clock(),
                            ) {
                                // Normal PMGR readiness precedes the request, so pinctrl
                                // can establish Low first using the existing observer path.
                                match apple_pmgr::muted_native::Native::open(
                                    b.handle("deny").unwrap(),
                                    b.handle("transport").unwrap(),
                                    boot_epoch,
                                    apple_pmgr::muted::SOURCE,
                                    request.deadline,
                                ) {
                                    Ok(owner) => {
                                        muted_owner = Some(owner);
                                    }
                                    Err(_) => {
                                        println!(
                                            "admac-muted: initialization failed; custody retained"
                                        );
                                        loop {
                                            dross_rt::thread::sleep(
                                                dross_rt::deadline::Duration::from_millis(1000),
                                            );
                                        }
                                    }
                                }
                                let owner = muted_owner.as_mut().unwrap();
                                let armed =
                                    owner.arm_channel(channel, request.session, request.deadline);
                                let mut plan = Plan::new(owner.binding, owner.before);
                                let result = armed.and_then(|_| {
                                    engine.muted_probe(&mut plan, owner, request.deadline)
                                });
                                if result.is_err() {
                                    engine.retain_muted_failure();
                                }
                                let reply = apple_pmgr::muted::snapshot_reply(
                                    request,
                                    owner.binding.deny_epoch,
                                    result,
                                    plan.attempted_store,
                                    sys::clock(),
                                    owner.capture(),
                                );
                                if sys::channel_write(channel, &reply, &[]).is_err() {
                                    engine.retain_muted_failure();
                                }
                            }
                        }
                        // Keep endpoint, deny slot, RO maps and PMGR page through reboot.
                    }
                }
            }
        }
        for session in &mut sessions {
            session.poll(&mut engine);
        }
        let _retained_muted_owner = &muted_owner;
        // Even after every peer disconnects, keep the page and hardware state.
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1));
    }
}
