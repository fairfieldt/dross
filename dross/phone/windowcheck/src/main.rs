//! Finite CPU-only controller and two real shared-window OSCR connections.
//! The separate windowd process receives the sole GPU/display authority.
extern crate alloc;
mod touch;
#[path = "../../../user/qcom-platform/src/touch_cue.rs"]
mod touch_cue;
const TOUCH_WIDTH: usize = 480;
const TOUCH_HEIGHT: usize = 960;
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
fn main() {
    dross_c_runtime::link();
    dross_rt::println!("phone-windowcheck: native CPU controller startup reached");
    let boot = dross_host::take_bootstrap().expect("explicit phone bootstrap");
    if let Err(error) = admission(&boot) {
        dross_rt::println!("phone-windowcheck: bootstrap admission refused {error:#}");
        dross_rt::sys::exit(1);
    }
    std::panic::set_hook(Box::new(|info| {
        dross_rt::println!("phone-windowcheck: panic {info}; custody held until finite recovery");
        dross_rt::sys::log_written();
        loop {
            dross_rt::sys::yield_now();
        }
    }));
    if let Err(error) = run(boot) {
        dross_rt::println!(
            "phone-windowcheck: IPC failed {error:#}; child/authority graph held until finite recovery"
        );
        dross_rt::sys::log_written();
        loop {
            dross_rt::sys::yield_now();
        }
    }
}
#[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
fn main() {
    panic!("requires native AArch64 Dross");
}

