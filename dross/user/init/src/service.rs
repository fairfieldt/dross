//! `service NAME ARGS...`: a native program init keeps running, so a driver or service can be replaced on a
//! running machine without a reboot.
//!
//! It starts like a `native` line. When the process exits, for any reason, init starts it again with the same
//! handles and values. One that exits within 5 s of starting waits 5 s first, then twice as long each time it does
//! so again, up to 30 s; init logs the first three such exits, then says once that it goes on quietly. A file on the
//! root replaces the built-in program when it exists: `/tmp/services/NAME` unless `%shipped=PATH` (not passed on) names another. Init looks at it when it starts a run, so a new build takes
//! over at `initctl restart NAME` (which ship.py --restart runs after writing the file): init asks the running process to stop (the bytes `stop` on its `service/stop` channel), ends it if it has
//! not gone in five seconds (`%stop-ms=MS`, up to a minute), and starts the new file. A service that stops must leave its hardware safe to take
//! again. Before exiting it may answer `stopped` followed by a handoff, bytes and handles that the next start
//! reads from `service/handoff` (dross_rt::service). `service-start` tells the program which start this is,
//! from 1. The contract is DRIVER-RESTART.md.
//!
//! What a service is given must be something init can give twice: channel ends and duplicable grants. A
//! move-only grant (`@!NAME=`) cannot belong to a service. The service's own peers see one channel that
//! stays open across restarts. A hardware capsule (`@hardware/...=NAME`) is a channel holding one message that
//! its reader consumes: init reads it once and gives each start a new channel holding the same bytes and
//! duplicates of its handles, so the program reads it as before.
//!
//! With `%image-time=SECONDS` (passed on: the launcher reads it too), a shipped file is used only if it was shipped
//! after the image was built: tools/ship.py writes `PATH.source` beside it, the commit and when it was shipped. A
//! shipped file with an older record, or none, is retired: the built-in runs, and the log says so once. Shipping a
//! newer build brings it back.
//!
//! With `%unix=1` (not passed on) the program is a Unix one, started like a `start` line: its arguments are its
//! argv, and the line's handles and values its bootstrap. Everything above holds, except that a Unix program
//! cannot read `service/stop` or hand anything on: a stop sends it SIGTERM (BusyBox's `kill`, through unixd) and ends
//! it if it has not gone once `%stop-ms` has passed.
//!
//! A root shell's `initctl stop NAME` stops a service the same way and keeps it stopped until `initctl start` or
//! `initctl restart`; `restart` stops it and starts it at once (control.rs). A handoff given at that stop goes to
//! the next start, as for a shipped build.
//!
//! With `%end-stop=1` (not passed on) the service is stopped the same way at the session's end, once the disks have
//! finished and before the machine resets, and init waits for it within `%stop-ms`, logging how it went: a disk
//! controller's driver (nvmed) gets to flush and shut the drive down rather than have it lose power mid-write.
use alloc::{format, string::String, vec::Vec};
use dross_abi::rights;
use dross_rt::{Handle, bootstrap::Builder, println, sys};

/// How long a stop request is given unless the line's `%stop-ms` (not passed on) says otherwise, up to a minute.
/// A running service's supervisor sleeps until its run exits or initctl posts an order to its event queue; it
/// looks at the shipped file only when it starts a run. Without an event queue it looks for orders this often.
const ORDER_MS: u64 = 200;
/// Event keys on a supervisor's queue.
const EXITED_KEY: u64 = 1;
const ORDER_KEY: u64 = 2;
pub const STOP_MS: u64 = 5_000;
pub const MAX_STOP_MS: u64 = 60_000;
/// A service that exits sooner than this after starting waits this long before its next start.
const SETTLE_MS: u64 = 5_000;
/// One that keeps doing so (Dropbear with no network to listen on) waits twice as long each time, up to this; init
/// says so for the first few, then once, then nothing until a run lasts.
const MAX_SETTLE_MS: u64 = 30_000;
const LOUD_QUICK_EXITS: u32 = 3;
/// Where `ship.py --restart NAME` puts a new build when the line names no `%shipped` path.
pub const SHIPPED_DIR: &str = "/tmp/services";

