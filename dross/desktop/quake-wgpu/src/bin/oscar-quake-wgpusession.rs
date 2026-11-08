//! Own a local protocol15 server and one renderer. Launcher close is a graceful
//! request, never permission to kill a renderer that may still own GPU backing.
use anyhow::{Result, anyhow, ensure};
use dross_rt::{
    Error, Handle,
    bootstrap::{Bootstrap, Builder},
    sys,
};
fn native<T>(r: Result<T, Error>) -> Result<T> {
    r.map_err(|e| anyhow!("Quake session: {e:?}"))
}
fn spawn(image: Handle, name: &str, boot: Builder, env: &[&str]) -> Result<Handle> {
    let boot = native(boot.send())?;
    match sys::spawn_linux(image, &[name], env, Some(boot)) {
        Ok(p) => Ok(p),
        Err(e) => {
            let _ = sys::close(boot);
            Err(anyhow!("start {name}: {e:?}"))
        }
    }
}
fn hold(why: &str) -> ! {
    eprintln!("Quake session: {why}; retaining children until system recovery");
    let n = sys::notify_create().expect("retention notification");
    loop {
        let _ = sys::notify_wait(n, dross_rt::FOREVER);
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
        if self.control.0 != 0 {
            let _ = sys::channel_write(self.control, b"stop", &[]);
            let _ = sys::close(self.control);
            self.control = Handle(0);
        }
        let status = match sys::process_wait(self.process, sys::after_ms(5000)) {
            Ok(s) => s,
            Err(e) => {
                // CPU-only server: a failed graceful stop can be terminated,
                // but no success is published from that failure path.
                let _ = sys::process_terminate(self.process, 1);
                if sys::process_wait(self.process, sys::after_ms(2000)).is_err() {
                    hold("server did not reap");
                }
                let _ = sys::close(self.process);
                self.process = Handle(0);
                return Err(anyhow!("server graceful stop: {e:?}"));
            }
        };
        let _ = sys::close(self.process);
        self.process = Handle(0);
        ensure!(status == 0, "server exited {status}");
        Ok(())
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        if let Err(e) = self.stop() {
            eprintln!("Quake server cleanup: {e}");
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
        self.process = Handle(0);
        let _ = sys::close(self.control);
        self.control = Handle(0);
        ensure!(status == 0, "renderer exited {status}");
        Ok(())
    }
    fn stop(&mut self) -> Result<()> {
        if self.process.0 == 0 {
            return Ok(());
        }
        let _ = sys::channel_write(self.control, b"quit", &[]);
        // Never terminate this GPU process. A missing exit keeps its handle,
        // control endpoint and server alive, and withholds launcher shutdown ACK.
        let status = match sys::process_wait(self.process, sys::after_ms(5000)) {
            Ok(s) => s,
            Err(_) => hold("renderer did not acknowledge close"),
        };
        self.finish(status)
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        if let Err(e) = self.stop() {
            eprintln!("Quake renderer cleanup: {e}");
        }
    }
}
fn read(channel: Handle, packet: &mut [u8]) -> Result<Option<usize>> {
    match sys::channel_read(channel, packet, &mut [], 0) {
        Ok((n, 0)) => Ok(Some(n)),
        Ok(_) => Err(anyhow!("unexpected control handles")),
        Err(Error::TimedOut | Error::ShouldWait | Error::PeerClosed) => Ok(None),
        Err(e) => Err(anyhow!("control: {e:?}")),
    }
}
fn main() -> Result<()> {
    let b = native(Bootstrap::read(Handle(1)))?;
    let _ = sys::close(Handle(1));
    let required = |k| b.handle(k).ok_or_else(|| anyhow!("missing {k}"));
    let bind = b.value("server-bind").unwrap_or("127.0.0.1");
    let address: std::net::Ipv4Addr = bind.parse()?;
    ensure!(
        address.is_loopback(),
        "local game requires a loopback address"
    );
    let (ready, send_ready) = native(sys::channel_create())?;
    let (control, server_control) = native(sys::channel_create())?;
    let server_boot = Builder::default()
        .handle("ready", send_ready)
        .handle("control", server_control)
        .value("quake", b.value("quake").unwrap_or("/root/quake"))
        .value("bind", bind)
        .value("port", "0")
        .value("map", b.value("map").unwrap_or("start"));
    let server_process = match spawn(
        required("server-image")?,
        "oscar-quakeserver",
        server_boot,
        &["DROSS_BOOTSTRAP=1"],
    ) {
        Ok(p) => p,
        Err(e) => {
            let _ = sys::close(ready);
            let _ = sys::close(control);
            return Err(e);
        }
    };
    let mut server = Server {
        process: server_process,
        control,
    };
    let mut packet = [0; 16];
    let ready_result = sys::channel_read(ready, &mut packet, &mut [], sys::after_ms(8000));
    let _ = sys::close(ready);
    let (n, h) = native(ready_result)?;
    ensure!(
        n == 7 && h == 0 && &packet[..5] == b"ready",
        "invalid local server readiness"
    );
    let port = u16::from_le_bytes([packet[5], packet[6]]);
    ensure!(port != 0, "missing local port");
    let (session, client_session) = native(sys::channel_create())?;
    let mut boot = Builder::default()
        .handle("window", required("window")?)
        .handle("session", client_session);
    if let Some(h) = b.handle("observer") {
        boot = boot.handle("observer", h);
    }
    for (k, v) in &b.values {
        if !matches!(k.as_str(), "server" | "demo" | "server-bind" | "map") {
            boot = boot.value(k, v);
        }
    }
    boot = boot.value("server", &format!("{address}:{port}"));
    let boot = native(dross_rt::protocol::gpu::connections(&b, boot))?;
    let env = oscar_wgpu::native::graphics_environment(&b);
    let env: Vec<_> = env.iter().map(String::as_str).collect();
    let process = spawn(required("client-image")?, "oscar-quake-wgpu", boot, &env)?;
    let mut client = Client {
        process,
        control: session,
    };
    let launcher = b.handle("session-control");
    let mut restarting = None;
    let tick = native(sys::notify_create())?;
    loop {
        if sys::process_wait(server.process, 0).is_ok() {
            return Err(anyhow!("local server exited before its client"));
        }
        match sys::process_wait(client.process, 0) {
            Ok(status) => {
                let result = client.finish(status);
                let cleanup = server.stop();
                result?;
                cleanup?;
                println!("ok: Quake local client and server closed");
                return Ok(());
            }
            Err(Error::TimedOut | Error::ShouldWait) => {}
            Err(e) => return Err(anyhow!("renderer wait: {e:?}")),
        }
        if let Some(ch) = launcher {
            match sys::channel_read(ch, &mut packet, &mut [], 0) {
                Ok((4, 0)) if &packet[..4] == b"stop" => {
                    client.stop()?;
                    server.stop()?;
                    println!("ok: Quake owned session stopped");
                    return Ok(());
                }
                Err(Error::PeerClosed) => {
                    client.stop()?;
                    server.stop()?;
                    return Ok(());
                }
                Err(Error::TimedOut | Error::ShouldWait) => {}
                Ok(_) => return Err(anyhow!("invalid launcher control")),
                Err(e) => return Err(anyhow!("launcher control: {e:?}")),
            }
        }
        if let Some(n) = read(client.control, &mut packet)? {
            ensure!(
                n == 7 && &packet[..n] == b"restart" && restarting.is_none(),
                "invalid client control"
            );
            native(sys::channel_write(server.control, b"restart", &[]))?;
            restarting = Some(sys::after_ms(8000));
        }
        if let Some(deadline) = restarting {
            ensure!(sys::clock() < deadline, "local new game timed out");
            if let Some(n) = read(server.control, &mut packet)? {
                ensure!(
                    &packet[..n] == b"restarted",
                    "invalid restart acknowledgement"
                );
                native(sys::channel_write(client.control, b"restarted", &[]))?;
                restarting = None;
            }
        }
        let _ = sys::notify_wait(tick, sys::after_ms(10));
    }
}
