#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);

fn main(boot: Handle) -> i32 {
    let boot = Bootstrap::read(boot).expect("dwc3d bootstrap");
    let result = dwc3d::native::run(&boot);
    if let Err(error) = result {
        println!("dwc3d: {error:?}");
    }
    // `@CHANNEL=done` lets init wait for the console to leave the bus (`wait CHANNEL`) when it runs beside other work.
    // In normal use (`usb-stay`) init restarts the machine when it hears from this, so only a restart the host asked
    // for says anything: a console that failed leaves the phone running without one.
    if let Some(done) = boot.handle("done")
        && (result.is_ok() || !dwc3d::native::stays(&boot))
    {
        // `bootloader` asks init to restart into the bootloader rather than as usual.
        let said: &[u8] = match result {
            Ok(Some(dwc3d::console::Restart::Bootloader)) => b"bootloader",
            Ok(_) => b"done",
            Err(_) => b"fail",
        };
        let _ = sys::channel_write(done, said, &[]);
    }
    if dwc3d::native::retain_until_reset() {
        println!("dwc3d: retaining the UFS check's DMA ownership until reset");
        loop {
            sys::yield_now()
        }
    }
    if result.is_ok() { 0 } else { 1 }
}