/// Each service's current run, by name: its process and init's end of its stop channel (duplicates), for the
/// session's end (main.rs drain_graphics), which stops a service launcher as it stops a `native` one.
static RUNS: dross_rt::Lock<Vec<(String, Handle, Handle)>> = dross_rt::Lock::new(Vec::new());
/// Services that are not started again: the session is ending.
static HALTED: dross_rt::Lock<Vec<String>> = dross_rt::Lock::new(Vec::new());

/// Ends a service's restarts and hands back its current run (process, stop channel), if it has one: the caller asks it
/// to stop. Its supervisor starts it no more.
pub fn halt(name: &str) -> Option<(Handle, Handle)> {
    HALTED.with(|halted| halted.push(String::from(name)));
    RUNS.with(|runs| runs.iter().position(|(run, ..)| run == name).map(|at| { let (_, process, stop) = runs.remove(at); (process, stop) }))
}

/// The names of the services that run `program` (`%service=NAME` lines run one program under several names).
pub fn running(program: &str) -> Vec<String> {
    TABLE.with(|table| table.iter().filter(|s| s.program == program).map(|s| s.name.clone()).collect())
}

/// The disks are being finished for the machine's end: no service is started again, so none (logd, say) restarts
/// into a disk that is going away.
static ALL_HALTED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// At the session's end, after the disks have finished: each `%end-stop` service is asked to stop, and each is waited
/// for within its stop_ms. Logs each outcome; false if one didn't stop (a disk then left without its controller's own
/// shutdown, which the log says).
pub fn stop_for_end() -> bool {
    let ids: Vec<(usize, String, u64)> = TABLE.with(|table| table.iter().enumerate()
        .filter(|(_, s)| s.end_stop)
        .map(|(id, s)| (id, s.name.clone(), s.stop_ms)).collect());
    for &(id, ..) in &ids {
        TABLE.with(|table| if let Some(entry) = table.get_mut(id)
            && matches!(entry.state, State::Running | State::Waiting)
        {
            entry.held = true;
            entry.order = Order::Stop;
            let _ = sys::notify_signal(entry.pause, 1);
            if let Some(queue) = entry.queue { let _ = sys::event_post(queue, ORDER_KEY, 0); }
        });
    }
    let started = sys::clock();
    let mut all = true;
    for (id, name, stop_ms) in ids {
        // The supervisor ends the run after stop_ms; a little more for it to say so.
        let end = started + (stop_ms + 1_000) * 1_000_000;
        loop {
            let state = TABLE.with(|table| table.get(id).map(|s| (s.state, s.last, s.last_stop)));
            match state {
                Some((State::Stopped | State::Halted, last, stopped)) => {
                    if stopped && last == Some(0) {
                        println!("power: {name} stopped for the session's end ({} ms, exit 0)", (sys::clock() - started) / 1_000_000);
                    } else if !stopped {
                        println!("power: {name} controller unavailable for shutdown (exit {last:?})");
                        all = false;
                    } else {
                        println!("power: {name} controller stop incomplete (exit {last:?})");
                        all = false;
                    }
                    break;
                }
                _ if sys::clock() >= end => {
                    println!("power: {name} did not stop for the session's end within {stop_ms} ms");
                    all = false;
                    break;
                }
                _ => dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(20)),
            }
        }
    }
    all
}

/// Ends every service's restarts. Runs already going go on until the machine resets.
pub fn halt_all() {
    ALL_HALTED.store(true, core::sync::atomic::Ordering::Relaxed);
}

fn halted(name: &str) -> bool {
    ALL_HALTED.load(core::sync::atomic::Ordering::Relaxed) || HALTED.with(|halted| halted.iter().any(|halted| halted == name))
}

/// Where a service is, for `initctl list`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Between runs: starting, or waiting after a run that ended soon after it started.
    Waiting,
    Running,
    Stopping,
    /// Stopped by initctl; started again only by `initctl start` or `restart`.
    Stopped,
    /// Ended for the session's end; not started again.
    Halted,
}

/// What initctl asked of a service, done by its supervisor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    None,
    Stop,
    Restart,
    /// End the run with no stop request, as a crash would, and start it again as after a crash.
    Kill,
}

