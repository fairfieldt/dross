//! Private native cohort supervisor; Root supplies inherited display and images.
//! No broker wire protocol is introduced: gpu must already be one fresh renderer connection.
use anyhow::{Result, anyhow, ensure};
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
    ensure!(
        b.handles.iter().filter(|(n, _)| n == "gpu").count() <= 1,
        "one fresh renderer GPU connection at most"
    );
    let (server, client) = sys::channel_create().map_err(err)?;
    let (control, lifetime) = sys::channel_create().map_err(err)?;
    let mut wb = Builder::default()
        .handle("display", handle("display")?)
        .handle("input", handle("input")?)
        .handle("client/workload", server)
        .handle("control", lifetime);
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
    if let Some(gpu) = b.handle("gpu") {
        wb = wb.handle("gpu", gpu);
    }
    // The supervisor never admits/uses this GPU connection itself or reuses it
    // for the client. Bootstrap's kernel transfer retains the delegated rights.
    let windowd = bootstrap::spawn(
        handle("module/windowd")?,
        "composition-windowd",
        wb,
        u64::MAX,
    )
    .map_err(err)?;
    // Builder::send moves attachments. Never close their old handle numbers:
    // native spawn may already have reused those slots.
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
        "composition session: PASS client and compositor exited after publication and GPU quiescence"
    );
    Ok(())
}
