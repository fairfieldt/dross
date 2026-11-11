//! CPU-only RAM asset lifecycle acceptance. The positive path uses actual
//! serviced/fsd and two separate restricted reader processes. Negative fsd
//! images inject exit1 or retain a block alias to force a real worker-join
//! timeout; they never stand in for successful filesystem acceptance.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec, vec::Vec};
use dross_abi::{rights, vm};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    launch,
    owned::{BorrowedHandle, Channel, MemoryObject, Message, OwnedHandle, Process},
    println,
    protocol::{
        bootstrap::Builder as Seed,
        directory,
        filesystem::{Directory, FileError, open_flags},
        schema,
    },
    sys,
};
use sha2::{Digest, Sha256};
dross_rt::main!(main);

const PAK: &[u8] = b"PACK\x0c\0\0\0\0\0\0\0readonly native RAM asset fixture\n";
fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(10))
}
fn take(b: &mut Bootstrap, name: &str) -> OwnedHandle {
    let index = b
        .handles
        .iter()
        .position(|(n, _)| n == name)
        .expect("fixture handle");
    let (_, raw) = b.handles.remove(index);
    unsafe { OwnedHandle::from_raw(raw) }
}
fn raw(h: &OwnedHandle) -> Handle {
    h.as_handle().as_raw()
}
fn duplicate(h: Handle, rights: u32) -> OwnedHandle {
    unsafe { OwnedHandle::from_raw(sys::dup(h, rights).expect("fixture duplicate")) }
}
fn spawn(
    image: Handle,
    name: &str,
    caps: Vec<(&str, OwnedHandle)>,
    values: &[(&str, &str)],
) -> Process {
    let mut text = String::new();
    for (name, _) in &caps {
        text.push_str(&format!("@{name}\n"));
    }
    for (name, value) in values {
        text.push_str(&format!("{name} {value}\n"));
    }
    let mut message = Message::try_from_bytes(text.as_bytes()).unwrap();
    for (_, handle) in caps {
        message.try_push_handle(handle).ok().unwrap();
    }
    let image = unsafe { BorrowedHandle::<MemoryObject>::from_raw(image) };
    launch::spawn(image, name, message, Default::default())
        .ok()
        .unwrap()
}
fn receive(channel: &Channel, expected: &[u8]) {
    let message = channel.receive(soon()).unwrap();
    assert_eq!(message.bytes(), expected);
    assert_eq!(message.handle_count(), 0);
}
fn send(channel: &Channel, bytes: &[u8]) {
    channel
        .try_send(Message::try_from_bytes(bytes).unwrap())
        .ok()
        .unwrap();
}
fn typed(channel: OwnedHandle) -> Channel {
    let mut info = [0; 6];
    sys::raw(
        dross_abi::sys::OBJECT_INFO,
        [raw(&channel).0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
    )
    .unwrap();
    assert_eq!(info[0], 2);
    unsafe { Channel::from_raw(channel.into_raw()) }
}
fn reader(mut b: Bootstrap) -> i32 {
    assert_eq!(
        b.handles.len(),
        2,
        "reader has only broker view/control, no image or device cap"
    );
    let services = take(&mut b, "services");
    let control = typed(take(&mut b, "control"));
    let mut broker = directory::Client::new(services);
    let connection = broker
        .connect(
            "assets",
            schema::PROTOCOL_FILES,
            directory::ENDPOINT_RIGHTS,
            soon(),
        )
        .unwrap();
    let mut assets = Directory::new(connection.endpoint).unwrap();
    let mut file = assets
        .open("id1/pak0.pak", open_flags::READ, soon())
        .unwrap();
    send(&control, b"opened");
    receive(&control, b"go");
    assert_eq!(file.read_to_end(65536, soon()).unwrap(), PAK);
    assert_eq!(file.write(0, b"x", soon()), Err(FileError::Denied));
    assert_eq!(file.truncate(0, soon()), Err(FileError::Denied));
    assert!(matches!(
        assets.open("id1/pak0.pak", open_flags::WRITE, soon()),
        Err(FileError::Denied)
    ));
    assert!(matches!(
        assets.open("new", open_flags::WRITE | open_flags::CREATE, soon()),
        Err(FileError::Denied)
    ));
    assert_eq!(
        assets.create_directory("new", soon()),
        Err(FileError::Denied)
    );
    assert_eq!(
        assets.remove("id1/pak0.pak", soon()),
        Err(FileError::Denied)
    );
    assert_eq!(
        assets.rename("id1/pak0.pak", "moved", soon()),
        Err(FileError::Denied)
    );
    for path in [
        "../pak0.pak",
        "/id1/pak0.pak",
        "id1/../../pak0.pak",
        "./id1/pak0.pak",
        "id1//pak0.pak",
    ] {
        assert!(matches!(
            assets.open(path, open_flags::READ, soon()),
            Err(FileError::Invalid)
        ));
    }
    let mut id1 = assets.open_directory("id1", true, soon()).unwrap();
    assert!(matches!(
        id1.open("../id1/pak0.pak", open_flags::READ, soon()),
        Err(FileError::Invalid)
    ));
    assert!(matches!(
        id1.open("new", open_flags::WRITE | open_flags::CREATE, soon()),
        Err(FileError::Denied)
    ));
    assert_eq!(file.read(0, PAK.len(), soon()).unwrap(), PAK);
    drop(id1);
    drop(file);
    drop(assets);
    drop(broker);
    println!("RAM assets fixture: restricted reader readonly/traversal PASS");
    send(&control, b"done");
    0
}

fn injected_fsd(mut b: Bootstrap) -> i32 {
    assert_eq!(b.handles.len(), 4);
    let block = take(&mut b, "block");
    let service = typed(take(&mut b, "service"));
    let admin = typed(take(&mut b, "services"));
    let ready = typed(take(&mut b, "ready"));
    let command = admin.receive(soon()).unwrap();
    assert_eq!(command.handle_count(), 0);
    let fail_exit = command.bytes() == b"exit1";
    assert!(fail_exit || command.bytes() == b"hold-block");
    if !fail_exit {
        let alias = duplicate(raw(&block), rights::ALL);
        let mut message = Message::try_from_bytes(b"held-block").unwrap();
        message.try_push_handle(alias).ok().unwrap();
        admin.try_send(message).ok().unwrap();
    }
    send(&ready, b"ready"); // failure-injection readiness, no filesystem result
    assert_eq!(
        service.receive(Deadline::FOREVER).unwrap_err(),
        dross_rt::Error::PeerClosed
    );
    println!(
        "RAM assets fixture: injected fsd exit{}",
        if fail_exit { 1 } else { 0 }
    );
    if fail_exit { 1 } else { 0 }
}

fn image_hash(image: Handle) -> [u8; 32] {
    let bytes = sys::mem_size(image).unwrap();
    let address = sys::vm_map(image, 0, bytes, 0, vm::READ).unwrap();
    let data = unsafe { core::slice::from_raw_parts(address as *const u8, bytes as usize) };
    let hash = Sha256::digest(data).into();
    sys::vm_unmap(address, bytes).unwrap();
    hash
}

fn supervisor(b: Bootstrap) -> i32 {
    let scenario = String::from(b.value("case").unwrap_or("positive"));
    let image = b.handle("module/quake-assets").unwrap();
    let coordinator = b.handle("module/ram-assets").unwrap();
    let fsd = b.handle("module/fsd").unwrap();
    let self_image = b.handle("module/ram-assets-fixture").unwrap();
    let before = image_hash(image);
    let (ready, report) = Channel::pair().unwrap();
    let (control, controlled) = Channel::pair().unwrap();
    let (admin, provider) = Channel::pair().unwrap();
    let mut provider = Some(provider);
    let mut broker = None;
    let mut views = Vec::new();
    if scenario == "positive" {
        let mut seed = Seed::new();
        seed.try_handle(
            "admin/assets",
            schema::PROTOCOL_DIRECTORY,
            provider.take().unwrap().into_untyped(),
        )
        .ok()
        .unwrap();
        let rule = directory::Rule {
            name: "assets".into(),
            protocol: schema::PROTOCOL_FILES,
            rights: directory::ENDPOINT_RIGHTS,
        };
        let rules = directory::encode_rules(&[rule]).unwrap();
        for name in ["reader-a", "reader-b"] {
            let (view, input) = Channel::pair().unwrap();
            seed.try_handle(
                &format!("view/{name}"),
                schema::PROTOCOL_DIRECTORY,
                input.into_untyped(),
            )
            .ok()
            .unwrap();
            seed.try_value(&format!("rules/{name}"), &rules).unwrap();
            views.push(view);
        }
        let memory = unsafe {
            BorrowedHandle::<MemoryObject>::from_raw(b.handle("module/serviced").unwrap())
        };
        broker = Some(
            launch::spawn(
                memory,
                "assets-fixture-broker",
                seed.build().ok().unwrap(),
                Default::default(),
            )
            .ok()
            .unwrap(),
        );
    } else {
        send(
            provider.as_ref().unwrap(),
            if scenario == "fsd-exit" {
                b"exit1"
            } else {
                b"hold-block"
            },
        );
    }
    let child = spawn(
        coordinator,
        "ram-assets",
        vec![
            (
                "image",
                duplicate(image, rights::READ | rights::MAP | rights::TRANSFER),
            ),
            (
                "fsd",
                duplicate(
                    if scenario == "positive" {
                        fsd
                    } else {
                        self_image
                    },
                    rights::READ | rights::TRANSFER,
                ),
            ),
            ("admin", admin.into_untyped()),
            ("ready", report.into_untyped()),
            ("control", controlled.into_untyped()),
        ],
        &[("boot-epoch", "123456")],
    );
    receive(&ready, b"ready");
    let mut held = None;
    if scenario == "join-timeout" {
        let mut message = provider.as_ref().unwrap().receive(soon()).unwrap();
        assert_eq!(message.bytes(), b"held-block");
        assert_eq!(message.handle_count(), 1);
        held = message.take_handle(0);
    }
    if scenario == "positive" {
        let mut children = Vec::new();
        let mut controls = Vec::new();
        for view in views {
            let (ours, theirs) = Channel::pair().unwrap();
            children.push(spawn(
                self_image,
                "asset-reader",
                vec![
                    ("services", view.into_untyped()),
                    ("control", theirs.into_untyped()),
                ],
                &[("role", "reader")],
            ));
            controls.push(ours);
        }
        for channel in &controls {
            receive(channel, b"opened");
        }
        for (index, (channel, process)) in controls.iter().zip(children.iter()).enumerate() {
            send(channel, b"go");
            receive(channel, b"done");
            assert_eq!(process.wait_until(soon()), Ok(0));
            println!("RAM assets fixture: reader{index} exited0; other connection independent");
        }
        drop(controls);
        drop(children);
        assert_eq!(
            child.wait_until(Deadline::IMMEDIATE),
            Err(dross_rt::Error::TimedOut)
        );
    }
    // Actual reader/game-server substitutes have exited and all their objects
    // closed before this private supervisor stop. Apps never receive control.
    send(&control, b"stop");
    if scenario != "positive" {
        assert_eq!(
            control
                .receive(Deadline::from_now(Duration::from_secs(7)))
                .unwrap_err(),
            dross_rt::Error::TimedOut
        );
        assert_eq!(
            child.wait_until(Deadline::IMMEDIATE),
            Err(dross_rt::Error::TimedOut)
        );
        assert_eq!(before, image_hash(image));
        println!("RAM assets fixture: {scenario} retained without stop ACK PASS");
        loop {
            core::hint::black_box((&child, &held, &provider));
            dross_rt::thread::sleep(Duration::from_secs(1));
        }
    }
    receive(&control, &0i64.to_le_bytes());
    assert_eq!(child.wait_until(soon()), Ok(0));
    assert_eq!(broker.unwrap().wait_until(soon()), Ok(0));
    assert_eq!(before, image_hash(image));
    println!(
        "RAM assets fixture: actual fsd/broker, two clients, read-only/write denial/traversal, immutable image and checked stop PASS"
    );
    0
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    sys::close(boot).unwrap();
    if b.value("role") == Some("reader") {
        reader(b)
    } else if b.handle("block").is_some() {
        injected_fsd(b)
    } else {
        supervisor(b)
    }
}
