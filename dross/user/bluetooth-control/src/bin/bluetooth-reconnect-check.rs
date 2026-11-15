//! A paired mouse coming back by itself after a reboot (test-virtio.py `reconnect`), through the real host and the
//! real bond store, with a simulated controller and mouse (`sim::Air`) in place of the radio. Bootstrap: `store`, a
//! broker view with the rule `bluetooth:files`. `%phase=pair`: find the mouse, pair, save the bond, see its reports.
//! `%phase=return` (the next boot): read the bond, wait while the mouse is away without connecting or being asked to,
//! then the mouse wakes and must connect, encrypt and report with no Connect from anyone. Prints
//! `bluetooth-reconnect-check: PASS` or `FAIL at STEP`.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::Duration, owned::OwnedHandle, println, sys};
use oscar_bluetooth_control::{
    BackendKind, DeviceId, DiscoverRequest, PairingState, Transport,
    host::{HostBackend, Input, Notice},
    service::{Authority, Backend, Controller},
    sim::{Air, MOUSE},
    store,
    wire::{Reply, Request},
};
dross_rt::main!(main);

type Host = Controller<HostBackend<Air>>;

/// Runs the host for `ms`, as apple-bluetoothd's loop does; true once `done` holds.
fn run(c: &mut Host, ms: u64, mut done: impl FnMut(&mut Host) -> bool) -> bool {
    let until = sys::clock() + ms * 1_000_000;
    while sys::clock() < until {
        c.backend().poll(sys::clock());
        if done(c) {
            return true;
        }
        dross_rt::thread::sleep(Duration::from_millis(2));
    }
    false
}

fn check(b: &Bootstrap) -> Result<(), &'static str> {
    let view = b.handle("store").ok_or("no store view")?;
    // SAFETY: the bootstrap's handle, used only by this store.
    let mut bonds = store::Files::new(Some(unsafe { OwnedHandle::from_raw(view) }), false);
    let mouse = DeviceId { transport: Transport::Le, address_type: 1, address: MOUSE };
    match b.value("phase") {
        Some("pair") => {
            let mut c = Controller::new(HostBackend::new(Air::default(), BackendKind::AppleBcm4387, None));
            if !run(&mut c, 2000, |c| c.status().power == oscar_bluetooth_control::Power::On) {
                return Err("start-up");
            }
            let now = sys::clock();
            c.handle(Authority::Manage, Request::Discover(DiscoverRequest { generation: 0, cursor: 0 }), now).map_err(|_| "discover")?;
            if !run(&mut c, 20_000, |c| c.backend().discovery().0 == oscar_bluetooth_control::DiscoveryState::Complete) {
                return Err("discovery");
            }
            c.handle(Authority::Manage, Request::Pair(mouse), sys::clock()).map_err(|_| "pair")?;
            if !run(&mut c, 3000, |c| c.backend().pairing().state == PairingState::Paired) {
                return Err("pairing");
            }
            let changed = c.backend().changed_bonds().map(<[_]>::to_vec).ok_or("no bond to store")?;
            bonds.save(&changed).map_err(|_| "save")?;
            println!("bluetooth-reconnect-check: paired and saved");
        }
        Some("return") => {
            let stored = bonds.load().map_err(|_| "load")?;
            if stored.len() != 1 || stored[0].0.id != mouse {
                return Err("the bond after the reboot");
            }
            let mut c = Controller::new(HostBackend::new(Air { away: true, ..Default::default() }, BackendKind::AppleBcm4387, None));
            c.backend().restore_bonds(stored);
            // Asleep: the host waits for it, and nothing connects.
            if run(&mut c, 3000, |c| c.status().connected != 0) || c.backend().link().accept_list_connects == 0 {
                return Err("waiting while it is away");
            }
            println!("bluetooth-reconnect-check: waiting for the mouse");
            c.backend().link().come_back();
            let mut ready = false;
            if !run(&mut c, 3000, |c| {
                ready |= c.backend().notices().contains(&Notice::Input(Some(bt_host::hid::Inputs { keyboard: None, mouse: Some(0x13) })));
                ready && c.status().connected == 1
            }) {
                return Err("coming back");
            }
            c.backend().link().report(&[0x01, 0x02, 0x03]);
            let mut moved = false;
            if !run(&mut c, 1000, |c| {
                moved |= c.backend().input().contains(&Input::Mouse { buttons: 1, dx: 2, dy: 3, wheel: 0 });
                moved
            }) {
                return Err("its reports");
            }
            let Ok(Reply::Devices(list)) = c.handle(Authority::Manage, Request::ListDevices, sys::clock()) else {
                return Err("devices");
            };
            if list.len() != 1 {
                return Err("devices");
            }
            println!("bluetooth-reconnect-check: back by itself, reports flowing");
        }
        _ => return Err("no %phase"),
    }
    Ok(())
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("bluetooth-reconnect-check bootstrap");
    let _ = sys::close(boot);
    match check(&b) {
        Ok(()) => {
            println!("bluetooth-reconnect-check: PASS");
            0
        }
        Err(step) => {
            println!("bluetooth-reconnect-check: FAIL at {step}");
            1
        }
    }
}
