//! Private acceptance: hold until reset, never powers a device or releases it.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::{
    framebuffer_io::{HOLD, RELEASE, Request, VERSION},
    rights,
};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, framebuffer_io::Hold, println, sys};
dross_rt::main!(main);
fn call(system: Handle, request: &Request) -> Result<u64, Error> {
    let deadline = sys::after_ms(2000);
    loop {
        match sys::system_framebuffer_io(system, request) {
            Err(Error::Busy) if sys::clock() < deadline => sys::yield_now(),
            result => return result,
        }
    }
}
fn check(b: &Bootstrap) -> Result<(), Error> {
    let system = b.handle("system").ok_or(Error::InvalidArgs)?;
    let hold = Request {
        version: VERSION,
        operation: HOLD,
        ..Request::default()
    };
    if b.value("mode") == Some("other-owner") {
        if sys::system_framebuffer_io(system, &hold) != Err(Error::Busy) {
            return Err(Error::InvalidArgs);
        }
        let release = Request {
            version: VERSION,
            operation: RELEASE,
            token: 1,
            reserved: [0; 2],
        };
        if call(system, &release) != Err(Error::AccessDenied) {
            return Err(Error::InvalidArgs);
        }
        println!("framebuffer-iocheck: dead owner remains held; other owner cannot release");
        return Ok(());
    }
    let readonly = sys::dup(system, rights::READ)?;
    if sys::system_framebuffer_io(readonly, &hold) != Err(Error::AccessDenied) {
        return Err(Error::InvalidArgs);
    }
    sys::close(readonly)?;
    if let Some(display) = b.handle("display") {
        if sys::system_framebuffer_io(display, &hold) != Err(Error::WrongType) {
            return Err(Error::InvalidArgs);
        }
    }
    let mut bad = hold;
    bad.reserved[0] = 1;
    if sys::system_framebuffer_io(system, &bad) != Err(Error::InvalidArgs) {
        return Err(Error::InvalidArgs);
    }
    let deadline = sys::after_ms(2000);
    let guard = loop {
        match Hold::acquire(system) {
            Err(Error::Busy) if sys::clock() < deadline => sys::yield_now(),
            result => break result?,
        }
    };
    if call(system, &hold)? != guard.token() {
        return Err(Error::InvalidArgs);
    }
    let wrong = Request {
        version: VERSION,
        operation: RELEASE,
        token: guard.token() + 1,
        reserved: [0; 2],
    };
    if call(system, &wrong) != Err(Error::AccessDenied) {
        return Err(Error::InvalidArgs);
    }
    if let Some(display) = b.handle("display") {
        let size = sys::mem_size(display)?;
        let at = sys::vm_map(display, 0, size, 0, dross_abi::vm::READ)?;
        // Never read the mapping. Its final unmap exercises Claim::drop clear.
        sys::vm_unmap(at, size)?;
    }
    #[cfg(feature = "qemu-test")]
    if b.value("mode") == Some("qemu-hold") {
        // The QEMU std-VGA GOP has no matching supported64bit BAR0/PM binding.
        let release = Request {
            version: VERSION,
            operation: RELEASE,
            token: guard.token(),
            reserved: [0; 2],
        };
        if call(system, &release) != Err(Error::NotFound) {
            return Err(Error::InvalidArgs);
        }
        println!("framebuffer-iocheck: absent release binding refused; held aperture retained");
    }
    println!(
        "framebuffer-iocheck: SystemWRITE hold {}, replay/rights/mapping-drop checks pass; held through reset",
        guard.token()
    );
    drop(guard); // Deliberately no automatic release.
    Ok(())
}
fn main(handle: Handle) -> i32 {
    let bootstrap = Bootstrap::read(handle).expect("framebuffer bootstrap");
    let _ = sys::close(handle);
    match check(&bootstrap) {
        Ok(()) => 0,
        Err(error) => {
            println!("framebuffer-iocheck: {error:?}; retaining until reset");
            let wait = sys::notify_create().expect("retention wait");
            loop {
                let _ = sys::notify_wait(wait, dross_rt::FOREVER);
            }
        }
    }
}
