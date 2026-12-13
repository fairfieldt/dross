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
// Its main thread reached at most 1 KiB of stack on the VAIO (the memory census, 2026-12-12): 32 KiB on
// 32-bit, where the 1 MiB every process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 32 << 10);

fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("session bootstrap");
    let _ = sys::close(bootstrap);
    let (server, client) = sys::channel_create().expect("window connection");
    let (control, lifetime) = sys::channel_create().expect("server lifetime");
    let mut wb = Builder::default()
        .handle("input", b.handle("input").expect("seat input"))
        .handle("client/trash", server)
        .handle("control", lifetime);
    // The firmware's display, or, where there is none, a display driver's scanout (windowd takes its surface).
    assert!(b.handle("display").is_some() || b.handle("scanout").is_some(), "a display or a scanout");
    if let Some(display) = b.handle("display") {
        wb = wb.handle("display", display);
    }
    if let Some(scanout) = b.handle("scanout") {
        wb = wb.handle("scanout", scanout);
    }
    for name in [
        "width", "height", "stride", "format", "offset", "gpu-bus", "rotation", "layout", "scale",
        "mobile", "boot-epoch", "timezone", "cutout", "wifi", "battery", "power-key",
    ] {
        if let Some(value) = b.value(name) {
            wb = wb.value(name, value);
        }
    }
    // A display driver's hardware cursor (five's gpud), which the window server moves.
    if let Some(cursor) = b.handle("cursor") {
        wb = wb.handle("cursor", cursor);
    }
    // A display driver's 2D engine (radeond's ENGINE), which the window server draws through.
    if let Some(engine) = b.handle("engine") {
        wb = wb.handle("engine", engine);
    }
    // The launcher's private channel to the window server.
    if let Some(launcher) = b.handle("launcher") {
        wb = wb.handle("launcher", launcher);
    }
    // The power coordinator's private channel, to pause the window server's output across sleep (gpu/POWER.md).
    if let Some(power) = b.handle("power") {
        wb = wb.handle("power", power);
    }
    // The power coordinator's channel for the display's idle policy: the window server reports input on it.
    if let Some(activity) = b.handle("activity") {
        wb = wb.handle("activity", activity);
    }
    // The VAIO CPU window server owns the scanout lease and both display writers.
    if let Some(owner) = b.handle("s3-owner") {
        wb = wb.handle("s3-owner", owner);
    }
    // The status tray's channel, whose other end init gives each run of the tray (windowd.rs, TRAY_CLEAR).
    if let Some(tray) = b.handle("tray") {
        wb = wb.handle("tray", tray);
    }
    // A test's channel for pictures of the screen (`oscar-screenshot`).
    if let Some(screenshot) = b.handle("screenshot") {
        wb = wb.handle("screenshot", screenshot);
    }
    // settingsd's channel, which says the user's settings for the window server (windowd.rs, `settings`).
    if let Some(settings) = b.handle("settings") {
        wb = wb.handle("settings", settings);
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
    let windowd = if let Some(image) = b.handle("module/oscar-windowd-gpu") {
        let native = cfg!(target_arch = "x86_64") || b.value("windowd") == Some("native");
        // The native compositor also gets the GPU owner's factory: this session's `gpu` is init's retained end of
        // it, which outlives the owner. Through it the compositor reaches a restarted owner and keeps the desktop
        // (user/apple-agxd/RESTART.md). Other programs get no factory.
        let wb = match b.handle("gpu").filter(|_| native).and_then(|gpu| sys::dup(gpu, rights::ALL).ok()) {
            Some(factory) => wb.handle(dross_rt::protocol::gpu::FACTORY, factory),
            None => wb,
        };
        let mut child = dross_rt::protocol::gpu::connections(&b, wb).expect("gpu connection");
        // The CPU window server, which a native GPU one starts in its place if it can't use the GPU.
        if native && let Some(cpu) = b.handle("module/oscar-windowd") {
            child = child.handle("fallback/oscar-windowd", cpu);
        }
        let process = if native {
            bootstrap::spawn(image, "oscar-windowd-gpu", child, u64::MAX)
        } else {
            linux_windowd(&b, image, child)
        };
        process.expect("spawn GPU windowd")
    } else {
        bootstrap::spawn_with_toolkit(
            b.handle("module/oscar-windowd").expect("windowd image"),
            "oscar-windowd",
            wb,
            u64::MAX,
            b.handle("toolkit"),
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
        spawn_hosted(&b, image, &["oscar-vkdraw"], &env, boot)
    } else if doom {
        let boot = ab.send().expect("Doom bootstrap");
        spawn_hosted(
            &b,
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
            boot,
        )
    } else {
        bootstrap::spawn_with_toolkit(image, name, ab, u64::MAX, b.handle("toolkit"))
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

fn spawn_hosted(b: &Bootstrap, image: Handle, argv: &[&str], env: &[&str], boot: Handle) -> Result<Handle, dross_rt::Error> {
    sys::spawn_linux_on(b.handle("unix-launch"), image, argv, env, Some(boot))
        .inspect_err(|_| { let _ = sys::close(boot); })
}

/// The Linux-compat GPU window server, through unixd.
#[cfg(not(target_arch = "x86_64"))]
fn linux_windowd(b: &Bootstrap, image: Handle, child: Builder) -> Result<Handle, dross_abi::Error> {
    let environment = graphics_environment(b);
    let env: alloc::vec::Vec<&str> = environment.iter().map(|s| s.as_str()).collect();
    spawn_hosted(b, image, &["oscar-windowd-gpu"], &env, child.send()?)
}
#[cfg(target_arch = "x86_64")]
fn linux_windowd(_: &Bootstrap, _: Handle, _: Builder) -> Result<Handle, dross_abi::Error> {
    Err(dross_abi::Error::NotSupported)
}
