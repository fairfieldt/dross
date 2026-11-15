//! Checks the paired-device store across a reboot (test-virtio.py `bonds`). Bootstrap: `store`, a broker view with
//! the rule `bluetooth:files` (the Bluetooth owner's), and `user`, one with `files:files` (the user's files). `%phase=save` stores two bonds and reads them back; `%phase=load`
//! (the next boot) reads them and checks every field. Both check that the `files` service of the same fsd cannot
//! reach the store. Prints `bluetooth-store-check: PASS` or `FAIL at STEP`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use bt_host::{Address, AddressKind, smp::Bond};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::{directory, filesystem::{Directory, open_flags}, schema::PROTOCOL_FILES},
    sys,
};
use oscar_bluetooth_control::{Device, DeviceId, Name, Transport, flag, store};
dross_rt::main!(main);

fn sample() -> Vec<(Device, Bond)> {
    let device = |last: u8, name: &str, flags: u8| Device {
        id: DeviceId { transport: Transport::Le, address_type: 1, address: [last, 0x22, 0x33, 0x44, 0x55, 0xC6] },
        flags,
        rssi: None,
        appearance: 0x03C2,
        class: 0,
        name: Name::new(name),
    };
    alloc::vec![
        (
            device(1, "Mouse", flag::CONNECTABLE | flag::INPUT | flag::PAIRED),
            Bond {
                ltk: [0x5A; 16],
                ediv: 0x1234,
                rand: [1, 2, 3, 4, 5, 6, 7, 8],
                key_size: 16,
                authenticated: false,
                irk: Some([0x99; 16]),
                identity: Some((AddressKind::Public, Address([6, 5, 4, 3, 2, 1]))),
            },
        ),
        (
            device(2, "Keyboard", flag::CONNECTABLE | flag::INPUT | flag::PAIRED),
            Bond { ltk: [0xC3; 16], ediv: 7, rand: [9; 8], key_size: 7, authenticated: true, irk: None, identity: None },
        ),
    ]
}

fn same(a: &[(Device, Bond)], b: &[(Device, Bond)]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|((d, k), (e, l))| {
            (d.id, d.flags, d.appearance, d.name.as_str()) == (e.id, e.flags, e.appearance, e.name.as_str())
                && (k.ltk, k.ediv, k.rand, k.key_size, k.authenticated, k.irk, k.identity)
                    == (l.ltk, l.ediv, l.rand, l.key_size, l.authenticated, l.irk, l.identity)
        })
}

fn run(b: &Bootstrap) -> Result<(), &'static str> {
    let view = b.handle("store").ok_or("no store view")?;
    // SAFETY: the bootstrap's handle, used only by this store.
    let mut bonds = store::Files::new(Some(unsafe { OwnedHandle::from_raw(view) }), false);
    match b.value("phase") {
        Some("save") => {
            if !bonds.load().map_err(|_| "first load")?.is_empty() {
                return Err("a new disk already has bonds");
            }
            bonds.save(&sample()).map_err(|_| "save")?;
            if !same(&bonds.load().map_err(|_| "load")?, &sample()) {
                return Err("read back differs");
            }
            println!("bluetooth-store-check: saved 2 bonds");
        }
        Some("load") => {
            if !same(&bonds.load().map_err(|_| "load after reboot")?, &sample()) {
                return Err("bonds after reboot differ");
            }
            println!("bluetooth-store-check: 2 bonds after the reboot");
        }
        _ => return Err("no %phase"),
    }
    // The user's files, from the same fsd, must not reach the store.
    // SAFETY: the bootstrap's handle, used only here.
    let mut broker = directory::Client::new(unsafe { OwnedHandle::from_raw(b.handle("user").ok_or("no user view")?) });
    let deadline = Deadline::from_now(Duration::from_secs(10));
    let files = broker.connect("files", PROTOCOL_FILES, directory::ENDPOINT_RIGHTS, deadline).map_err(|_| "files")?;
    let mut files = Directory::new(files.endpoint).map_err(|_| "files directory")?;
    if files.open("bluetooth/bonds", open_flags::READ, deadline).is_ok() || files.open("bluetooth", open_flags::READ, deadline).is_ok() {
        return Err("the files service reaches the Bluetooth store");
    }
    println!("bluetooth-store-check: hidden from files");
    Ok(())
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("bluetooth-store-check bootstrap");
    let _ = sys::close(boot);
    match run(&b) {
        Ok(()) => {
            println!("bluetooth-store-check: PASS");
            0
        }
        Err(step) => {
            println!("bluetooth-store-check: FAIL at {step}");
            1
        }
    }
}
