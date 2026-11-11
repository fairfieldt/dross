//! One finite real native Quake/launcher close gate; no screenshot/file writes.
//! CPU windowd stays owned by its external session. This gate stops neither it
//! nor the AGX owner; dynamic retirement is separate and the epoch stays for WDT.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use dross_abi::rights;
use dross_quake_launcher_fixture::lifecycle;
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    launch,
    owned::{BorrowedHandle, Channel, MemoryObject, Message, OwnedHandle, Process},
    println, sys,
};
use lifecycle::{Gate, Held, Observations, Role};
dross_rt::main!(main);

#[derive(Debug)]
enum Failure {
    Native(dross_rt::Error),
    Protocol(lifecycle::Error),
    Input,
    NoWorld,
}
impl core::fmt::Display for Failure {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Native(e) => write!(f, "native {e:?}"),
            Self::Protocol(e) => write!(f, "private proof {e:?}"),
            Self::Input => write!(f, "bootstrap/capability shape"),
            Self::NoWorld => write!(f, "no continued visible world"),
        }
    }
}
impl From<dross_rt::Error> for Failure {
    fn from(e: dross_rt::Error) -> Self {
        Self::Native(e)
    }
}
impl From<lifecycle::Error> for Failure {
    fn from(e: lifecycle::Error) -> Self {
        Self::Protocol(e)
    }
}
type Result<T> = core::result::Result<T, Failure>;
struct Child {
    process: Process,
    control: Channel,
}
#[derive(Default)]
struct Harness {
    launcher: Option<Held<Child>>,
    assets: Option<Held<Child>>,
    observer: Option<Channel>,
    gate: Gate,
}

