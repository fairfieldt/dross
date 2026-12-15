//! One-shot saver, run after fsd and before boot-update. No PCI connection,
//! hardware grants, boot slots, or trial confirmation endpoint.
#![no_std]
#![no_main]
extern crate alloc;

use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    println,
    protocol::filesystem::{
        Directory,
        open_flags::{CREATE, EXCLUSIVE, READ, WRITE},
    },
    sys,
};
use pcid::guardian_report;

dross_rt::main!(main, stack = 64 << 10);

fn save(boot: &Bootstrap) -> Result<(), &'static str> {
    if boot.handles.len() != 3
        || boot.values.len() != 4
        || boot.value("program") != Some("transmeta-guard-save")
    {
        return Err("unexpected bootstrap");
    }
    let mode = guardian_report::Mode::parse(boot.value("guardian-mode").ok_or("missing mode")?)
        .ok_or("invalid mode")?;
    let nonce = guardian_report::parse_nonce(boot.value("guardian-nonce").ok_or("missing nonce")?)
        .ok_or("invalid nonce")?;
    let evidence = boot.handle("evidence").ok_or("missing evidence")?;
    let done = boot.handle("done").ok_or("missing acknowledgment")?;
    let frame = guardian_report::receive(mode, &nonce, |buf| {
        sys::channel_read(evidence, buf, &mut [], 0)
    })
    .ok_or("invalid evidence")?;
    let report = guardian_report::decode(mode, &nonce, &frame).ok_or("invalid report")?;
    let prefix = if mode.is_writer() {
        "transmeta-flash-first-write-gate"
    } else {
        "transmeta-flash-rollback-guard"
    };
    let name = alloc::format!("{prefix}-{}.txt", guardian_report::nonce_hex(&nonce));
    let mut files = Directory::from_bootstrap(boot, "files").ok_or("missing directory")?;
    let by = Deadline::from_now(Duration::from_secs(60));
    // Leave partial evidence intact on failure. A subsequent run cannot
    // overwrite it. Unlike the VAIO's dead RTC, the boot nonce is not the
    // epoch; any unlikely repeated nonce fails this exclusive create closed.
    let mut out = files
        .open(&name, CREATE | WRITE | EXCLUSIVE, by)
        .map_err(|_| "exclusive create")?;
    out.write_all(0, report, by).map_err(|_| "write")?;
    out.sync(by).map_err(|_| "file sync")?;
    drop(out);
    files.sync(by).map_err(|_| "directory sync")?;
    let mut file = files.open(&name, READ, by).map_err(|_| "reopen")?;
    if file.read_to_end(report.len(), by).map_err(|_| "readback")? != report {
        return Err("readback mismatch");
    }
    drop(file);
    drop(files);
    sys::channel_write(done, b"saved", &[]).map_err(|_| "acknowledgment")?;
    sys::close(done).map_err(|_| "closing acknowledgment")
}

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("guardian saver bootstrap");
    let _ = sys::close(handle);
    match save(&boot) {
        Ok(()) => 0,
        Err(reason) => {
            println!("transmeta-guard-save: {reason}");
            1
        }
    }
}
