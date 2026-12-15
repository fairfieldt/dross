//! The only execution path before the ordinary process graph. Never pass
//! through launch_native, whose general argument routing and extra grants
//! are intentionally unavailable to this one-shot owner.
use super::{guardian_graph, guardian_report};
use alloc::vec::Vec;
use dross_abi::rights;
use dross_rt::{
    Handle,
    bootstrap::{self, Bootstrap, Builder},
    sys,
};

fn unique(b: &Bootstrap, name: &str) -> Option<Handle> {
    let mut handles = b.handles.iter().filter(|(n, _)| n == name);
    let (_, handle) = handles.next()?;
    handles.next().is_none().then_some(*handle)
}

fn run(
    b: &Bootstrap,
    mode: guardian_report::Mode,
) -> Option<(Handle, alloc::string::String, guardian_report::Mode)> {
    if !cfg!(target_arch = "x86")
        || b.value("platform") != Some("pc")
        || b.value("cpu-vendor") != Some("GenuineTMx86")
        || b.value("hypervisor") != Some("0")
        || b.value("pci-config") != Some("ports")
        || match (mode, b.value("dross-boot-slot")) {
            (guardian_report::Mode::Qualify, Some("trial")) => false,
            (guardian_report::Mode::WriterWithheld, Some("trial")) => false,
            (guardian_report::Mode::WriterAuthorized, Some("trial")) => false,
            (guardian_report::Mode::Resident, Some("boot" | "previous" | "trial")) => false,
            _ => true,
        }
        || b.handle("module/normal-cms").is_some()
    {
        return None;
    }
    for name in [
        "module/init.conf",
        "module/transmeta-guard-save",
        "module/pcid",
        "module/unixd",
        "module/boot-update",
        "module/ali-watchdog",
    ] {
        unique(b, name)?;
    }
    let mut nonce = [0; 16];
    sys::random(&mut nonce).ok()?;
    let nonce_text = guardian_report::nonce_hex(&nonce);
    let image = unique(b, "module/transmeta-romctl")?;
    let ports = sys::resource_sub(unique(b, "resource/ioport")?, 0xcf8, 8).ok()?;
    let rom = sys::resource_sub(unique(b, "resource/physical")?, 0xfff8_0000, 0x80000).ok()?;
    let (receive, send) = sys::channel_create().ok()?;
    let producer = sys::dup(send, rights::WRITE | rights::TRANSFER).ok()?;
    sys::close(send).ok()?;
    let operation = if mode.is_writer() {
        "first-write"
    } else {
        "rollback-guard"
    };
    let seed = Builder::default()
        .handle("pci-config", ports)
        .handle("system-rom", rom)
        .handle("evidence", producer)
        .value("operation", operation)
        .value("guardian-mode", mode.as_str())
        .value("guardian-nonce", &nonce_text)
        .value("guardian-slot", b.value("dross-boot-slot")?);
    let seed = match mode {
        guardian_report::Mode::WriterWithheld => seed.value("write-authorization", "WITHHELD"),
        guardian_report::Mode::WriterAuthorized => seed.value(
            "write-authorization",
            guardian_report::AUTHORIZED_WRITE_TOKEN,
        ),
        _ => seed,
    };
    let process = bootstrap::spawn(image, "transmeta-romctl", seed, u64::MAX).ok()?;
    // Waiting on the process, not a ready word, guarantees the ports and
    // ROM are no longer in use. No exit, nonzero exit or bad evidence halts.
    let exit = sys::process_wait(process, sys::after_ms(180_000));
    sys::close(process).ok()?;
    if exit != Ok(0) {
        return None;
    }
    let frame = guardian_report::receive(mode, &nonce, |buf| {
        sys::channel_read(receive, buf, &mut [], 0)
    })?;
    sys::close(receive).ok()?;

    // A fresh unidirectional endpoint. The kernel copies the complete frame
    // into its queue. No memory handles or sender aliases reach the saver.
    let (write, read) = sys::channel_create().ok()?;
    sys::channel_write(write, &frame, &[]).ok()?;
    sys::close(write).ok()?;
    let evidence = sys::dup(read, rights::READ | rights::TRANSFER).ok()?;
    sys::close(read).ok()?;
    Some((evidence, nonce_text, mode))
}

pub fn pre_pci(
    b: &Bootstrap,
    all: &[Vec<&str>],
) -> Option<(Handle, alloc::string::String, guardian_report::Mode)> {
    let requested = b.handle("module/transmeta-guard-save").is_some()
        || (b.handle("module/transmeta-romctl").is_some() && b.handle("module/pcid").is_some());
    match guardian_graph::guarded(all, requested) {
        Ok(None) => return None,
        Ok(Some(mode)) => {
            if let Some(evidence) = run(b, mode) {
                return Some(evidence);
            }
        }
        Err(()) => {}
    }
    // On timeout the owner might still be in a transaction. Never start
    // another process, request reset or touch the hardware in this state.
    sys::log("init: rollback guard failed; startup halted");
    let waiter = sys::notify_create().expect("rollback guard halt");
    loop {
        let _ = sys::notify_wait(waiter, dross_rt::FOREVER);
    }
}
