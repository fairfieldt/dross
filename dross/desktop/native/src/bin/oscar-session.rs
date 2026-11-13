//! Session supervisor. The caller provisions display, seat and program images.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::rights;
use dross_rt::{
    FOREVER, Handle,
    bootstrap::{self, Bootstrap, Builder},
    sys,
};
dross_rt::main!(main);

fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("session bootstrap");
    let _ = sys::close(bootstrap);
    let (server, client) = sys::channel_create().expect("window connection");
    let (control, lifetime) = sys::channel_create().expect("server lifetime");
    let mut wb = Builder::default()
        .handle("display", b.handle("display").expect("exclusive display"))
        .handle("input", b.handle("input").expect("seat input"))
        .handle("client/trash", server)
        .handle("control", lifetime);
    if let Some(scanout) = b.handle("scanout") {
        wb = wb.handle("scanout", scanout);
    }
    for name in [
        "width", "height", "stride", "format", "offset", "gpu-bus", "rotation", "layout", "scale",
        "mobile", "boot-epoch", "cutout", "wifi", "battery",
    ] {
        if let Some(value) = b.value(name) {
            wb = wb.value(name, value);
        }
    }
    // The launcher's private channel to the window server.
    if let Some(launcher) = b.handle("launcher") {
        wb = wb.handle("launcher", launcher);
    }
    // The power coordinator's private channel, to pause the window server's output across sleep (gpu/POWER.md).
    if let Some(power) = b.handle("power") {
        wb = wb.handle("power", power);
    }
    // A platform's status service, for the touch shell's status bar.
    if let Some(status) = b.handle("status") {
        wb = wb.handle("status", status);
    }
    // More applications' window connections (`client/NAME`, e.g. the chat window, a Linux program init starts).
    for (n, h) in &b.handles {
        if n.starts_with("client/") {
            wb = wb.handle(n, *h);
        }
    }
    // x86 uses the native static RADV compositor, and M2 (`windowd=native`) the
    // native static Honeykrisp one. Other architectures retain their supported
    // platform adapter and the same window capabilities.
    let windowd = if let (Some(image), true) =
        (b.handle("module/oscar-windowd-gpu"), b.handle(PHONE_GPU_OWNER).is_some())
    {
        phone_gpu_windowd(&b, image, wb)
    } else if let Some(image) = b.handle("module/oscar-windowd-gpu") {
        let native = cfg!(target_arch = "x86_64") || b.value("windowd") == Some("native");
        let child = dross_rt::protocol::gpu::connections(&b, wb).expect("gpu connection");
        let process = if native {
            bootstrap::spawn(image, "oscar-windowd-gpu", child, u64::MAX)
        } else {
            linux_windowd(&b, image, child)
        };
        process.expect("spawn GPU windowd")
    } else {
        bootstrap::spawn(
            b.handle("module/oscar-windowd").expect("windowd image"),
            "oscar-windowd",
            wb,
            u64::MAX,
        )
        .expect("spawn windowd")
    };
    // With no program of its own, the session serves its `client/NAME` connections until it's told to end.
    if b.value("app") == Some("none") {
        let _ = sys::close(client);
        let closed = core::cell::Cell::new(false);
        let code = wait_controlled(&b, windowd, control, &closed).unwrap_or(1);
        if !closed.get() { let _ = sys::close(control); }
        acknowledge(&b, code);
        return code as i32;
    }
    let doom = b.value("app") == Some("doom");
    let vulkan = b.value("app") == Some("vulkan");
    let external = b.value("app") == Some("terminal");
    let name = if vulkan {
        "oscar-vkdraw"
    } else if doom {
        "oscar-doom"
    } else if external {
        "oscar-terminal"
    } else {
        "trash"
    };
    let image = b
        .handle(if vulkan {
            "module/oscar-vkdraw"
        } else if doom {
            "module/oscar-doom"
        } else if external {
            "module/oscar-terminal"
        } else {
            "module/trash"
        })
        .expect("app image");
    let mut ab = Builder::default().handle("window", client);
    if let Some(bus) = b.value("gpu-bus") {
        ab = ab.value("gpu-bus", bus);
    }
    if external {
        ab = ab.handle("terminal", b.handle("terminal").expect("terminal stream"));
    }
    for (n, h) in &b.handles {
        if n.starts_with("file/") {
            ab = ab.handle(
                n,
                sys::dup(*h, rights::READ | rights::MAP | rights::TRANSFER)
                    .expect("read-only file"),
            );
        }
    }
    if let Some(width) = b.value("client-width") {
        ab = ab.value("width", width);
    }
    if let Some(height) = b.value("client-height") {
        ab = ab.value("height", height);
    }
    let started = if vulkan {
        let environment = graphics_environment(&b);
        let env: alloc::vec::Vec<&str> = environment.iter().map(|s| s.as_str()).collect();
        let boot = dross_rt::protocol::gpu::connections(&b, ab).expect("gpud connection").send().expect("Vulkan app bootstrap");
        sys::spawn_linux(image, &["oscar-vkdraw"], &env, Some(boot))
    } else if doom {
        let boot = ab.send().expect("Doom bootstrap");
        sys::spawn_linux(
            image,
            &[
                "oscar-doom",
                "-iwad",
                b.value("iwad").unwrap_or("/freedoom1.wad"),
                "-warp",
                "1",
                "1",
                "-nosound",
            ],
            &[],
            Some(boot),
        )
    } else {
        bootstrap::spawn(image, name, ab, u64::MAX)
    };
    let app = match started {
        Ok(p) => p,
        Err(_) => {
            let _ = sys::close(control);
            let _ = sys::process_wait(windowd, FOREVER);
            return 1;
        }
    };
    let closed = core::cell::Cell::new(false);
    let code = oscar_desktop_native::session_finish::finish(
        || wait_controlled(&b, app, control, &closed),
        || if closed.replace(true) { Ok(()) } else { sys::close(control) },
        || sys::process_wait(windowd, FOREVER),
    );
    acknowledge(&b, code as i64);
    code
}