/// A service's state as its supervisor last left it, for initctl.
#[derive(Clone)]
pub struct Status {
    pub name: String,
    /// The program it runs; several services may share one.
    pub program: String,
    pub state: State,
    pub starts: u64,
    /// The current run is a shipped build.
    pub shipped: bool,
    /// The current run's process id (0: none).
    pub pid: u64,
    /// The last run's exit code.
    pub last: Option<i64>,
    /// Whether the last run was asked to stop through its service protocol.
    last_stop: bool,
    /// Kept stopped by initctl.
    pub held: bool,
    pub stop_ms: u64,
    /// `%end-stop=1`: stopped (its stop request, within stop_ms) once the disks have finished at the session's end, so a
    /// disk's controller gets its own shutdown before the machine resets (nvmed: flush, then the NVMe shutdown).
    pub end_stop: bool,
    order: Order,
    /// The supervisor waits on this between runs; initctl signals it.
    pause: Handle,
    /// While a run is going, the supervisor waits on this queue: its run's exit, and initctl's orders.
    queue: Option<Handle>,
}

static TABLE: dross_rt::Lock<Vec<Status>> = dross_rt::Lock::new(Vec::new());

/// Every service's status, by id (the order their lines started).
pub fn status(id: usize) -> Option<Status> {
    TABLE.with(|table| table.get(id).cloned())
}

/// Asks service `id`'s supervisor to stop it and keep it stopped (`Order::Stop`), to stop it and start it again
/// (`Order::Restart`), or to start it if it is stopped (`Order::None`). Its supervisor carries it out; the caller
/// watches status(). Err(State::Halted): the session is ending.
pub fn order(id: usize, order: Order) -> Result<(), State> {
    TABLE.with(|table| {
        let entry = table.get_mut(id).ok_or(State::Waiting)?;
        if halted(&entry.name) {
            return Err(State::Halted);
        }
        entry.held = order == Order::Stop;
        entry.order = order;
        let _ = sys::notify_signal(entry.pause, 1);
        if let Some(queue) = entry.queue { let _ = sys::event_post(queue, ORDER_KEY, 0); }
        Ok(())
    })
}

fn update(id: usize, f: impl FnOnce(&mut Status)) {
    TABLE.with(|table| if let Some(entry) = table.get_mut(id) { f(entry) });
}

/// The order waiting for service `id`, taken.
fn take_order(id: usize) -> Order {
    TABLE.with(|table| table.get_mut(id).map_or(Order::None, |entry| core::mem::replace(&mut entry.order, Order::None)))
}

fn held(id: usize) -> bool {
    TABLE.with(|table| table.get(id).is_some_and(|entry| entry.held))
}

/// What a stopping run left for the next: the bytes after `stopped`, and its handles.
struct Handoff {
    bytes: Vec<u8>,
    handles: Vec<Handle>,
}
impl Handoff {
    /// A channel already holding the handoff, for the next start's `service/handoff`.
    fn channel(self) -> Option<Handle> {
        let (ours, theirs) = sys::channel_create().ok()?;
        let written = sys::channel_write(ours, &self.bytes, &self.handles);
        let _ = sys::close(ours);
        if written.is_err() {
            for handle in self.handles { let _ = sys::close(handle); }
            let _ = sys::close(theirs);
            return None;
        }
        Some(theirs)
    }
    fn discard(self) {
        for handle in self.handles { let _ = sys::close(handle); }
    }
}

/// The answer to a stop request, if the program gave one before `deadline`: `stopped` and a handoff.
fn stopped(stop: Handle, deadline: u64) -> Option<Handoff> {
    let mut bytes = alloc::vec![0u8; dross_abi::MSG_BYTES];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    let (n, nh) = sys::channel_read(stop, &mut bytes, &mut handles, deadline).ok()?;
    let handles = handles[..nh].to_vec();
    if n < dross_rt::service::STOPPED.len() || &bytes[..dross_rt::service::STOPPED.len()] != dross_rt::service::STOPPED {
        for handle in handles { let _ = sys::close(handle); }
        return None;
    }
    bytes.truncate(n);
    bytes.drain(..dross_rt::service::STOPPED.len());
    Some(Handoff { bytes, handles })
}

