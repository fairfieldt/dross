//! ali-watchdog: stops the Sony VAIO's trial timer once a trial image has booted OK.
//!
//! Before GRUB starts a trial of a newly installed image (vaio/xp.py's grub.cfg, `dross-boot-slot=trial`), it arms the
//! ALi M7101's watchdog (lib.rs). A trial that never boots OK is reset by it, and GRUB, finding the trial already tried,
//! loads the previous image; boot-update then puts the slots back. On a trial start (`%slot=trial`, init's
//! $dross-boot-slot) this waits for boot-update's confirmation on `@trial` (`ok`) and stops the timer as Linux's
//! `alim1535_wdt` does. Any other start leaves the register alone: a test kit's timer (`vaio/xp.py boot`) must still
//! reset a kit that hangs.
//!
//! It owns the function through pcid (bootstrap `pci`, which init gives every line) and stays, idle, until init asks
//! it to stop: an exit would hand the function back. Without an M7101 (QEMU) it says so and idles.
#![no_std]
#![no_main]
extern crate alloc;
use ali_watchdog::{DEVICE, REGISTER, VENDOR, armed, seconds, stopped};
use dross_rt::protocol::vaio_sleep::{Gate, Status};
use dross_rt::pci::{Device, Pci};
use dross_rt::service::{Service, stop_message};
use dross_rt::{FOREVER, Handle, bootstrap::Bootstrap, println, sys};
// Its main thread reached at most 1.4 KiB of stack on the VAIO: 32 KiB on 32-bit, where the 1 MiB every process had
// adds up (dross_rt::main!).
dross_rt::main!(main, stack = 32 << 10);

fn describe(value: u32) -> alloc::string::String {
    match (armed(value), seconds(value)) {
        (true, Some(length)) => alloc::format!("armed to reset after {length} s (0xcc {value:#010x})"),
        _ => alloc::format!("stopped (0xcc {value:#010x})"),
    }
}

/// The M7101, opened, or why not.
fn open(boot: &Bootstrap) -> Result<Device, alloc::string::String> {
    let pci = Pci::new(boot.handle("pci").ok_or("no `pci` connection")?);
    let bdf = pci.find(VENDOR, DEVICE, 0).map_err(|_| alloc::format!("no ALi M7101 ({VENDOR:04x}:{DEVICE:04x})"))?;
    pci.open(bdf).map_err(|error| alloc::format!("pcid would not open the M7101: {error:?}"))
}

/// Stops the timer and reads it back.
fn stop(device: &Device) -> Result<u32, alloc::string::String> {
    let before = device.config_read(REGISTER, 4).map_err(|error| alloc::format!("read: {error:?}"))?;
    device.config_write(REGISTER, 4, stopped(before)).map_err(|error| alloc::format!("write: {error:?}"))?;
    let after = device.config_read(REGISTER, 4).map_err(|error| alloc::format!("read back: {error:?}"))?;
    if armed(after) {
        return Err(alloc::format!("it reads back {} after the write", describe(after)));
    }
    Ok(after)
}

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("ali-watchdog bootstrap");
    let _ = sys::close(handle);
    let service = Service::from(&boot);
    let slot = boot.value("slot").unwrap_or("none");
    let device = match open(&boot) {
        Ok(device) => {
            match device.config_read(REGISTER, 4) {
                Ok(v) => println!("ali-watchdog: slot {slot}; the M7101's timer is {}", describe(v)),
                Err(e) => println!("ali-watchdog: slot {slot}; timer unreadable ({e:?})"),
            }
            Some(device)
        }
        Err(why) => {
            println!("ali-watchdog: slot {slot}; {why}: no timer to stop");
            None
        }
    };
    let wake = sys::notify_create().expect("ali-watchdog notify");
    let stop_channel = service.stop_channel();
    if let Some(channel) = stop_channel {
        let _ = sys::channel_bind(channel, wake, 1);
    }
    let mut waiting = slot == "trial";
    let confirm = boot.handle("trial");
    match (waiting, confirm) {
        (true, Some(channel)) => {
            let _ = sys::channel_bind(channel, wake, 2);
            println!("ali-watchdog: a trial start: the timer runs until boot-update confirms it");
        }
        (true, None) => {
            println!("ali-watchdog: a trial start, but no `@trial` channel from boot-update: the timer runs on");
            waiting = false;
        }
        (false, _) => println!("ali-watchdog: not a trial start: the register is left as it is"),
    }
    let mut confirmed = slot != "trial";
    let owner = boot.handle("s3-owner");
    if let Some(ch) = owner { sys::channel_bind(ch, wake, 4).expect("watchdog S3 notify"); }
    let mut gate = Gate::default();
    loop {
        if let Some(ch) = owner {
            if let Err(e) = gate.poll(ch, |_| {
                let value = device.as_ref().and_then(|d| d.config_read(REGISTER, 4).ok());
                if ali_watchdog::sleep_safe(confirmed, value) { Status::Done } else { Status::Refused }
            }) { println!("ali-watchdog: S3 control: {e:?}"); }
            if gate.parked() {
                let _ = sys::notify_wait(wake, FOREVER);
                continue;
            }
        }
        if stop_channel.is_some_and(stop_message) {
            break;
        }
        if waiting && let Some(channel) = confirm {
            let mut message = [0u8; 8];
            if let Ok((n, 0)) = sys::channel_read(channel, &mut message, &mut [], 0) {
                if &message[..n] == b"ok" {
                    waiting = false;
                    match device.as_ref().map(stop) {
                        Some(Ok(after)) => {
                            confirmed = ali_watchdog::sleep_safe(true, Some(after));
                            println!("ali-watchdog: trial confirmed; the timer is {}", describe(after));
                        }
                        Some(Err(why)) => println!("ali-watchdog: trial confirmed, but the timer did not stop: {why}"),
                        None => println!("ali-watchdog: trial confirmed; there is no timer to stop"),
                    }
                } else {
                    println!("ali-watchdog: {n} bytes on `@trial` that aren't `ok`: ignored");
                }
                continue;
            }
        }
        let _ = sys::notify_wait(wake, FOREVER);
    }
    println!("ali-watchdog: stopping{}", if waiting { "; the trial was not confirmed, and its timer runs on" } else { "" });
    0
}