/// The phone's GPU owner grants (driver/adreno630, the 6's gpu-compositor-1 grant line): the session passes them
/// to the native Turnip window server it starts, and holds none itself.
const PHONE_GPU_OWNER: &str = "resource/qcom-gpu-power";
const PHONE_GPU_HANDLES: &[&str] = &[
    "resource/qcom-gpu-power",
    "resource/qcom-adreno-gmu-dma",
    "resource/qcom-adreno-gmu-regs",
    "resource/qcom-adreno-gpu-regs",
    "resource/qcom-adreno-pdc",
    "resource/qcom-adreno-pdc-seq",
    "hardware/qcom-cmd-db",
    "resource/qcom-adreno-gpu-dma",
    "resource/qcom-adreno-zap-auth",
    "gmu",
    "sqe",
    "zap",
];
const PHONE_GPU_VALUES: &[&str] = &[
    "gmu-bytes",
    "sqe-bytes",
    "qcom-adreno-gmu-dma-group",
    "qcom-adreno-gmu-dma-granule",
    "qcom-adreno-gpu-dma-group",
    "qcom-adreno-gpu-dma-granule",
    "qcom-adreno-chip-id",
    "qcom-cmd-db-bytes",
];
/// How long the GPU window server gets to show its first frame. Without one, the session takes the window back
/// and starts the CPU window server.
const FIRST_FRAME_MS: u64 = 15_000;

/// The phone's GPU route: the Turnip window server with the GPU owner grants. If it cannot start the GPU, it hands
/// the window server's own handles (display, seat, control, clients) back on `fallback`, keeps the GPU it may have
/// left uncertain, and the session starts the CPU window server with them. Only its first frame
/// (`compositor-ready`) makes the GPU route the session's; anything else, silence included, is a fallback.
fn phone_gpu_windowd(b: &Bootstrap, image: Handle, mut wb: Builder) -> Handle {
    // The CPU window server's values, kept for a fallback.
    let values: alloc::vec::Vec<(&str, &str)> = [
        "width", "height", "stride", "format", "offset", "rotation", "layout", "scale", "mobile", "boot-epoch",
        "cutout", "wifi", "battery",
    ]
    .iter()
    .filter_map(|name| b.value(name).map(|value| (*name, value)))
    .collect();
    for name in PHONE_GPU_HANDLES {
        if let Some(handle) = b.handle(name) {
            wb = wb.handle(name, handle);
        }
    }
    for name in PHONE_GPU_VALUES {
        if let Some(value) = b.value(name) {
            wb = wb.value(name, value);
        }
    }
    let (ready, ready_here) = sys::channel_create().expect("compositor ready");
    let (fallback, fallback_here) = sys::channel_create().expect("window server fallback");
    wb = wb.handle("compositor-ready", ready).handle("fallback", fallback);
    let gpu = bootstrap::spawn(image, "oscar-windowd-gpu", wb, u64::MAX).expect("spawn GPU windowd");
    let deadline = sys::after_ms(FIRST_FRAME_MS);
    loop {
        let mut bytes = [0u8; 512];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        if let Ok((n, _)) = sys::channel_read(ready_here, &mut bytes, &mut [], 0) {
            if n >= 4 && &bytes[..4] == b"CPRD" {
                dross_rt::println!("session: GPU window server showed its first frame");
                break;
            }
        }
        match sys::channel_read(fallback_here, &mut bytes, &mut handles, 0) {
            Ok((n, count)) => {
                let text = core::str::from_utf8(&bytes[..n]).unwrap_or("");
                let mut names = text.lines();
                if names.next() != Some("FALLBACK") {
                    break;
                }
                let mut cb = Builder::default();
                for (name, handle) in names.zip(handles[..count].iter()) {
                    cb = cb.handle(name, *handle);
                }
                for (name, value) in &values {
                    cb = cb.value(name, value);
                }
                dross_rt::println!("session: GPU window server could not start the GPU; starting the CPU window server");
                let _ = sys::close(ready_here);
                let _ = sys::close(fallback_here);
                return bootstrap::spawn(
                    b.handle("module/oscar-windowd").expect("CPU windowd image"),
                    "oscar-windowd",
                    cb,
                    u64::MAX,
                )
                .expect("spawn windowd");
            }
            Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => {}
            Err(_) => break,
        }
        if sys::clock() >= deadline {
            // Its window handles are its own until it hands them back, so a GPU window server that has said
            // nothing is told to stop: closing its fallback end makes its hand-back thread give them back now.
            dross_rt::println!("session: no frame from the GPU window server in {} ms; asking for the window back", FIRST_FRAME_MS);
            let _ = sys::close(ready_here);
            return reclaim(b, &values, gpu, fallback_here);
        }
        // A GPU window server that ended has nothing more to say.
        if sys::process_wait(gpu, sys::after_ms(50)).is_ok() {
            break;
        }
    }
    let _ = sys::close(ready_here);
    let _ = sys::close(fallback_here);
    gpu
}