/// A hardware capsule's message, kept to give again. Init never gives away its own copy of a handle: a capsule
/// holding one it cannot duplicate goes to no start at all, because a restart could never get it back.
pub struct Capsule {
    pub name: String,
    pub bytes: Vec<u8>,
    /// None when a handle in it cannot be duplicated.
    pub handles: Option<Vec<Handle>>,
}
impl Capsule {
    /// The capsule's message, read from the channel the kernel filled. None if it holds none.
    pub fn read(name: String, channel: Handle) -> Option<Self> {
        let mut bytes = alloc::vec![0u8; dross_abi::MSG_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let (n, nh) = sys::channel_read(channel, &mut bytes, &mut handles, 0).ok()?;
        let _ = sys::close(channel);
        bytes.truncate(n);
        let handles = handles[..nh].to_vec();
        // Every handle must be one init can give again, or none of the capsule is given.
        for &handle in &handles {
            match sys::dup(handle, rights::ALL) {
                Ok(copy) => { let _ = sys::close(copy); }
                Err(error) => {
                    println!("init.conf: capsule {name} holds a handle init cannot duplicate ({error:?}): no start gets it, \
                              so a restart could not either; the kernel must grant it with DUPLICATE");
                    return Some(Self { name, bytes, handles: None });
                }
            }
        }
        Some(Self { name, bytes, handles: Some(handles) })
    }
    /// A new capsule channel for one start, made of duplicates; init keeps the originals.
    fn give(&mut self, service: &str) -> Option<Handle> {
        let kept = self.handles.as_ref()?;
        let mut copies = Vec::with_capacity(kept.len());
        for handle in kept {
            match sys::dup(*handle, rights::ALL) {
                Ok(copy) => copies.push(copy),
                Err(error) => {
                    for copy in copies { let _ = sys::close(copy); }
                    println!("service {service}: capsule {} could not be duplicated for this start ({error:?})", self.name);
                    return None;
                }
            }
        }
        Handoff { bytes: self.bytes.clone(), handles: copies }.channel()
    }
}

pub struct Service {
    /// The service's name: `%service=NAME`, or the program's.
    pub name: String,
    /// The program's name, the basename of the line's first word.
    pub program: String,
    /// The program in the boot image, if there is one.
    pub built_in: Option<Handle>,
    pub shipped: Option<String>,
    pub system: Option<Handle>,
    pub handles: Vec<(String, Handle)>,
    pub capsules: Vec<Capsule>,
    /// pcid's connection, given to every run as `pci`.
    pub pci: Option<Handle>,
    /// How long a stop request is given before the run is ended.
    pub stop_ms: u64,
    /// A shipped build that failed at its start, passed over until another is shipped.
    pub failed: Option<Build>,
    pub values: Vec<(String, String)>,
    pub cpu: u64,
    /// For a Unix program: its argv, and unixd's endpoint to start it through.
    pub unix: Option<Unix>,
    /// The image's source time (`%image-time`): a shipped build from an older source is retired.
    pub image_time: Option<u64>,
    /// The shipped build last retired, so the log says so once.
    pub retired: Option<Build>,
    /// `%end-stop=1` (Status::end_stop).
    pub end_stop: bool,
}
// SAFETY: handles are plain numbers of this process, and the supervising thread is their only user.
unsafe impl Send for Service {}

pub struct Unix {
    pub argv: Vec<String>,
    pub personality: Option<Handle>,
}
impl Unix {
    fn spawn(&self, image: Handle, boot: Handle) -> sys::Result<Handle> {
        let argv: Vec<&str> = self.argv.iter().map(String::as_str).collect();
        self.run(image, &argv, Some(boot))
    }
    fn run(&self, image: Handle, argv: &[&str], boot: Option<Handle>) -> sys::Result<Handle> {
        match self.personality {
            Some(endpoint) => sys::spawn_linux_served(endpoint, image, argv, &crate::LINUX_ENV, boot, None),
            None => sys::spawn_linux(image, argv, &crate::LINUX_ENV, boot),
        }
    }
    /// Asks the run `process` to stop as a Unix program is asked: SIGTERM, which unixd delivers when the root's BusyBox
    /// `kill` sends it (the Unix process's pid is its dross one). False if it couldn't be sent.
    fn terminate(&self, system: Option<Handle>, process: Handle) -> bool {
        let Ok(pid) = sys::process_info(process).map(|info| info.pid) else { return false };
        let Some(image) = system.and_then(|system| sys::unix_image(system, "/bin/busybox").ok()) else { return false };
        let pid = alloc::format!("{pid}");
        let sent = self.run(image, &["kill", "-TERM", &pid], None).map(|kill| {
            let code = sys::process_wait(kill, sys::after_ms(KILL_MS));
            if code.is_err() {
                let _ = sys::process_terminate(kill, -9);
            }
            let _ = sys::close(kill);
            code == Ok(0)
        });
        let _ = sys::close(image);
        sent.unwrap_or(false)
    }
}
/// How long BusyBox's `kill` has to send a Unix service its SIGTERM.
const KILL_MS: u64 = 2_000;

/// This machine's ELF e_machine.
#[cfg(target_arch = "aarch64")]
const MACHINE: u16 = 0xb7;
#[cfg(target_arch = "x86_64")]
const MACHINE: u16 = 0x3e;
#[cfg(target_arch = "riscv64")]
const MACHINE: u16 = 0xf3;

/// What tells one shipped build from another: the file's exact length and its SHA-256.
type Build = (u64, [u8; 32]);

/// A shipped file: its memory, length and SHA-256, and whether it is a 64-bit little-endian ELF executable for
/// this machine. None: no such file.
fn identity(system: Option<Handle>, path: &str) -> Option<(Handle, u64, [u8; 32], bool)> {
    use sha2::Digest;
    let (memory, length) = sys::unix_image_len(system?, path).ok()?;
    let pages = sys::mem_size(memory).unwrap_or(0);
    // The memory is whole pages; without the file's length from the Unix server, the pages are what is compared.
    let size = length.unwrap_or(pages).min(pages);
    let sum = sys::vm_map(memory, 0, pages.max(4096), 0, dross_abi::vm::READ).map(|at| {
        // SAFETY: mapped just now for `pages` bytes, at least `size`.
        let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) };
        let sum: [u8; 32] = sha2::Sha256::digest(bytes).into();
        let valid = bytes.len() >= 20 && bytes[..6] == *b"\x7fELF\x02\x01"
            && u16::from_le_bytes([bytes[16], bytes[17]]) == 2 && u16::from_le_bytes([bytes[18], bytes[19]]) == MACHINE;
        let _ = sys::vm_unmap(at, pages.max(4096));
        (sum, valid)
    });
    match sum {
        Ok((sum, valid)) if size != 0 => Some((memory, size, sum, valid)),
        _ => {
            let _ = sys::close(memory);
            None
        }
    }
}

