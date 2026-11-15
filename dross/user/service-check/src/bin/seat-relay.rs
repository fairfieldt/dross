//! seat-relay: a seat writer (SEAT in protocol/schema.def, dross_rt::seat) in front of another, run as an init
//! `service`, for VM tests of what the window server does when a seat writer restarts (DRIVER-RESTART.md §4,
//! aarch64/test-virtio.py seat-restart). It passes each record from `@upstream` on to `@seat` as its own: its writer
//! id and this run, after the reset every run sends first. A record the seat has no room for is dropped, as a
//! driver's is.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, seat, service::Service, sys};
dross_rt::main!(main);

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("seat-relay bootstrap");
    let run = Service::from(&b);
    let (Some(upstream), Some(channel)) = (b.handle("upstream"), b.handle("seat")) else {
        println!("seat-relay: needs @upstream and @seat");
        return 1;
    };
    let writer = seat::Seat::new(channel, "seat-relay", run.start());
    let (id, number) = writer.identity();
    println!("seat-relay: run {number} writes the seat as {id:08x}");
    let Ok(wake) = sys::notify_create() else { return 1 };
    let _ = sys::channel_bind(upstream, wake, 1);
    if let Some(stop) = run.stop_channel() {
        let _ = sys::channel_bind(stop, wake, 2);
    }
    let mut bytes = [0u8; 1024];
    let mut relayed = 0u64;
    loop {
        if run.stop_requested() {
            println!("seat-relay: run {number} stops after {relayed} records");
            return 0;
        }
        match sys::channel_read(upstream, &mut bytes, &mut [], 0) {
            Ok((n, 0)) if n >= seat::HEADER && bytes[..4] == seat::MAGIC => {
                seat::stamp(&mut bytes[..n], id, number);
                let _ = sys::channel_write(channel, &bytes[..n], &[]);
                relayed += 1;
            }
            Ok(_) => println!("seat-relay: upstream sent what isn't a seat record; dropped"),
            Err(Error::ShouldWait | Error::TimedOut) => {
                let _ = sys::notify_wait(wake, sys::after_ms(100));
            }
            Err(error) => {
                println!("seat-relay: upstream {error:?}");
                return 1;
            }
        }
    }
}
