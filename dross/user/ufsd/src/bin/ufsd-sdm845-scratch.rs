//! Fixed8MiB block service; existing4s transport/18s boot bounds unchanged.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "../scratch_native.rs"]
mod native;
use dross_rt::{bootstrap::Bootstrap, println, sys, Handle};
use ufsd::block::{Channel, Server, REQUEST_BYTES};
dross_rt::main!(main);
struct Timed {
    inner: ufsd::native::BlockChannel,
    channel: Handle,
    deadline: u64,
    bytes: alloc::vec::Vec<u8>,
    failed: bool,
}
impl Channel for Timed {
    fn receive(&mut self, out: &mut [u8; REQUEST_BYTES]) -> Option<usize> {
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        match sys::channel_read(self.channel, &mut self.bytes, &mut handles, self.deadline) {
            Ok((n, count)) => {
                for h in &handles[..count] {
                    let _ = sys::close(*h);
                }
                if count != 0 {
                    self.failed = true;
                    return None;
                }
                let copy = n.min(REQUEST_BYTES);
                out[..copy].copy_from_slice(&self.bytes[..copy]);
                Some(n)
            }
            Err(dross_abi::Error::PeerClosed) => None,
            Err(_) => {
                self.failed = true;
                None
            }
        }
    }
    fn send(&mut self, reply: &[u8], window: bool) -> bool {
        let ok = self.inner.send(reply, window);
        self.failed |= !ok;
        ok
    }
}
fn main(h: Handle) -> i32 {
    let boot = Bootstrap::read(h).expect("Scratch service bootstrap");
    let Some(channel) = boot.handle("block") else {
        return 1;
    };
    let Some(stopped_report) = boot.handle("stopped") else {
        return 1;
    };
    let mut disk = match native::open(&boot) {
        Ok(d) => d,
        Err(e) => {
            println!("scratch-service: refused {e:?}");
            return 1;
        }
    };
    let mut ch = Timed {
        inner: ufsd::native::BlockChannel::new(channel, disk.window().handle()),
        channel,
        deadline: disk.whole_deadline(),
        bytes: alloc::vec![0;dross_abi::MSG_BYTES],
        failed: false,
    };
    println!("scratch-service: fixed writable8MiB inactive odm_a view");
    Server::new().run(&mut *disk, &mut ch);
    println!("scratch-service: cached {:?}", disk.stats());
    if disk.uncertain() {
        native::retain()
    }
    let failed = ch.failed || disk.dirty();
    let stopped = disk.stop();
    println!(
        "scratch-service: channel_failed{} stop{stopped:?}",
        ch.failed
    );
    if stopped.is_err() {
        native::retain()
    }
    let status = if failed { -5i64 } else { 0 };
    if sys::channel_write(stopped_report, &status.to_le_bytes(), &[]).is_err() {
        return 1;
    }
    if failed {
        1
    } else {
        0
    }
}
