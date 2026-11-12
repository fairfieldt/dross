// SPDX-License-Identifier: GPL-2.0-only
//! Native only. All outcomes park with every raw handle retained until WDT.
#![no_std]
#![no_main]
use apple_sio_admac_deny_probe::{
    self as probe, Fault, Ops, Probe,
    native::{Capture, Native},
};
use core::{
    fmt::{self, Write},
    sync::atomic::AtomicU32,
};
use dross_rt::{Handle, sys};
macro_rules! report{($($arg:tt)*)=>{record(format_args!($($arg)*))};}
fn record(args: fmt::Arguments<'_>) {
    let mut line = Line { b: [0; 1024], n: 0 };
    if line.write_fmt(args).is_ok() {
        if let Ok(text) = core::str::from_utf8(&line.b[..line.n]) {
            sys::log(text)
        }
    }
}
dross_rt::main!(main);
static PARK: AtomicU32 = AtomicU32::new(0);
fn run(boot: Handle, p: &mut Probe) -> Result<(), Fault> {
    let mut io = Native;
    let seed = Capture::read(boot)?;
    let ids = seed.ids();
    let s = probe::seed(&seed.bytes[..seed.nb], &ids[..seed.nh])?;
    if ids[..seed.nh].contains(&boot.0) {
        return Err(Fault::Bootstrap);
    }
    probe::descriptor_info(io.info(s.descriptor).map_err(Fault::Kernel)?)?;
    let descriptor = Capture::read(Handle(s.descriptor))?;
    let ids = descriptor.ids();
    let deny = probe::capsule(&descriptor.bytes[..descriptor.nb], &ids[..descriptor.nh])?;
    if deny == boot.0
        || deny == s.descriptor
        || deny == s.ready
        || seed.handles[..seed.nh].iter().any(|h| h.0 == deny)
    {
        return Err(Fault::Bootstrap);
    }
    report!(
        "SIO DENY start: native_backend=1 boot_epoch={} cpu_request=0",
        s.boot_epoch
    );
    p.run(deny, s.ready, &mut io)
}
struct Line {
    b: [u8; 1024],
    n: usize,
}
impl Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if s.len() > self.b.len() - self.n {
            return Err(fmt::Error);
        }
        self.b[self.n..self.n + s.len()].copy_from_slice(s.as_bytes());
        self.n += s.len();
        Ok(())
    }
}
fn raw(name: &str, v: &[u32; 54]) {
    for (base, words) in v.chunks(18).enumerate() {
        let mut line = Line { b: [0; 1024], n: 0 };
        let _ = write!(&mut line, "SIO DENY {name}: word={} raw=", base * 18);
        for w in words {
            let _ = write!(&mut line, "{w:08x} ");
        }
        if let Ok(text) = core::str::from_utf8(&line.b[..line.n]) {
            sys::log(text)
        }
    }
}
fn main(boot: Handle) -> i32 {
    let mut p = Probe::new();
    let result = run(boot, &mut p);
    report!(
        "SIO DENY result: native_backend=1 result={:?} stage={} epoch={} advances={} queries={} begin={} observed={} verified={} due={} ready_attempted={} ready_sent={} retain=park",
        result,
        p.stage as u64,
        p.epoch,
        p.advances,
        p.queries,
        p.started_ns,
        p.last_local_ns,
        p.verified_ns,
        p.deadline_ns,
        p.ready_attempted,
        p.ready_sent
    );
    if let Some(s) = p.snapshot {
        report!(
            "SIO DENY snapshot: version={} scope={:#x} epoch={} phase={} error={} start={} last={} due={} attempted_store={} irq={}/{}/{}/{}",
            s.version,
            s.scope,
            s.epoch,
            s.phase,
            s.error,
            s.started_ns,
            s.last_ns,
            s.deadline_ns,
            s.attempted_store,
            s.irq_seen,
            s.irq_at_ns,
            s.irq_source,
            s.irq_duplicate
        );
        raw("before", &s.before);
        raw("observed", &s.observed);
    }
    // No scope, bootstrap, descriptor, ready or unused pci handle is closed. Raw
    // Handle has no destructor; the live process retains its entire table.
    loop {
        let _ = sys::park(&PARK, 0, dross_rt::FOREVER);
        sys::yield_now();
    }
}
