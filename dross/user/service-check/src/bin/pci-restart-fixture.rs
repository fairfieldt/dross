//! Synthetic pcid and PCI clients for the restart harness. Never accesses hardware grants.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::vec::Vec;
use dross_rt::{Error, FOREVER, Handle, bootstrap::Bootstrap, pci::{self, ReleaseAll, Request, op},
    println, service::Service, sys};

dross_rt::main!(main);

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("PCI fixture bootstrap");
    if b.handle("resource/ecam").is_some() {
        broker(&b);
    }
    let mode = b.value("mode").expect("fixture mode");
    let mut service = Service::from(&b);
    let pci = b.handle("pci").expect("PCI endpoint");
    if service.start() == 2 {
        if mode == "handoff" {
            let state = service.handoff().expect("handoff");
            assert_eq!(state.bytes, b"still owned");
            assert_eq!(state.handles.len(), 1);
            assert_eq!(sys::notify_wait(state.handles[0], 0), Ok(1));
            sys::close(state.handles[0]).unwrap();
        } else if mode == "released" {
            let mut reply = [0; 16];
            // The synthetic old run left both a valid release tag and an oversized reply.
            assert_eq!(sys::channel_read(pci, &mut reply, &mut [], 0), Err(Error::TimedOut));
        } else {
            panic!("unsafe second run of {mode}");
        }
    }
    sys::channel_write(pci, mode.as_bytes(), &[]).unwrap();
    println!("PCI fixture: {mode} run {}", service.start());
    while !service.stop_requested() {
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(10));
    }
    if mode == "handoff" {
        let state = sys::notify_create().unwrap();
        sys::notify_signal(state, 1).unwrap();
        service.stopped(b"still owned", &[state]).unwrap();
    }
    0
}

fn broker(b: &Bootstrap) -> ! {
    let clients: Vec<_> = b.handles.iter().filter_map(|(name, h)| name.starts_with("client/").then_some(*h)).collect();
    let ready = sys::notify_create().unwrap();
    let mut modes = alloc::vec![[0; 12]; clients.len()];
    for (i, &ch) in clients.iter().enumerate() {
        sys::channel_bind(ch, ready, 1 << i).unwrap();
    }
    loop {
        let bits = sys::notify_wait(ready, FOREVER).unwrap();
        for (i, &ch) in clients.iter().enumerate().filter(|(i, _)| bits & (1 << i) != 0) {
            let mut bytes = [0; pci::REQUEST_LEN];
            let mut handles = [Handle(0); 2];
            while let Ok((n, nh)) = sys::channel_read(ch, &mut bytes, &mut handles, 0) {
                if nh == 0 {
                    modes[i].fill(0);
                    modes[i][..n].copy_from_slice(&bytes[..n]);
                    continue;
                }
                let request = Request::decode(&bytes[..n]).unwrap();
                assert_eq!(request.op, op::RELEASE_FOR_RESTART);
                assert_eq!(nh, 2);
                sys::process_wait(handles[0], 0).expect("release before process exit");
                sys::close(handles[0]).unwrap();
                let mode = core::str::from_utf8(&modes[i]).unwrap().trim_end_matches('\0');
                let stale = pci::reply(Ok(ReleaseAll::Released(2).value()), &[]);
                let result = match mode {
                    "released" => {
                        sys::channel_write(ch, &stale, &[]).unwrap();
                        sys::channel_write(ch, &[0; 512], &[]).unwrap();
                        Ok(ReleaseAll::Released(2))
                    }
                    "quarantined" => Ok(ReleaseAll::Quarantined(1)),
                    "refused" => Err(Error::Busy),
                    "stale" => {
                        sys::channel_write(ch, &stale, &[]).unwrap();
                        // Keep the reply endpoint open to force an actual timeout.
                        continue;
                    }
                    "absent" => {
                        // An accepted request followed by peer death.
                        sys::close(handles[1]).unwrap();
                        continue;
                    }
                    _ => panic!("unexpected release of {mode}"),
                };
                sys::channel_write(handles[1], &pci::reply(result.map(ReleaseAll::value), &[]), &[]).unwrap();
                sys::close(handles[1]).unwrap();
            }
        }
    }
}
