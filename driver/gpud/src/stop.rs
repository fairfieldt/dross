//! gpud as an init `service` line (DRIVER-RESTART.md): on `service/stop` (a restart or a shipped build) or HALT (the
//! session's end), this run lets go of the GPU so that the next run can bring it up from cold.
//!
//! In order: the display gives its scanout back to the firmware's plane (display.rs, `stopping`); no request is
//! admitted any more (the `accepting` gate, held for good); the work already submitted finishes, bounded well under
//! amdgpu's 2 s job limit; the engines stop (`Device::shutdown`); then the process exits, which closes every client's
//! connection, so each sees its GPU lost and asks its factory again (transport.rs). No handoff: init has pcid turn
//! off bus mastering and free the domain, and the next run's init starts the GPU again, as gpud-dev's replacement
//! does (DEVELOPMENT.md). If the submitted work doesn't finish, the run exits without stopping the engines, as a crash
//! would, and pcid's release is what stops the device.
//!
//! A ring that stops finishing work (stall.rs) ends the run the same way, without waiting for that work, and sets the
//! VBIOS's engine-hung flag: the next run resets the ASIC and initializes it from the VBIOS before it starts it, as
//! Linux recovers an SI job timeout (shim/core/device.c, gpud_si_reset).
use crate::serve::Shared;
use dross_rt::{Error, sys};
use std::sync::{Arc, atomic::Ordering};
use std::time::{Duration, Instant};

unsafe extern "C" {
    fn gpud_fence_read(adev: *mut crate::hw::AmdgpuDevice, ring: i32) -> u64;
    fn gpud_mark_engine_hung(adev: *mut crate::hw::AmdgpuDevice);
}

pub fn start(shared: Arc<Shared>) {
    if !gpud_platform::on_dross() {
        return;
    }
    let Some(boot) = gpud_platform::dross::bootstrap() else { return };
    let run = dross_rt::service::Service::from(boot);
    let Some(stop) = run.stop_channel() else { return };
    let start = run.start();
    std::thread::spawn(move || {
        let Ok(wake) = sys::notify_create() else { return };
        if sys::channel_bind(stop, wake, 1).is_err() {
            return;
        }
        crate::hw::log("info", &format!("service run {start}: stops when init asks"));
        loop {
            if let Some(kind) = run.stop_kind() {
                stop_now(&shared, start, matches!(kind, dross_rt::service::Stop::Halt));
            }
            match sys::notify_wait(wake, dross_rt::FOREVER) {
                Ok(_) | Err(Error::TimedOut) => {}
                Err(_) => return,
            }
        }
    });
}

fn stop_now(shared: &Shared, start: u64, halt: bool) -> ! {
    let began = Instant::now();
    crate::hw::log("info", &format!("service run {start}: {}", if halt { "halting for the session's end" } else { "stopping for init" }));
    shared.stopping.store(true, Ordering::Release);
    // The scanout first, while requests are still admitted: the display thread restores the firmware's plane.
    let until = Instant::now() + Duration::from_secs(1);
    while shared.display_live.load(Ordering::Acquire) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    if shared.display_live.load(Ordering::Acquire) {
        crate::hw::log("error", "service stop: the scanout did not go back to the firmware");
    }
    // No more requests, from anyone, for the rest of this run: the gate is never let go.
    let access = match shared.exclusive_access() {
        Ok(access) => access,
        Err(errno) => {
            crate::hw::log("error", &format!("service stop: requests did not finish ({errno}); ending as a crash"));
            std::process::exit(1);
        }
    };
    let mut access = access;
    *access = false;
    std::mem::forget(access);
    // What was submitted finishes: each job is well under 2 s.
    let until = Instant::now() + Duration::from_millis(1500);
    while !shared.submitted.lock().unwrap().complete(|ring| unsafe { gpud_fence_read(shared.adev(), ring) }) {
        if Instant::now() >= until {
            crate::hw::log("error", "service stop: submitted work did not finish; ending as a crash (pcid stops the device)");
            std::process::exit(1);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    shared.device.shutdown();
    let live = shared.device.dma_live_allocations();
    crate::hw::log("info", &format!("service run {start}: engines stopped in {} ms; DMA allocations left {live}",
        began.elapsed().as_millis()));
    std::process::exit(if live == 0 { 0 } else { 1 });
}

/// A ring stopped finishing work (the stall watch's `stalled`). Under an init `service` line this run ends, scanout
/// given back first, and the next run resets the GPU; its clients connect again through their factories. Elsewhere
/// (a `native` line, gpud-dev) nothing restarts gpud, so it keeps serving and waits on that ring fail, as before.
pub fn hung(shared: &Shared, ring: i32) {
    if !gpud_platform::on_dross() {
        return;
    }
    let Some(boot) = gpud_platform::dross::bootstrap() else { return };
    let run = dross_rt::service::Service::from(boot);
    if run.stop_channel().is_none() {
        return;
    }
    crate::hw::log("error", &format!("service run {}: ring key {ring} hung; ending this run for a reset", run.start()));
    // SAFETY: adev is valid for the process; one register read and write.
    unsafe { gpud_mark_engine_hung(shared.adev()) };
    shared.stopping.store(true, Ordering::Release);
    let until = Instant::now() + Duration::from_secs(1);
    while shared.display_live.load(Ordering::Acquire) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    std::process::exit(3);
}
