//! `initctl`: a root shell's control of what init started, on a thread of init's own (DRIVER-RESTART.md, "Init
//! control").
//!
//! unixd serves init's `initctl` channel as /dev/initctl (root only); the protocol is dross_rt::initctl, fixed-size
//! messages, anything else refused.
//!
//! `reset` answers first, then restarts (or with flag 0 powers off) without waiting for the session's end or any
//! drain: the disks are finished (the kernel bounds it), powerd is asked on `@initctl-power` if a line gives powerd
//! that channel (`system/initctl`), for at most 1.9 s, and if the machine is still running 2 s after powerd
//! accepted, or powerd refused or did not answer, the kernel resets it (SYSTEM_RESET; with power off, the exit
//! init's own end uses). This thread does it, so it works while init's main thread is stuck in a session end.
use alloc::{string::String, vec::Vec};
use core::sync::atomic::{AtomicU32, Ordering};
use dross_abi::rights;
use dross_rt::initctl::*;
use dross_rt::{Handle, println, sys};

use crate::service;

/// How long a connection has to send its request.
const REQUEST_MS: u64 = 5_000;
/// How long a terminated program has to go.
const TERMINATE_MS: u64 = 5_000;
/// A service stop is given its `%stop-ms`, then this long for the kill and for its next start.
const SERVICE_MARGIN_MS: u64 = 15_000;

/// What init started, in the order it started them.
enum Entry {
    Service(usize),
    Program { name: String, kind: Kind, process: Handle, pid: u64, code: Option<i64> },
}
// SAFETY: handles are plain numbers of this process.
unsafe impl Send for Entry {}

static ENTRIES: dross_rt::Lock<Vec<Entry>> = dross_rt::Lock::new(Vec::new());
/// init's end of powerd's `system/initctl` (0: none).
static POWER: AtomicU32 = AtomicU32::new(0);

/// A `native` or `start` line's process: init keeps a duplicate that can end it.
pub fn record(kind: Kind, program: &str, process: Handle) {
    let Ok(process) = sys::dup(process, rights::ALL) else { return };
    let name = String::from(program.rsplit('/').next().unwrap_or(program));
    let pid = sys::process_info(process).map_or(0, |info| info.pid);
    ENTRIES.with(|entries| entries.push(Entry::Program { name, kind, process, pid, code: None }));
}

/// A `service` line, by its id in service.rs.
pub fn record_service(id: usize) {
    ENTRIES.with(|entries| entries.push(Entry::Service(id)));
}

/// init's end of the channel whose other end powerd holds as `system/initctl`.
pub fn set_power(channel: Handle) {
    POWER.store(channel.0, Ordering::Relaxed);
}

/// Serves an operator's connections while its endpoint is open.
pub fn start(listen: Handle, system: Handle) {
    match dross_rt::thread::spawn(u64::MAX, move || serve(listen, system)) {
        Ok(thread) => { let _ = sys::close(thread); }
        Err(error) => {
            let _ = sys::close(listen);
            println!("initctl: no control thread: {error:?}");
        }
    }
}

fn serve(listen: Handle, system: Handle) {
    loop {
        let mut bytes = [0u8; 16];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        match sys::channel_read(listen, &mut bytes, &mut handles, dross_rt::FOREVER) {
            Ok((8, 1)) if bytes[..4] == *CONNECT => {
                let pid = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
                connection(handles[0], pid, system);
            }
            Ok((_, n)) => for &handle in &handles[..n] { let _ = sys::close(handle); },
            Err(dross_rt::Error::PeerClosed) => {
                let _ = sys::close(listen);
                return;
            }
            Err(_) => {}
        }
    }
}

