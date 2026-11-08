//! Bounded physical presentation fixture. Its caller supplies the private
//! display/input capabilities and the exact GPU window server image.
use anyhow::{Result, anyhow, ensure};
use dross_rt::{Error, Handle, bootstrap::{Bootstrap, Builder}, sys};
use oscar_desktop::protocol::{Input, Message, Packet};
use oscar_desktop_native::window::{Event, Window};

fn native<T>(result: Result<T, Error>) -> Result<T> {
    result.map_err(|e| anyhow!("native display check: {e:?}"))
}
fn main() -> Result<()> {
    let b = native(Bootstrap::read(Handle(1)))?;
    let _ = sys::close(Handle(1));
    let required = |name| b.handle(name).ok_or_else(|| anyhow!("missing {name}"));
    let (input, seat) = native(sys::channel_create())?;
    let (control, lifetime) = native(sys::channel_create())?;
    let (first, client1) = native(sys::channel_create())?;
    let (second, client2) = native(sys::channel_create())?;
    let mut boot = Builder::default()
        .handle("display", required("display")?)
        .handle("scanout", required("scanout")?)
        .handle("input", seat).handle("control", lifetime)
        .handle("client/first", first).handle("client/second", second);
    for key in ["width", "height", "stride", "format", "offset", "gpu-bus", "rotation"] {
        if let Some(value) = b.value(key) { boot = boot.value(key, value); }
    }
    let mut environment: Vec<String> = ["LD_LIBRARY_PATH", "LD_PRELOAD", "VK_DRIVER_FILES"]
        .iter().filter_map(|k| b.value(k).map(|v| format!("{k}={v}"))).collect();
    environment.push("DROSS_BOOTSTRAP=1".into());
    let environment: Vec<&str> = environment.iter().map(String::as_str).collect();
    let child = native(native(dross_rt::protocol::gpu::connections(&b, boot))?.send())?;
    let process = native(sys::spawn_linux(required("windowd-gpu")?, &["oscar-windowd-gpu"], &environment, Some(child)))?;
    let mut a = native(Window::open(client1, 440, 300, "Terminal"))?;
    let mut c = native(Window::open(client2, 320, 200, "Notes"))?;
    let mut acknowledgements = 0;
    let mut pending = [false; 2];
    let mut pointer_seen = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    let mut frame = 0u32;
    while std::time::Instant::now() < deadline {
        for (index, (window, width, height, color)) in [(&mut a, 440, 300, 0x287caf), (&mut c, 320, 200, 0xb86b32)].into_iter().enumerate() {
            while let Ok(event) = window.poll(0) {
                pointer_seen |= matches!(event, Some(Event::Input(Input::Pointer { .. })));
            }
            if window.can_present() {
                acknowledgements += u32::from(pending[index]);
                let (pixels, bytes) = window.shared_memory();
                ensure!(bytes >= width * height * 4, "short window memory");
                // CPU application pixels; the window server does the GPU composition.
                let pixels = unsafe { std::slice::from_raw_parts_mut(pixels.cast::<u32>(), (width * height) as usize) };
                for y in 0..height as u32 {
                    for x in 0..width as u32 {
                        pixels[(y * width as u32 + x) as usize] = if (x / 24 + y / 24 + frame / 12).is_multiple_of(2) { color } else { 0xe0d090 };
                    }
                }
                native(window.present_ready())?;
                pending[index] = true;
            }
        }
        let x = 90 + (frame % 180) as i32;
        let packet = Packet::new(0, 0, Message::Input(Input::Pointer { x, y: 160, down: false }));
        native(sys::channel_write(input, &packet.encode().map_err(|e| anyhow!("input packet: {e:?}"))?, &[]))?;
        frame += 1;
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    ensure!(acknowledgements >= 20, "too few completed window frames: {acknowledgements}");
    ensure!(pointer_seen, "trusted input did not reach either window");
    drop(a);
    drop(c);
    let _ = sys::close(control);
    let status = native(sys::process_wait(process, sys::after_ms(3000)))?;
    ensure!(status == 0, "GPU window server exited {status}");
    println!("ok: {acknowledgements} window frames, GPU composition, physical scanout and acknowledged firmware restore");
    Ok(())
}