/// What a shipped file was built from: `PATH.source`, the commit and its time, as tools/ship.py writes it.
fn source_record(system: Option<Handle>, path: &str) -> Option<(String, u64)> {
    let (memory, length) = sys::unix_image_len(system?, &format!("{path}.source")).ok()?;
    let pages = sys::mem_size(memory).unwrap_or(0).max(4096);
    let record = sys::vm_map(memory, 0, pages, 0, dross_abi::vm::READ).ok().and_then(|at| {
        // SAFETY: mapped just now for `pages` bytes; at most the file's length, and no more than 256, is read.
        let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, length.unwrap_or(0).min(pages).min(256) as usize) };
        let record = core::str::from_utf8(bytes).ok().and_then(|text| {
            let (sha, time) = text.trim().split_once(' ')?;
            Some((String::from(sha), time.parse().ok()?))
        });
        let _ = sys::vm_unmap(at, pages);
        record
    });
    let _ = sys::close(memory);
    record
}

impl Service {
    /// Why the shipped file at `path` is older than the image, if it is: then the built-in runs instead.
    fn older_than_image(&self, path: &str) -> Option<String> {
        let image = self.image_time?;
        self.built_in?;
        match source_record(self.system, path) {
            None => Some(String::from("no record of what it was built from")),
            Some((sha, time)) if time < image => Some(format!("from {sha}, shipped before this image was built")),
            Some(_) => None,
        }
    }

