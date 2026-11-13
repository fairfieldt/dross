// SPDX-License-Identifier: GPL-2.0-only
//! Exact load routine/Engine on newly allocated ordinary RAM, never MMIO.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use apple_audio_transport_ro::{
    inventory, native,
    read::{self, Fault, ReadIo, Register},
    snapshot,
};
use dross_rt::{
    Error, Handle,
    abi::vm,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned, println, sys,
};
dross_rt::main!(main);
struct Ram {
    pages: [u64; 20],
}
impl ReadIo for Ram {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn load(&mut self, r: Register) -> Result<u64, Fault> {
        unsafe { native::load(&self.pages, r) }
    }
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    sys::close(boot).unwrap();
    assert_eq!(b.handles.len(), 1);
    let snapshot = b.handle("snapshot").unwrap();
    let mut pages = [0; 20];
    let mut handles = Vec::new();
    let mut meta = String::from("chip 33042\nboard apple,j413\nversion 1\nnco-ref-hz 900000000\n");
    meta.push_str(&format!("profile {}\n", inventory::PROFILE));
    for (i, w) in inventory::WINDOWS.iter().enumerate() {
        let rw = sys::mem_create(4096, vm::READ | vm::WRITE).unwrap();
        let writable = sys::vm_map(rw, 0, 4096, 0, vm::READ | vm::WRITE).unwrap();
        // Only these newly allocated RAM arrays are written by the fixture.
        unsafe {
            if i == 0 {
                for p in &inventory::POWER[..12] {
                    ((writable + p.1 as u64) as *mut u32).write_volatile(255)
                }
            }
            if i == 1 {
                ((writable + 352) as *mut u32).write_volatile(0x76a02)
            }
            if (8..11).contains(&i) {
                (writable as *mut u32).write_volatile(1 << 31)
            }
            if i == 6 {
                ((writable + 12) as *mut u32).write_volatile(256)
            }
            if i == 2 {
                ((writable + 0x70) as *mut u64).write_volatile(0xfeed_beef_1234_5678)
            }
        }
        sys::vm_unmap(writable, 4096).unwrap();
        let ro = sys::dup(rw, inventory::RIGHTS).unwrap();
        sys::close(rw).unwrap();
        assert_eq!(
            sys::vm_map(ro, 0, 4096, 0, vm::READ | vm::WRITE),
            Err(Error::AccessDenied)
        );
        assert_eq!(sys::mem_physical(ro, w.base, 4096), Err(Error::WrongType));
        pages[i] = sys::vm_map(ro, 0, 4096, 0, vm::READ).unwrap();
        let (child, offset, extent) = sys::vm_memory(pages[i]).unwrap();
        assert_eq!((offset, extent), (0, 4096));
        assert_eq!(
            sys::vm_map(child, 0, 4096, 0, vm::READ | vm::WRITE),
            Err(Error::AccessDenied)
        );
        sys::close(child).unwrap();
        assert!(
            !native::device_info(native::info(ro).unwrap()),
            "production device adapter must reject RAM fixtures"
        );
        meta.push_str(&format!(
            "@{}\n{}-base {}\n{}-size 4096\n",
            w.name, w.name, w.base, w.name
        ));
        handles.push(ro);
    }
    let d = Bootstrap::parse(meta.as_bytes(), &handles);
    native::metadata(&d).unwrap();
    assert!(matches!(native::Owner::open(d), Err(Error::AccessDenied)));
    let wrong = meta.replace("pmgr-base 9587130368", "pmgr-base 0");
    assert_ne!(wrong, meta);
    assert!(native::metadata(&Bootstrap::parse(wrong.as_bytes(), &handles)).is_err());
    let (producer, consumer) = sys::channel_create().unwrap();
    sys::channel_write(producer, meta.as_bytes(), &handles).unwrap();
    sys::close(producer).unwrap();
    let routed = sys::dup(consumer, dross_rt::abi::rights::ALL).unwrap();
    sys::close(consumer).unwrap();
    let received = native::receive(routed).unwrap();
    native::metadata(&received).unwrap();
    assert_eq!(received.handles.len(), 20);
    for (_, handle) in &received.handles {
        assert_eq!(native::info(*handle).unwrap()[1], inventory::RIGHTS as u64);
    }
    sys::close(routed).unwrap();
    let (producer, consumer) = sys::channel_create().unwrap();
    sys::channel_write(producer, b"@missing\n", &[]).unwrap();
    sys::close(producer).unwrap();
    assert!(matches!(native::receive(consumer), Err(Error::InvalidArgs)));
    sys::close(consumer).unwrap();
    println!(
        "AUDIO TRANSPORT CPU: ALL envelope routing, exact inner RO rights and strict bounded receive PASS"
    );
    let mut ram = Ram { pages };
    assert_eq!(
        unsafe { native::load(&pages, Register::word(11, 0x700)) },
        Err(Fault::Bounds)
    );
    assert_eq!(
        unsafe { native::load(&pages, Register::word(20, 0)) },
        Err(Fault::Bounds)
    );
    let c = read::capture(&mut ram, 7, true);
    assert_eq!(c.fault, None);
    assert_eq!(c.samples.len(), 1009);
    assert!(c.groups.iter().all(|g| g.status == 1));
    assert!(c.samples.iter().any(|s| s.register.page == 2
        && s.register.offset == 0x70
        && s.raw == 0xfeed_beef_1234_5678));
    println!(
        "AUDIO TRANSPORT CPU: exact native RO loads/guards samples={} elapsed_ns={} RAM capability and derived-write denials PASS",
        c.samples.len(),
        c.finished - c.started
    );
    let frame = snapshot::encode(&c).unwrap();
    assert_eq!(snapshot::inspect(&frame), Some((1009, true, 0)));
    let endpoint = unsafe { owned::BorrowedHandle::<owned::Untyped>::from_raw(snapshot) };
    let ready = owned::receive(endpoint, Deadline::from_now(Duration::from_secs(5))).unwrap();
    assert_eq!(ready.handle_count(), 0);
    assert_eq!(ready.bytes(), snapshot::READY);
    sys::channel_write(snapshot, &frame, &[]).unwrap();
    let ack = owned::receive(endpoint, Deadline::from_now(Duration::from_secs(5))).unwrap();
    assert_eq!(ack.handle_count(), 0);
    assert_eq!(ack.bytes(), snapshot::ack(&frame).unwrap());
    println!(
        "AUDIO TRANSPORT CPU: actual hosted RAM exporter file/readback/ACK PASS; no hardware grant or MMIO"
    );
    0
}
