// SPDX-License-Identifier: GPL-2.0-or-later
//! Exact held-only observation graph. No actuator interface exists here.
//! Known init-created owners/checked commands, not a global process census.
use super::Args;
use alloc::{string::String, vec::Vec};
use core::mem::ManuallyDrop;
use dross_rt::{Error, Handle, bootstrap::Bootstrap, owned::Process, sys};
use powerd::retained::{self, Reply, Request, Route, Status};
pub const CONF: &str = include_str!("observed-held.conf");
const RESET_CONF: &str = include_str!("observed-reset.conf");
const CONTROL_CONF: &str = include_str!("observed-reset-control.conf");
const NAMES: [&str; 14] = [
    "apple-smc",
    "powerd",
    "apple-agxd",
    "power-terminalcheck",
    "apple-watchdog",
    "apple-usbd",
    "apple-mtp",
    "fsd",
    "unix-netd",
    "unixd",
    "serviced",
    "/usr/sbin/dropbear",
    "/usr/sbin/dropbearconvert",
    "/usr/bin/kmsg",
];
const ALL: u16 = (1 << 14) - 1;
struct Record {
    role: usize,
    process: Process,
    checked: bool,
}
#[allow(dead_code)]
struct Grant {
    role: usize,
    name: String,
    kind: u64,
    rights: u64,
}
struct Owner {
    server: Handle,
    power: Option<Handle>,
    agx: Handle,
    child: Option<Handle>,
    blocked: bool,
    reset: bool,
    launched: u16,
    ready: bool,
    epoch: Option<u64>,
    records: ManuallyDrop<Vec<Record>>,
    grants: ManuallyDrop<Vec<Grant>>,
    resources: ManuallyDrop<Option<Bootstrap>>,
    resource_info: ManuallyDrop<Vec<[u64;6]>>,
}
static OWNER: dross_rt::Lock<Option<Owner>> = dross_rt::Lock::new(None);
fn role(name: &str) -> Option<usize> {
    NAMES.iter().position(|n| *n == name)
}
pub fn active() -> bool {
    OWNER.with(|o| o.is_some())
}
pub fn initialize(b: &Bootstrap, conf: &str) {
    if !conf
        .split_whitespace()
        .any(|v| matches!(v,"%qualification-profile=agx-observed-held-v1"|"%qualification-profile=agx-observed-reset-after-seal-v1"))
    {
        return;
    }
    let reset=conf==RESET_CONF || conf==CONTROL_CONF;
    let mut blocked = (conf != CONF && !reset)
        || b.value_u64("apple-smc-chip") != Some(0x8112)
        || b.value("apple-smc-board") != Some("apple,j413")
        || b.handle("module/unixd").is_none()
        || b.handle("module/serviced").is_none()
        || b.handle("module/rootfs.tar").is_none()
        || b.handle("module/tpmtfw-j413.bin").is_none()
        || b.handle("module/pcid").is_some()
        || b.handle("module/selftest").is_some()
        || b.handles.iter().any(|(n, _)| n.starts_with("module/test-"));
    for (name, _) in &b.handles {
        if let Some(module) = name.strip_prefix("module/") {
            if ![
                "init",
                "unixd",
                "serviced",
                "apple-watchdog",
                "apple-usbd",
                "apple-smc",
                "apple-mtp",
                "fsd",
                "unix-netd",
                "powerd",
                "apple-agxd",
                "power-terminalcheck",
                "rootfs.tar",
                "tpmtfw-j413.bin",
                "init.conf",
                "boot-epoch",
                "boot.return.status",
            ]
            .contains(&module)
            {
                blocked = true;
            }
        }
    }
    let (server, power) = sys::channel_create().expect("observed held supervisor");
    let (agx, child) = sys::channel_create().expect("observed held AGX");
    OWNER.with(|o| {
        *o = Some(Owner {
            server,
            power: Some(power),
            agx,
            child: Some(child),
            blocked,
            reset,
            launched: 0,
            ready: false,
            epoch: None,
            records: ManuallyDrop::new(Vec::new()),
            grants: ManuallyDrop::new(Vec::new()),
            resources: ManuallyDrop::new(None),
            resource_info: ManuallyDrop::new(Vec::new()),
        })
    });
}
pub fn refused() -> bool {
    OWNER.with(|o| o.as_ref().is_some_and(|o| o.blocked))
}
pub fn endpoint(program: &str) -> Option<Handle> {
    OWNER.with(|o| {
        let o = o.as_mut()?;
        match program {
            "powerd" => o.power.take(),
            "apple-agxd" => o.child.take(),
            _ => None,
        }
    })
}
fn grant(o: &mut Owner, role: usize, name: &str, handle: Handle) {
    let mut info = [0u64; 6];
    if o.grants.len() >= 128
        || o.grants.try_reserve(1).is_err()
        || sys::raw(
            dross_rt::abi::sys::OBJECT_INFO,
            [handle.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
        )
        .is_err()
    {
        o.blocked = true;
        return;
    }
    let mut label=String::new();
    if label.try_reserve_exact(name.len()).is_err() {
        o.blocked=true;
        return;
    }
    label.push_str(name);
    o.grants.push(Grant {
        role,
        name: label,
        kind: info[0],
        rights: info[1],
    });
}
pub fn note_special_grant(program: &str, name: &str, handle: Handle) {
    OWNER.with(|owner| {
        let Some(o) = owner else { return };
        let Some(r) = role(program) else {
            o.blocked = true;
            return;
        };
        if o.epoch.is_some() {
            return;
        }
        grant(o, r, name, handle);
    })
}
pub fn before_special(program: &str) -> bool {
    OWNER.with(|owner| {
        let Some(o) = owner else { return true };
        if o.epoch.is_some() {
            return false;
        }
        let Some(r) = role(program) else {
            o.blocked = true;
            return false;
        };
        if o.launched & (1 << r) != 0 {
            o.blocked = true;
        }
        o.launched |= 1 << r;
        true
    })
}
pub fn before_launch(args: &Args, pci: Option<Handle>) -> bool {
    let Some(program) = args.argv.first() else {
        return false;
    };
    if !before_special(program) {
        return false;
    }
    OWNER.with(|owner| {
        let Some(o) = owner else { return true };
        let Some(r) = role(program) else { return false };
        if pci.is_some() {
            o.blocked = true;
        }
        // Exact source configuration binds arguments, values, routing and order.
        // These independent checks forbid actuator/delegated launcher authority
        // even if a modified config still contains the reserved profile token.
        if args.handles.iter().any(|(n, _)| {
            if o.reset && ((program=="apple-smc" && n=="restart") || (program=="powerd" && n=="sealed-smc-restart")) {return false;}
            matches!(
                n.as_str(),
                "restart"
                    | "smc-restart"
                    | "sealed-smc-restart"
                    | "retained-supervisor"
                    | "terminal-retained"
                    | "supervisor"
                    | "pci"
            )
        }) {
            o.blocked = true;
        }
        for (n, h) in &args.handles {
            grant(o, r, n, *h);
        }
        true
    })
}
pub fn record(program: &str, process: Handle) {
    OWNER.with(|owner| {
        let Some(o) = owner else { return };
        if o.epoch.is_some() {
            return;
        }
        let Some(r) = role(program) else {
            o.blocked = true;
            return;
        };
        let Ok(raw) = sys::dup(process, dross_rt::abi::rights::ALL) else {
            o.blocked = true;
            return;
        };
        let mut info = [0u64; 6];
        if o.records.len() >= 14
            || o.records.try_reserve(1).is_err()
            || sys::raw(
                dross_rt::abi::sys::OBJECT_INFO,
                [raw.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
            )
            .is_err()
            || info[0] != 4
            || info[1] & dross_rt::abi::rights::WAIT as u64 == 0
        {
            o.blocked = true;
            let _ = sys::close(raw);
            return;
        }
        // SAFETY: a fresh duplicate with verified Process type/WAIT authority.
        o.records.push(Record {
            role: r,
            process: unsafe { Process::from_raw(raw) },
            checked: false,
        });
    })
}
pub fn checked_result(program: &str, result: Result<i64, Error>) {
    OWNER.with(|owner| {
        let Some(o) = owner else { return };
        let Some(r) = role(program) else {
            o.blocked = true;
            return;
        };
        if r < 12 || result != Ok(0) {
            o.blocked = true;
            return;
        }
        if let Some(record) = o.records.iter_mut().find(|v| v.role == r) {
            record.checked = true;
        } else {
            o.blocked = true;
        }
    })
}
pub fn startup_finished(ok: bool) {
    OWNER.with(|owner| {
        if let Some(o) = owner {
            if !ok {
                o.blocked = true;
            }
            o.ready = true;
        }
    })
}
fn perform(o: &mut Owner, b: &mut Bootstrap, r: Request) -> Status {
    if o.epoch.is_some() {
        return Status::Busy;
    }
    if o.blocked || !o.ready || o.launched != ALL || o.records.len() != 14 {
        return Status::Unsupported;
    }
    let mut last = sys::clock();
    if !retained::current(r, last) {
        return Status::TimedOut;
    }
    let mut seen = 0u16;
    for record in o.records.iter() {
        let now = sys::clock();
        if now < last || !retained::current(r, now) {
            return Status::TimedOut;
        }
        last = now;
        let bit = 1 << record.role;
        if seen & bit != 0 {
            return Status::Invalid;
        }
        seen |= bit;
        let state = sys::process_wait(record.process.as_handle().as_raw(), 0);
        if record.role < 12 {
            if state != Err(Error::TimedOut) {
                return Status::Busy;
            }
        } else if !record.checked || state != Ok(0) {
            return Status::Busy;
        }
    }
    if seen != ALL || b.handles.len() > 512 {
        return Status::Unsupported;
    }
    // Kernel bootstrap may contain unique, nonduplicable descriptor slots.
    // Validate and reserve ALL metadata before moving any ownership. Inspecting
    // OBJECT_INFO neither reads queued descriptors nor changes their rights.
    let mut info = Vec::new();
    if info.try_reserve_exact(b.handles.len()).is_err() {
        powerd::restart::receipt(format_args!("observed-held: root inventory reserve failed; custody retained"));
        return Status::Failed;
    }
    let mut nonduplicate=0;
    for (index, (name, handle)) in b.handles.iter().enumerate() {
        if b.handles[..index].iter().any(|(n,h)| n==name || h==handle) {
            powerd::restart::receipt(format_args!("observed-held: root inventory alias refused name={name}; custody retained"));
            return Status::Invalid;
        }
        let mut words=[0u64;6];
        if let Err(error)=sys::raw(dross_rt::abi::sys::OBJECT_INFO,[handle.0 as u64,words.as_mut_ptr()as u64,0,0,0,0]) {
            powerd::restart::receipt(format_args!("observed-held: root inventory validation failed name={name} error={error:?}; custody retained"));
            return Status::Failed;
        }
        if words[1] & dross_rt::abi::rights::DUPLICATE as u64 == 0 {nonduplicate+=1;}
        info.push(words);
    }
    let now = sys::clock();
    if now < last || !retained::current(r, now) { return Status::TimedOut; }
    let slots=info.len();
    // Irreversible before the first ownership move. No allocation, close,
    // descriptor read, right change or fallible operation lies between this
    // commitment and retaining the complete original named bootstrap inventory.
    // Every later outcome returns only to drive's retained terminal branch.
    o.epoch = Some(r.epoch);
    o.resource_info = ManuallyDrop::new(info);
    o.resources = ManuallyDrop::new(Some(core::mem::replace(b,Bootstrap{handles:Vec::new(),values:Vec::new()})));
    powerd::restart::receipt(format_args!("observed-held: original root inventory retained slots={slots} nonduplicable={nonduplicate}; descriptors unopened, rights unchanged"));
    powerd::restart::receipt(format_args!(
        "observed-held: commit epoch={} records=14 live=12; custody retained before AGX IPC",
        r.epoch
    ));
    match retained::call(o.agx, Route::Agx, r) {
        Ok(reply) if reply.status == Status::CustodySealed => {
            powerd::restart::receipt(format_args!(
                "observed-held: validated AGX acknowledgement epoch={} status=CustodySealed; no stop proof",
                r.epoch
            ));
            Status::CustodySealed
        }
        Ok(reply) if (reply.status as i32) < 0 => reply.status,
        Ok(_) => Status::Invalid,
        Err(Error::TimedOut) => Status::TimedOut,
        Err(_) => Status::Failed,
    }
}
pub fn drive(b: &mut Bootstrap) {
    OWNER.with(|owner| {
        let Some(o) = owner else { return };
        if o.epoch.is_none() {
            let mut bytes = [0; retained::BYTES];
            let mut hs = [Handle(0); dross_rt::abi::MSG_HANDLES];
            let request = match sys::channel_read(o.server, &mut bytes, &mut hs, 0) {
                Err(Error::TimedOut | Error::ShouldWait) => None,
                Ok((n, h)) => {
                    match retained::decode(&bytes[..n], h, Route::Supervisor) {
                        Some(r) => Some(r),
                        None => {
                            // Unexpected attachments remain in init's Process
                            // table. Never discard uncertain custody or retry.
                            o.blocked = true;
                            sys::log("observed-held: malformed private supervisor input; custody retained");
                            super::terminal::retain();
                        }
                    }
                }
                Err(_) => {
                    o.blocked = true;
                    sys::log("observed-held: private supervisor lost; custody retained");
                    super::terminal::retain();
                },
            };
            if let Some(r) = request {
                let status = perform(o, b, r);
                let _ = sys::channel_write(
                    o.server,
                    &Reply {
                        epoch: r.epoch,
                        status,
                    }
                    .encode(Route::Supervisor),
                    &[],
                );
            }
        }
        if o.epoch.is_some() {
            super::terminal::retain();
        }
    })
}
