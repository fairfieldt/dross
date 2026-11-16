//! Linux-compat windowd adapter using native OSCR channels and the platform's Vulkan driver.
//! A supplied scanout capability imports native staging memory and page-flips;
//! otherwise completed graphics copy to the firmware framebuffer.
#[cfg(not(target_os = "dross"))]
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
use oscar_desktop_gpu::{Frame, Renderer, TOTAL_PIXELS, Turns};
use std::time::{Duration, Instant};
#[path = "../power.rs"]
mod power;
fn main() {
    #[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
    {
        dross_rt::sys::log("windowd: native TU startup reached\n");
        dross_c_runtime::link();
        dross_rt::sys::log("windowd: C runtime initialized\n");
    }
    #[cfg(target_os = "dross")]
    let b = dross_native_vulkan::take_bootstrap().expect("windowd bootstrap");
    #[cfg(not(target_os = "dross"))]
    let b = {
        let b = Bootstrap::read(Handle(1)).expect("windowd bootstrap");
        let _ = sys::close(Handle(1));
        b
    };
    #[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
    {
        dross_rt::sys::log("windowd: bootstrap received\n");
        std::panic::set_hook(Box::new(|info| {
            hold_uncertain(format_args!("panic {info}"));
        }));
        assert!(b.handle("power").is_none(), "TU runtime power handoff is not qualified");
        assert!(b.handle("scanout").is_none(), "TU currently presents through the firmware display capability");
    }
    #[cfg(target_os = "dross")]
    if let Err(e) = dross_native_vulkan::initialize(&b) {
        cpu_instead(&b, format_args!("no GPU: {e}"));
    }
    let width = b
        .value_u64("width")
        .and_then(|v| u32::try_from(v).ok())
        .expect("width");
    let height = b
        .value_u64("height")
        .and_then(|v| u32::try_from(v).ok())
        .expect("height");
    let bus = b.value_u64("gpu-bus").and_then(|v| u32::try_from(v).ok());
    let clockwise = match b.value("rotation") { None => false, Some("90") => true, _ => panic!("unsupported output rotation") };
    assert!(!clockwise || b.handle("scanout").is_some(), "rotated output requires scanout");
    // A high-density panel composes logical pixels replicated `scale` times, as the CPU compositor does.
    let scale = b.value_u64("scale").unwrap_or(1);
    assert!((1..=4).contains(&scale) && (!clockwise || scale == 1)
        && (width as u64).is_multiple_of(scale) && (height as u64).is_multiple_of(scale), "unsupported output scale");
    let scale = scale as u32;
    let (logical_width, logical_height) = if clockwise { (height, width) } else { (width / scale, height / scale) };
    if b.handle("power").is_some() {
        std::process::exit(power::run(b, width, height, bus, clockwise));
    }
    let renderer = if clockwise { Renderer::new_rotated(logical_width, logical_height, bus, None) }
        else { Renderer::new_scaled(logical_width, logical_height, scale, bus, None) };
    let renderer = match renderer {
        Ok(r) => r,
        Err(e) => {
            eprintln!("windowd graphics: {e:#}");
            #[cfg(all(target_os = "dross", not(feature = "turnip")))]
            cpu_instead(&b, "the renderer failed");
            #[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
            hold_uncertain("renderer initialization failed");
            #[cfg(not(target_os = "dross"))]
            std::process::exit(1);
        }
    };
    #[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
    let mut renderer = core::mem::ManuallyDrop::new(renderer);
    #[cfg(not(all(target_os = "dross", target_arch = "aarch64", feature = "turnip")))]
    let mut renderer = renderer;
    eprintln!("windowd graphics: {} source={}", renderer.device_name, option_env!("DROSS_SOURCE_SHA").unwrap_or("unrecorded"));
    let mut scanout = b.handle("scanout").map(|channel| {
        oscar_desktop_native::scanout::Scanout::acquire(channel).expect("exclusive scanout")
    });
    if let Some(output) = &scanout {
        assert_eq!(output.dimensions(), (width, height));
        let (pointer, bytes, pitch) = output.shared_memory();
        if let Err(error) = unsafe { renderer.import_output(pointer, bytes, pitch) } {
            eprintln!("windowd initialization: native scanout import failed: {error:#}");
            #[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
            hold_uncertain("unqualified scanout import failed");
            #[cfg(not(all(target_os = "dross", target_arch = "aarch64", feature = "turnip")))]
            {
            // No compositor submit has occurred. Still require the renderer's
            // bounded drain before dropping its device and restoring scanout.
            if let Err(error) = renderer.drain() {
                eprintln!("windowd initialization: drain uncertain: {error:#}; custody retained");
                loop { std::thread::park(); }
            }
            drop(renderer);
            if let Some(output) = &mut scanout {
                if let Err(error) = output.release() {
                    eprintln!("windowd initialization: firmware restore uncertain: {error:?}; custody retained");
                    loop { std::thread::park(); }
                }
            }
            drop(scanout);
            std::process::exit(1);
            }
        }
        eprintln!(
            "windowd scanout: CRTC{} starts at frame{}",
            output.index, output.frame
        );
    }
    let mut frame = Frame::new(logical_width, logical_height).expect("frame");
    // Windows are textures here, not the native runtime's fixed heap.
    let mut turns = Turns::default();
    #[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
    let report = b.handle("compositor-report");
    #[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
    let mut completed_presents = 0u64;
    #[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
    let mut ready = b.handle("compositor-ready");
    // Once no GPU comes back, the scene is composed on the CPU into the same scanout, and the desktop stays.
    #[cfg(not(all(target_os = "dross", target_arch = "aarch64", feature = "turnip")))]
    let mut cpu_composing = false;
    // Windows presented through their surfaces are read in place, not copied (desktop/gpu/ZERO-COPY.md): the frame
    // in flight's number, whose answers wait for it.
    #[cfg(not(all(target_os = "dross", target_arch = "aarch64", feature = "turnip")))]
    let mut in_place = (false, None::<u64>);
    let code = oscar_desktop_native::windowd::run_with_dimensions_step(b, TOTAL_PIXELS, (logical_width, logical_height), |server, display| {
        #[cfg(not(all(target_os = "dross", target_arch = "aarch64", feature = "turnip")))]
        if cpu_composing {
            if !server.is_dirty() {
                return Ok(());
            }
            let (canvas, damage) = server.render_damage();
            let Some(output) = &mut scanout else {
                display.present_damage(canvas, &damage);
                return Ok(());
            };
            // The scanout holds the renderer's B8G8R8A8, the canvas's own word; each logical pixel is scale x scale.
            let (at, bytes, pitch) = output.shared_memory();
            let (width, scale, pitch) = (canvas.width() as usize, scale as usize, pitch as usize);
            let pixels = canvas.pixels();
            for rect in damage.iter().map(|rect| rect.intersect(canvas.bounds())) {
                for y in rect.y as usize..rect.y as usize + rect.h as usize {
                    for x in rect.x as usize..rect.x as usize + rect.w as usize {
                        let pixel = pixels[y * width + x];
                        for row in y * scale..(y + 1) * scale {
                            for column in x * scale..(x + 1) * scale {
                                let index = row * pitch + column;
                                if (index + 1) * 4 <= bytes as usize {
                                    // SAFETY: within the scanout mapping this owner holds; nothing else writes it now.
                                    unsafe { (at as *mut u32).add(index).write_volatile(pixel) };
                                }
                            }
                        }
                    }
                }
            }
            output.present_ready()?;
            return Ok(());
        }
        #[cfg(not(all(target_os = "dross", target_arch = "aarch64", feature = "turnip")))]
        {
            if !in_place.0 && renderer.imports_host_memory() {
                display.read_in_place();
                in_place.0 = true;
            }
            if in_place.0 && !renderer.in_flight() {
                let mut direct = Vec::new();
                for surface in display.in_place_surfaces().to_vec() {
                    // SAFETY: windowd keeps the surface mapped while it is current, as it is now.
                    let imported = renderer.has_surface(surface.key)
                        || unsafe { renderer.import_surface(surface.key, surface.pointer, surface.bytes) }
                            .inspect_err(|error| eprintln!("windowd graphics: surface not read in place: {error:#}"))
                            .is_ok();
                    if imported {
                        direct.push((surface.window, surface.key, surface.width, surface.height));
                    } else {
                        display.not_in_place(server, surface.window);
                    }
                }
                frame.set_direct(&direct);
            }
        }
        #[cfg(not(all(target_os = "dross", target_arch = "aarch64", feature = "turnip")))]
        let was_in_flight = renderer.in_flight();
        let mut finished = false;
        let result = turns.run(&mut renderer, &mut frame, server, |pixels| {
            finished = true;
            if let Some(output) = &mut scanout {
                output.present_ready()?;
            } else {
                display.present_pixels(pixels, width);
            }
            #[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
            {
                completed_presents = completed_presents.saturating_add(1);
                if let Some(channel) = ready.take() {
                    // This callback follows the actual GPU completion/readback
                    // and display copy. FrameDone alone cannot authorize touch.
                    let bytes = qcom_platform::touch_ipc::ready_record(width, height, completed_presents)?;
                    dross_rt::sys::channel_write(channel, &bytes, &[])?;
                    dross_rt::sys::close(channel)?;
                }
            }
            Ok(())
        });
        #[cfg(not(all(target_os = "dross", target_arch = "aarch64", feature = "turnip")))]
        if in_place.0 {
            if !was_in_flight && (finished || renderer.in_flight()) {
                in_place.1 = Some(display.frame_submitted());
            }
            // A lost frame is over too: the old device keeps what it may still read until the process ends.
            if finished || result.is_err() {
                if let Some(number) = in_place.1.take() {
                    display.frame_done(number);
                }
            }
            if finished {
                let current: Vec<u64> = display.in_place_surfaces().iter().map(|s| s.key).collect();
                for key in renderer.surface_keys().into_iter().filter(|key| !current.contains(key)) {
                    let _ = renderer.forget_surface(key);
                }
            }
        }
        #[cfg(not(all(target_os = "dross", target_arch = "aarch64", feature = "turnip")))]
        if result.is_err() {
            // The GPU went away, as when its owner restarts (apple-agxd RESTART.md): start again on a new device
            // and draw everything, keeping every window. Without a GPU in time, it composes on the CPU instead.
            eprintln!("windowd graphics: the GPU was lost; starting again");
            let deadline = Instant::now() + Duration::from_secs(10);
            let fresh = loop {
                let attempt = if clockwise { Renderer::new_rotated(logical_width, logical_height, bus, None) }
                    else { Renderer::new_scaled(logical_width, logical_height, scale, bus, None) };
                match attempt {
                    Ok(mut fresh) => {
                        let imported = match &scanout {
                            Some(output) => {
                                let (pointer, bytes, pitch) = output.shared_memory();
                                unsafe { fresh.import_output(pointer, bytes, pitch) }
                            }
                            None => Ok(()),
                        };
                        match imported {
                            Ok(()) => break Some(fresh),
                            Err(error) => eprintln!("windowd graphics: scanout import after restart: {error:#}"),
                        }
                    }
                    Err(error) if Instant::now() >= deadline => {
                        eprintln!("windowd graphics: no GPU after restart: {error:#}");
                        break None;
                    }
                    Err(_) => {}
                }
                if Instant::now() >= deadline {
                    break None;
                }
                std::thread::sleep(Duration::from_millis(250));
            };
            let Some(fresh) = fresh else {
                if clockwise {
                    return result;
                }
                eprintln!("windowd graphics: no GPU; composing on the CPU");
                cpu_composing = true;
                // The CPU composes from the windows: each one read in place takes its surface first.
                display.materialize_all(server);
                in_place.0 = false;
                server.damage_everything();
                return Ok(());
            };
            // The old device is lost: it is left, not destroyed, and keeps whatever it may still name until the
            // process ends.
            let mut old = core::mem::replace(&mut renderer, fresh);
            old.abandon();
            drop(old);
            frame = Frame::new(logical_width, logical_height).map_err(|_| dross_rt::Error::NoResources)?;
            server.damage_everything();
            eprintln!("windowd graphics: {} again", renderer.device_name);
            return Ok(());
        }
        result
    });
    #[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
    if code != 0 { hold_uncertain(format_args!("window protocol ended with {code}")); }
    if let Some(output) = &scanout {
        eprintln!(
            "windowd scanout: CRTC{} ends at frame{}, {} completed flips",
            output.index, output.frame, output.presents
        );
    }
    // What's in flight is left to finish, briefly: a renderer dropped with it keeps all it may touch until exit.
    if let Err(error) = renderer.drain() {
        #[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
        hold_uncertain(format_args!("graphics completion uncertain: {error:#}"));
        #[cfg(not(all(target_os = "dross", target_arch = "aarch64", feature = "turnip")))]
        {
        eprintln!("windowd shutdown: graphics completion uncertain: {error:#}; custody retained");
        loop { std::thread::park(); }
        }
    }
    #[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
    unsafe { core::mem::ManuallyDrop::drop(&mut renderer); }
    #[cfg(not(all(target_os = "dross", target_arch = "aarch64", feature = "turnip")))]
    drop(renderer);
    if let Some(output) = &mut scanout {
        if let Err(error) = output.release() {
            eprintln!("windowd firmware restore: {error:?}");
            std::process::exit(1);
        }
        eprintln!("windowd firmware restore: completed");
    }
    drop(scanout);
    #[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
    {
        dross_native_vulkan::shutdown_finite();
        if let Some(report) = report {
            // Private finite-fixture receipt, sent only after real completed
            // presents, bounded drain, renderer retirement and CP/GMU stop.
            let mut bytes = [0u8; 16];
            bytes[..4].copy_from_slice(b"CPGM");
            bytes[4..12].copy_from_slice(&completed_presents.to_le_bytes());
            bytes[12..].copy_from_slice(&code.to_le_bytes());
            let _ = dross_rt::sys::channel_write(report, &bytes, &[]);
        }
    }
    std::process::exit(code);
}

