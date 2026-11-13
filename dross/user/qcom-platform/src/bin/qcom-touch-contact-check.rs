//! Finite human-directed coordinate observation; no GUI seat events.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "../touch_capture.rs"]
mod touch_capture;
#[path = "../touch_cue.rs"]
mod touch_cue;
use dross_abi::{touch, vm, Error};
use dross_rt::{bootstrap::Bootstrap, println, sys, Handle};
use touch_capture::{Capture, Change};
struct Cue {
    address: u64,
    bytes: u64,
}
impl Cue {
    fn admit(boot: &Bootstrap) -> Result<(Handle, touch_cue::Layout, u64), Error> {
        // The OnePlus 6's panel or the 6T's.
        if boot.value_u64("width") != Some(1080)
            || !matches!(boot.value_u64("height"), Some(2280 | 2340))
            || boot.value("format") != Some("bgr")
        {
            return Err(Error::InvalidArgs);
        }
        let display = boot.handle("display").ok_or(Error::BadHandle)?;
        let bytes = sys::mem_size(display)?;
        let value = |key| boot.value_u64(key).ok_or(Error::InvalidArgs);
        let layout = touch_cue::Layout::new(
            value("width")?,
            value("height")?,
            value("stride")?,
            value("offset")?,
            bytes,
        )
        .ok_or(Error::InvalidArgs)?;
        Ok((display, layout, bytes))
    }
    fn show(display: Handle, layout: touch_cue::Layout, bytes: u64) -> Result<Self, Error> {
        // The existing Display mapping takes fbcon::Claim. Logging continues
        // offscreen; unmapping below returns it and redraws the console.
        let address = sys::vm_map(display, 0, bytes, 0, vm::READ | vm::WRITE)?;
        layout.paint(|word, pixel| {
            // SAFETY: admitted layout checked the entire mapped extent.
            unsafe { (address as *mut u32).add(word).write_volatile(pixel) };
        });
        dross_abi::io::device_fence();
        Ok(Self { address, bytes })
    }
    fn close(self) -> Result<(), Error> {
        sys::vm_unmap(self.address, self.bytes)
    }
}
dross_rt::main!(main);
/// The human window, from the moment the green cue is fully painted.
const CAPTURE_NS: u64 = 30_000_000_000;
const POLL_NS: u64 = 12_500_000;
/// A poll refused because another guarded operation (a USB session step)
/// holds the probe watchdog's one slot is tried again this often, this many times.
const BUSY_RETRY_NS: u64 = 2_000_000;
const BUSY_RETRIES: u32 = 10;
fn poll(lease: Handle, output: Handle, busy: &mut u32) -> Result<(), Error> {
    for _ in 0..BUSY_RETRIES {
        match sys::touch_poll(lease, output) {
            Err(Error::Busy) => {
                *busy += 1;
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_nanos(BUSY_RETRY_NS));
            }
            other => return other,
        }
    }
    Err(Error::Busy)
}
fn copied(at: u64) -> [u8; 4096] {
    let mut b = [0; 4096];
    for (i, v) in b.iter_mut().enumerate() {
        // SAFETY: the exact private output mapping remains READ-mapped for this run.
        *v = unsafe { core::ptr::read_volatile((at as *const u8).add(i)) };
    }
    b
}
/// Every down and lift is printed, and one move in MOVE_EVERY, up to ROWS lines.
const ROWS: u32 = 160;
const MOVE_EVERY: u32 = 8;
fn changes(c: &Change, rows: &mut u32) {
    for id in 0..10 {
        let bit = 1 << id;
        if (c.down | c.moved | c.lift) & bit == 0 || *rows >= ROWS * MOVE_EVERY {
            continue;
        }
        let is_move = c.down & bit == 0 && c.lift & bit == 0;
        *rows += if is_move { 1 } else { MOVE_EVERY };
        if is_move && *rows % MOVE_EVERY != 0 {
            continue;
        }
        if c.lift & bit != 0 {
            println!("touch-contact: lift id{id}");
        } else if let Some(p) = c.frame.slots[..c.frame.count as usize]
            .iter()
            .find(|p| p.id == id)
        {
            let kind = if c.down & bit != 0 { "down" } else { "move" };
            println!("touch-contact: {kind} id{id} x{} y{}", p.x, p.y);
        }
    }
}
fn summary(c: &Capture) {
    let n = c.counts;
    println!(
        "touch-contact: polls{} NoFrame{} full{} empty{}",
        n.polls, n.no_frame, n.complete, n.empty
    );
    println!(
        "touch-contact: down{} move{} lift{} cancel{} held{:03x}",
        n.down,
        n.moved,
        n.lift,
        n.cancel,
        c.held()
    );
}
fn run(boot: Bootstrap) -> Result<bool, Error> {
    // Validate display metadata/capability before any sensor operation.
    let (display, layout, display_bytes) = Cue::admit(&boot)?;
    let authority = boot
        .handle("resource/qcom-touch-cold-power")
        .ok_or(Error::BadHandle)?;
    let output = sys::mem_create(touch::SNAPSHOT_BYTES, 0)?;
    let at = sys::vm_map(output, 0, touch::SNAPSHOT_BYTES, 0, vm::READ)?;
    let lease = sys::platform_power_acquire(authority)?;
    sys::touch_discover(lease, output)?;
    sys::touch_configure(lease, output)?;
    let report = touch::Report::decode(&copied(at), touch::CONFIGURE)?;
    let (mut c, seed) = Capture::seed(report)?;
    println!(
        "touch-contact: sensor {}x{}, display {}x{}",
        u32::from(report.max_x) + 1,
        u32::from(report.max_y) + 1,
        layout.width(),
        layout.height()
    );
    println!("TOUCH SCREEN NOW: drag one finger from top-left to bottom-right, lift, then tap the centre.");
    println!("touch-contact: capture {} seconds", CAPTURE_NS / 1_000_000_000);
    let cue = Cue::show(display, layout, display_bytes)?;
    let mut rows = 0;
    let mut busy = 0;
    changes(&seed, &mut rows);
    let result = (|| {
        // The human window begins only after the green cue is fully painted.
        let until = sys::clock()
            .checked_add(CAPTURE_NS)
            .ok_or(Error::InvalidArgs)?;
        for _ in 0..CAPTURE_NS / POLL_NS {
            if sys::clock() >= until {
                break;
            }
            dross_rt::thread::sleep(dross_rt::deadline::Duration::from_nanos(POLL_NS));
            if sys::clock() >= until {
                break;
            }
            poll(lease, output, &mut busy)?;
            let r = touch::Report::decode(&copied(at), touch::POLL)?;
            if let Some(change) = c.poll(r)? {
                changes(&change, &mut rows)
            }
        }
        Ok::<(), Error>(())
    })();
    // Release the existing display claim before publishing cached diagnostics,
    // including the failure path. No kernel/GPU/control policy changes.
    let returned = cue.close();
    if let Err(e) = result {
        c.cancel();
        summary(&c);
        return Err(e);
    }
    returned?;
    let complete = c.complete_gesture();
    summary(&c);
    println!("touch-contact: polls retried after Busy {busy}");
    if c.held() != 0 {
        c.cancel();
        println!("touch-contact: capture ended with held contacts; local cancel1");
    }
    sys::vm_unmap(at, touch::SNAPSHOT_BYTES)?;
    sys::close(output)?;
    sys::close(lease)?;
    Ok(complete)
}
fn main(h: Handle) -> i32 {
    match run(Bootstrap::read(h).expect("Touch contact bootstrap")) {
        Ok(true) => {
            println!("touch-contact: complete down/move/lift observed; no GUI input sent");
            0
        }
        Ok(false) => {
            println!("touch-contact: incomplete gesture; no GUI input sent");
            2
        }
        Err(e) => {
            println!("touch-contact: refused {e:?}; owner retained until reset");
            1
        }
    }
}