    /// Starts the program once: the shipped file if there is one, else the built-in. Returns the process,
    /// init's end of its stop channel and the identity of the shipped file it runs.
    fn launch(&mut self, start: u64, handoff: Option<Handoff>) -> Option<(Handle, Handle, Option<Build>)> {
        // A shipped build that is not this machine's program, or that failed at its start, is passed over until
        // another is shipped: the built-in runs instead.
        let shipped = self.shipped.clone().and_then(|path| identity(self.system, &path).map(|found| (path, found)))
            .and_then(|(path, (memory, size, sum, valid))| {
            if valid && self.failed != Some((size, sum)) {
                let Some(why) = self.older_than_image(&path) else { return Some((memory, size, sum)) };
                if self.retired != Some((size, sum)) {
                    println!("service {}: the shipped {path} ({why}) is retired; running the image's", self.name);
                    self.retired = Some((size, sum));
                }
                let _ = sys::close(memory);
                return None;
            }
            let _ = sys::close(memory);
            if !valid && self.failed != Some((size, sum)) {
                println!("service {}: the shipped file is not a program for this machine; running the built-in", self.name);
            }
            self.failed = Some((size, sum));
            None
        });
        let Some(image) = shipped.map(|(memory, ..)| memory).or(self.built_in) else {
            if let Some(handoff) = handoff { handoff.discard(); }
            return None;
        };
        let (ours, theirs) = sys::channel_create().ok()?;
        let mut boot = Builder::default().handle("service/stop", theirs);
        let mut given = alloc::vec![theirs];
        if let Some(channel) = handoff.and_then(Handoff::channel) {
            given.push(channel);
            boot = boot.handle("service/handoff", channel);
        }
        for (name, handle) in &self.handles {
            match sys::dup(*handle, rights::ALL) {
                Ok(copy) => {
                    given.push(copy);
                    boot = boot.handle(name, copy);
                }
                Err(error) => println!("service {}: handle {name} cannot be given again: {error:?}", self.name),
            }
        }
        if let Some(pci) = self.pci {
            match sys::dup(pci, rights::ALL) {
                Ok(copy) => {
                    given.push(copy);
                    boot = boot.handle("pci", copy);
                }
                Err(error) => println!("service {}: no pcid connection for this start: {error:?}", self.name),
            }
        }
        for capsule in &mut self.capsules {
            match capsule.give(&self.name) {
                Some(channel) => {
                    given.push(channel);
                    boot = boot.handle(&capsule.name, channel);
                }
                None => println!("service {}: no capsule {} for this start", self.name, capsule.name),
            }
        }
        for (key, value) in &self.values {
            boot = boot.value(key, value);
        }
        if !self.values.iter().any(|(key, _)| key == "program") { boot = boot.value("program", &self.program); }
        let process = boot.value("service-start", &format!("{start}")).send().and_then(|channel| {
            match &self.unix {
                Some(unix) => unix.spawn(image, channel),
                None => sys::spawn(image, &self.name, Some(channel), self.cpu),
            }.inspect_err(|_| { let _ = sys::close(channel); })
        });
        if let Some((memory, ..)) = shipped { let _ = sys::close(memory); }
        match process {
            Ok(process) => Some((process, ours, shipped.map(|(_, size, sum)| (size, sum)))),
            Err(error) => {
                println!("service {}: {error:?}", self.name);
                if let Some((_, size, sum)) = shipped {
                    println!("service {}: the shipped build did not start; the next start runs the built-in", self.name);
                    self.failed = Some((size, sum));
                }
                for handle in given { let _ = sys::close(handle); }
                let _ = sys::close(ours);
                None
            }
        }
    }

    /// Asks the running program to stop (`stop` on its `service/stop`), takes its handoff if it gives one, and ends
    /// it if it has not gone within `%stop-ms`. Its exit code, and the handoff.
    fn stop_run(&self, process: Handle, stop: Handle) -> (i64, Option<Handoff>) {
        let _ = sys::channel_write(stop, dross_rt::service::STOP, &[]);
        // A Unix program reads no `service/stop`: it gets SIGTERM, as Unix asks a service to stop.
        if let Some(unix) = &self.unix
            && !unix.terminate(self.system, process)
        {
            println!("service {}: SIGTERM could not be sent", self.name);
        }
        let deadline = sys::after_ms(self.stop_ms);
        // A program with state to keep answers before it exits; one without just exits.
        let handoff = stopped(stop, deadline);
        if let Some(state) = &handoff {
            println!("service {}: stopped with a handoff of {} bytes and {} handles", self.name, state.bytes.len(), state.handles.len());
        }
        let code = match sys::process_wait(process, deadline) {
            Ok(code) => code,
            Err(_) => {
                println!("service {}: did not stop when asked; ending it", self.name);
                let _ = sys::process_terminate(process, -9);
                sys::process_wait(process, sys::after_ms(STOP_MS)).unwrap_or(-9)
            }
        };
        (code, handoff)
    }

