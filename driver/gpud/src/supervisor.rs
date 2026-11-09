//! Development-only native control capability. Not on the public render socket.
use crate::serve::Shared;
use dross_rt::{Error, Handle, sys};
use std::sync::{Arc, atomic::Ordering};
unsafe extern "C" {
    fn gpud_fence_read(adev: *mut crate::hw::AmdgpuDevice, ring: i32) -> u64;
}
pub fn start(shared: Arc<Shared>) {
    if !gpud_platform::on_dross() {
        return;
    }
    let Some(channel) = gpud_platform::dross::bootstrap_handle("supervisor") else {
        return;
    };
    std::thread::spawn(move || {
        if sys::channel_write(channel, &0i64.to_le_bytes(), &[]).is_err() {
            return;
        }
        let mut paused: Option<crate::serve::RetainedGpu<'_>> = None;
        loop {
            let mut bytes = [0u8; 4];
            let mut handles = [Handle(0); 64];
            let (n, nh) = match sys::channel_read(channel, &mut bytes, &mut handles, sys::after_ms(500)) {
                Ok(v) => v,
                Err(Error::TimedOut | Error::ShouldWait) => continue,
                Err(_) => break,
            };
            for &handle in &handles[..nh] {
                let _ = sys::close(handle);
            }
            if n != 4 || nh != 0 || ![1, 2, 3, 4].contains(&u32::from_le_bytes(bytes)) {
                let sent = sys::channel_write(channel, &(-libc::EINVAL as i64).to_le_bytes(), &[]);
                if paused.is_some() || sent.is_err() {
                    break;
                }
                continue;
            }
            let command = u32::from_le_bytes(bytes);
            if command == 4 {
                let Some(retained) = paused.take() else {
                    let errno = shared.power_admission().err().unwrap_or(libc::EINVAL);
                    if sys::channel_write(channel, &(-(errno as i64)).to_le_bytes(), &[]).is_err() {
                        break;
                    }
                    continue;
                };
                match retained.resume() {
                    Ok(resumed) => {
                        // A lost reply must not drop a live exclusion token.
                        // Keep cleanup blocked until resume and delivery succeed.
                        if sys::channel_write(channel, &0i64.to_le_bytes(), &[]).is_err() {
                            crate::hw::log(
                                "error",
                                "supervisor resume reply failed; gate and backing quarantined until reset",
                            );
                            break;
                        }
                        resumed.release();
                    }
                    Err(errno) => {
                        if sys::channel_write(channel, &(-(errno as i64)).to_le_bytes(), &[]).is_err() {
                            break;
                        }
                    }
                }
                continue;
            }
            if command == 3 {
                let status = if paused.is_some() {
                    -(libc::EBUSY as i64)
                } else {
                    match shared.suspend_retained() {
                        Ok(retained) => {
                            paused = Some(retained);
                            0
                        }
                        Err(errno) => -(errno as i64),
                    }
                };
                if sys::channel_write(channel, &status.to_le_bytes(), &[]).is_err() {
                    break;
                }
                continue;
            }
            if command == 2 {
                let status = shared.power_cycle().err().map_or(0, |errno| -(errno as i64));
                if sys::channel_write(channel, &status.to_le_bytes(), &[]).is_err() {
                    break;
                }
                continue;
            }
            let mut accepting = match shared.exclusive_access() {
                Ok(access) => access,
                Err(errno) => {
                    if sys::channel_write(channel, &(-(errno as i64)).to_le_bytes(), &[]).is_err() {
                        break;
                    }
                    continue;
                }
            };
            // Keep a live/poisoned epoch intact. The caller must close applications
            // and restore firmware scanout before replacing this driver process.
            if shared.display_live.load(Ordering::Acquire)
                || shared.vmids.lock().unwrap().iter().any(|&used| used)
                || !shared.submitted.lock().unwrap().complete(|ring| unsafe { gpud_fence_read(shared.adev(), ring) })
            {
                let _ = sys::channel_write(channel, &(-libc::EBUSY as i64).to_le_bytes(), &[]);
                continue;
            }
            *accepting = false;
            shared.device.shutdown();
            let live = shared.device.dma_live_allocations();
            crate::hw::log("info", &format!("supervisor: engines stopped; C DMA allocations remaining={live}"));
            if cfg!(target_os = "dross") && live != 0 {
                crate::hw::log("error", "shutdown left DMA allocations; epoch and exclusion retained");
                let _ = sys::channel_write(channel, &(-libc::EBUSY as i64).to_le_bytes(), &[]);
                std::mem::forget(accepting);
                loop { std::thread::park(); }
            }
            let _ = sys::channel_write(channel, &0i64.to_le_bytes(), &[]);
            crate::hw::log("info", "supervisor: drained GPU stopped");
            std::process::exit(0);
        }
        if paused.is_some() {
            crate::hw::log("error", "supervisor closed while GPU paused; gate and backing quarantined until reset");
        }
        drop(paused); // unfinished tokens forget their guard, never unlock it
        let _ = sys::close(channel);
    });
}
