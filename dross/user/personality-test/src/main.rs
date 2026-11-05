#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::abi::{Error, rights};
use dross_rt::{
    Handle,
    bootstrap::{self, Bootstrap, Builder},
    println, sys,
};
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    let image = b.handle("fixture").unwrap();
    let server = b.handle("server").unwrap();
    let (client, service) = sys::channel_create().unwrap();
    // Missing rights must fail before creating a child or moving bootstrap.
    let read_only = sys::dup(client, rights::READ).unwrap();
    assert_eq!(
        sys::spawn_linux_served(read_only, image, &["fixture"], &[], None, None),
        Err(Error::AccessDenied)
    );
    sys::close(read_only).unwrap();
    let daemon = bootstrap::spawn(
        server,
        "unixd",
        Builder::default()
            .handle("service", service)
            .value("hostname", "served"),
        u64::MAX,
    )
    .unwrap();
    let mut children = alloc::vec::Vec::new();
    for _ in 0..8 {
        children.push(
            sys::spawn_linux_served(client, image, &["fixture", "normal"], &[], None, None)
                .unwrap(),
        );
    }
    for child in children {
        assert_eq!(sys::process_wait(child, sys::after_ms(20_000)).unwrap(), 0);
        sys::close(child).unwrap();
    }
    sys::close(client).unwrap();
    assert_eq!(sys::process_wait(daemon, sys::after_ms(10_000)).unwrap(), 0);
    sys::close(daemon).unwrap();
    println!(
        "personality: concurrent calls, copy faults, native bypass, fork, exec and namespace passed"
    );
    for mode in 0..6 {
        let (client, service) = sys::channel_create().unwrap();
        let worker = if mode != 0 {
            Some(
                dross_rt::thread::spawn(u64::MAX, move || {
                    let mut bytes = [0; 80];
                    let mut handles = [Handle(0)];
                    let (_, nh) =
                        sys::channel_read(service, &mut bytes, &mut handles, sys::after_ms(5000))
                            .unwrap();
                    assert_eq!(nh, 1);
                    use dross_rt::abi::personality as wire;
                    match mode {
                        1 => sys::channel_write(handles[0], b"bad", &[]).unwrap(),
                        2 => sys::channel_write(
                            handles[0],
                            &wire::header(wire::READ, 0, 0, wire::MAX_COPY as u64 + 1),
                            &[],
                        )
                        .unwrap(),
                        3 => {
                            sys::channel_write(handles[0], &wire::header(wire::READ, 0, 0, 0), &[])
                                .unwrap();
                            let mut status = [0; 8];
                            sys::channel_read(
                                handles[0],
                                &mut status,
                                &mut [],
                                sys::after_ms(5000),
                            )
                            .unwrap();
                            sys::channel_write(
                                handles[0],
                                &wire::header(wire::LEGACY, 0, 0, 0),
                                &[],
                            )
                            .unwrap();
                        }
                        4 => {
                            let extra = sys::notify_create().unwrap();
                            sys::channel_write(
                                handles[0],
                                &wire::header(wire::COMPLETE, 0, 0, 0),
                                &[extra],
                            )
                            .unwrap();
                        }
                        _ => {
                            let pause = sys::notify_create().unwrap();
                            let _ = sys::notify_wait(pause, sys::after_ms(6000));
                            sys::close(pause).unwrap();
                            assert_eq!(
                                sys::channel_write(
                                    handles[0],
                                    &wire::header(wire::COMPLETE, 0, 0, 0),
                                    &[]
                                ),
                                Err(Error::PeerClosed)
                            );
                        }
                    }
                    sys::close(handles[0]).unwrap();
                    sys::close(service).unwrap();
                })
                .unwrap(),
            )
        } else {
            sys::close(service).unwrap();
            None
        };
        let child =
            sys::spawn_linux_served(client, image, &["fixture", "failure"], &[], None, None)
                .unwrap();
        assert_eq!(sys::process_wait(child, sys::after_ms(10_000)).unwrap(), 0);
        sys::close(child).unwrap();
        sys::close(client).unwrap();
        if let Some(worker) = worker {
            sys::thread_wait(worker, sys::after_ms(5000)).unwrap();
            sys::close(worker).unwrap();
        }
    }
    println!("personality: server death, malformed replies, forbidden fallback and timeout passed");
    copy_test(image);
    println!("personality: memory protocol and expired call capability passed");
    0
}

fn copy_test(image: Handle) {
    use dross_rt::abi::personality as wire;
    let (client, service) = sys::channel_create().unwrap();
    let worker = dross_rt::thread::spawn(u64::MAX, move || {
        let mut bytes = [0; wire::REQUEST_BYTES];
        let mut handles = [Handle(0)];
        let (n, nh) =
            sys::channel_read(service, &mut bytes, &mut handles, sys::after_ms(5000)).unwrap();
        let req = wire::Request::decode(&bytes[..n]).unwrap();
        assert_eq!(nh, 1);
        assert_eq!(req.number, 1000);
        let reply = handles[0];
        sys::channel_write(reply, &wire::header(wire::READ, 0, req.args[0], 8), &[]).unwrap();
        let mut output = [0; 16];
        let (n, _) = sys::channel_read(reply, &mut output, &mut [], sys::after_ms(5000)).unwrap();
        assert_eq!(n, 16);
        assert_eq!(
            u64::from_le_bytes(output[8..].try_into().unwrap()),
            0x12345678
        );
        let mut write = wire::header(wire::WRITE, 0, req.args[0], 8).to_vec();
        write.extend_from_slice(&0xabcdefu64.to_le_bytes());
        sys::channel_write(reply, &write, &[]).unwrap();
        sys::channel_read(reply, &mut output, &mut [], sys::after_ms(5000)).unwrap();
        assert_eq!(&output[..8], &[0; 8]);
        sys::channel_write(reply, &wire::header(wire::READ, 0, 1, 8), &[]).unwrap();
        let (n, _) = sys::channel_read(reply, &mut output, &mut [], sys::after_ms(5000)).unwrap();
        assert_eq!(n, 8);
        assert_eq!(i64::from_le_bytes(output[..8].try_into().unwrap()), -14);
        sys::channel_write(reply, &wire::header(wire::COMPLETE, 0, 0, 0), &[]).unwrap();
        let pause = sys::notify_create().unwrap();
        let _ = sys::notify_wait(pause, sys::after_ms(100));
        sys::close(pause).unwrap();
        assert_eq!(
            sys::channel_write(reply, &wire::header(wire::COMPLETE, 99, 0, 0), &[]),
            Err(Error::PeerClosed)
        );
        sys::close(reply).unwrap();
        sys::close(service).unwrap();
    })
    .unwrap();
    let child =
        sys::spawn_linux_served(client, image, &["fixture", "copy"], &[], None, None).unwrap();
    assert_eq!(sys::process_wait(child, sys::after_ms(10_000)).unwrap(), 0);
    sys::close(child).unwrap();
    sys::close(client).unwrap();
    sys::thread_wait(worker, sys::after_ms(5000)).unwrap();
    sys::close(worker).unwrap();
}