    /// Runs the service for as long as there is a machine. `id`: its place in TABLE.
    pub fn supervise(mut self, id: usize, pause: Handle, queue: Option<Handle>) -> ! {
        let mut starts = 0u64;
        let mut handoff = None;
        // Runs in a row that ended by themselves within SETTLE_MS of starting.
        let mut quick = 0u32;
        loop {
            if halted(&self.name) {
                update(id, |s| s.state = State::Halted);
                let _ = sys::notify_wait(pause, dross_rt::FOREVER);
                continue;
            }
            // Stopped by initctl: until it is started again.
            if held(id) {
                update(id, |s| s.state = State::Stopped);
                let _ = sys::notify_wait(pause, dross_rt::FOREVER);
                continue;
            }
            update(id, |s| s.state = State::Waiting);
            let started = sys::clock();
            let Some((process, stop, running)) = self.launch(starts + 1, handoff.take()) else {
                let _ = sys::notify_wait(pause, sys::after_ms(SETTLE_MS));
                continue;
            };
            starts += 1;
            if let (Ok(p), Ok(s)) = (sys::dup(process, rights::ALL), sys::dup(stop, rights::ALL)) {
                RUNS.with(|runs| {
                    if let Some(at) = runs.iter().position(|(run, ..)| *run == self.name) {
                        let (_, old_process, old_stop) = runs.remove(at);
                        let _ = sys::close(old_process);
                        let _ = sys::close(old_stop);
                    }
                    runs.push((self.name.clone(), p, s));
                });
            }
            let pid = sys::process_info(process).map_or(0, |info| info.pid);
            // An order given before this start (a restart of a run that had ended) is done by it.
            update(id, |s| {
                if matches!(s.order, Order::Restart | Order::Kill) { s.order = Order::None; }
                (s.state, s.starts, s.shipped, s.pid) = (State::Running, starts, running.is_some(), pid);
            });
            let quiet = quick > LOUD_QUICK_EXITS;
            if (starts > 1 || running.is_some()) && !quiet {
                println!("service {}: start {starts}{}", self.name, if running.is_some() { ", shipped" } else { "" });
            }
            // Woken by the run's exit or by an order; no timer while it runs.
            let subscription = queue.and_then(|q| sys::object_subscribe(q, process, dross_abi::event::EXITED, EXITED_KEY).ok());
            let mut ordered = false;
            let mut killed = false;
            let code = loop {
                if let Ok(code) = sys::process_wait(process, 0) { break code; }
                match (queue, subscription) {
                    (Some(q), Some(_)) => {
                        let mut events = [dross_abi::event::Event::default(); 4];
                        let _ = sys::event_wait(q, &[], &mut events, dross_rt::FOREVER);
                    }
                    _ => { let _ = sys::process_wait(process, sys::after_ms(ORDER_MS)); }
                }
                let order = take_order(id);
                if order == Order::Kill {
                    println!("service {}: ended for initctl with no stop request, as a crash", self.name);
                    killed = true;
                    let _ = sys::process_terminate(process, -9);
                    break sys::process_wait(process, sys::after_ms(STOP_MS)).unwrap_or(-9);
                }
                if order != Order::None {
                    println!("service {}: {} for initctl", self.name, if order == Order::Stop { "stopping" } else { "restarting" });
                    update(id, |s| s.state = State::Stopping);
                    ordered = true;
                    let (code, given) = self.stop_run(process, stop);
                    handoff = given;
                    break code;
                }
            };
            if let (Some(q), Some(sub)) = (queue, subscription) { let _ = sys::subscription_cancel(q, sub); }
            let _ = sys::close(stop);
            RUNS.with(|runs| {
                if let Some(at) = runs.iter().position(|(run, ..)| *run == self.name) {
                    let (_, old_process, old_stop) = runs.remove(at);
                    let _ = sys::close(old_process);
                    let _ = sys::close(old_stop);
                }
            });
            update(id, |s| (s.pid, s.last, s.last_stop) = (0, Some(code), ordered));
            let soon = !ordered && sys::clock() - started < SETTLE_MS * 1_000_000;
            if !soon && quiet {
                println!("service {}: start {starts} lasted, after {} that didn't", self.name, quick - LOUD_QUICK_EXITS);
            }
            quick = if soon { quick.saturating_add(1) } else { 0 };
            if quick <= LOUD_QUICK_EXITS {
                println!("service {}: exited with {code}", self.name);
            } else if quick == LOUD_QUICK_EXITS + 1 {
                println!("service {}: exited with {code} at once again; it is started every {} s, quietly, until a run lasts",
                         self.name, MAX_SETTLE_MS / 1000);
            }
            // A shipped build that fails as soon as it starts is not used again until another is shipped.
            if !ordered && !killed && running.is_some() && code != 0 && handoff.is_none() && sys::clock() - started < SETTLE_MS * 1_000_000 {
                println!("service {}: the shipped build failed at its start; the next start runs the built-in", self.name);
                self.failed = running;
            }
            // Without a handoff the next run starts its devices afresh: pcid turns off their bus mastering and
            // interrupts and frees their domains first. With one, they stay as the run left them.
            if handoff.is_none() { self.release_pci(process); }
            let _ = sys::close(process);
            // A run initctl stopped is started again (or kept stopped) at once.
            if soon {
                update(id, |s| s.state = State::Waiting);
                let settle = (SETTLE_MS << (quick - 1).min(8)).min(MAX_SETTLE_MS);
                let _ = sys::notify_wait(pause, sys::after_ms(settle));
            }
        }
    }
}