/// One request and its replies.
fn connection(channel: Handle, pid: u32, system: Handle) {
    let mut bytes = [0u8; REQUEST_BYTES + 1];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    let request = match sys::channel_read(channel, &mut bytes, &mut handles, sys::after_ms(REQUEST_MS)) {
        Ok((n, 0)) => Request::decode(&bytes[..n]),
        Ok((_, count)) => {
            for &handle in &handles[..count] { let _ = sys::close(handle); }
            None
        }
        Err(_) => None,
    };
    let reply = |record: &Record| { let _ = sys::channel_write(channel, &record.encode(), &[]); };
    let Some(request) = request else {
        println!("initctl: refused a malformed request from pid {pid}");
        reply(&Record::done(STATUS_INVALID));
        let _ = sys::close(channel);
        return;
    };
    if crate::sleep::retained() && !matches!(request.op, Op::List | Op::Threads | Op::Memory) {
        reply(&Record::done(STATUS_HALTED));
        let _ = sys::close(channel);
        return;
    }
    match request.op {
        Op::Sleep | Op::SleepCheck | Op::SleepPark => {
            println!("initctl: {:?} by pid {pid}", request.op);
            let status = crate::sleep::request(request.op);
            println!("initctl: {:?}: {}", request.op, describe(status));
            reply(&Record::done(status));
        }
        Op::List => {
            for record in list() { reply(&record); }
            reply(&Record::done(0));
        }
        Op::Threads => {
            println!("initctl: blocked threads requested by pid {pid}");
            let status = if sys::system_threads(system).is_ok() { 0 } else { STATUS_FAILED };
            reply(&Record::done(status));
        }
        Op::Memory => {
            println!("initctl: memory census requested by pid {pid}");
            let status = if sys::system_memory_census(system).is_ok() { 0 } else { STATUS_FAILED };
            reply(&Record::done(status));
        }
        Op::Reset => {
            println!("initctl: {} requested by pid {pid}", if request.power_off { "power-off" } else { "reset" });
            reply(&Record::done(0));
            let _ = sys::close(channel);
            reset(system, request.power_off);
        }
        op => {
            println!("initctl: {op:?} {} requested by pid {pid}", request.name);
            // Restart, start and kill pick a service over a one-shot program of the same name; with no such
            // service, the program is found (and refused as not a service, but for kill, which ends it).
            let services = matches!(op, Op::Restart | Op::Start | Op::Kill);
            // A program run by several services (`%service=NAME` lines) stops, starts or restarts on all of
            // them, in line order, when named by its program; the first failure is reported.
            let shared = by_program(&request.name);
            let status = if find(&request.name, true) == Err(STATUS_NOT_FOUND) && !shared.is_empty() {
                shared.into_iter().map(|number| act(number, op)).find(|&status| status != 0).unwrap_or(0)
            } else {
                match find(&request.name, services).or_else(|e| if services && e == STATUS_NOT_FOUND { find(&request.name, false) } else { Err(e) }) {
                    Ok(number) => act(number, op),
                    Err(status) => status,
                }
            };
            println!("initctl: {op:?} {}: {}", request.name, describe(status));
            reply(&Record::done(status));
        }
    }
    let _ = sys::close(channel);
}

fn describe(status: i32) -> &'static str {
    match status {
        0 => "done",
        STATUS_NOT_FOUND => "no such program",
        STATUS_AMBIGUOUS => "more than one program has that name",
        STATUS_NOT_SERVICE => "not a service",
        STATUS_TIMED_OUT => "timed out",
        STATUS_HALTED => "halted for the session's end",
        STATUS_FAILED => "failed",
        _ => "invalid",
    }
}

fn service_state(state: service::State) -> u8 {
    match state {
        service::State::Waiting => STATE_WAITING,
        service::State::Running => STATE_RUNNING,
        service::State::Stopping => STATE_STOPPING,
        service::State::Stopped | service::State::PciBlocked => STATE_STOPPED,
        service::State::Halted => STATE_HALTED,
    }
}

/// Every program init started, as `initctl list` shows them.
fn list() -> Vec<Record> {
    ENTRIES.with(|entries| {
        entries.iter_mut().enumerate().map(|(number, entry)| match entry {
            Entry::Service(id) => {
                let status = service::status(*id);
                let status = status.as_ref();
                Record {
                    kind: Kind::Service as u8,
                    state: status.map_or(STATE_HALTED, |s| service_state(s.state)),
                    shipped: status.is_some_and(|s| s.shipped),
                    number: number as u32,
                    pid: status.map_or(0, |s| s.pid),
                    starts: status.map_or(0, |s| s.starts),
                    code: status.and_then(|s| s.last),
                    name: status.map_or_else(String::new, |s| s.name.clone()),
                    ..Default::default()
                }
            }
            Entry::Program { name, kind, process, pid, code } => {
                if code.is_none() && let Ok(exit) = sys::process_wait(*process, 0) {
                    *code = Some(exit);
                }
                Record {
                    kind: *kind as u8,
                    state: if code.is_some() { STATE_EXITED } else { STATE_RUNNING },
                    number: number as u32,
                    pid: *pid,
                    starts: 1,
                    code: *code,
                    name: name.clone(),
                    ..Default::default()
                }
            }
        }).collect()
    })
}

/// The program `name` names: its number in the list, or the one program with that name.
/// The services that run program `name` under other names (`%service=NAME`), by number.
fn by_program(name: &str) -> Vec<usize> {
    ENTRIES.with(|entries| entries.iter().enumerate().filter_map(|(number, entry)| match entry {
        Entry::Service(id) => service::status(*id).filter(|s| s.program == name && s.name != name).map(|_| number),
        Entry::Program { .. } => None,
    }).collect())
}

/// The program numbered or named `name`. `services`: only services count, as only they start again, so a
/// one-shot program of the same name doesn't make the name ambiguous.
fn find(name: &str, services: bool) -> Result<usize, i32> {
    let names: Vec<String> = ENTRIES.with(|entries| entries.iter().map(|entry| match entry {
        Entry::Service(id) => service::status(*id).map_or_else(String::new, |s| s.name),
        Entry::Program { .. } if services => String::new(),
        Entry::Program { name, .. } => name.clone(),
    }).collect());
    if name.bytes().all(|b| b.is_ascii_digit()) {
        return name.parse::<usize>().ok().filter(|&n| n < names.len()).ok_or(STATUS_NOT_FOUND);
    }
    let mut found = names.iter().enumerate().filter(|(_, n)| *n == name).map(|(number, _)| number);
    match (found.next(), found.next()) {
        (Some(number), None) => Ok(number),
        (Some(_), Some(_)) => Err(STATUS_AMBIGUOUS),
        (None, _) => Err(STATUS_NOT_FOUND),
    }
}

