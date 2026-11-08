//! Local singleplayer supervisor. Rendering stays in the wgpu client; the
//! original dedicated engine owns QuakeC simulation in a separate process.
use anyhow::{Result, anyhow, ensure};
use dross_rt::{
    Error, Handle,
    bootstrap::{Bootstrap, Builder},
    sys,
};

fn native<T>(result: Result<T, Error>) -> Result<T> {
    result.map_err(|error| anyhow!("native session: {error:?}"))
}
fn spawn(image: Handle, name: &str, boot: Builder, environment: &[&str]) -> Result<Handle> {
    let child = native(boot.send())?;
    match sys::spawn_linux(image, &[name], environment, Some(child)) {
        Ok(process) => Ok(process),
        Err(error) => {
            let _ = sys::close(child);
            Err(anyhow!("start {name}: {error:?}"))
        }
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
        let process = core::mem::replace(&mut self.process, Handle(0));
        let status = match sys::process_wait(process, sys::after_ms(5000)) {
            Ok(status) => Ok(status),
            Err(error) => {
                // This child is CPU-only. Termination cannot free GPU backing.
                let _ = sys::process_terminate(process, 1);
                let _ = sys::process_wait(process, sys::after_ms(2000));
                Err(anyhow!("server stop: {error:?}"))
            }
        };
        let _ = sys::close(process);
        ensure!(status? == 0, "server exited unsuccessfully");
        Ok(())
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            eprintln!("Quake server cleanup: {error}");
        }
    }
}
fn main() -> Result<()> {
    let boot = native(Bootstrap::read(Handle(1)))?;
    let _ = sys::close(Handle(1));
    let required = |key| {
        boot.handle(key)
            .ok_or_else(|| anyhow!("missing {key} capability"))
    };
    let server_image = required("server-image")?;
    let client_image = required("client-image")?;
    let window = required("window")?;
    let (ready, send_ready) = native(sys::channel_create())?;
    let (control, server_control) = native(sys::channel_create())?;
    let bind = boot.value("server-bind").unwrap_or("127.0.0.1");
    let address: std::net::Ipv4Addr = bind.parse()?;
    ensure!(
        !address.is_unspecified() && !address.is_multicast() && !address.is_broadcast(),
        "use one concrete local server address"
    );
    let server_boot = Builder::default()
        .handle("ready", send_ready)
        .handle("control", server_control)
        .value("quake", boot.value("quake").unwrap_or("/root/quake"))
        .value("bind", bind)
        .value("port", "0")
        .value("map", boot.value("map").unwrap_or("start"));
    let server_process = match spawn(
        server_image,
        "oscar-quakeserver",
        server_boot,
        &["DROSS_BOOTSTRAP=1"],
    ) {
        Ok(process) => process,
        Err(error) => {
            let _ = sys::close(ready);
            let _ = sys::close(control);
            return Err(error);
        }
    };
    let mut server = Server {
        process: server_process,
        control,
    };
    let mut packet = [0u8; 16];
    let result = sys::channel_read(ready, &mut packet, &mut [], sys::after_ms(8000));
    let _ = sys::close(ready);
    let (bytes, handles) = native(result)?;
    ensure!(
        bytes == 7 && handles == 0 && &packet[..5] == b"ready",
        "invalid server readiness"
    );
    let port = u16::from_le_bytes([packet[5], packet[6]]);
    ensure!(port != 0, "server did not choose a port");
    let mut client_boot = Builder::default().handle("window", window);
    if let Some(observer) = boot.handle("observer") {
        client_boot = client_boot.handle("observer", observer);
    }
    for (key, value) in &boot.values {
        if !matches!(key.as_str(), "server" | "demo" | "server-bind" | "map") {
            client_boot = client_boot.value(key, value);
        }
    }
    client_boot = client_boot.value("server", &format!("{address}:{port}"));
    let environment = oscar_wgpu::native::graphics_environment(&boot);
    let environment: Vec<_> = environment.iter().map(String::as_str).collect();
    let client = spawn(client_image, "oscar-quake-wgpu", client_boot, &environment)?;
    let status = sys::process_wait(client, dross_rt::FOREVER);
    let _ = sys::close(client);
    let cleanup = server.stop();
    ensure!(native(status)? == 0, "Quake client exited unsuccessfully");
    cleanup?;
    println!("ok: Quake local client and server closed");
    Ok(())
}
