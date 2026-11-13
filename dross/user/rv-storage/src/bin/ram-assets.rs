//! Standalone readonly RAM-asset coordinator. Private control belongs only to
//! the supervisor, which must prove game/server exit and endpoint closure first.
//! ACK0 proves only fsd exit0 + block worker join, never global graphics drain.
#![no_std]
#![no_main]
extern crate alloc;

use dross_abi::rights;
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::{Channel, OwnedHandle},
    println, sys,
};
use rv_storage::assets::{Assets, Serve};

dross_rt::main!(main);

fn channel(handle: OwnedHandle, required: u32) -> Result<Channel, dross_rt::Error> {
    let mut words = [0; 6];
    sys::raw(
        dross_abi::sys::OBJECT_INFO,
        [
            handle.as_handle().as_raw().0 as u64,
            words.as_mut_ptr() as u64,
            0,
            0,
            0,
            0,
        ],
    )?;
    if words[0] != 2 || words[1] & u64::from(required) != u64::from(required) {
        return Err(dross_rt::Error::AccessDenied);
    }
    // SAFETY: actual Channel type/rights checked; one received slot owner.
    Ok(unsafe { Channel::from_raw(handle.into_raw()) })
}

fn main(boot: Handle) -> i32 {
    let mut b = Bootstrap::read(boot).expect("RAM assets bootstrap");
    sys::close(boot).expect("RAM assets bootstrap close");
    let mut slots: [Option<OwnedHandle>; 5] = core::array::from_fn(|_| None);
    let mut valid = b.handles.len() == 5;
    for (name, raw) in b.handles.drain(..) {
        // SAFETY: bootstrap transferred unique ownership; no type assertion.
        let handle = unsafe { OwnedHandle::from_raw(raw) };
        let index = match name.as_str() {
            "image" => 0,
            "fsd" => 1,
            "admin" => 2,
            "ready" => 3,
            "control" => 4,
            _ => {
                valid = false;
                continue;
            }
        };
        if slots[index].is_some() {
            valid = false;
        } else {
            slots[index] = Some(handle);
        }
    }
    if !valid || slots.iter().any(Option::is_none) {
        println!("RAM assets: exact image/fsd/admin/ready/control handles required");
        return 1;
    }
    let image = slots[0].take().unwrap();
    let fsd = slots[1].take().unwrap();
    let admin = slots[2].take().unwrap();
    let ready = match channel(slots[3].take().unwrap(), rights::WRITE) {
        Ok(channel) => channel,
        Err(_) => return 1,
    };
    let control = match channel(
        slots[4].take().unwrap(),
        rights::READ | rights::WRITE | rights::WAIT,
    ) {
        Ok(channel) => channel,
        Err(_) => return 1,
    };
    // `%serve=files`: the image is the user's files, read-only (an image with no disk); otherwise a program's assets.
    let serve = if b.value("serve") == Some("files") { Serve::Files } else { Serve::Assets };
    let mut assets = match Assets::serve(
        image.as_handle().as_raw(),
        fsd.as_handle().as_raw(),
        admin,
        b.value("boot-epoch").unwrap_or("0"),
        serve,
    ) {
        Ok(assets) => assets,
        Err(failure) => {
            println!("RAM assets: start failed {failure:?}; custody retained");
            loop {
                core::hint::black_box(&failure);
                dross_rt::thread::sleep(Duration::from_secs(1));
            }
        }
    };
    let startup = (|| {
        sys::channel_write(ready.as_handle().as_raw(), b"ready", &[])?;
        println!("RAM assets: read-only filesystem ready");
        let message = control.receive(Deadline::FOREVER)?;
        if message.bytes() != b"stop" || message.handle_count() != 0 {
            return Err(dross_rt::Error::InvalidArgs);
        }
        Ok(())
    })();
    if let Err(error) = startup {
        println!("RAM assets: private control failed {error:?}; custody retained");
    } else {
        match assets.stop() {
            Ok(()) => {
                if sys::channel_write(control.as_handle().as_raw(), &0i64.to_le_bytes(), &[])
                    .is_ok()
                {
                    println!("RAM assets: fsd exited0 and block worker joined; stopped");
                    return 0;
                }
                println!("RAM assets: stop reply failed; retaining coordinator");
            }
            Err(error) => println!("RAM assets: stop unproved {error:?}; custody retained"),
        }
    }
    loop {
        core::hint::black_box(&assets);
        dross_rt::thread::sleep(Duration::from_secs(1));
    }
}