/// Stop, restart or start program `number`.
fn act(number: usize, op: Op) -> i32 {
    enum Target { Service(usize), Program(Handle) }
    let target = ENTRIES.with(|entries| match entries.get(number) {
        Some(Entry::Service(id)) => Some(Target::Service(*id)),
        Some(Entry::Program { process, .. }) => Some(Target::Program(*process)),
        None => None,
    });
    match target {
        None => STATUS_NOT_FOUND,
        Some(Target::Program(process)) => {
            if !matches!(op, Op::Stop | Op::Kill) {
                return STATUS_NOT_SERVICE;
            }
            // Not a service: ended, and not started again.
            if let Ok(code) = sys::process_wait(process, 0) {
                set_code(number, code);
                return 0;
            }
            if sys::process_terminate(process, -9).is_err() {
                return STATUS_FAILED;
            }
            match sys::process_wait(process, sys::after_ms(TERMINATE_MS)) {
                Ok(code) => {
                    set_code(number, code);
                    0
                }
                Err(_) => STATUS_TIMED_OUT,
            }
        }
        Some(Target::Service(id)) => {
            let Some(before) = service::status(id) else { return STATUS_NOT_FOUND };
            let order = match op {
                Op::Stop => service::Order::Stop,
                Op::Restart => service::Order::Restart,
                Op::Kill => service::Order::Kill,
                _ => service::Order::None,
            };
            match service::order(id, order) {
                Err(service::State::Halted) => return STATUS_HALTED,
                Err(service::State::PciBlocked) => return STATUS_FAILED,
                _ => {}
            }
            let deadline = sys::after_ms(before.stop_ms + SERVICE_MARGIN_MS);
            let wait = sys::notify_create().expect("initctl wait");
            let status = loop {
                let now = service::status(id);
                let done = now.as_ref().is_some_and(|s| match op {
                    Op::Stop => s.state == service::State::Stopped,
                    Op::Restart | Op::Kill => s.state == service::State::Running && s.starts > before.starts,
                    _ => s.state == service::State::Running,
                });
                if done { break 0; }
                match now.map(|s| s.state) {
                    Some(service::State::Halted) => break STATUS_HALTED,
                    Some(service::State::PciBlocked) => break STATUS_FAILED,
                    _ => {}
                }
                if sys::clock() >= deadline { break STATUS_TIMED_OUT; }
                let _ = sys::notify_wait(wait, sys::after_ms(50));
            };
            let _ = sys::close(wait);
            status
        }
    }
}

fn set_code(number: usize, exit: i64) {
    ENTRIES.with(|entries| if let Some(Entry::Program { code, .. }) = entries.get_mut(number) { *code = Some(exit) });
}

/// The forced reset: never returns.
fn reset(system: Handle, power_off: bool) -> ! {
    use powerd::restart::{Reply, Request, Status, REPLY_BYTES};
    let what = if power_off { "power-off" } else { "restart" };
    println!("initctl: forced {what}; not waiting for the session's end");
    let finished = crate::finish_disks("before the forced power action");
    if !finished {
        println!("initctl: forcing {what} with incomplete storage drain");
    }
    let channel = Handle(POWER.load(Ordering::Relaxed));
    if channel.0 == 0 {
        println!("initctl: no powerd route; the kernel {what}s");
    } else {
        let action = if power_off { powerd::system::Action::PowerOff } else { powerd::system::Action::Restart };
        let route = action.forced_route();
        let request = Request { epoch: sys::clock().max(1), deadline: sys::after_ms(1900) };
        let status = sys::channel_write(channel, &request.encode(route), &[]).and_then(|()| {
            let mut bytes = [0u8; REPLY_BYTES];
            let (n, h) = sys::channel_read(channel, &mut bytes, &mut [], request.deadline)?;
            Reply::decode(&bytes[..n], h, route, request, sys::clock()).map(|r| r.status).ok_or(dross_rt::Error::InvalidArgs)
        });
        println!("initctl: powerd {action:?}: {status:?}");
        if status == Ok(Status::CommandAcknowledged) {
            let wait = sys::notify_create().expect("initctl reset wait");
            let _ = sys::notify_wait(wait, sys::after_ms(2000));
            println!("initctl: still running 2 s after powerd accepted the {what}");
        }
    }
    println!("initctl: kernel {what}");
    if !power_off {
        let _ = sys::raw(dross_abi::sys::SYSTEM_RESET, [system.0 as u64, 0, 0, 0, 0, 0]);
        println!("initctl: the kernel did not reset; its exit follows");
        sys::system_exit_now(system, u64::from(!finished))
    }
    sys::system_power_off_now(system)
}

