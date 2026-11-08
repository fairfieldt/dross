//! Finite native-window acceptance: import, FrameDone, real resize input, close,
//! and acknowledged restoration of firmware scanout by GPU windowd.
use anyhow::{Result, anyhow, ensure};
use dross_rt::{
    Error, Handle,
    bootstrap::{Bootstrap, Builder},
    sys,
};
use oscar_desktop::protocol::{Input, Message, Packet};
use oscar_desktop_native::window::{Event, Window};
use oscar_wgpu::{Renderer, native};
use std::time::{Duration, Instant};
fn n<T>(r: Result<T, Error>) -> Result<T> {
    r.map_err(|e| anyhow!("native: {e:?}"))
}
fn pointer(input: Handle, x: i32, y: i32, down: bool) -> Result<()> {
    n(sys::channel_write(
        input,
        &Packet::new(0, 0, Message::Input(Input::Pointer { x, y, down }))
            .encode()
            .map_err(|e| anyhow!("input: {e:?}"))?,
        &[],
    ))
}
fn main() -> Result<()> {
    let b = n(Bootstrap::read(Handle(1)))?;
    let _ = sys::close(Handle(1));
    let required = |name| b.handle(name).ok_or_else(|| anyhow!("missing {name}"));
    let (input, seat) = n(sys::channel_create())?;
    let (control, lifetime) = n(sys::channel_create())?;
    let (server, client) = n(sys::channel_create())?;
    let mut boot = Builder::default()
        .handle("display", required("display")?)
        .handle("scanout", required("scanout")?)
        .handle("input", seat)
        .handle("control", lifetime)
        .handle("client/scene", server);
    for key in [
        "width", "height", "stride", "format", "offset", "gpu-bus", "rotation",
    ] {
        if let Some(value) = b.value(key) {
            boot = boot.value(key, value);
        }
    }
    let mut environment: Vec<String> = [
        "LD_LIBRARY_PATH",
        "LD_PRELOAD",
        "VK_DRIVER_FILES",
    ]
    .iter()
    .filter_map(|k| b.value(k).map(|v| format!("{k}={v}")))
    .collect();
    environment.push("DROSS_BOOTSTRAP=1".into());
    let env: Vec<_> = environment.iter().map(String::as_str).collect();
    let process = n(sys::spawn_linux(
        required("windowd")?,
        &["oscar-windowd-gpu"],
        &env,
        Some(n(n(dross_rt::protocol::gpu::connections(&b, boot))?.send())?),
    ))?;
    let mut window = n(Window::open(client, 480, 320, "3D"))?;
    n(window.set_resizable(240, 160))?;
    let mut gpu = Renderer::new(b.value_u64("gpu-bus").map(|v| v as u32))?;
    let (pointer_, bytes) = window.shared_memory();
    let mut output = unsafe { native::import(&gpu.device, pointer_, bytes, 480, 320)? };
    let mut frames = 0;
    let mut acknowledged = 0;
    let mut resized = 0;
    // Window starts at (78,42). Drive its bottom-right border through trusted
    // seat input, exercising windowd's real Configure/Memory protocol.
    let sizes = [(480, 320), (513, 337), (320, 480), (480, 320)];
    for &(width, height) in &sizes {
        if window.dimensions() != (width, height) {
            let (old_w, old_h) = window.dimensions();
            let x = 78 + old_w as i32 + 5;
            let y = 42 + old_h as i32 + 26;
            pointer(input, x, y, false)?;
            pointer(input, x, y, true)?;
            pointer(
                input,
                x + width as i32 - old_w as i32,
                y + height as i32 - old_h as i32,
                true,
            )?;
            pointer(
                input,
                x + width as i32 - old_w as i32,
                y + height as i32 - old_h as i32,
                false,
            )?;
        }
        let deadline = Instant::now() + Duration::from_secs(8);
        let goal = acknowledged + 8;
        while acknowledged < goal {
            ensure!(
                Instant::now() < deadline,
                "window frame/resize timeout at {width}x{height}"
            );
            for _ in 0..32 {
                match window.poll(0) {
                    Ok(Some(Event::Resized { width, height })) => {
                        gpu.resize(width, height)?;
                        let (p, bytes) = window.shared_memory();
                        output = unsafe { native::import(&gpu.device, p, bytes, width, height)? };
                        resized += 1;
                        println!("ok: native Configure and reimport {width}x{height}");
                    }
                    Ok(Some(Event::Close)) => return Err(anyhow!("unexpected close")),
                    Ok(_) => {}
                    Err(Error::ShouldWait | Error::TimedOut) => break,
                    Err(e) => return Err(anyhow!("window: {e:?}")),
                }
            }
            if window.can_present() && window.dimensions() == (width, height) {
                if frames > acknowledged {
                    acknowledged += 1;
                }
                if acknowledged == goal {
                    break;
                }
                gpu.render(0., Some(&output))?;
                // Verify the actual native destination, including the tight rows.
                let (p, _) = window.shared_memory();
                let pixels: Vec<_> = (0..width as usize * height as usize)
                    .map(|i| unsafe { p.cast::<u32>().add(i).read_volatile() })
                    .collect();
                gpu.check(&pixels)?;
                n(window.present_ready())?;
                frames += 1;
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        println!("ok: {width}x{height} imported pixels and 8 FrameDone acknowledgements");
    }
    ensure!(resized == 3, "expected 3 Configure events, got {resized}");
    // Let the scene remain visible for a physical capture.
    std::thread::sleep(Duration::from_secs(3));
    let x = 78 + window.dimensions().0 as i32 + 6 - 13;
    let y = 42 + 12;
    pointer(input, x, y, false)?;
    pointer(input, x, y, true)?;
    pointer(input, x, y, false)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        ensure!(Instant::now() < deadline, "close event timeout");
        match window.poll(sys::after_ms(100)) {
            Ok(Some(Event::Close)) => break,
            Ok(_) => {}
            Err(Error::TimedOut | Error::ShouldWait) => {}
            Err(e) => return Err(anyhow!("close: {e:?}")),
        }
    }
    drop(output);
    drop(gpu);
    drop(window);
    // Keep the seat alive until windowd observes its supervisor closing.
    let _ = sys::close(control);
    let status = n(sys::process_wait(process, sys::after_ms(5000)))?;
    ensure!(status == 0, "windowd exit {status}");
    let _ = sys::close(input);
    let _ = sys::close(process);
    println!(
        "ok: WGPU NATIVE ACCEPTANCE: {frames} GPU frames, {acknowledged} FrameDone, {resized} resizes, close, firmware restore"
    );
    Ok(())
}
