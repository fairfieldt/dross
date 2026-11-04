//! Private, bounded compositor pause/reacquire fixture. No platform sleep or
//! GPU-engine cycle is requested. Both application connections stay alive.
use anyhow::{Result, anyhow, ensure};
use dross_rt::{
    Error, Handle,
    bootstrap::{Bootstrap, Builder},
    sys,
};
use oscar_desktop::protocol::{Input, Key, Message, Mods, Packet};
use oscar_desktop_gpu::power_protocol::{Operation, Reply, Request, State};
use oscar_desktop_native::window::{Event, Window};

fn native<T>(result: Result<T, Error>) -> Result<T> {
    result.map_err(|error| anyhow!("window power check: {error:?}"))
}
fn command(channel: Handle, request: Request) -> Result<Reply> {
    native(sys::channel_write(channel, &request.encode(), &[]))?;
    let mut bytes = [0; 64];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    let (n, count) = native(sys::channel_read(
        channel,
        &mut bytes,
        &mut handles,
        sys::after_ms(5000),
    ))?;
    for &handle in &handles[..count] {
        let _ = sys::close(handle);
    }
    ensure!(count == 0, "power reply carried capabilities");
    let reply = Reply::decode(&bytes[..n]).ok_or_else(|| anyhow!("malformed power reply"))?;
    ensure!(
        reply.request == request && reply.status == 0,
        "power request failed: {reply:?}"
    );
    Ok(reply)
}
fn draw(window: &mut Window, width: usize, height: usize, color: u32) -> Result<()> {
    let (pixels, bytes) = window.shared_memory();
    ensure!(
        bytes >= (width * height * 4) as u64,
        "short application surface"
    );
    let pixels = unsafe { std::slice::from_raw_parts_mut(pixels.cast::<u32>(), width * height) };
    for (i, pixel) in pixels.iter_mut().enumerate() {
        *pixel = if (i % width / 16 + i / width / 16) % 2 == 0 {
            color
        } else {
            0xd0d9c0
        };
    }
    native(window.present_ready())
}
fn frame_done(window: &mut Window) -> Result<()> {
    let end = sys::after_ms(3000);
    while !window.can_present() {
        native(window.poll(end))?;
        ensure!(
            sys::clock() < end,
            "application frame acknowledgement timed out"
        );
    }
    Ok(())
}
fn main() -> Result<()> {
    let b = native(Bootstrap::read(Handle(1)))?;
    let _ = sys::close(Handle(1));
    let required = |name| b.handle(name).ok_or_else(|| anyhow!("missing {name}"));
    let (input, seat) = native(sys::channel_create())?;
    let (control, lifetime) = native(sys::channel_create())?;
    let (first, client1) = native(sys::channel_create())?;
    let (second, client2) = native(sys::channel_create())?;
    let (power, owner) = native(sys::channel_create())?;
    let mut boot = Builder::default()
        .handle("display", required("display")?)
        .handle("scanout", required("scanout")?)
        .handle("input", seat)
        .handle("control", lifetime)
        .handle("power", owner)
        .handle("client/first", first)
        .handle("client/second", second);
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
        "GPUD_SOCKET",
    ]
    .iter()
    .filter_map(|key| b.value(key).map(|value| format!("{key}={value}")))
    .collect();
    environment.push("DROSS_BOOTSTRAP=1".into());
    let environment: Vec<&str> = environment.iter().map(String::as_str).collect();
    let child = native(boot.send())?;
    let process = native(sys::spawn_linux(
        required("windowd-gpu")?,
        &["oscar-windowd-gpu"],
        &environment,
        Some(child),
    ))?;
    let mut terminal = native(Window::open(client1, 440, 300, "Retained terminal"))?;
    let mut notes = native(Window::open(client2, 320, 200, "Retained notes"))?;
    draw(&mut terminal, 440, 300, 0x287caf)?;
    draw(&mut notes, 320, 200, 0xb86b32)?;
    frame_done(&mut terminal)?;
    frame_done(&mut notes)?;
    for cycle in 0..2u64 {
        let pause = Request {
            operation: Operation::Pause,
            sequence: cycle * 2 + 1,
        };
        let paused = command(power, pause)?;
        ensure!(
            paused.state == State::Paused && paused.generation == cycle + 1,
            "pause state mismatch: {paused:?}"
        );
        ensure!(
            command(power, pause)? == paused,
            "pause replay changed acknowledgement"
        );
        // Same shared surfaces and channels: CPU-side clients remain responsive
        // while no compositor renderer or display lease exists.
        draw(&mut terminal, 440, 300, 0x287caf + cycle as u32)?;
        draw(&mut notes, 320, 200, 0xb86b32 + cycle as u32)?;
        frame_done(&mut terminal)?;
        frame_done(&mut notes)?;
        let packet = Packet::new(
            0,
            0,
            Message::Input(Input::Key {
                key: Key::Character('x'),
                mods: Mods(0),
            }),
        );
        native(sys::channel_write(
            input,
            &packet
                .encode()
                .map_err(|error| anyhow!("input: {error:?}"))?,
            &[],
        ))?;
        let end = sys::after_ms(3000);
        let mut key_seen = false;
        while !key_seen && sys::clock() < end {
            key_seen = matches!(
                native(notes.poll(end))?,
                Some(Event::Input(Input::Key {
                    key: Key::Character('x'),
                    ..
                }))
            );
        }
        ensure!(key_seen, "same focused application lost input while paused");
        let resume = Request {
            operation: Operation::Resume,
            sequence: cycle * 2 + 2,
        };
        let running = command(power, resume)?;
        ensure!(
            running.state == State::Running && running.generation == cycle + 2,
            "resume state mismatch: {running:?}"
        );
        ensure!(
            command(power, resume)? == running,
            "resume replay changed acknowledgement"
        );
    }
    drop(terminal);
    drop(notes);
    let _ = sys::close(control);
    let status = native(sys::process_wait(process, sys::after_ms(5000)))?;
    ensure!(status == 0, "GPU window server exited {status}");
    let _ = sys::close(input);
    let _ = sys::close(power);
    println!(
        "ok: same window clients retained through two display pause/resume cycles, idempotent requests, repaint and final firmware restore acknowledged"
    );
    Ok(())
}
