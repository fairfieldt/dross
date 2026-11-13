//! Linux-compat windowd adapter using native OSCR channels and Vulkan/RADV.
//! A supplied scanout capability imports native staging memory and page-flips;
//! otherwise completed graphics copy to the firmware framebuffer.
#[cfg(not(target_os = "dross"))]
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
use oscar_desktop_gpu::{Frame, Renderer, TOTAL_PIXELS, Turns};
#[path = "../power.rs"]
mod power;
fn main() {
    #[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
    {
        dross_rt::sys::log("windowd: native TU startup reached\n");
        dross_c_runtime::link();
        dross_rt::sys::log("windowd: C runtime initialized\n");
    }
    #[cfg(all(target_os = "dross", not(target_arch = "aarch64")))]
    let b = dross_native_mesa::take_bootstrap().expect("windowd bootstrap");
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    let b = dross_native_vulkan::take_bootstrap().expect("windowd bootstrap");
    #[cfg(not(target_os = "dross"))]
    let b = {
        let b = Bootstrap::read(Handle(1)).expect("windowd bootstrap");
        let _ = sys::close(Handle(1));
        b
    };
    #[cfg(all(target_os = "dross", not(target_arch = "aarch64")))]
    dross_native_mesa::initialize(&b).expect("native compositor GPU connection");
    #[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
    {
        dross_rt::sys::log("windowd: bootstrap received\n");
        std::panic::set_hook(Box::new(|info| {
            hold_uncertain(format_args!("panic {info}"));
        }));
        assert!(b.handle("power").is_none(), "TU runtime power handoff is not qualified");
        assert!(b.handle("scanout").is_none(), "TU currently presents through the firmware display capability");
        arm_hand_back(&b);
        dross_native_turnip::on_park(hand_back);
    }
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    if let Err(error) = dross_native_vulkan::initialize(&b) {
        #[cfg(feature = "turnip")]
        {
            hand_back();
            hold_uncertain(format_args!("GPU initialization failed: {error}"));
        }
        #[cfg(not(feature = "turnip"))]
        panic!("native compositor GPU connection: {error}");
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
            #[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
            {
                hand_back();
                hold_uncertain("renderer initialization failed");
            }
            #[cfg(not(all(target_os = "dross", target_arch = "aarch64", feature = "turnip")))]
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
    let code = oscar_desktop_native::windowd::run_with_dimensions_step(b, TOTAL_PIXELS, (logical_width, logical_height), |server, display| {
        turns.run(&mut renderer, &mut frame, server, |pixels| {
            if let Some(output) = &mut scanout {
                output.present_ready()?;
            } else {
                display.present_pixels(pixels, width);
            }
            #[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
            {
                completed_presents = completed_presents.saturating_add(1);
                if let Some(channel) = ready.take() {
                    // Past the first frame, the window is the GPU route's: nothing is handed back after this.
                    disarm_hand_back();
                    // This callback follows the actual GPU completion/readback
                    // and display copy. FrameDone alone cannot authorize touch.
                    let bytes = qcom_platform::touch_ipc::ready_record(width, height, completed_presents)?;
                    dross_rt::sys::channel_write(channel, &bytes, &[])?;
                    dross_rt::sys::close(channel)?;
                }
            }
            Ok(())
        })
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

/// The session's `fallback` channel and the window server's own handles (display, seat, control, clients), kept
/// until its first frame. Any failure before that, including the GPU owner having to hold its custody, hands them
/// back so the session can start the CPU window server; the GPU and all this process holds of it stay here.
#[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
static HAND_BACK: std::sync::Mutex<Option<(dross_rt::Handle, String, Vec<dross_rt::Handle>)>> =
    std::sync::Mutex::new(None);
#[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
fn arm_hand_back(b: &dross_rt::bootstrap::Bootstrap) {
    let Some(fallback) = b.handle("fallback") else { return };
    let mut text = String::from("FALLBACK");
    let mut handles = Vec::new();
    for (name, handle) in &b.handles {
        let window = matches!(name.as_str(), "display" | "input" | "control" | "launcher" | "status" | "power" | "scanout")
            || name.starts_with("client/");
        // A message carries at most 64 handles (dross_abi::MSG_HANDLES) and the session reads 512 bytes.
        if window && handles.len() < 64 && text.len() + name.len() < 500 {
            text.push('\n');
            text.push_str(name);
            handles.push(*handle);
        }
    }
    if let Ok(mut slot) = HAND_BACK.lock() {
        *slot = Some((fallback, text, handles));
    }
    // The session asks for the window back (STOP) when no first frame comes in time; this thread hears it whatever
    // the GPU start is doing. After the first frame the channel is closed and the thread ends.
    let _ = std::thread::Builder::new().name("windowd-handback".into()).spawn(move || {
        let mut request = [0u8; 4];
        if dross_rt::sys::channel_read(fallback, &mut request, &mut [], dross_rt::FOREVER) == Ok((4, 0))
            && &request == b"STOP"
        {
            hand_back();
        }
    });
}
#[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
fn disarm_hand_back() {
    if let Ok(mut slot) = HAND_BACK.lock() {
        if let Some((fallback, _, _)) = slot.take() {
            let _ = dross_rt::sys::close(fallback);
        }
    }
}
#[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
fn hand_back() {
    let Some((fallback, text, handles)) = HAND_BACK.lock().ok().and_then(|mut slot| slot.take()) else { return };
    match dross_rt::sys::channel_write(fallback, text.as_bytes(), &handles) {
        Ok(()) => dross_rt::sys::log("windowd: window handles handed back for the CPU window server\n"),
        Err(_) => dross_rt::sys::log("windowd: window handles could not be handed back\n"),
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
    // Before the first frame, the session falls back to the CPU window server; after it, this changes nothing.
    hand_back();
    dross_rt::sys::log(core::str::from_utf8(&message.bytes[..message.len]).unwrap_or("windowd: uncertain owner retained"));
    // A yield-only park need not produce another LOG call or an idle CPU.
    // Flush this receipt before retaining the graph until the watchdog resets.
    dross_rt::sys::log_written();
    loop { dross_rt::sys::yield_now(); }
}
