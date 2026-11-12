//! Private native cohort supervisor; Root supplies inherited display and images.
//! The trusted factory stays here; one fresh restricted renderer moves to windowd.
extern crate alloc;
#[path = "../composition_session.rs"]
mod admission;
#[path = "../../../native/src/session_spawn_native.rs"]
mod owned_spawn;
use admission::Admission;
use anyhow::{Result, anyhow, ensure};
use dross_rt::owned::OwnedHandle;
use dross_rt::{
    Handle,
    bootstrap::{self, Builder},
    sys,
};
fn err(e: dross_rt::Error) -> anyhow::Error {
    anyhow!("cohort supervisor: {e:?}")
}
fn close(h: Handle) {
    let _ = sys::close(h);
}
fn main() -> Result<()> {
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    let b = dross_native_honeykrisp::take_bootstrap().ok_or_else(|| anyhow!("bootstrap"))?;
    #[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
    let b = dross_rt::bootstrap::Bootstrap::read(Handle(1)).map_err(err)?;
    let handle = |name| b.handle(name).ok_or_else(|| anyhow!("missing {name}"));
    let admission = Admission::read(&b).map_err(err)?;
    let (server, client) = sys::channel_create().map_err(err)?;
    let (control, lifetime) = sys::channel_create().map_err(err)?;
    let mut wb = Builder::default();
    for key in [
        "width",
        "height",
        "stride",
        "format",
        "offset",
        "boot-epoch",
    ] {
        if let Some(v) = b.value(key) {
            wb = wb.value(key, v);
        }
    }
    wb = wb.value("composition-mode", admission.mode.name());
    // Wrap fresh owned handles before any fallible CONNECT/send/spawn operation.
    // The shared native adapter commits MOVE owners before slots can be reused.
    let mut attachments = vec![unsafe { OwnedHandle::from_raw(server) }, unsafe {
        OwnedHandle::from_raw(lifetime)
    }];
    let renderer = admission
        .renderer(dross_rt::protocol::gpu::connect)
        .map_err(err)?;
    let renderer_raw = renderer;
    if let Some(renderer) = renderer {
        let owner = unsafe { OwnedHandle::from_raw(renderer) };
        attachments.push(owner);
    }
    for (name, h) in admission
        .windowd_handles(server, lifetime, renderer_raw)
        .map_err(err)?
    {
        wb = wb.handle(name, h);
    }
    // Explicit allowlist above: never factory, owner capsule, or unrelated
    // bootstrap capabilities. The app below receives only its window channel.
    let windowd = owned_spawn::native(
        handle("module/windowd")?,
        "composition-windowd",
        wb,
        attachments,
    )
    .map_err(err)?;
    let app = bootstrap::spawn(
        handle("module/client")?,
        "composition-load",
        Builder::default().handle("window", client),
        u64::MAX,
    );
    let app_result = match app {
        Ok(app) => {
            let result = sys::process_wait(app, sys::after_ms(125_000));
            if result.is_ok() {
                close(app);
            }
            result
        }
        Err(e) => Err(e),
    };
    close(control);
    let server_result = sys::process_wait(windowd, sys::after_ms(30_000));
    if server_result.is_err() || app_result.is_err() {
        // Do not terminate unknown owners or allow parent teardown to imply a
        // completed child. Root's already qualified external watchdog owns recovery.
        eprintln!(
            "composition supervisor: uncertain child status app={app_result:?} windowd={server_result:?}; retaining custody"
        );
        loop {
            std::thread::park();
        }
    }
    close(windowd);
    ensure!(
        app_result == Ok(0) && server_result == Ok(0),
        "cohort failed app={app_result:?} windowd={server_result:?}"
    );
    eprintln!(
        "composition session: PASS mode={} source={} client and compositor exited after publication and GPU quiescence",
        admission.mode.name(),
        option_env!("DROSS_SOURCE_SHA").unwrap_or("unrecorded")
    );
    Ok(())
}
