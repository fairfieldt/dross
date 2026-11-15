#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);

fn main(boot: Handle) -> i32 {
    let boot = Bootstrap::read(boot).expect("dwc3d bootstrap");
    let this = dwc3d::native::Run::from(&boot);
    let result = dwc3d::native::run(&boot, &this);
    if let Err(error) = result {
        println!("dwc3d: {error:?}");
    }
    let stays = dwc3d::native::stays(&boot);
    // `@CHANNEL=done` lets init wait for the console to leave the bus (`wait CHANNEL`) when it runs beside other work.
    // In normal use (`usb-stay`) init restarts the machine when it hears from this. It hears a restart the host asked
    // for, and a restarted run's failure: the cable is the way into the phone, so a run that cannot come back after a
    // crash, a stop or a shipped build restarts the phone, and with it the image's own build, rather than leaving it
    // unreachable. A stop init asked for says nothing; the next run follows.
    let mut told = false;
    if let Some(done) = boot.handle("done")
        && !dwc3d::native::stopped_for_init()
        && (result.is_ok() || !stays || this.restarted)
    {
        // `bootloader` asks init to restart into the bootloader rather than as usual.
        let said: &[u8] = match result {
            Ok(Some(dwc3d::console::Restart::Bootloader)) => b"bootloader",
            Ok(_) => b"done",
            Err(_) => b"fail",
        };
        if result.is_err() && stays {
            println!("dwc3d: this run could not bring the USB link back; asking init to restart the phone");
        }
        told = sys::channel_write(done, said, &[]).is_ok();
    }
    if dwc3d::native::retain_until_reset() {
        println!("dwc3d: retaining the UFS check's DMA ownership until reset");
        loop {
            sys::yield_now()
        }
    }
    // In normal use a run that has told init to restart the phone waits for it here, so init does not start another
    // run meanwhile. A first run that failed leaves the phone running without a console, as before init restarted the
    // driver: it waits here too rather than exiting, so init does not start it again and again. A stop or a shipped
    // build still replaces it.
    if stays && (told || result.is_err() && !this.restarted) {
        if !told {
            println!("dwc3d: no USB console this boot; waiting for init to stop or replace this run");
        }
        while !this.stop_requested() {
            dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(500));
        }
    }
    if result.is_ok() { 0 } else { 1 }
}
