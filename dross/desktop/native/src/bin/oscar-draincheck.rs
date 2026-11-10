//! QEMU shutdown fixture: a launcher owns a renderer that needs one final
//! acknowledged frame to close. No GPU, PCI or interrupt authority is granted.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::vec;
use dross_rt::{Error, Handle, bootstrap::{self, Bootstrap, Builder}, println, sys};
use oscar_desktop_native::{window::Window, windowd::LAUNCHER_CONNECT_APP};
dross_rt::main!(main);

fn required(b: &Bootstrap, name: &str) -> Result<Handle, Error> {
    b.handle(name).ok_or(Error::NotFound)
}
fn frame(window: &mut Window, color: u32) -> Result<(), Error> {
    let (width, height) = window.dimensions();
    window.present(&vec![color; (width * height) as usize])?;
    let end = sys::after_ms(2000);
    while !window.can_present() { window.poll(end)?; }
    Ok(())
}
fn renderer(b: &Bootstrap) -> Result<(), Error> {
    let mut window = Window::open(required(b, "window")?, 160, 100, "Drain check")?;
    let control = required(b, "control")?;
    frame(&mut window, 0x124578)?;
    sys::channel_write(required(b, "ready")?, b"ready", &[])?;
    let mut count = 0;
    let mut departed = false;
    let mut reported = false;
    loop {
        let mut bytes = [0; 8];
        match sys::channel_read(control, &mut bytes, &mut [], sys::after_ms(50)) {
            Ok((4, 0)) if &bytes[..4] == b"quit" => {
                // Closing must still have a working window server after the
                // launcher receives stop, rather than merely buffered replies.
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(100));
                frame(&mut window, 0xabcdef)?;
                println!("draincheck: renderer final frame acknowledged PASS");
                return Ok(());
            }
            Ok((4, 0)) if &bytes[..4] == b"hold" => {
                println!("draincheck: renderer close withheld");
            }
            Err(Error::TimedOut | Error::ShouldWait) => {}
            Err(Error::PeerClosed) if b.value("keepalive") == Some("1") => {
                departed = true;
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(50));
            }
            _ => return Err(Error::InvalidArgs),
        }
        count += 1;
        frame(&mut window, 0x124578 ^ count)?;
        if departed && !reported {
            println!("draincheck: renderer frame after supervisor exit acknowledged PASS");
            reported = true;
        }
    }
}
fn launcher(b: &Bootstrap) -> Result<(), Error> {
    let (window, server) = sys::channel_create()?;
    let mut request = LAUNCHER_CONNECT_APP.to_vec();
    request.extend_from_slice(b"oscar-draincheck");
    sys::channel_write(required(b, "windowd")?, &request, &[server])?;
    let (control, child_control) = sys::channel_create()?;
    let (ready, child_ready) = sys::channel_create()?;
    let depart = b.handle("module/oscar-draincheck-depart").is_some();
    let child = bootstrap::spawn(required(b, "module/oscar-draincheck")?, "drain-renderer",
        Builder::default().value("role", "renderer").handle("window", window)
            .handle("control", child_control).handle("ready", child_ready)
            .value("keepalive", if depart { "1" } else { "0" }), u64::MAX)?;
    let mut bytes = [0; 8];
    if sys::channel_read(ready, &mut bytes, &mut [], sys::after_ms(5000))? != (5, 0)
        || &bytes[..5] != b"ready" { return Err(Error::InvalidArgs); }
    sys::close(ready)?;
    println!("draincheck: owned renderer active");
    let session = required(b, "control")?;
    loop {
        let (n, nh) = sys::channel_read(session, &mut bytes, &mut [], dross_rt::FOREVER)?;
        if nh == 0 && &bytes[..n] == b"stop" { break; }
    }
    let withheld = depart || b.handle("module/oscar-draincheck-withhold").is_some();
    sys::channel_write(control, if withheld { b"hold" } else { b"quit" }, &[])?;
    let ended = sys::process_wait(child, sys::after_ms(5000));
    println!("draincheck: owned renderer reaped {ended:?}");
    if ended != Ok(0) {
        if depart {
            // A failed supervisor's own exit cannot prove that its child has
            // retired. init must preserve the window server and reject drain.
            println!("draincheck: supervisor leaving live renderer without ACK");
            return Err(Error::TimedOut);
        }
        // Model the managed GPU ownership boundary: retain the child and
        // withhold success, never terminate a renderer to make shutdown pass.
        println!("draincheck: retaining owner without shutdown ACK");
        let quiet = sys::notify_create()?;
        loop { let _ = sys::notify_wait(quiet, dross_rt::FOREVER); }
    }
    sys::close(child)?;
    sys::close(control)?;
    sys::channel_write(session, &0i64.to_le_bytes(), &[])?;
    println!("draincheck: owned renderer drained ACK0");
    Ok(())
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("drain bootstrap");
    let _ = sys::close(boot);
    let result = if b.value("role") == Some("renderer") { renderer(&b) } else { launcher(&b) };
    match result {
        Ok(()) => 0,
        Err(error) => { println!("draincheck: FAILED {error:?}"); 1 }
    }
}
