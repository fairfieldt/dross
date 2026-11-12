// SPDX-License-Identifier: GPL-2.0-or-later
//! Distinct private terminal custody transaction. The reset gate is permanently
//! held by default; a separate five-ELF qualification can delegate the sole SMC
//! actuator after a matching owner seal. Ordinary stop and RAM inventory stay separate.
use super::Args;
use alloc::{string::String, vec::Vec};
use core::mem::ManuallyDrop;
use dross_rt::{Error, Handle, bootstrap::Bootstrap, owned::Process, sys};
use powerd::retained::{self, Reply, Request, Route, Status};
#[allow(dead_code)]
struct ResourceRecord {
    role: u8,
    name: String,
    kind: u64,
    rights: u64,
}
static OWNER: dross_rt::Lock<Option<Owner>> = dross_rt::Lock::new(None);
struct Owner {
    server: Handle,
    power: Option<Handle>,
    agx: Handle,
    agx_child: Option<Handle>,
    blocked: bool,
    qualification: bool,
    reset_after_seal: bool,
    planned: u8,
    launched: u8,
    ready: bool,
    committed: Option<u64>,
    processes: ManuallyDrop<Vec<(u8, Process)>>,
    inventory: ManuallyDrop<Vec<ResourceRecord>>,
    resources: ManuallyDrop<Vec<Handle>>,
}
fn role(name: &str) -> Option<u8> {
    match name {
        "apple-smc" => Some(1),
        "powerd" => Some(2),
        "apple-agxd" => Some(4),
        "power-terminalcheck" => Some(8),
        _ => None,
    }
}
pub fn active() -> bool {
    OWNER.with(|o| o.is_some())
}
pub fn committed() -> bool {
    OWNER.with(|o| o.as_ref().is_some_and(|o| o.committed.is_some()))
}
pub fn initialize(b: &Bootstrap, conf: &str) {
    let requested = conf.lines().any(|line| {
        let mut w = line.split_whitespace();
        w.next() == Some("native")
            && w.next() == Some("powerd")
            && w.any(|v| {
                v.strip_prefix('@')
                    .and_then(|v| v.split_once('='))
                    .is_some_and(|(_, v)| v == "terminal-control")
            })
    });
    if !requested {
        return;
    }
    let qualification = conf.lines().any(|line| {
        let mut w = line.split_whitespace();
        w.next() == Some("native")
            && w.next() == Some("power-terminalcheck")
            && w.any(|v| v == "%qualification-profile=agx-five-elf-v1")
    });
    let reset_after_seal = conf.lines().any(|line| {
        let mut w = line.split_whitespace();
        w.next() == Some("native")
            && w.next() == Some("powerd")
            && w.any(|v| {
                v.strip_prefix('@')
                    .and_then(|v| v.split_once('='))
                    .is_some_and(|(_, v)| v == "sealed-smc-restart")
            })
    });
    let mut blocked = b.value_u64("apple-smc-chip") != Some(0x8112)
        || b.value("apple-smc-board") != Some("apple,j413")
        || b.handle("module/unixd").is_some()
        || b.handle("module/selftest").is_some()
        || b.handle("module/pcid").is_some()
        || b.handles
            .iter()
            .any(|(name, _)| name.starts_with("module/test-"));
    blocked |= reset_after_seal && !qualification;
    let mut planned = 0;
    for line in conf.lines() {
        let mut w = line.split_whitespace();
        let Some(first) = w.next() else { continue };
        if first.starts_with('#') {
            continue;
        }
        match first {
            "native" => match w.next().and_then(role) {
                Some(bit) if planned & bit == 0 => {
                    planned |= bit;
                    if w.any(|v| !v.starts_with('@') && !v.starts_with('%')) {
                        blocked = true;
                    }
                }
                _ => blocked = true,
            },
            "channel" => {
                if w.next().is_none() || w.next().is_some() {
                    blocked = true;
                }
            }
            "wait" => {
                if w.next().is_none()
                    || !w
                        .next()
                        .and_then(|v| v.parse::<u64>().ok())
                        .is_some_and(|v| v > 0 && v <= 5000)
                    || w.next().is_some()
                {
                    blocked = true;
                }
            }
            _ => blocked = true,
        }
    }
    blocked |= planned != 15;
    let (server, power) = sys::channel_create().expect("retained init route");
    let (agx, agx_child) = sys::channel_create().expect("retained AGX route");
    OWNER.with(|o| {
        *o = Some(Owner {
            server,
            power: Some(power),
            agx,
            agx_child: Some(agx_child),
            blocked,
            qualification,
            reset_after_seal,
            planned,
            launched: 0,
            ready: false,
            committed: None,
            processes: ManuallyDrop::new(Vec::new()),
            inventory: ManuallyDrop::new(Vec::new()),
            resources: ManuallyDrop::new(Vec::new()),
        })
    });
}
pub fn endpoint(program: &str) -> Option<Handle> {
    OWNER.with(|o| {
        let o = o.as_mut()?;
        match program {
            "powerd" => o.power.take(),
            "apple-agxd" => o.agx_child.take(),
            _ => None,
        }
    })
}
pub fn before_launch(args: &Args, pci: Option<Handle>) -> bool {
    OWNER.with(|o| {
        let Some(o) = o.as_mut() else { return true };
        if o.committed.is_some() {
            return false;
        }
        let Some(bit) = role(&args.argv[0]) else {
            o.blocked = true;
            return true;
        };
        if o.launched & bit != 0 {
            o.blocked = true;
        }
        o.launched |= bit;
        if pci.is_some() || args.argv.len() != 1 {
            o.blocked = true;
        }
        let allowed: &[&str] = match bit {
            1 if o.reset_after_seal => &["mailbox", "sram", "gpio", "power", "ready", "restart"],
            1 => &["mailbox", "sram", "gpio", "power", "ready"],
            2 if o.reset_after_seal => &["smc", "terminal-control", "ready", "sealed-smc-restart"],
            2 => &["smc", "terminal-control", "ready"],
            4 => &["hardware", "factory"],
            _ => &["control"],
        };
        let mut seen = 0u16;
        for (name, handle) in &args.handles {
            // Describe the transferred authority without creating a raw alias
            // of @! slots. Its recorded Process retains the actual object.
            let mut info = [0u64; 6];
            if o.inventory.len() >= 64
                || o.inventory.try_reserve(1).is_err()
                || sys::raw(
                    dross_rt::abi::sys::OBJECT_INFO,
                    [handle.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
                )
                .is_err()
            {
                o.blocked = true;
            } else {
                o.inventory.push(ResourceRecord {
                    role: bit,
                    name: name.clone(),
                    kind: info[0],
                    rights: info[1],
                });
            }
            match allowed.iter().position(|v| *v == name) {
                Some(i) if seen & (1 << i) == 0 => seen |= 1 << i,
                _ => o.blocked = true,
            }
        }
        let required = match bit {
            1 if o.reset_after_seal => 63,
            1 => 31,
            2 if o.reset_after_seal => 11,
            2 => 3,
            4 => 3,
            _ => 1,
        };
        if seen & required != required {
            o.blocked = true;
        }
        for (key, value) in &args.values {
            let allowed = match bit {
                1 => [
                    "chip",
                    "board",
                    "mailbox-base",
                    "mailbox-size",
                    "sram-base",
                    "sram-size",
                ]
                .contains(&key.as_str()),
                4 => key == "mode" && value == "serve",
                8 if o.qualification => {
                    (key == "qualification-profile" && value == "agx-five-elf-v1")
                        || (key == "qualification-mode" && value == "no-request-control")
                }
                _ => false,
            };
            if !allowed {
                o.blocked = true;
            }
        }
        if bit == 8
            && o.qualification
            && (args
                .values
                .iter()
                .filter(|(k, v)| k == "qualification-profile" && v == "agx-five-elf-v1")
                .count()
                != 1
                || args
                    .values
                    .iter()
                    .filter(|(k, _)| k == "qualification-mode")
                    .count()
                    > 1)
        {
            o.blocked = true;
        }
        if bit == 4
            && args
                .values
                .iter()
                .filter(|(k, v)| k == "mode" && v == "serve")
                .count()
                != 1
        {
            o.blocked = true;
        }
        true
    })
}
pub fn record(program: &str, process: Handle) {
    OWNER.with(|o| {
        let Some(o) = o.as_mut() else { return };
        if o.committed.is_some() {
            return;
        }
        let Some(bit) = role(program) else {
            o.blocked = true;
            return;
        };
        let Ok(raw) = sys::dup(process, dross_rt::abi::rights::ALL) else {
            o.blocked = true;
            return;
        };
        let mut info = [0; 6];
        if sys::raw(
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
        // SAFETY: OBJECT_INFO verified unique duplicated Process authority above.
        let owned = unsafe { Process::from_raw(raw) };
        o.processes.push((bit, owned));
    })
}
pub fn startup_finished(ok: bool) {
    OWNER.with(|o| {
        if let Some(o) = o {
            if !ok {
                o.blocked = true;
            }
            o.ready = true;
        }
    })
}
fn snapshot(b: &Bootstrap) -> Result<Vec<Handle>, Error> {
    if b.handles.len() > 512 {
        return Err(Error::NotSupported);
    }
    let mut copies = Vec::new();
    copies
        .try_reserve_exact(b.handles.len())
        .map_err(|_| Error::NoMemory)?;
    for (_, handle) in &b.handles {
        match sys::dup(*handle, dross_rt::abi::rights::ALL) {
            Ok(raw) => copies.push(raw),
            Err(error) => {
                for copy in copies {
                    let _ = sys::close(copy);
                }
                return Err(error);
            }
        }
    }
    Ok(copies)
}
fn perform(o: &mut Owner, b: &Bootstrap, r: Request) -> Status {
    if o.committed.is_some() {
        return Status::Busy;
    }
    if o.blocked || !o.ready || o.planned != 15 || o.launched != 15 {
        return Status::Unsupported;
    }
    let mut seen = 0;
    let mut last = sys::clock();
    if !retained::current(r, last) {
        return Status::TimedOut;
    }
    for (bit, process) in o.processes.iter() {
        let now = sys::clock();
        if now < last || !retained::current(r, now) {
            return Status::TimedOut;
        }
        last = now;
        if seen & bit != 0
            || sys::process_wait(process.as_handle().as_raw(), 0) != Err(Error::TimedOut)
        {
            return Status::Busy;
        }
        seen |= bit;
    }
    if seen != 15 {
        return Status::Busy;
    }
    let resources = match snapshot(b) {
        Ok(resources) => resources,
        Err(_) => return Status::Unsupported,
    };
    let now = sys::clock();
    if now < last || !retained::current(r, now) {
        for resource in resources {
            let _ = sys::close(resource);
        }
        return Status::TimedOut;
    }
    // ALL process authority and current root/bootstrap resource copies are
    // retained BEFORE first AGX publication. Moved resources remain in the
    // recorded owner process and its retained backend; no ordinary stop runs.
    o.resources = ManuallyDrop::new(resources);
    o.committed = Some(r.epoch);
    sys::log("init: irreversible terminal epoch committed; inventory retained before AGX seal");
    match retained::call(o.agx, Route::Agx, r) {
        Ok(reply) if reply.status == Status::CustodySealed => Status::CustodySealed,
        Ok(reply) if (reply.status as i32) < 0 => reply.status,
        Ok(_) => Status::Failed,
        Err(Error::TimedOut) => Status::TimedOut,
        Err(_) => Status::Failed,
    }
}
pub fn step(b: &Bootstrap) {
    OWNER.with(|owner| {
        let Some(o) = owner.as_mut() else { return };
        if o.committed.is_some() {
            return;
        }
        let mut bytes = [0; retained::BYTES];
        let mut hs = [Handle(0); dross_rt::abi::MSG_HANDLES];
        let r = match sys::channel_read(o.server, &mut bytes, &mut hs, 0) {
            Err(Error::TimedOut | Error::ShouldWait) => return,
            Ok((n, h)) => {
                for handle in &hs[..h] {
                    let _ = sys::close(*handle);
                }
                retained::decode(&bytes[..n], h, Route::Supervisor)
            }
            Err(_) => return,
        };
        let Some(r) = r else { return };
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
    })
}
pub fn drive(b: &Bootstrap) {
    if active() {
        step(b);
        if committed() {
            super::terminal::retain();
        }
    }
}
