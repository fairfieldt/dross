//! Finite native Quake window/presentation/input/resize/close acceptance.
use anyhow::{Result, anyhow, ensure};
use dross_rt::{
    Error, Handle,
    bootstrap::{Bootstrap, Builder},
    sys,
};
use oscar_desktop::protocol::{Input, Message, Packet};
use std::time::{Duration, Instant};
fn n<T>(r: Result<T, Error>) -> Result<T> {
    r.map_err(|e| anyhow!("native: {e:?}"))
}
fn send(input: Handle, event: Input) -> Result<()> {
    n(sys::channel_write(
        input,
        &Packet::new(0, 0, Message::Input(event))
            .encode()
            .map_err(|e| anyhow!("packet: {e:?}"))?,
        &[],
    ))
}
fn pointer(input: Handle, x: i32, y: i32, down: bool) -> Result<()> {
    send(input, Input::Pointer { x, y, down })
}
// Fixture-only link for the real Netstack3 loopback service. It has no NIC,
// PCI, DMA or external-network authority; local UDP stays inside Netstack3.
struct LoopbackNetwork {
    driver: Handle,
    process: Handle,
}
impl LoopbackNetwork {
    fn start(image: Handle, service: Handle) -> Result<Self> {
        let (driver, ethernet) = n(sys::channel_create())?;
        // Same OETH Info packet as the isolated native networking SDK fixture.
        let info = [
            b'O', b'E', b'T', b'H', 1, 0, 1, 0, 2, 0, 0, 0, 0, 2, 220, 5, 1, 0, 0, 0, 232, 3, 0, 0,
        ];
        n(sys::channel_write(driver, &info, &[]))?;
        let (ready, report) = n(sys::channel_create())?;
        let bootstrap = n(Builder::default()
            .handle("ethernet", ethernet)
            .handle("service", service)
            .handle("ready", report)
            .value("ip", "10.0.0.1")
            .value("prefix", "24")
            .send())?;
        let process = match sys::spawn(image, "quake-loopback-netd", Some(bootstrap), u64::MAX) {
            Ok(process) => process,
            Err(error) => {
                let _ = sys::close(bootstrap);
                let _ = sys::close(driver);
                let _ = sys::close(ready);
                return Err(anyhow!("start local netd: {error:?}"));
            }
        };
        let network = Self { driver, process };
        let mut bytes = [0u8; 64];
        let response = sys::channel_read(ready, &mut bytes, &mut [], sys::after_ms(10000));
        let _ = sys::close(ready);
        let (count, handles) = n(response)?;
        ensure!(count > 0 && handles == 0, "local netd did not report ready");
        println!("ok: real Netstack3 loopback ready without a physical NIC");
        Ok(network)
    }
}
impl Drop for LoopbackNetwork {
    fn drop(&mut self) {
        let _ = sys::close(self.driver);
        if sys::process_wait(self.process, sys::after_ms(3000)).is_err() {
            let _ = sys::process_terminate(self.process, 1);
            let _ = sys::process_wait(self.process, sys::after_ms(1000));
        }
        let _ = sys::close(self.process);
    }
}
fn main() -> Result<()> {
    let b = n(Bootstrap::read(Handle(1)))?;
    let _ = sys::close(Handle(1));
    let required = |name| b.handle(name).ok_or_else(|| anyhow!("missing {name}"));
    let _local_network = match (b.handle("netd-image"), b.handle("net-service")) {
        (Some(image), Some(service)) => Some(LoopbackNetwork::start(image, service)?),
        (None, None) => None,
        _ => {
            return Err(anyhow!(
                "local networking needs both netd-image and net-service"
            ));
        }
    };
    let (input, seat) = n(sys::channel_create())?;
    let (control, lifetime) = n(sys::channel_create())?;
    let (server, client) = n(sys::channel_create())?;
    let (observer, report) = n(sys::channel_create())?;
    let mut wb = Builder::default()
        .handle("display", required("display")?)
        .handle("scanout", required("scanout")?)
        .handle("input", seat)
        .handle("control", lifetime)
        .handle("client/quake", server);
    for key in [
        "width", "height", "stride", "format", "offset", "gpu-bus", "rotation",
    ] {
        if let Some(value) = b.value(key) {
            wb = wb.value(key, value);
        }
    }
    let environment = oscar_wgpu::native::graphics_environment(&b);
    let env: Vec<_> = environment.iter().map(String::as_str).collect();
    let windowd = n(sys::spawn_linux(
        required("windowd")?,
        &["oscar-windowd-gpu"],
        &env,
        Some(n(n(dross_rt::protocol::gpu::connections(&b, wb))?.send())?),
    ))?;
    let mut qb = Builder::default()
        .handle("window", client)
        .handle("observer", report);
    for key in ["server-image", "client-image"] {
        if let Some(handle) = b.handle(key) {
            qb = qb.handle(key, handle);
        }
    }
    for (key, value) in &b.values {
        qb = qb.value(key, value);
    }
    if b.value("server").is_none() {
        qb = qb.value("demo", "demo1");
    }
    let quake = n(sys::spawn_linux(
        required("quake-image")?,
        &["oscar-quake-wgpu"],
        &env,
        Some(n(n(dross_rt::protocol::gpu::connections(&b, qb))?.send())?),
    ))?;
    let mut stage = 0;
    let mut stage_frame = 0;
    let mut reports = 0;
    let mut input_seen = false;
    let mut movement_start = (0f32, 0f32);
    let local_game = b.handle("server-image").is_some();
    let deadline = Instant::now() + Duration::from_secs(40);
    while stage < 4 {
        ensure!(
            Instant::now() < deadline,
            "Quake native acceptance timeout at stage {stage}"
        );
        let mut data = [0u8; 32];
        let (nbytes, nh) =
            match sys::channel_read(observer, &mut data, &mut [], sys::after_ms(1000)) {
                Ok(value) => value,
                Err(Error::TimedOut | Error::ShouldWait) => continue,
                Err(error) => return Err(anyhow!("observer: {error:?}")),
            };
        ensure!(nbytes == 32 && nh == 0, "malformed Quake observation");
        let at = |i| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
        let frame = at(0);
        let width = at(4);
        let height = at(8);
        let world = at(12) != 0;
        let visible = at(16) != 0;
        input_seen |= at(20) >= 2;
        let position = (
            f32::from_le_bytes(data[24..28].try_into().unwrap()),
            f32::from_le_bytes(data[28..32].try_into().unwrap()),
        );
        reports += 1;
        if !world || !visible {
            continue;
        }
        match stage {
            0 if frame >= 20 => {
                println!("ok: Quake native GPU world pixels and FrameDone at {width}x{height}");
                let x = 78 + width as i32 + 5;
                let y = 42 + height as i32 + 26;
                pointer(input, x, y, false)?;
                pointer(input, x, y, true)?;
                pointer(input, x + 61, y + 33, true)?;
                pointer(input, x + 61, y + 33, false)?;
                stage = 1;
                stage_frame = frame;
            }
            1 if width == 701 && height == 433 && frame > stage_frame + 8 => {
                println!("ok: Quake native odd-width resize and reimport {width}x{height}");
                send(
                    input,
                    Input::KeyboardState {
                        modifiers: 0,
                        keys: [26, 0, 0, 0, 0, 0],
                    },
                )?;
                movement_start = position;
                stage = 2;
                stage_frame = frame;
            }
            2 if frame > stage_frame + 20 => {
                if local_game {
                    let distance = ((position.0 - movement_start.0).powi(2)
                        + (position.1 - movement_start.1).powi(2))
                    .sqrt();
                    ensure!(
                        distance > 8.,
                        "native forward key did not move server player: {distance}"
                    );
                    println!(
                        "ok: Quake native input moved authoritative player {distance:.1} units"
                    );
                }
                send(
                    input,
                    Input::KeyboardState {
                        modifiers: 0,
                        keys: [0; 6],
                    },
                )?;
                let x = 78 + width as i32 + 5;
                let y = 42 + height as i32 + 26;
                pointer(input, x, y, false)?;
                pointer(input, x, y, true)?;
                pointer(input, x - 61, y - 33, true)?;
                pointer(input, x - 61, y - 33, false)?;
                stage = 3;
                stage_frame = frame;
            }
            3 if width == 640 && height == 400 && frame > stage_frame + 8 => {
                ensure!(input_seen, "Quake received no trusted native input");
                let x = 78 + width as i32 + 6 - 13;
                let y = 54;
                pointer(input, x, y, false)?;
                pointer(input, x, y, true)?;
                pointer(input, x, y, false)?;
                stage = 4;
            }
            _ => {}
        }
    }
    let status = n(sys::process_wait(quake, sys::after_ms(5000)))?;
    ensure!(status == 0, "Quake exit {status}");
    let _ = sys::close(quake);
    let _ = sys::close(observer);
    // Keep the seat alive until windowd observes its supervisor's shutdown.
    // Closing input first races that normal shutdown with a seat disconnect.
    let _ = sys::close(control);
    let status = n(sys::process_wait(windowd, sys::after_ms(5000)))?;
    ensure!(status == 0, "windowd exit {status}");
    let _ = sys::close(input);
    let _ = sys::close(windowd);
    println!(
        "ok: QUAKE WGPU NATIVE ACCEPTANCE: {reports} acknowledged frames, real world pixels, input, two resizes, close and firmware restore"
    );
    Ok(())
}