fn required(b: &Bootstrap, name: &str) -> Result<Handle> {
    b.handle(name).ok_or(Failure::Input)
}
fn duplicate(handle: Handle, mask: u32) -> Result<OwnedHandle> {
    Ok(unsafe { OwnedHandle::from_raw(sys::dup(handle, mask)?) })
}
fn channel(handle: OwnedHandle) -> Result<Channel> {
    let mut info = [0; 6];
    sys::raw(
        dross_abi::sys::OBJECT_INFO,
        [
            handle.as_handle().as_raw().0 as u64,
            info.as_mut_ptr() as u64,
            0,
            0,
            0,
            0,
        ],
    )?;
    let required = u64::from(rights::READ | rights::WRITE | rights::WAIT | rights::TRANSFER);
    if info[0] != 2 || info[1] & required != required {
        return Err(Failure::Input);
    }
    Ok(unsafe { Channel::from_raw(handle.into_raw()) })
}
fn spawn(
    image: Handle,
    name: &str,
    caps: Vec<(String, OwnedHandle)>,
    values: &[(&str, &str)],
) -> Result<Process> {
    let mut text = String::new();
    for (name, _) in &caps {
        text.push_str(&format!("@{name}\n"));
    }
    for (name, value) in values {
        if value.contains(['\n', '\0']) {
            return Err(Failure::Input);
        }
        text.push_str(&format!("{name} {value}\n"));
    }
    let mut message = Message::try_from_bytes(text.as_bytes())?;
    for (_, handle) in caps {
        message.try_push_handle(handle).map_err(|e| e.error)?;
    }
    let mut info = [0; 6];
    sys::raw(
        dross_abi::sys::OBJECT_INFO,
        [image.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
    )?;
    if info[0] != 1 || info[1] & u64::from(rights::READ) == 0 {
        return Err(Failure::Input);
    }
    let image = unsafe { BorrowedHandle::<MemoryObject>::from_raw(image) };
    launch::spawn(image, name, message, Default::default()).map_err(|e| Failure::Native(e.error))
}
fn send(control: &Channel) -> Result<()> {
    control
        .try_send(Message::try_from_bytes(b"stop")?)
        .map_err(|e| Failure::Native(e.error))
}
impl Harness {
    fn start_assets(&mut self, b: &mut Bootstrap) -> Result<()> {
        let (ready, report) = Channel::pair()?;
        let (control, child_control) = Channel::pair()?;
        let index = b
            .handles
            .iter()
            .position(|(name, _)| name == "assets-admin")
            .ok_or(Failure::Input)?;
        let (_, admin) = b.handles.remove(index);
        let mut caps = Vec::new();
        caps.try_reserve_exact(5)
            .map_err(|_| dross_rt::Error::NoMemory)?;
        caps.push((
            "image".into(),
            duplicate(
                required(b, "module/quake-assets")?,
                rights::READ | rights::MAP | rights::TRANSFER,
            )?,
        ));
        caps.push((
            "fsd".into(),
            duplicate(required(b, "module/fsd")?, rights::READ | rights::TRANSFER)?,
        ));
        caps.push(("admin".into(), unsafe { OwnedHandle::from_raw(admin) }));
        caps.push(("ready".into(), report.into_untyped()));
        caps.push(("control".into(), child_control.into_untyped()));
        let process = spawn(
            required(b, "module/ram-assets")?,
            "ram-assets",
            caps,
            &[("boot-epoch", b.value("boot-epoch").unwrap_or("0"))],
        )?;
        self.assets = Some(Held::new(Role::Assets, Child { process, control }));
        let message = ready.receive(Deadline::from_now(Duration::from_secs(30)))?;
        if message.bytes() != b"ready" || message.handle_count() != 0 {
            return Err(Failure::Input);
        }
        Ok(())
    }
    fn start_launcher(&mut self, b: &mut Bootstrap) -> Result<()> {
        if b.handles.iter().filter(|(name, _)| name == "gpu").count() != 1 {
            return Err(Failure::Input);
        }
        let (control, child_control) = Channel::pair()?;
        let (observer, report) = Channel::pair()?;
        let raw = dross_rt::protocol::gpu::connect(required(b, "gpu")?)?;
        let gpu = channel(unsafe { OwnedHandle::from_raw(raw) })?;
        let mut caps = Vec::new();
        caps.try_reserve_exact(b.handles.len() + 4)
            .map_err(|_| dross_rt::Error::NoMemory)?;
        caps.push(("gpu".into(), gpu.into_untyped()));
        caps.push((
            "windowd".into(),
            duplicate(
                required(b, "windowd")?,
                rights::READ | rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER,
            )?,
        ));
        let index = b
            .handles
            .iter()
            .position(|(name, _)| name == "services")
            .ok_or(Failure::Input)?;
        let (_, services) = b.handles.remove(index);
        caps.push(("services".into(), unsafe {
            OwnedHandle::from_raw(services)
        }));
        caps.push(("control".into(), child_control.into_untyped()));
        caps.push((
            "grant/oscar-quake-session/observer".into(),
            report.into_untyped(),
        ));
        for name in [
            "module/oscar-quake-session",
            "module/oscar-quake-wgpu",
            "module/oscar-quakeserver",
            "apps",
        ] {
            required(b, name)?;
        }
        for (name, handle) in &b.handles {
            if name.starts_with("module/oscar-") || name.starts_with("file/") || name == "apps" {
                caps.push((
                    name.clone(),
                    duplicate(
                        *handle,
                        rights::READ | rights::MAP | rights::DUPLICATE | rights::TRANSFER,
                    )?,
                ));
            }
        }
        let process = spawn(
            required(b, "launcher-image")?,
            "oscar-launcher",
            caps,
            &[
                ("start", "quake-wgpu"),
                ("gpu-hardware", "1"),
                ("quake", b.value("quake").unwrap_or("/root/quake")),
                ("boot-epoch", b.value("boot-epoch").unwrap_or("0")),
            ],
        )?;
        self.launcher = Some(Held::new(Role::Launcher, Child { process, control }));
        self.observer = Some(observer);
        Ok(())
    }
    fn observe(&self) -> Result<()> {
        let observer = self.observer.as_ref().ok_or(Failure::Input)?;
        let start_deadline = sys::after_ms(90_000);
        let mut run_deadline = None;
        let mut seen = Observations::default();
        loop {
            let until = run_deadline.unwrap_or(start_deadline);
            if sys::clock() >= until {
                break;
            }
            match observer.receive(Deadline::at_monotonic_ns(until)) {
                Ok(message) => {
                    let visible =
                        seen.note(message.bytes(), message.handle_count(), sys::clock())?;
                    if visible && run_deadline.is_none() {
                        run_deadline = Some(sys::after_ms(15_000));
                        println!("quake-close: actual visible native world; observing15s");
                    }
                }
                Err(dross_rt::Error::TimedOut) if run_deadline.is_some() => break,
                Err(e) => return Err(Failure::Native(e)),
            }
        }
        if run_deadline.is_none() || !seen.continued(sys::clock()) {
            return Err(Failure::NoWorld);
        }
        println!(
            "quake-close: observed through frame{}, visible world reports{}",
            seen.last(),
            seen.visible()
        );
        Ok(())
    }
    fn close_launcher(&mut self) -> Result<()> {
        let child = self.launcher.as_ref().ok_or(Failure::Input)?.get();
        send(&child.control)?;
        let reply = child
            .control
            .receive(Deadline::from_now(Duration::from_secs(40)))?;
        let exit = child
            .process
            .wait_until(Deadline::from_now(Duration::from_secs(2)))?;
        let proof = self
            .gate
            .launcher(reply.bytes(), reply.handle_count(), Some(exit))?;
        let held = self.launcher.take().unwrap();
        match held.release(proof) {
            Ok(child) => drop(child),
            Err(held) => {
                self.launcher = Some(held);
                return Err(Failure::Input);
            }
        }
        self.observer.take();
        println!("quake-close: launcher ACK0 and normal exit0; game/server reaped");
        Ok(())
    }
    fn close_assets(&mut self) -> Result<()> {
        self.gate.assets_allowed()?;
        let child = self.assets.as_ref().ok_or(Failure::Input)?.get();
        send(&child.control)?;
        let reply = child
            .control
            .receive(Deadline::from_now(Duration::from_secs(12)))?;
        let exit = child
            .process
            .wait_until(Deadline::from_now(Duration::from_secs(2)))?;
        let proof = self
            .gate
            .assets(reply.bytes(), reply.handle_count(), Some(exit))?;
        let held = self.assets.take().unwrap();
        match held.release(proof) {
            Ok(child) => drop(child),
            Err(held) => {
                self.assets = Some(held);
                return Err(Failure::Input);
            }
        }
        println!("quake-close: RAM assets ACK0 and normal exit0 after launcher proof");
        Ok(())
    }
    fn run(&mut self, b: &mut Bootstrap) -> Result<()> {
        self.start_assets(b)?;
        self.start_launcher(b)?;
        let observed = self.observe();
        // Even a failed observation may attempt ordinary cooperative close.
        // An unproved launcher close returns before any asset stop is sent.
        self.close_launcher()?;
        self.close_assets()?;
        observed?;
        if !self.gate.complete() {
            return Err(Failure::Input);
        }
        println!(
            "quake-close: PASS native world/launcher/assets; windowd and AGX epoch left alive for WDT"
        );
        Ok(())
    }
}
fn main(boot: Handle) -> i32 {
    let mut b = Bootstrap::read(boot).expect("finite Quake bootstrap");
    sys::close(boot).expect("finite Quake bootstrap close");
    let mut harness = Harness::default();
    match harness.run(&mut b) {
        Ok(()) => 0,
        Err(error) => {
            println!(
                "quake-close: FAILED {error}; retaining unproved children, no full-owner stop"
            );
            loop {
                core::hint::black_box((&harness, &b));
                dross_rt::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}
