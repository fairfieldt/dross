//! Own a native Quake renderer and local CPU server.
#![no_std]
#![no_main]
extern crate alloc;
#[cfg(target_arch = "aarch64")]
#[path = "../../native/src/session_spawn_native.rs"]
mod native_spawn;
use alloc::format;
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
use alloc::{string::String, vec::Vec};
use dross_rt::{
    Error, Handle,
    bootstrap::{Bootstrap, Builder},
    println, sys,
};
#[cfg(not(target_arch = "aarch64"))]
use dross_rt::bootstrap;
type Result<T> = core::result::Result<T, Error>;

fn require(ok: bool) -> Result<()> {
    if ok { Ok(()) } else { Err(Error::InvalidArgs) }
}
fn image(b: &Bootstrap, name: &str) -> Result<Handle> {
    b.handle(name).ok_or(Error::NotFound)
}
fn hosted(image: Handle, name: &str, boot: Builder, environment: &[&str]) -> Result<Handle> {
    let boot = boot.send()?;
    match sys::spawn_linux(image, &[name], environment, Some(boot)) {
        Ok(process) => Ok(process),
        Err(error) => {
            let _ = sys::close(boot);
            Err(error)
        }
    }
}
fn hold(why: &str) -> ! {
    println!("Quake session: {why}; retaining children until system recovery");
    let word = core::sync::atomic::AtomicU32::new(0);
    loop {
        let _ = sys::park(&word, 0, dross_rt::FOREVER);
    }
}