const FORWARD_HANDLES: &[&str] = &[
    "resource/qcom-gpu-power",
    "resource/qcom-adreno-gmu-dma",
    "resource/qcom-adreno-gmu-regs",
    "resource/qcom-adreno-gpu-regs",
    "resource/qcom-adreno-pdc",
    "resource/qcom-adreno-pdc-seq",
    "hardware/qcom-cmd-db",
    "resource/qcom-adreno-gpu-dma",
    "resource/qcom-adreno-zap-auth",
    "gmu",
    "sqe",
    "zap",
    "display",
];
const FORWARD_VALUES: &[&str] = &[
    "gmu-bytes",
    "sqe-bytes",
    "qcom-adreno-gmu-dma-group",
    "qcom-adreno-gmu-dma-granule",
    "qcom-adreno-gpu-dma-group",
    "qcom-adreno-gpu-dma-granule",
    "qcom-adreno-chip-id",
    "qcom-cmd-db-bytes",
    "width",
    "height",
    "stride",
    "offset",
    "format",
];
fn admission(boot: &dross_rt::bootstrap::Bootstrap) -> anyhow::Result<()> {
    use anyhow::{anyhow, ensure};
    let mut handles = std::collections::BTreeSet::new();
    for name in FORWARD_HANDLES {
        let handle = boot.handle(name).ok_or_else(|| anyhow!("missing {name}"))?;
        ensure!(handles.insert(handle.0), "aliased bootstrap handles");
    }
    for name in ["windowd", "touchd", "resource/qcom-touch-cold-power"] {
        let h = boot.handle(name).ok_or_else(|| anyhow!("missing {name}"))?;
        ensure!(handles.insert(h.0), "aliased bootstrap handles");
    }
    for key in FORWARD_VALUES {
        ensure!(boot.value(key).is_some(), "missing {key}");
    }
    ensure!(
        boot.value_u64("width") == Some(1080)
            && boot.value_u64("height") == Some(2280)
            && boot.value("format") == Some("bgr"),
        "exact kernel panel metadata required"
    );
    Ok(())
}
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
fn run(boot: dross_rt::bootstrap::Bootstrap) -> anyhow::Result<()> {
    use anyhow::{anyhow, ensure};
    use dross_rt::{
        bootstrap::{self, Builder},
        sys,
    };
    use oscar_desktop::protocol::{Input, Message, Packet};
    use oscar_desktop_native::window::{Event, Window};
    let native = |error| anyhow!("native IPC {error:?}");
    let (input, seat) = sys::channel_create().map_err(native)?;
    let (control, lifetime) = sys::channel_create().map_err(native)?;
    let (first, client1) = sys::channel_create().map_err(native)?;
    let (second, client2) = sys::channel_create().map_err(native)?;
    let (report, report_sender) = sys::channel_create().map_err(native)?;
    let (ready, ready_sender) = sys::channel_create().map_err(native)?;
    let (frames, frame_sender) = sys::channel_create().map_err(native)?;
    let mut child = Builder::default()
        .handle("input", seat)
        .handle("control", lifetime)
        .handle("client/first", first)
        .handle("client/second", second)
        .handle("compositor-report", report_sender)
        .handle("compositor-ready", ready_sender);
    for name in FORWARD_HANDLES {
        child = child.handle(name, boot.handle(name).unwrap());
    }
    for key in FORWARD_VALUES {
        child = child.value(key, boot.value(key).unwrap());
    }
    // CHANNEL_WRITE moves every handle from this controller, atomically. These
    // are original authorities, not dup() aliases; the controller never calls
    // a GPU driver or maps the display and has no GPU dependency in its graph.
    let process = bootstrap::spawn(
        boot.handle("windowd").unwrap(),
        "oscar-windowd-gpu",
        child,
        u64::MAX,
    )
    .map_err(native)?;
    let mut a = core::mem::ManuallyDrop::new(
        Window::open(client1, TOUCH_WIDTH as u32, TOUCH_HEIGHT as u32, "Touch").map_err(native)?,
    );
    let mut b =
        core::mem::ManuallyDrop::new(Window::open(client2, 160, 96, "Terminal").map_err(native)?);
    let mut pending = [false; 2];
    let mut completed = [0u32; 2];
    let mut sent = [0u32; 2];
    let (mut pointer_down, mut pointer_move, mut pointer_up, mut touch_cancel) =
        (0u32, 0u32, 0u32, 0u32);
    let mut primary_down = false;
    let mut marker = None;
    let mut cue = vec![0u32; TOUCH_WIDTH * TOUCH_HEIGHT];
    touch_cue::Layout::new(
        TOUCH_WIDTH as u64,
        TOUCH_HEIGHT as u64,
        TOUCH_WIDTH as u64,
        0,
        (cue.len() * 4) as u64,
    )
    .ok_or_else(|| anyhow!("touch window layout"))?
    .paint(|at, pixel| cue[at] = pixel);
    let mut touch_worker = None;
    let mut bridge = touch::Bridge::default();
    let mut pending_cancel = None;
    // Separate bounded readiness and worker phases; the independent hardware
    // watchdog is unchanged and neither phase can repeat or renew it.
    let mut until = std::time::Instant::now() + std::time::Duration::from_secs(4);
    let send_seat = |event: Input| -> anyhow::Result<()> {
        let encoded = Packet::new(0, 0, Message::Input(event))
            .encode()
            .map_err(|e| anyhow!("seat encode {e:?}"))?;
        let deadline = sys::after_ms(500);
        loop {
            match sys::channel_write(input, &encoded, &[]) {
                Ok(()) => return Ok(()),
                Err(dross_rt::Error::ShouldWait) if sys::clock() < deadline => sys::yield_now(),
                Err(e) => return Err(native(e)),
            }
        }
    };
    let stop_compositor = || -> anyhow::Result<u64> {
        sys::close(control).map_err(native)?;
        let status = sys::process_wait(process, sys::after_ms(4000)).map_err(native)?;
        ensure!(status == 0, "actual windowd exited {status}");
        let mut receipt = [0u8; 16];
        let mut handles = [dross_rt::Handle(0); 1];
        let (bytes, count) =
            sys::channel_read(report, &mut receipt, &mut handles, sys::after_ms(500))
                .map_err(native)?;
        ensure!(
            bytes == 16 && count == 0 && &receipt[..4] == b"CPGM",
            "invalid actual compositor receipt"
        );
        let presents = u64::from_le_bytes(receipt[4..12].try_into().unwrap());
        let code = i32::from_le_bytes(receipt[12..].try_into().unwrap());
        ensure!(
            code == 0 && presents >= 2,
            "insufficient real GPU presents/clean stop {presents}/{code}"
        );
        Ok(presents)
    };
    let mut frame = 0;
    let outcome = (|| -> anyhow::Result<()> {
        // The worker's terminal record ends the test early, after a lift.
        while std::time::Instant::now() < until && !(touch_worker.is_some() && bridge.cancelled()) {
            for (index, window, width, height, color) in [
                (0, &mut *a, TOUCH_WIDTH, TOUCH_HEIGHT, 0x2468ac),
                (1, &mut *b, 160, 96, 0xb86b32),
            ] {
                loop {
                    match window.poll(0) {
                        Ok(Some(Event::Input(Input::Pointer { x, y, down }))) => {
                            if down && !primary_down {
                                pointer_down += 1;
                            } else if !down && primary_down {
                                pointer_up += 1;
                            } else if down {
                                pointer_move += 1;
                            }
                            primary_down = down;
                            marker = Some((index, x, y, down));
                        }
                        Ok(Some(Event::Input(Input::Touch {
                            phase: oscar_desktop::protocol::TouchPhase::Cancel,
                            ..
                        }))) => {
                            touch_cancel += 1;
                            primary_down = false;
                            marker = None;
                        }
                        Ok(Some(Event::Resized { .. })) => {
                            return Err(anyhow!("unexpected resize"));
                        }
                        Ok(_) => {}
                        Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => break,
                        Err(error) => return Err(native(error)),
                    }
                }
                if window.can_present() {
                    completed[index] += u32::from(pending[index]);
                    let (at, bytes) = window.shared_memory();
                    ensure!(
                        bytes >= (width * height * 4) as u64,
                        "short actual shared-window memory"
                    );
                    if index == 0 {
                        // The controller paints ordinary shared window memory.
                        // The separate compositor snapshots it for the GPU.
                        unsafe {
                            core::ptr::copy_nonoverlapping(
                                cue.as_ptr(),
                                at.cast::<u32>(),
                                cue.len(),
                            );
                        }
                    } else {
                        for y in 0..height {
                            for x in 0..width {
                                let pixel = if (x / 16 + y / 16 + frame / 4) & 1 == 0 {
                                    color
                                } else {
                                    0xe0d090
                                };
                                unsafe {
                                    at.cast::<u32>().add(y * width + x).write_volatile(pixel);
                                }
                            }
                        }
                    }
                    if let Some((window, x, y, down)) = marker.filter(|m| m.0 == index) {
                        let _ = window;
                        for yy in
                            (y.saturating_sub(14)).max(0)..(y.saturating_add(15)).min(height as i32)
                        {
                            for xx in (x.saturating_sub(14)).max(0)
                                ..(x.saturating_add(15)).min(width as i32)
                            {
                                unsafe {
                                    at.cast::<u32>()
                                        .add(yy as usize * width + xx as usize)
                                        .write_volatile(if down { 0x1040ff } else { 0x20a0ff });
                                }
                            }
                        }
                    }
                    dross_abi::io::device_fence();
                    window.present_ready().map_err(native)?;
                    sent[index] += 1;
                    pending[index] = true;
                }
            }
            if touch_worker.is_none() {
                let mut bytes = [0; 24];
                let mut handles = [dross_rt::Handle(0); 1];
                match sys::channel_read(ready, &mut bytes, &mut handles, 0) {
                    Ok((n, count)) => {
                        qcom_platform::touch_ipc::accept_ready(&bytes[..n], count)
                            .map_err(native)?;
                        // The child must close this one-shot channel. A duplicate,
                        // extra handle or missing close cannot authorize Cold5.
                        ensure!(
                            sys::channel_read(ready, &mut bytes, &mut handles, sys::after_ms(500))
                                == Err(dross_rt::Error::PeerClosed),
                            "compositor readiness was not one-shot"
                        );
                        sys::close(ready).map_err(native)?;
                        // No Cold5 call can occur until the sole GPU child sent
                        // its private actual completed-presentation receipt.
                        let worker = bootstrap::spawn(
                            boot.handle("touchd").unwrap(),
                            "qcom-touchd",
                            Builder::default().handle("frames", frame_sender).handle(
                                "resource/qcom-touch-cold-power",
                                boot.handle("resource/qcom-touch-cold-power").unwrap(),
                            ),
                            u64::MAX,
                        )
                        .map_err(native)?;
                        touch_worker = Some(worker);
                        until = std::time::Instant::now() + std::time::Duration::from_secs(32);
                    }
                    Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => {}
                    Err(e) => return Err(native(e)),
                }
            }
            if touch_worker.is_some() && !bridge.cancelled() {
                loop {
                    let mut bytes = [0; qcom_platform::touch_ipc::BYTES];
                    let mut handles = [dross_rt::Handle(0); 1];
                    match sys::channel_read(frames, &mut bytes, &mut handles, 0) {
                        Ok((n, count)) => {
                            let event = bridge.accept(&bytes[..n], count).map_err(native)?;
                            if matches!(event, Input::TouchFrame { cancel: true, .. }) {
                                pending_cancel = Some(event);
                            }
                            send_seat(event)?;
                            pending_cancel = None;
                        }
                        Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => break,
                        Err(e) => return Err(native(e)),
                    }
                    if bridge.cancelled() {
                        break;
                    }
                }
            }
            frame += 1;
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        ensure!(
            completed.iter().all(|&n| n >= 2),
            "insufficient real FrameDone credits {completed:?}"
        );
        let worker = touch_worker
            .ok_or_else(|| anyhow!("no actual compositor-ready receipt; touch never started"))?;
        ensure!(
            bridge.cancelled(),
            "touch worker omitted complete seed/terminal receipt"
        );
        let worker_status = sys::process_wait(worker, sys::after_ms(500)).map_err(native)?;
        ensure!(worker_status == 0, "touch worker exited {worker_status}");
        let mut trailing = [0; qcom_platform::touch_ipc::BYTES];
        let mut extra_handles = [dross_rt::Handle(0); 1];
        ensure!(
            sys::channel_read(
                frames,
                &mut trailing,
                &mut extra_handles,
                sys::after_ms(500)
            ) == Err(dross_rt::Error::PeerClosed),
            "touch worker sent data after terminal cancellation"
        );
        sys::close(worker).map_err(native)?;
        sys::close(frames).map_err(native)?;
        Ok(())
    })();
    if let Err(error) = outcome {
        // All loop errors, including window protocol and seat backpressure,
        // converge here. Retain a rejected terminal cancellation for one bounded
        // prioritized send; then end the GUI lifetime even if its queue failed.
        let cancel = if touch_worker.is_some() {
            pending_cancel
                .take()
                .or_else(|| bridge.cancel(sys::clock()))
        } else {
            None
        };
        let (cancel_error, stopped) = touch::end_on_error(cancel, send_seat, stop_compositor);
        if let Some(cancel_error) = cancel_error {
            dross_rt::println!(
                "phone-windowcheck: cancel delivery failed {cancel_error:#}; ending GUI lifetime"
            );
        }
        match stopped {
            Ok(_) => {
                dross_rt::println!("phone-windowcheck: error path proved clean compositor stop")
            }
            Err(stop_error) => dross_rt::println!(
                "phone-windowcheck: stop uncertain {stop_error:#}; retaining owners"
            ),
        }
        return Err(error);
    }
    // Window surfaces are CPU memory. The server snapshots their content into
    // its private GPU buffers; completed protocol closure never reclaims DMA.
    unsafe {
        core::mem::ManuallyDrop::drop(&mut a);
        core::mem::ManuallyDrop::drop(&mut b);
    }
    let presents = stop_compositor()?;
    let _ = sys::close(report);
    let _ = sys::close(process);
    let _ = sys::close(input);
    dross_rt::println!(
        "phone-windowcheck: separate windowd + actual touch worker; primary down{pointer_down}/move{pointer_move}/up{pointer_up} cancel{touch_cancel}; FrameDone {completed:?}/{sent:?}; {presents} actual GPU presents, clean CP/GMU stop and exit0"
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_or_aliased_authority_is_refused_before_child_spawn() {
        let mut boot = dross_rt::bootstrap::Bootstrap {
            handles: vec![],
            values: vec![],
        };
        assert!(admission(&boot).is_err());
        boot.handles = FORWARD_HANDLES
            .iter()
            .map(|name| ((*name).into(), dross_rt::Handle(7)))
            .collect();
        assert!(admission(&boot).is_err());
    }
}
