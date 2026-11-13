//! Linux-compat windowd adapter using native OSCR channels and Vulkan/RADV.
//! A supplied scanout capability imports native staging memory and page-flips;
//! otherwise completed graphics copy to the firmware framebuffer.
#[cfg(not(target_os = "dross"))]
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
use oscar_desktop_gpu::{Frame, Renderer, TOTAL_PIXELS, Turns};
#[path = "../power.rs"]
mod power;
fn main() {
    #[cfg(target_os = "dross")]
    let b = oscar_desktop_gpu::provider::take_bootstrap().expect("windowd bootstrap");
    #[cfg(not(target_os = "dross"))]
    let b = {
        let b = Bootstrap::read(Handle(1)).expect("windowd bootstrap");
        let _ = sys::close(Handle(1));
        b
    };
    #[cfg(target_os = "dross")]
    oscar_desktop_gpu::provider::initialize(&b).expect("native compositor GPU connection");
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
    let mut renderer = match renderer {
        Ok(r) => r,
        Err(e) => {
            eprintln!("windowd graphics: {e:#}");
            std::process::exit(1);
        }
    };
    eprintln!("windowd graphics: {} source={}", renderer.device_name, option_env!("DROSS_SOURCE_SHA").unwrap_or("unrecorded"));
    let mut scanout = b.handle("scanout").map(|channel| {
        oscar_desktop_native::scanout::Scanout::acquire(channel).expect("exclusive scanout")
    });
    if let Some(output) = &scanout {
        assert_eq!(output.dimensions(), (width, height));
        let (pointer, bytes, pitch) = output.shared_memory();
        if let Err(error) = unsafe { renderer.import_output(pointer, bytes, pitch) } {
            eprintln!("windowd initialization: native scanout import failed: {error:#}");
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
        eprintln!(
            "windowd scanout: CRTC{} starts at frame{}",
            output.index, output.frame
        );
    }
    let mut frame = Frame::new(logical_width, logical_height).expect("frame");
    // Windows are textures here, not the native runtime's fixed heap.
    let mut turns = Turns::default();
    let code = oscar_desktop_native::windowd::run_with_dimensions_step(b, TOTAL_PIXELS, (logical_width, logical_height), |server, display| {
        turns.run(&mut renderer, &mut frame, server, |pixels| {
            if let Some(output) = &mut scanout {
                output.present_ready()?;
            } else {
                display.present_pixels(pixels, width);
            }
            Ok(())
        })
    });
    if let Some(output) = &scanout {
        eprintln!(
            "windowd scanout: CRTC{} ends at frame{}, {} completed flips",
            output.index, output.frame, output.presents
        );
    }
    // What's in flight is left to finish, briefly: a renderer dropped with it keeps all it may touch until exit.
    if let Err(error) = renderer.drain() {
        eprintln!("windowd shutdown: graphics completion uncertain: {error:#}; custody retained");
        loop { std::thread::park(); }
    }
    drop(renderer);
    if let Some(output) = &mut scanout {
        if let Err(error) = output.release() {
            eprintln!("windowd firmware restore: {error:?}");
            std::process::exit(1);
        }
        eprintln!("windowd firmware restore: completed");
    }
    drop(scanout);
    std::process::exit(code);
}