struct Server {
    process: Handle,
    control: Handle,
}
impl Server {
    fn stop(&mut self) -> Result<()> {
        if self.process.0 == 0 {
            return Ok(());
        }
        let _ = sys::channel_write(self.control, b"stop", &[]);
        let _ = sys::close(self.control);
        self.control = Handle(0);
        let result = sys::process_wait(self.process, sys::after_ms(5000));
        if result.is_err() {
            // The server owns only CPU state, never GPU backing.
            let _ = sys::process_terminate(self.process, 1);
            if sys::process_wait(self.process, sys::after_ms(2000)).is_err() {
                hold("CPU server did not reap");
            }
        }
        let _ = sys::close(self.process);
        self.process = Handle(0);
        require(result? == 0)
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        if let Err(e) = self.stop() {
            println!("Quake server cleanup: {e:?}");
        }
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
struct Graphics {
    process: Handle,
}
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
impl Graphics {
    fn stop(&mut self) -> Result<()> {
        if self.process.0 == 0 {
            return Ok(());
        }
        // Client exit closes its sole endpoint. The service drains its GPU before
        // exiting. Never kill it to make a launcher shutdown appear successful.
        let status = sys::process_wait(self.process, sys::after_ms(35_000))
            .unwrap_or_else(|_| hold("graphics service did not drain"));
        let _ = sys::close(self.process);
        self.process = Handle(0);
        require(status == 0)
    }
}
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
impl Drop for Graphics {
    fn drop(&mut self) {
        if let Err(e) = self.stop() {
            println!("Quake graphics cleanup: {e:?}");
        }
    }
}

struct Client {
    process: Handle,
    control: Handle,
}
impl Client {
    fn finish(&mut self, status: i64) -> Result<()> {
        let _ = sys::close(self.process);
        let _ = sys::close(self.control);
        self.process = Handle(0);
        self.control = Handle(0);
        require(status == 0)
    }
    fn stop(&mut self) -> Result<()> {
        if self.process.0 == 0 {
            return Ok(());
        }
        let _ = sys::channel_write(self.control, b"quit", &[]);
        let status = sys::process_wait(self.process, sys::after_ms(5000))
            .unwrap_or_else(|_| hold("native client did not acknowledge close"));
        self.finish(status)
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        if let Err(e) = self.stop() {
            println!("Quake client cleanup: {e:?}");
        }
    }
}

fn read(channel: Handle, packet: &mut [u8]) -> Result<Option<usize>> {
    match sys::channel_read(channel, packet, &mut [], 0) {
        Ok((n, 0)) => Ok(Some(n)),
        Ok(_) => Err(Error::InvalidArgs),
        Err(Error::TimedOut | Error::ShouldWait | Error::PeerClosed) => Ok(None),
        Err(e) => Err(e),
    }
}

fn run(bootstrap: Handle) -> Result<()> {
    let b = Bootstrap::read(bootstrap)?;
    sys::close(bootstrap)?;
    for required in ["files", "window", "client-image"] {
        image(&b, required)?;
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    image(&b, "graphics-image")?;
    // The default path is a real local game. A demo is also useful for finite
    // correctness acceptance, and doesn't need a dedicated server.
    let mut server = None;
    let mut address = None;
    if b.value("demo").is_none() {
        image(&b, "network")?;
        let bind = b.value("server-bind").unwrap_or("127.0.0.1");
        let ip: core::net::Ipv4Addr = bind.parse().map_err(|_| Error::InvalidArgs)?;
        require(ip.is_loopback())?;
        let (ready, send_ready) = sys::channel_create()?;
        let (control, server_control) = sys::channel_create()?;
        let process = hosted(
            image(&b, "server-image")?,
            "oscar-quakeserver",
            Builder::default()
                .handle("ready", send_ready)
                .handle("control", server_control)
                .value("quake", b.value("quake").unwrap_or("/root/quake"))
                .value("bind", bind)
                .value("port", "0")
                .value("map", b.value("map").unwrap_or("start")),
            &["DROSS_BOOTSTRAP=1"],
        )?;
        server = Some(Server { process, control });
        let mut packet = [0; 16];
        let response = sys::channel_read(ready, &mut packet, &mut [], sys::after_ms(8000));
        let _ = sys::close(ready);
        require(response? == (7, 0) && &packet[..5] == b"ready")?;
        let port = u16::from_le_bytes([packet[5], packet[6]]);
        require(port != 0)?;
        address = Some(format!("{ip}:{port}"));
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    let (graphics_client, mut graphics) = {
        let (graphics_client, graphics_server) = sys::channel_create()?;
        let mut graphics_boot = dross_rt::protocol::gpu::connections(
            &b,
            Builder::default().handle("graphics", graphics_server),
        )?;
        for key in ["gpu-backend", "gpu-bus"] {
            if let Some(value) = b.value(key) {
                graphics_boot = graphics_boot.value(key, value);
            }
        }
        if b.value("gpu-software") == Some("1") {
            graphics_boot = graphics_boot.value("software", "1");
        }
        let mut environment: Vec<String> = [
            "LD_LIBRARY_PATH",
            "LD_PRELOAD",
            "VK_DRIVER_FILES",
            "EGL_PLATFORM",
            "LIBGL_ALWAYS_SOFTWARE",
            "GALLIUM_DRIVER",
        ]
        .iter()
        .filter_map(|key| b.value(key).map(|value| format!("{key}={value}")))
        .collect();
        environment.push(String::from("DROSS_BOOTSTRAP=1"));
        let env: Vec<&str> = environment.iter().map(String::as_str).collect();
        let graphics_process = hosted(
            image(&b, "graphics-image")?,
            "oscar-wgpu-service",
            graphics_boot,
            &env,
        )?;
        let graphics = Graphics {
            process: graphics_process,
        };
        (graphics_client, graphics)
    };
    let (control, client_control) = sys::channel_create()?;
    let mut boot = Builder::default()
        .handle("window", image(&b, "window")?)
        .handle("session", client_control)
        .handle("files", image(&b, "files")?)
        .value("program", "oscar-quake-wgpu")
        .value("quake", "/");
    #[cfg(target_arch = "x86_64")]
    {
        boot = dross_rt::protocol::gpu::connections(&b, boot)?;
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        boot = boot.handle("graphics", graphics_client);
    }

    if let Some(network) = b.handle("network") {
        boot = boot.handle("network", network);
    }
    if let Some(observer) = b.handle("observer") {
        boot = boot.handle("observer", observer);
    }
    for (key, value) in &b.values {
        if matches!(
            key.as_str(),
            "boot-epoch"
                | "epoch"
                | "gpu-backend"
                | "gpu-bus"
                | "width"
                | "height"
                | "demo"
                | "arg"
        ) {
            #[cfg(target_arch = "aarch64")]
            if matches!(key.as_str(), "gpu-backend" | "gpu-bus") { continue; }
            boot = boot.value(key, value);
        }
    }
    if let Some(address) = address {
        boot = boot.value("server", &address);
    }
    #[cfg(target_arch = "aarch64")]
    let started = {
        require(b.handles.iter().filter(|(name, _)| name == "gpu").count() == 1)?;
        boot = boot.value("gpu-backend", "vulkan");
        let mut renderer = alloc::vec::Vec::new();
        renderer.try_reserve_exact(2).map_err(|_| Error::NoMemory)?;
        let raw = dross_rt::protocol::gpu::connect(image(&b, "gpu")?)?;
        // SAFETY: keep the new owned slot untyped until the native renderer's
        // client verifies actual kernel Channel type and rights.
        let owner: dross_rt::owned::OwnedHandle = unsafe { dross_rt::owned::OwnedHandle::from_raw(raw) };
        boot = boot.handle("gpu", owner.as_handle().as_raw());
        renderer.push(owner);
        // The platform's Vulkan driver goes with the renderer (toolchain/driver-module).
        if let Some(driver) = dross_rt::protocol::gpu::driver(&b)? {
            let driver = unsafe { dross_rt::owned::OwnedHandle::from_raw(driver) };
            boot = boot.handle(dross_rt::protocol::gpu::VULKAN_DRIVER, driver.as_handle().as_raw());
            renderer.push(driver);
        }
        native_spawn::native(image(&b, "client-image")?, "oscar-quake-wgpu", boot, renderer)
    };
    #[cfg(not(target_arch = "aarch64"))]
    let started = bootstrap::spawn(image(&b, "client-image")?, "oscar-quake-wgpu", boot, u64::MAX);
    let mut client = Client {
        process: started?,
        control,
    };
    let mut packet = [0; 32];
    let mut restarting = None;
    let tick = sys::notify_create()?;
    loop {
        if let Some(server) = &server {
            require(sys::process_wait(server.process, 0).is_err())?;
        }
        match sys::process_wait(client.process, 0) {
            Ok(status) => {
                let result = client.finish(status);
                #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
                let drained = graphics.stop();
                let stopped = server.as_mut().map_or(Ok(()), Server::stop);
                result?;
                #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
                drained?;
                stopped?;
                println!("ok: native Quake renderer and local server closed");
                return Ok(());
            }
            Err(Error::TimedOut | Error::ShouldWait) => {}
            Err(e) => return Err(e),
        }
        let stopping = if let Some(launcher) = b.handle("session-control") {
            let request = sys::channel_read(launcher, &mut packet, &mut [], 0);
            match request {
                Ok((4, 0)) if &packet[..4] == b"stop" => true,
                Err(Error::PeerClosed) => true,
                Err(Error::TimedOut | Error::ShouldWait) => false,
                Ok(_) => return Err(Error::InvalidArgs),
                Err(e) => return Err(e),
            }
        } else {
            false
        };
        if stopping {
            let result = client.stop();
            #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
            let drained = graphics.stop();
            let stopped = server.as_mut().map_or(Ok(()), Server::stop);
            result?;
            #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
            drained?;
            stopped?;
            println!("ok: native Quake owned session stopped");
            return Ok(());
        }
        continue_session(&mut client, &mut server, &mut packet, &mut restarting)?;
        let _ = sys::notify_wait(tick, sys::after_ms(10));
    }
}
fn continue_session(
    client: &mut Client,
    server: &mut Option<Server>,
    packet: &mut [u8],
    restarting: &mut Option<u64>,
) -> Result<()> {
    if let Some(n) = read(client.control, packet)? {
        require(&packet[..n] == b"restart" && restarting.is_none())?;
        sys::channel_write(
            server.as_ref().ok_or(Error::InvalidArgs)?.control,
            b"restart",
            &[],
        )?;
        *restarting = Some(sys::after_ms(8000));
    }
    if let Some(deadline) = *restarting {
        require(sys::clock() < deadline)?;
        if let Some(n) = read(server.as_ref().ok_or(Error::InvalidArgs)?.control, packet)? {
            require(&packet[..n] == b"restarted")?;
            sys::channel_write(client.control, b"restarted", &[])?;
            *restarting = None;
        }
    }
    Ok(())
}
dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    match run(bootstrap) {
        Ok(()) => 0,
        Err(error) => {
            println!("Quake session: {error:?}");
            1
        }
    }
}