/// Before it has used the display or the scanout: the CPU window server (`fallback/oscar-windowd`, from the
/// session) takes over with everything this one was given but the GPU's, and this one waits for it. With no
/// fallback, it exits as it did before there was one.
#[cfg(target_os = "dross")]
fn cpu_instead(b: &dross_rt::bootstrap::Bootstrap, why: impl std::fmt::Display) -> ! {
    use dross_rt::bootstrap::{Builder, spawn};
    let Some(image) = b.handle("fallback/oscar-windowd") else {
        eprintln!("windowd: {why}");
        std::process::exit(1);
    };
    eprintln!("windowd: {why}; composing on the CPU instead");
    let mut child = Builder::default();
    for (name, handle) in &b.handles {
        if !matches!(name.as_str(), "gpu" | "scanout" | "fallback/oscar-windowd")
            && name != dross_rt::protocol::gpu::VULKAN_DRIVER
            && name != dross_rt::protocol::gpu::FACTORY
        {
            child = child.handle(name, *handle);
        }
    }
    for (key, value) in &b.values {
        child = child.value(key, value);
    }
    match spawn(image, "oscar-windowd", child, u64::MAX) {
        Ok(process) => {
            let code = dross_rt::sys::process_wait(process, u64::MAX).unwrap_or(1);
            std::process::exit(code as i32)
        }
        Err(e) => {
            eprintln!("windowd: the CPU window server didn't start: {e:?}");
            std::process::exit(1)
        }
    }
}

#[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
fn hold_uncertain(reason: impl core::fmt::Display) -> ! {
    // This path can run before C stderr is ready, including an allocation
    // failure. Keep its receipt on the native console without allocating.
    use core::fmt::Write;
    struct Message { bytes: [u8; 1024], len: usize }
    impl Write for Message {
        fn write_str(&mut self, value: &str) -> core::fmt::Result {
            let mut end = value.len().min(self.bytes.len() - self.len);
            while !value.is_char_boundary(end) { end -= 1; }
            self.bytes[self.len..self.len + end].copy_from_slice(&value.as_bytes()[..end]);
            self.len += end;
            Ok(())
        }
    }
    let mut message = Message { bytes: [0; 1024], len: 0 };
    let _ = write!(message, "windowd: {reason}; renderer/owner custody retained until finite recovery");
    dross_rt::sys::log(core::str::from_utf8(&message.bytes[..message.len]).unwrap_or("windowd: uncertain owner retained"));
    // A yield-only park need not produce another LOG call or an idle CPU.
    // Flush this receipt before retaining the graph until the watchdog resets.
    dross_rt::sys::log_written();
    loop { dross_rt::sys::yield_now(); }
}