/// After the first-frame deadline: the session writes `STOP` on the fallback channel, and the GPU window server
/// (which reads it on its own) hands its window back; a bounded wait for that, then the CPU window server.
fn reclaim(b: &Bootstrap, values: &[(&str, &str)], gpu: Handle, fallback: Handle) -> Handle {
    let _ = sys::channel_write(fallback, b"STOP", &[]);
    let mut bytes = [0u8; 512];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    match sys::channel_read(fallback, &mut bytes, &mut handles, sys::after_ms(5_000)) {
        Ok((n, count)) if bytes[..n].starts_with(b"FALLBACK") => {
            let text = core::str::from_utf8(&bytes[..n]).unwrap_or("");
            let mut cb = Builder::default();
            for (name, handle) in text.lines().skip(1).zip(handles[..count].iter()) {
                cb = cb.handle(name, *handle);
            }
            for (name, value) in values {
                cb = cb.value(name, value);
            }
            dross_rt::println!("session: window handed back; starting the CPU window server");
            let _ = sys::close(fallback);
            bootstrap::spawn(b.handle("module/oscar-windowd").expect("CPU windowd image"), "oscar-windowd", cb, u64::MAX)
                .expect("spawn windowd")
        }
        _ => {
            dross_rt::println!("session: the GPU window server kept its window; keeping it");
            let _ = sys::close(fallback);
            gpu
        }
    }
}

fn wait_controlled(b: &Bootstrap, process: Handle, lifetime: Handle, closed: &core::cell::Cell<bool>) -> Result<i64, dross_rt::Error> {
    if b.handle("shutdown").is_none() { return sys::process_wait(process, FOREVER); }
    loop {
        match sys::process_wait(process, sys::after_ms(100)) {
            Ok(code) => return Ok(code),
            Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => {},
            Err(error) => return Err(error),
        }
        if let Some(control) = b.handle("shutdown") {
            let mut request = [0u8; 4];
            if sys::channel_read(control, &mut request, &mut [], 0) == Ok((4, 0)) && &request == b"stop" && !closed.replace(true) {
                sys::close(lifetime)?;
            }
        }
    }
}
fn acknowledge(b: &Bootstrap, code: i64) {
    if let Some(control) = b.handle("shutdown") {
        let _ = sys::channel_write(control, &code.to_le_bytes(), &[]);
    }
}

fn graphics_environment(b: &Bootstrap) -> alloc::vec::Vec<alloc::string::String> {
    let mut environment: alloc::vec::Vec<alloc::string::String> = [
        "LD_LIBRARY_PATH",
        "LD_PRELOAD",
        "VK_DRIVER_FILES",
    ]
    .iter()
    .filter_map(|key| b.value(key).map(|value| alloc::format!("{key}={value}")))
    .collect();
    environment.push("DROSS_BOOTSTRAP=1".into());
    environment
}

/// The Linux-compat GPU window server, through unixd.
#[cfg(not(target_arch = "x86_64"))]
fn linux_windowd(b: &Bootstrap, image: Handle, child: Builder) -> Result<Handle, dross_abi::Error> {
    let environment = graphics_environment(b);
    let env: alloc::vec::Vec<&str> = environment.iter().map(|s| s.as_str()).collect();
    sys::spawn_linux(image, &["oscar-windowd-gpu"], &env, Some(child.send().expect("windowd bootstrap")))
}
#[cfg(target_arch = "x86_64")]
fn linux_windowd(_: &Bootstrap, _: Handle, _: Builder) -> Result<Handle, dross_abi::Error> {
    Err(dross_abi::Error::NotSupported)
}
