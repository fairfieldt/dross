//! Actual init/Channel bootstrap boundary, with RAM/Channels only. The child
//! init receives a fake System Channel, so it cannot stop even the CPU guest.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "../../../src/platform.rs"]
mod platform;
use alloc::{format, string::String, vec, vec::Vec};
use dross_rt::{
    Error, Handle,
    abi::{self, rights, vm},
    bootstrap::{self, Bootstrap, Builder},
    sys,
};
dross_rt::main!(main);
const COLLECTION: &str = "hardware/apple-platform";
const COLLECTION_RIGHTS: u32 = rights::READ | rights::WAIT | rights::TRANSFER;
fn info(handle: Handle) -> [u64; 6] {
    let mut info = [0; 6];
    sys::raw(
        abi::sys::OBJECT_INFO,
        [handle.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
    )
    .unwrap();
    info
}
fn restrict(handle: Handle, rights: u32) -> Handle {
    let limited = sys::dup(handle, rights).unwrap();
    sys::close(handle).unwrap();
    limited
}
fn memory(bytes: &[u8], rights: u32) -> Handle {
    assert!(bytes.len() <= 4096);
    let memory = sys::mem_create(4096, 0).unwrap();
    sys::raw(
        abi::sys::MEM_WRITE,
        [
            memory.0 as u64,
            0,
            bytes.as_ptr() as u64,
            bytes.len() as u64,
            0,
            0,
        ],
    )
    .unwrap();
    restrict(memory, rights)
}
fn read_byte(memory: Handle) -> u8 {
    let mut byte = 0;
    sys::raw(
        abi::sys::MEM_READ,
        [memory.0 as u64, 0, &mut byte as *mut u8 as u64, 1, 0, 0],
    )
    .unwrap();
    byte
}
fn closed(channel: Handle) {
    let mut bytes = [0; 32];
    assert_eq!(
        sys::channel_read(channel, &mut bytes, &mut [], sys::after_ms(1000)),
        Err(Error::PeerClosed)
    );
    sys::close(channel).unwrap();
}
fn collection(body: &str, handles: &[Handle]) -> Handle {
    let (producer, consumer) = sys::channel_create().unwrap();
    sys::channel_write(producer, body.as_bytes(), handles).unwrap();
    sys::close(producer).unwrap();
    let consumer = restrict(consumer, COLLECTION_RIGHTS);
    assert_eq!(info(consumer)[1], COLLECTION_RIGHTS as u64);
    assert_eq!(sys::dup(consumer, rights::ALL), Err(Error::AccessDenied));
    consumer
}
fn clear(parent: &mut Bootstrap) {
    for (_, handle) in parent.handles.drain(..) {
        sys::close(handle).unwrap();
    }
}
fn direct_boundaries() {
    let (witness, child) = sys::channel_create().unwrap();
    sys::channel_write(witness, b"single-use", &[]).unwrap();
    let child = restrict(child, COLLECTION_RIGHTS);
    let capsule = collection("apple-platform-version 1\n@hardware/once\n", &[child]);
    let mut parent = Bootstrap {
        handles: vec![(COLLECTION.into(), capsule)],
        values: Vec::new(),
    };
    platform::expand(&mut parent).unwrap();
    let once = parent.handle("hardware/once").unwrap();
    assert_eq!(info(once)[1], COLLECTION_RIGHTS as u64);
    assert_eq!(sys::dup(once, rights::ALL), Err(Error::AccessDenied));
    assert_eq!(
        sys::channel_write(once, b"denied", &[]),
        Err(Error::AccessDenied)
    );
    let mut bytes = [0; 16];
    assert_eq!(
        sys::channel_read(once, &mut bytes, &mut [], sys::after_ms(500)),
        Ok((10, 0))
    );
    assert_eq!(&bytes[..10], b"single-use");
    clear(&mut parent);
    closed(witness);
    sys::log(
        "platform CPU: actual READ|WAIT|TRANSFER collection and no-DUP child expand without rights widening PASS",
    );
    for (body, count) in [
        ("apple-platform-version 2\n@resource/bad\n", 1),
        (
            "apple-platform-version 1\n@resource/bad\n@resource/bad\n",
            2,
        ),
        ("apple-platform-version 1\n@hardware/apple-platform\n", 1),
        (
            "apple-platform-version 1\nouter-value overwritten\n@resource/bad\n",
            1,
        ),
        ("apple-platform-version 1\n@resource/kept\n", 1),
        ("apple-platform-version 1\n@resource/bad\n", 2),
    ] {
        let mut handles = Vec::new();
        let mut witnesses = Vec::new();
        for _ in 0..count {
            let (a, b) = sys::channel_create().unwrap();
            witnesses.push(a);
            handles.push(b);
        }
        let kept = memory(
            b"kept",
            rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE,
        );
        let kept_rights = info(kept)[1];
        let mut parent = Bootstrap {
            handles: vec![
                ("resource/kept".into(), kept),
                (COLLECTION.into(), collection(body, &handles)),
            ],
            values: vec![("outer-value".into(), "original".into())],
        };
        assert!(platform::expand(&mut parent).is_err());
        // The caller remains alive: the rejected Message itself must close
        // every attachment, without process exit being the cleanup mechanism.
        assert_eq!(parent.handles.len(), 1);
        assert_eq!(parent.handle("resource/kept"), Some(kept));
        assert_eq!(info(kept)[1], kept_rights);
        assert_eq!(parent.value("outer-value"), Some("original"));
        for witness in witnesses {
            closed(witness);
        }
        clear(&mut parent);
    }
    sys::log(
        "platform CPU: malformed/duplicate/version/recursive/collision messages close all attachments before caller exit; no partial publication PASS",
    );
    let (sender, receiver) = sys::channel_create().unwrap();
    let mut witnesses = Vec::new();
    let mut children = Vec::new();
    for _ in 0..65 {
        let (a, b) = sys::channel_create().unwrap();
        witnesses.push(a);
        children.push(b);
    }
    assert_eq!(
        sys::channel_write(sender, b"over-limit", &children),
        Err(Error::InvalidArgs)
    );
    for child in children {
        assert_eq!(info(child)[0], 2);
        sys::close(child).unwrap();
    }
    for witness in witnesses {
        closed(witness);
    }
    sys::close(sender).unwrap();
    sys::close(receiver).unwrap();
    sys::log(
        "platform CPU: actual native per-message65-handle transfer rejected without consuming caller handles PASS",
    );
    // A collection with more grants than one message carries: the description and 64 grants, then the rest in a
    // continuation message with no bytes (kernel devices.rs `collection`). And one that promises more than arrive.
    for (promised, sent) in [(100usize, 100usize), (100, 64)] {
        let mut body = alloc::format!("qcom-platform-version 1\nplatform-handles {promised}\n");
        let mut witnesses = Vec::new();
        let mut children = Vec::new();
        for i in 0..promised {
            body.push_str(&format!("@resource/many-{i}\n"));
            let (a, b) = sys::channel_create().unwrap();
            witnesses.push(a);
            children.push(b);
        }
        let (producer, consumer) = sys::channel_create().unwrap();
        sys::channel_write(producer, body.as_bytes(), &children[..64]).unwrap();
        if sent > 64 {
            sys::channel_write(producer, &[], &children[64..sent]).unwrap();
        }
        sys::close(producer).unwrap();
        for &unsent in &children[sent..] {
            sys::close(unsent).unwrap();
        }
        let consumer = restrict(consumer, COLLECTION_RIGHTS);
        let mut parent = Bootstrap { handles: vec![("hardware/qcom-platform".into(), consumer)], values: Vec::new() };
        if promised == sent {
            platform::expand(&mut parent).unwrap();
            assert_eq!(parent.handles.len(), promised);
            for i in 0..promised {
                assert_eq!(info(parent.handle(&format!("resource/many-{i}")).unwrap())[0], 2);
            }
        } else {
            assert!(platform::expand(&mut parent).is_err());
            assert!(parent.handles.is_empty());
        }
        clear(&mut parent);
        for witness in witnesses {
            closed(witness);
        }
    }
    sys::log(
        "platform CPU: a 100-grant collection over two messages expands whole; one short of its count is refused with every attachment closed PASS",
    );
}
fn grant_rights(index: usize) -> u32 {
    let base = rights::TRANSFER | rights::DUPLICATE;
    match index {
        0 => base | rights::WRITE,
        1 => base | rights::READ | rights::WAIT,
        n if n % 3 == 0 => base | rights::READ,
        n if n % 3 == 1 => base | rights::READ | rights::MAP,
        _ => base | rights::READ | rights::WRITE | rights::MAP,
    }
}
fn witness(b: Bootstrap) -> i32 {
    assert_eq!(b.handles.len(), 33);
    assert_eq!(b.value("marker"), Some("inner"));
    assert_eq!(b.value("outer"), Some("47"));
    for i in 0..32 {
        let handle = b.handle(&format!("g{i:02}")).unwrap();
        let actual = info(handle);
        assert_eq!(actual[1], grant_rights(i) as u64);
        if i < 2 {
            assert_eq!(actual[0], 2);
            if i == 1 {
                let mut bytes = [0; 16];
                assert_eq!(
                    sys::channel_read(handle, &mut bytes, &mut [], sys::after_ms(500)),
                    Ok((7, 0))
                );
                assert_eq!(&bytes[..7], b"canary1");
                assert_eq!(
                    sys::channel_write(handle, b"bad", &[]),
                    Err(Error::AccessDenied)
                );
            }
        } else {
            assert_eq!((actual[0], actual[2]), (1, 4096));
            assert_eq!(read_byte(handle), i as u8);
            let can_map = grant_rights(i) & rights::MAP != 0;
            let writable = grant_rights(i) & rights::WRITE != 0;
            let mapped = sys::vm_map(handle, 0, 4096, 0, vm::READ | vm::WRITE);
            if writable {
                let at = mapped.unwrap();
                unsafe { core::ptr::write_volatile(at as *mut u8, 0x80 | i as u8) };
                sys::vm_unmap(at, 4096).unwrap();
            } else {
                assert_eq!(mapped, Err(Error::AccessDenied));
            }
            if !can_map {
                assert_eq!(
                    sys::vm_map(handle, 0, 4096, 0, vm::READ),
                    Err(Error::AccessDenied)
                );
            } else if !writable {
                let at = sys::vm_map(handle, 0, 4096, 0, vm::READ).unwrap();
                sys::vm_unmap(at, 4096).unwrap();
            }
        }
    }
    let last = b.handle("last-module").unwrap();
    assert_eq!(read_byte(last), 44);
    sys::channel_write(b.handle("g00").unwrap(), b"witness-ok", &[]).unwrap();
    0
}
fn spawn_init(
    image: Handle,
    name: &str,
    handles: Vec<(&str, Handle)>,
    values: &[(&str, &str)],
) -> Handle {
    let mut builder = Builder::default();
    for (n, h) in handles {
        builder = builder.handle(n, h);
    }
    for (k, v) in values {
        builder = builder.value(k, v);
    }
    bootstrap::spawn(image, name, builder, u64::MAX).unwrap()
}
fn child_positive(init: Handle, self_image: Handle) {
    let (report, child_report) = sys::channel_create().unwrap();
    let (read_witness, child_read) = sys::channel_create().unwrap();
    sys::channel_write(read_witness, b"canary1", &[]).unwrap();
    let mut inner = String::from("apple-platform-version 1\ncapsule-marker inner\n");
    let mut grants = Vec::new();
    for i in 0..32 {
        inner.push_str(&format!("@resource/g{i:02}\n"));
        grants.push(if i == 0 {
            restrict(child_report, grant_rights(i))
        } else if i == 1 {
            restrict(child_read, grant_rights(i))
        } else {
            memory(&[i as u8], grant_rights(i))
        });
    }
    let capsule = collection(&inner, &grants);
    let mut conf = String::from(
        "native-check platform-witness 0 %role=witness %marker=$capsule-marker %outer=$outer-marker",
    );
    for i in 0..32 {
        conf.push_str(&format!(" @resource/g{i:02}=g{i:02}"));
    }
    conf.push_str(" @module/m44=last-module\n");
    let conf = memory(
        conf.as_bytes(),
        rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE,
    );
    let (fake_system, system_witness) = sys::channel_create().unwrap();
    let mut outer = Builder::default()
        .handle(COLLECTION, capsule)
        .handle("resource/system", fake_system)
        .handle("module/init.conf", conf)
        .handle(
            "module/platform-witness",
            sys::dup(self_image, rights::ALL).unwrap(),
        )
        .value("hypervisor", "1")
        .value("outer-marker", "47");
    for i in 0..45 {
        outer = outer.handle(
            &format!("module/m{i:02}"),
            memory(
                &[i as u8],
                rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE,
            ),
        );
    }
    //49 outer and32 inner handles; after removing collection, init owns80.
    let process = bootstrap::spawn(init, "platform-init-good", outer, u64::MAX).unwrap();
    let mut bytes = [0; 32];
    assert_eq!(
        sys::channel_read(report, &mut bytes, &mut [], sys::after_ms(2000)),
        Ok((10, 0))
    );
    assert_eq!(&bytes[..10], b"witness-ok");
    assert_eq!(sys::process_wait(process, sys::after_ms(2000)), Ok(0));
    sys::close(process).unwrap();
    closed(report);
    closed(read_witness);
    closed(system_witness);
    sys::log(
        "platform CPU: actual new init49outer+32inner=80local, all32 forwarded rights/types/data and last outer module verified PASS",
    );
}
fn child_errors(init: Handle) {
    for case in 0..5 {
        let mut witnesses = Vec::new();
        let (a, b) = sys::channel_create().unwrap();
        witnesses.push(a);
        let (body, grants) = match case {
            0 => {
                let (a, c) = sys::channel_create().unwrap();
                witnesses.push(a);
                (
                    "apple-platform-version 1\n@resource/a\n@resource/a\n",
                    vec![b, c],
                )
            }
            1 => ("apple-platform-version 2\n@resource/a\n", vec![b]),
            2 => {
                let nested = collection("apple-platform-version 1\n@resource/nested\n", &[b]);
                (
                    "apple-platform-version 1\n@hardware/apple-platform\n",
                    vec![nested],
                )
            }
            3 => ("apple-platform-version 1\n@resource/system\n", vec![b]),
            _ => ("apple-platform-version 1\n@resource/a\n", vec![b]),
        };
        let cap = collection(body, &grants);
        let (fake_system, system_witness) = sys::channel_create().unwrap();
        let mut handles = vec![(COLLECTION, cap), ("resource/system", fake_system)];
        if case == 4 {
            let (a, b) = sys::channel_create().unwrap();
            witnesses.push(a);
            handles.push((
                COLLECTION,
                collection("apple-platform-version 1\n@resource/b\n", &[b]),
            ));
        }
        let process = spawn_init(
            init,
            &format!("platform-init-bad-{case}"),
            handles,
            &[("hypervisor", "1")],
        );
        assert_eq!(sys::process_wait(process, sys::after_ms(1000)), Ok(-1));
        sys::close(process).unwrap();
        for witness in witnesses {
            closed(witness);
        }
        closed(system_witness);
    }
    sys::log(
        "platform CPU: actual init duplicate/version/recursion/parent collision/duplicate collection rejection closes attachments including queued descendants PASS",
    );
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    if b.value("role") == Some("witness") {
        return witness(b);
    }
    direct_boundaries();
    let init = b.handle("module/init-under-test").unwrap();
    let self_image = b.handle("module/self").unwrap();
    child_positive(init, self_image);
    child_errors(init);
    sys::log(
        "platform CPU: PASS; bounded ordinary RAM/channels only, no hardware/DMA or physical owner drain claim",
    );
    0
}