impl Service {
    /// Asks pcid to release every PCI function the exited run `process` owned (pcid op RELEASE_ALL).
    fn release_pci(&self, process: Handle) {
        use dross_rt::pci::{Request, op};
        let Some(pci) = self.pci else { return };
        let mut reply = [0u8; 64];
        let mut handles = [Handle(0); 4];
        // Replies carry no request ID: drop any the run left unread.
        while let Ok((_, n)) = sys::channel_read(pci, &mut reply, &mut handles, 0) {
            for &handle in &handles[..n] { let _ = sys::close(handle); }
        }
        let Ok(proof) = sys::dup(process, rights::WAIT | rights::TRANSFER) else { return };
        let request = Request { op: op::RELEASE_ALL, ..Default::default() }.encode();
        if sys::channel_write(pci, &request, &[proof]).is_err() {
            let _ = sys::close(proof);
            println!("service {}: pcid did not take the release", self.name);
            return;
        }
        let deadline = sys::after_ms(2_000);
        loop {
            match sys::channel_read(pci, &mut reply, &mut handles, deadline) {
                Ok((n, nh)) => {
                    for &handle in &handles[..nh] { let _ = sys::close(handle); }
                    if n < 16 { continue; }
                    let status = i64::from_le_bytes(reply[..8].try_into().unwrap());
                    let value = u64::from_le_bytes(reply[8..16].try_into().unwrap());
                    if status == 0 && value >> 32 != op::RELEASED >> 32 { continue; }
                    match status {
                        0 => println!("service {}: pcid released {} functions", self.name, value & 0xffff_ffff),
                        _ => println!("service {}: pcid keeps a function quarantined ({status})", self.name),
                    }
                    return;
                }
                Err(error) => {
                    println!("service {}: no answer from pcid to the release: {error:?}", self.name);
                    return;
                }
            }
        }
    }
}

/// Starts supervising a service on a thread of its own. Its id for status() and order(); None if it cannot start.
pub fn start(service: Service) -> Option<usize> {
    if service.built_in.is_none() && service.shipped.is_none() {
        println!("init.conf: service {}: no program", service.name);
        return None;
    }
    let name = format!("{}", service.name);
    let pause = sys::notify_create().expect("service pause");
    let queue = sys::event_queue_create(4).ok();
    let id = TABLE.with(|table| {
        table.push(Status { name: name.clone(), program: service.program.clone(), state: State::Waiting, starts: 0, shipped: false, pid: 0, last: None, last_stop: false, held: false,
            stop_ms: service.stop_ms, end_stop: service.end_stop, order: Order::None, pause, queue });
        table.len() - 1
    });
    match dross_rt::thread::spawn(u64::MAX, move || service.supervise(id, pause, queue)) {
        Ok(thread) => {
            let _ = sys::close(thread);
            Some(id)
        }
        Err(error) => {
            println!("init.conf: service {name}: {error:?}");
            update(id, |s| s.state = State::Halted);
            None
        }
    }
}
