//! A system volume for VMs: the audio service's control endpoint (`audiod::stream`, VOLUME_GET and VOLUME_SET), with
//! no audio behind it. Bootstrap: `control`, the endpoint whose other end a desktop gives its launcher as `volume`.
#![no_std]
#![no_main]
extern crate alloc;
use audiod::stream::{Endpoint, MESSAGE_BYTES, Request, VOLUME_SET, Volume, reply};
use dross_rt::{FOREVER, Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("volume fake bootstrap");
    let _ = sys::close(boot);
    let Some(control) = b.handle("control") else {
        println!("tray-volume-fake: no control endpoint");
        return 1;
    };
    let mut volume = Volume::DEFAULT;
    println!("tray-volume-fake: serving");
    let mut bytes = [0u8; 64];
    loop {
        let Ok((n, handles)) = sys::channel_read(control, &mut bytes, &mut [], FOREVER) else { return 0 };
        let id = if n >= 16 { u64::from_le_bytes(bytes[8..16].try_into().unwrap()) } else { 0 };
        let status = match Request::check(&bytes[..n], handles, Endpoint::Control, sys::clock()) {
            Ok(request) => {
                if request.op == VOLUME_SET {
                    volume = Volume { level: request.value as u8, muted: request.flag == 1 };
                    println!("tray-volume-fake: level {}{}", volume.level, if volume.muted { ", muted" } else { "" });
                }
                0
            }
            Err(error) => error as i32,
        };
        let answer: [u8; MESSAGE_BYTES] = reply(id, status, 0, volume);
        let _ = sys::channel_write(control, &answer, &[]);
    }
}
