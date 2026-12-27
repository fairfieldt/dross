//! Processes: an address space, a handle table, threads. `spawn` loads a static ELF executable from a memory
//! object and starts its first thread with one handle (a bootstrap channel) in rdi. A read-only segment of an image no
//! one can write (a boot module) is mapped from the image's own pages, shared by every process running it; every
//! other segment is copied into memory of the process's own (`prepare`). The first thread's stack is pinned memory:
//! 1 MiB, or less where the program states it needs less (a STACK_NOTE: `notes`).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use dross_abi::{Error, USER_TOP, vm};
use dross_abi::layout::TOOLKIT_ID_BYTES;
use spin::Mutex;

use crate::memory::Memory;
use crate::object::{Entry, HandleTable};
use crate::paging::AddressSpace;
use crate::sched::{self, Thread, WaitCell};

static ALL: Mutex<Vec<Weak<Process>>> = Mutex::new(Vec::new());

const STACK_SIZE: u64 = 1 << 20;
const STACK_TOP: u64 = dross_abi::layout::STACK_TOP;

#[derive(Clone, Copy)]
pub enum SupervisorKind {
    Generic,
    Linux,
}

#[derive(Clone)]
pub struct Supervisor {
    pub endpoint: Arc<crate::ipc::ChannelEnd>,
    pub kind: SupervisorKind,
}

pub struct Process {
    pub name: String,
    pub supervisor: Mutex<Option<Supervisor>>,
    pub service_budget: Mutex<Option<Arc<crate::account::Account>>>,
    pub aspace: AddressSpace,
    pub handles: Mutex<HandleTable>,
    threads: Mutex<Vec<Weak<Thread>>>,
    construction: WaitCell<bool>,
    /// Published under threads.lock; Acquire readers also gate permanent device admission.
    dying: AtomicBool,
    live: AtomicU32,
    /// Threads which have not yet switched away from their execution resources.
    stopping: AtomicU32,
    pub account: Arc<crate::account::Account>,
    /// The exit code, once every thread has gone.
    pub exit: WaitCell<Option<i64>>,
    pub signals: Arc<crate::events::Signals>,
    code: Mutex<Option<i64>>,
    /// Stable identity assigned when the first thread is published.
    pid: AtomicU32,
    /// The I/O ports this process may use (one bit per port, clear = allowed), if any.
    pub ioports: Mutex<Option<Box<[u8; 8192]>>>,
    /// `LOG` bytes it may still write, and when that was worked out (ns).
    log_budget: Mutex<(u64, u64)>,
    /// What it has written to the log as a stream since its last newline (`log_ring::stream`).
    pub log_partial: Mutex<crate::log_ring::Partial>,
    /// Time its threads have run (platform ticks), and when its first thread started.
    cpu_ticks: AtomicU64,
    started_ns: AtomicU64,
}

impl Process {
    pub fn new(name: &str) -> Result<Arc<Process>, Error> {
        Self::new_in(name, crate::account::Account::inherited()?)
    }

    pub fn new_in(
        name: &str,
        account: Arc<crate::account::Account>,
    ) -> Result<Arc<Process>, Error> {
        Self::create(name, account)
    }

    /// Takes `bytes` from this process's log allowance, a token bucket of `LOG_BURST` filling at `LOG_RATE` a
    /// second; false if there aren't that many.
    pub fn log_allowed(&self, bytes: u64) -> bool {
        let now = crate::time::now_ns();
        let mut budget = self.log_budget.lock();
        let earned = (now.saturating_sub(budget.1) as u128 * crate::log_ring::LOG_RATE as u128 / 1_000_000_000) as u64;
        budget.0 = budget.0.saturating_add(earned).min(crate::log_ring::LOG_BURST);
        budget.1 = now;
        let allowed = budget.0 >= bytes;
        if allowed {
            budget.0 -= bytes;
        }
        allowed
    }

    /// Fixed PCIe initial-owner publication only: caller preallocates every
    /// object; the closure may publish immutable pointers/CAS, never I/O,
    /// allocation, a device Gate or another Process lock.
    #[cfg(target_arch="aarch64")]
    pub(crate) fn pcie_initial_publish(&self,publish:impl FnOnce()->Result<(),Error>)->Result<(),Error>{
        let _threads=self.threads.lock();
        if self.is_dying(){return Err(Error::AccessDenied)}
        publish()
    }

    pub fn is_dying(&self)->bool{self.dying.load(Ordering::Acquire)}
    /// Close thread publication first, then notify fixed actuator hooks outside
    /// process/handle/runqueue locks. The flag never clears for this exact Arc.
    pub(crate) fn begin_dying(&self)->bool{
        let idle={let _threads=self.threads.lock();self.dying.store(true,Ordering::Release);self.live.load(Ordering::Acquire)==0};
        crate::platform::owner::process_event(self, crate::platform::owner::ProcessEvent::Dying);
        if idle{crate::platform::owner::threads_gone(self);}
        idle
    }
    pub fn live_threads(&self) -> u32 {
        self.live.load(Ordering::Acquire)
    }
    pub fn add_cpu_ticks(&self, ticks: u64) {
        self.cpu_ticks.fetch_add(ticks, Ordering::Relaxed);
    }
    pub fn cpu_ticks(&self) -> u64 {
        self.cpu_ticks.load(Ordering::Relaxed)
    }
    pub fn started_ns(&self) -> u64 {
        self.started_ns.load(Ordering::Relaxed)
    }
    pub fn pid(&self) -> u32 {
        self.pid.load(Ordering::Relaxed)
    }

    fn create(name: &str, account: Arc<crate::account::Account>) -> Result<Arc<Process>, Error> {
        // A job that was ended takes no new process.
        if account.closed() {
            return Err(Error::AccessDenied);
        }
        let p = Arc::new(Process {
            supervisor: Mutex::new(None),
            service_budget: Mutex::new(None),
            pid: AtomicU32::new(0),
            name: String::from(name),
            aspace: AddressSpace::new_in(account.clone())?,
            handles: Mutex::new(HandleTable::new(account.clone())),
            threads: Mutex::new(Vec::new()),
            construction: WaitCell::new(false),
            dying: AtomicBool::new(false),
            live: AtomicU32::new(0),
            cpu_ticks: AtomicU64::new(0),
            started_ns: AtomicU64::new(0),
            stopping: AtomicU32::new(0),
            account,
            exit: WaitCell::new(None),
            signals: crate::events::Signals::new(0),
            code: Mutex::new(None),
            ioports: Mutex::new(None),
            log_budget: Mutex::new((crate::log_ring::LOG_BURST, 0)),
            log_partial: Mutex::new(crate::log_ring::Partial::new()),
        });
        let mut all = ALL.lock();
        all.retain(|p| p.strong_count() != 0);
        all.try_reserve(1).map_err(|_| Error::NoMemory)?;
        all.push(Arc::downgrade(&p));
        Ok(p)
    }

    pub fn construction(&self) -> Result<Construction<'_>, Error> {
        self.construction
            .wait(u64::MAX, |busy| {
                if *busy {
                    None
                } else {
                    *busy = true;
                    Some(())
                }
            })
            .map_err(|_| Error::PeerClosed)?;
        Ok(Construction(&self.construction))
    }
    /// Construction is held by the controller. Serialize termination and first
    /// thread publication with the final checked address-space commit.
    pub fn install_copy(&self, image: &AddressSpace) -> Result<(), Error> {
        let _threads = self.threads.lock();
        if self.dying.load(Ordering::Relaxed) || self.live.load(Ordering::Relaxed) != 0 {
            return Err(Error::Busy);
        }
        self.aspace.install_copy(image)
    }
    pub fn add_thread_with(
        &self,
        t: &Arc<Thread>,
        prepare: impl FnOnce() -> Result<(), Error>,
    ) -> Result<(), Error> {
        let mut v = self.threads.lock();
        // Nor a thread in a job that was ended: checked under the lock ACCOUNT_TERMINATE's kill takes, so a process
        // created before the job closed is either killed with it or never starts.
        if self.dying.load(Ordering::Relaxed) || self.account.closed() {
            return Err(Error::PeerClosed);
        }
        v.retain(|w| w.strong_count() > 0);
        v.try_reserve(1).map_err(|_| Error::NoMemory)?;
        prepare()?;
        if self
            .pid
            .compare_exchange(0, t.tid, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            self.started_ns
                .store(crate::time::now_ns(), Ordering::Relaxed);
        }
        self.live.fetch_add(1, Ordering::AcqRel);
        self.stopping.fetch_add(1, Ordering::AcqRel);
        v.push(Arc::downgrade(t));
        Ok(())
    }

    pub fn thread_exited(&self, _t: &Thread) {
        let last = {
            let _threads = self.threads.lock();
            let last = self.live.fetch_sub(1, Ordering::AcqRel) == 1;
            if last {
                self.dying.store(true, Ordering::Release);
            }
            last
        };
        if last {
            crate::platform::owner::process_event(self, crate::platform::owner::ProcessEvent::LastThreadExited);
            crate::platform::owner::threads_gone(self);
            self.release_references();
        }
    }

    /// Drops what the process holds that can lead back to it, its handles and its supervisor channel, once no thread
    /// of it can use them: otherwise a process whose handle sits in a channel only it can reach is never freed.
    fn release_references(&self) {
        // What it wrote without a newline is still its last line.
        crate::log_ring::flush_partial(self);
        let dropped = self.handles.lock().clear();
        let supervisor = self.set_supervisor(None);
        drop(dropped);
        drop(supervisor);
        crate::ipc::request_collection();
    }

    /// Replaces the trap enrollment, returning the old one to drop outside the lock.
    pub fn set_supervisor(&self, supervisor: Option<Supervisor>) -> Option<Supervisor> {
        if let Some(link) = &supervisor {
            link.endpoint.hold();
        }
        let old = core::mem::replace(&mut *self.supervisor.lock(), supervisor);
        if let Some(link) = &old {
            link.endpoint.release();
        }
        old
    }

    pub fn supervisor_endpoint(&self) -> Option<Arc<crate::ipc::ChannelEnd>> {
        self.supervisor.lock().as_ref().map(|link| link.endpoint.clone())
    }

    /// Every process that has no live thread, for the cycle collector.
    pub fn threadless(out: &mut Vec<Arc<Process>>) -> Result<(), ()> {
        let all = ALL.lock();
        out.try_reserve(all.len()).map_err(|_| ())?;
        out.extend(all.iter().filter_map(Weak::upgrade).filter(|p| p.live_threads() == 0));
        Ok(())
    }

    /// Never had a thread.
    pub fn unstarted(&self) -> bool {
        self.pid() == 0 && self.live_threads() == 0
    }

    /// Called only after a dead thread has switched to another stack and address space.
    pub fn thread_stopped(&self) {
        if self.stopping.fetch_sub(1, Ordering::AcqRel) == 1
            && self.live.load(Ordering::Acquire) == 0
        {
            self.aspace.clear();
            let threads = core::mem::take(&mut *self.threads.lock());
            drop(threads);
            self.ioports.lock().take();
            drop(self.set_supervisor(None));
            // Only called from after_switch with the old execution detached.
            // Preserve credit/reclamation completion before publishing exit.
            crate::memory::retirement_finish();
            let code = self.code.lock().unwrap_or(0);
            self.exit.update(|c| {
                *c = Some(code);
                self.signals
                    .set(dross_abi::event::EXITED, dross_abi::event::EXITED);
            });
        }
    }

    /// Ends the process: every thread leaves at its next return from the kernel.
    pub fn kill(&self, code: i64) {
        self.code.lock().get_or_insert(code);
        let idle = self.begin_dying();
        // No thread will exit to do it.
        if idle {
            self.release_references();
        }
        // One that never had a thread has no thread to stop either: it has exited, so a wait on it ends. Its address
        // space is left as it is: its creator may still be loading it (SPAWN), and AddressSpace's drop clears it once
        // the last reference goes.
        if idle && self.pid() == 0 && self.stopping.load(Ordering::Acquire) == 0 {
            let code = self.code.lock().unwrap_or(0);
            self.exit.update(|c| {
                if c.is_none() {
                    *c = Some(code);
                    self.signals.set(dross_abi::event::EXITED, dross_abi::event::EXITED);
                }
            });
        }
        // Publication is closed, so the list cannot grow or be compacted. Visit
        // without allocating, and release the process lock before waking a CPU.
        let mut index = 0;
        loop {
            let thread = {
                let threads = self.threads.lock();
                let Some(thread) = threads.get(index) else {
                    break;
                };
                thread.upgrade()
            };
            if let Some(thread) = thread {
                thread.kill();
            }
            index += 1;
        }
    }

    pub fn kill_other_threads(&self, me: &Arc<Thread>) {
        let threads: Vec<_> = self
            .threads
            .lock()
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        for t in threads {
            if !Arc::ptr_eq(&t, me) {
                t.kill();
            }
        }
    }

    pub fn enable_ports(&self, first: u16, count: u32) {
        let mut p = self.ioports.lock();
        let map = p.get_or_insert_with(|| Box::new([0xff; 8192]));
        for port in first as u32..first as u32 + count {
            map[(port / 8) as usize] &= !(1 << (port % 8));
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Some(link) = self.supervisor.get_mut() {
            link.endpoint.release();
        }
    }
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_ne_bytes(b[o..o + 2].try_into().unwrap())
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_ne_bytes(b[o..o + 4].try_into().unwrap())
}
#[cfg(not(target_pointer_width = "32"))]
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_ne_bytes(b[o..o + 8].try_into().unwrap())
}

/// Every process there is, if the list can be had without waiting (sched::dump_blocked: never wait on a lock a
/// stuck CPU may hold).
pub fn snapshot() -> Option<Vec<Arc<Process>>> {
    let all = ALL.try_lock()?;
    let mut out = Vec::new();
    out.try_reserve(all.len()).ok()?;
    out.extend(all.iter().filter_map(Weak::upgrade));
    Some(out)
}

impl Process {
    /// Its threads, as `snapshot` takes the processes.
    pub fn threads_snapshot(&self) -> Option<Vec<Arc<crate::sched::Thread>>> {
        let threads = self.threads.try_lock()?;
        let mut out = Vec::new();
        out.try_reserve(threads.len()).ok()?;
        out.extend(threads.iter().filter_map(Weak::upgrade));
        Some(out)
    }
}

/// Every process with a live thread, in the order they were made (the memory census's).
pub fn live() -> Vec<Arc<Process>> {
    let all = ALL.lock();
    let mut out = Vec::new();
    if out.try_reserve(all.len()).is_ok() {
        out.extend(all.iter().filter_map(Weak::upgrade).filter(|p| p.live_threads() != 0));
    }
    out
}

/// Hold at most `limit` live processes while making a snapshot. Account for one more to report clipping.
pub fn telemetry_tasks(limit: usize) -> Result<(Vec<Arc<Process>>, bool), Error> {
    let mut tasks = Vec::new();
    tasks.try_reserve_exact(limit).map_err(|_| Error::NoMemory)?;
    let all = ALL.lock();
    for process in all.iter().filter_map(Weak::upgrade) {
        if process.pid() == 0 || process.live_threads() == 0 {
            continue;
        }
        if tasks.len() == limit {
            return Ok((tasks, true));
        }
        tasks.push(process);
    }
    Ok((tasks, false))
}

impl Process {
    pub fn telemetry(&self) -> dross_abi::telemetry::Task {
        let mut task = dross_abi::telemetry::Task {
            pid: self.pid() as u64,
            started_ns: self.started_ns(),
            cpu_ns: crate::time::ticks_to_ns(self.cpu_ticks()),
            mapped_ram: self.aspace.mapped_ram_bytes(),
            ..Default::default()
        };
        let name = self.name.as_bytes();
        let len = name.len().min(task.name.len());
        task.name[..len].copy_from_slice(&name[..len]);
        task
    }
}

/// The processes charged to `account` or an account below it that haven't exited, started or not: an
/// ACCOUNT_TERMINATE's job. NoMemory rather than allocate under the global lock.
pub fn within_account(account: &crate::account::Account) -> Result<Vec<Arc<Process>>, Error> {
    let all: Vec<Arc<Process>> = {
        let all = ALL.lock();
        let mut out = Vec::new();
        out.try_reserve(all.len()).map_err(|_| Error::NoMemory)?;
        out.extend(all.iter().filter_map(Weak::upgrade));
        out
    };
    Ok(all.into_iter().filter(|p| p.exit.with(|code| code.is_none()) && p.account.within(account)).collect())
}

/// Loads the ELF executable in `image` into a new process, gives it `bootstrap` as handle 1 and starts its
/// first thread on `cpu`.
/// Live task metadata only; callers do not gain authority over the selected task.
pub fn snapshot_after(after: u64) -> Option<dross_abi::task::Snapshot> {
    let p = {
        let all = ALL.lock();
        all.iter()
            .filter_map(Weak::upgrade)
            .filter(|p| p.pid() as u64 > after && p.live_threads() != 0)
            .min_by_key(|p| p.pid())?
    };
    let (virtual_bytes, mapped_bytes) = p.aspace.sizes();
    let runnable = p
        .threads
        .lock()
        .iter()
        .filter_map(Weak::upgrade)
        .any(|t| t.runnable());
    let mut name = [0; 32];
    let length = p.name.len().min(name.len());
    name[..length].copy_from_slice(&p.name.as_bytes()[..length]);
    Some(dross_abi::task::Snapshot {
        pid: p.pid() as u64,
        threads: p.live_threads() as u64,
        cpu_ns: crate::time::ticks_to_ns(p.cpu_ticks()),
        started_ns: p.started_ns(),
        virtual_bytes,
        mapped_bytes,
        runnable: runnable as u64,
        name,
    })
}

pub fn spawn(
    name: &str,
    image: &Arc<Memory>,
    cpu: u32,
    bootstrap: Option<Entry>,
) -> Result<Arc<Process>, Error> {
    spawn_in(name, image, cpu, bootstrap, None)
}
pub fn spawn_in(
    name: &str,
    image: &Arc<Memory>,
    cpu: u32,
    bootstrap: Option<Entry>,
    account: Option<Arc<crate::account::Account>>,
) -> Result<Arc<Process>, Error> {
    spawn_with(name, image, None, cpu, bootstrap, account)
}

/// A native launch lent the shared toolkit the program may need (`prepare`).
pub fn spawn_with(
    name: &str,
    image: &Arc<Memory>,
    toolkit: Option<&Arc<Memory>>,
    cpu: u32,
    bootstrap: Option<Entry>,
    account: Option<Arc<crate::account::Account>>,
) -> Result<Arc<Process>, Error> {
    start_native(prepare(name, image, toolkit, bootstrap, account)?, cpu)
}

/// The same native ELF loader with supervision installed before publication.
pub fn spawn_supervised_in(
    name: &str, image: &Arc<Memory>, toolkit: Option<&Arc<Memory>>, cpu: u32, bootstrap: Option<Entry>,
    account: Option<Arc<crate::account::Account>>, endpoint: Arc<crate::ipc::ChannelEnd>,
    service_budget: Arc<crate::account::Account>,
) -> Result<Arc<Process>, Error> {
    let prepared = prepare(name, image, toolkit, bootstrap, account)?;
    *prepared.0.service_budget.lock() = Some(service_budget);
    drop(prepared.0.set_supervisor(Some(Supervisor { endpoint, kind: SupervisorKind::Generic })));
    start_native(prepared, cpu)
}

/// Where an executable's header and program headers keep what `prepare` reads: ELF64, or ELF32 for a 32-bit target.
mod elf {
    use super::{u16_at, u32_at};
    #[cfg(not(target_pointer_width = "32"))]
    use super::u64_at;

    #[cfg(not(target_pointer_width = "32"))]
    pub const CLASS: u8 = 2;
    #[cfg(not(target_pointer_width = "32"))]
    pub const HEADER: usize = 64;
    #[cfg(not(target_pointer_width = "32"))]
    pub const PROGRAM_HEADER: usize = 56;
    /// The entry point, the program headers' offset, and the size and number of them.
    #[cfg(not(target_pointer_width = "32"))]
    pub fn header(h: &[u8; HEADER]) -> (u64, u64, u64, u64) {
        (u64_at(h, 24), u64_at(h, 32), u16_at(h, 54) as u64, u16_at(h, 56) as u64)
    }
    /// A program header's flags, file offset, address, size in the file and size in memory.
    #[cfg(not(target_pointer_width = "32"))]
    pub fn segment(ph: &[u8; PROGRAM_HEADER]) -> (u32, u64, u64, u64, u64) {
        (u32_at(ph, 4), u64_at(ph, 8), u64_at(ph, 16), u64_at(ph, 32), u64_at(ph, 40))
    }

    #[cfg(target_pointer_width = "32")]
    pub const CLASS: u8 = 1;
    #[cfg(target_pointer_width = "32")]
    pub const HEADER: usize = 52;
    #[cfg(target_pointer_width = "32")]
    pub const PROGRAM_HEADER: usize = 32;
    #[cfg(target_pointer_width = "32")]
    pub fn header(h: &[u8; HEADER]) -> (u64, u64, u64, u64) {
        (u32_at(h, 24) as u64, u32_at(h, 28) as u64, u16_at(h, 42) as u64, u16_at(h, 44) as u64)
    }
    #[cfg(target_pointer_width = "32")]
    pub fn segment(ph: &[u8; PROGRAM_HEADER]) -> (u32, u64, u64, u64, u64) {
        (u32_at(ph, 24), u32_at(ph, 4) as u64, u32_at(ph, 8) as u64, u32_at(ph, 16) as u64, u32_at(ph, 20) as u64)
    }
}

fn start_native(prepared: (Arc<Process>, u64, u64, u64), cpu: u32) -> Result<Arc<Process>, Error> {
    let (p, entry, arg, stack) = prepared;
    // As if called: the return address slot keeps rsp 8 mod 16 at entry.
    sched::spawn_user_with_bounds(p.clone(), cpu, entry, crate::arch::entry_stack(STACK_TOP), arg,
        crate::arch::StackBounds { limit: STACK_TOP - stack, top: STACK_TOP })?;
    Ok(p)
}

/// What a native image's `Dross` notes, in its PT_NOTE segment at `offset`, `bytes` long, say of it, added to `found`.
/// Notes that don't read as notes end the reading; what came before them stands.
fn notes(image: &Memory, offset: u64, bytes: u64, found: &mut Notes) {
    use dross_abi::layout::{MIN_MAIN_STACK, STACK_NOTE, TOOLKIT_ID_NOTE, TOOLKIT_NOTE};
    let Some(end) = offset.checked_add(bytes.min(4096)) else { return };
    let mut at = offset;
    while let Some(named) = at.checked_add(12).filter(|&named| named <= end) {
        let mut head = [0u8; 12];
        if image.read(at, &mut head).is_err() {
            return;
        }
        let (name, description, kind) = (u32_at(&head, 0) as u64, u32_at(&head, 4) as u64, u32_at(&head, 8));
        let Some(next) = named
            .checked_add(name.next_multiple_of(4))
            .and_then(|described| described.checked_add(description.next_multiple_of(4)))
            .filter(|&next| next <= end)
        else {
            return;
        };
        let mut note = [0u8; 8 + TOOLKIT_ID_BYTES];
        let length = 8 + description;
        if name == 6
            && length <= note.len() as u64
            && image.read(named, &mut note[..length as usize]).is_ok()
            && &note[..6] == b"Dross\0"
        {
            let described = &note[8..length as usize];
            match (kind, described.len()) {
                (STACK_NOTE, 4) => {
                    let stated = u64::from(u32::from_le_bytes(described.try_into().unwrap()));
                    if stated != 0 {
                        found.stack = Some(stated.next_multiple_of(4096).max(MIN_MAIN_STACK)).filter(|&stack| stack < STACK_SIZE);
                    }
                }
                (TOOLKIT_NOTE, TOOLKIT_ID_BYTES) => found.toolkit = described.try_into().ok(),
                (TOOLKIT_ID_NOTE, TOOLKIT_ID_BYTES) => found.identity = described.try_into().ok(),
                _ => {}
            }
        }
        at = next;
    }
}

/// What an image's `Dross` notes say: the bytes of main stack a program states it needs (dross_rt's `main!(f, stack =
/// BYTES)`, a STACK_NOTE: in whole pages and at least MIN_MAIN_STACK, where that is less than STACK_SIZE; a program that
/// states nothing, or more, gets STACK_SIZE, as every program did), the shared toolkit a program was linked against
/// (TOOLKIT_NOTE), and a toolkit's own identity (TOOLKIT_ID_NOTE).
#[derive(Default)]
struct Notes {
    stack: Option<u64>,
    toolkit: Option<[u8; TOOLKIT_ID_BYTES]>,
    identity: Option<[u8; TOOLKIT_ID_BYTES]>,
}

#[cfg(feature = "audit-test")]
static FAIL_STEP: core::sync::atomic::AtomicIsize = core::sync::atomic::AtomicIsize::new(-1);
fn prepare_step(step: isize) -> Result<(), Error> {
    #[cfg(feature = "audit-test")]
    if FAIL_STEP.load(Ordering::Relaxed) == step {
        return Err(Error::NoMemory);
    }
    let _ = step;
    Ok(())
}

/// Whether a loadable segment can be mapped from `image`'s own pages rather than copied: the image is RAM no one can
/// write (a boot module, or a slice of one: `Memory::is_immutable`) and starts on a page (a loader's modules do; a
/// program built into the kernel, as RV64's and AArch64's first program is, needn't), the segment is read-only (text or
/// read-only data; W^X stands, as the image can't be mapped writable), its file offset and address agree within a
/// page, and it holds nothing the file doesn't (no zero fill). The pages it shares may show bytes of the file before
/// and after the segment, as Linux's mappings do. `image.size()` is a whole number of pages, so the last page is the
/// image's own.
fn shares_segment(image: &Memory, flags: u32, offset: u64, vaddr: u64, filesz: u64, memsz: u64) -> bool {
    const PAGE: u64 = 4096;
    image.is_immutable()
        && image.is_ram()
        && image.page_phys(0) % PAGE == 0
        && !image.writable()
        && flags & 2 == 0
        && filesz == memsz
        && offset % PAGE == vaddr % PAGE
        && (offset + filesz).div_ceil(PAGE) * PAGE <= image.size()
}

/// An executable for this machine in `image`: its entry point, its program headers' offset, and their size and number.
fn executable(image: &Memory) -> Result<(u64, u64, u64, u64), Error> {
    let mut hdr = [0u8; elf::HEADER];
    image.read(0, &mut hdr).map_err(|_| Error::BadElf)?;
    if &hdr[..4] != b"\x7fELF"
        || hdr[4] != elf::CLASS
        || hdr[5] != if cfg!(target_endian = "big") { 2 } else { 1 }
        || u16_at(&hdr, 16) != 2
        || u16_at(&hdr, 18) != crate::arch::ELF_MACHINE
    {
        return Err(Error::BadElf);
    }
    let (entry, phoff, phentsize, phnum) = elf::header(&hdr);
    if phentsize < elf::PROGRAM_HEADER as u64 || phnum > 64 {
        return Err(Error::BadElf);
    }
    Ok((entry, phoff, phentsize, phnum))
}

/// Program header `i` of an executable whose headers `executable` found.
fn program_header(image: &Memory, phoff: u64, phentsize: u64, i: u64) -> Result<[u8; elf::PROGRAM_HEADER], Error> {
    let mut ph = [0u8; elf::PROGRAM_HEADER];
    let phaddr = phoff.checked_add(i * phentsize).ok_or(Error::BadElf)?;
    image.read(phaddr, &mut ph).map_err(|_| Error::BadElf)?;
    Ok(ph)
}

/// Maps loadable segment `ph` of `image` into `p`: from the image's own pages where `shares_segment` allows, otherwise
/// a copy charged to the process. Its pages must lie in [low, high).
fn load_segment(p: &Process, image: &Arc<Memory>, ph: &[u8; elf::PROGRAM_HEADER], low: u64, high: u64) -> Result<(), Error> {
    let (flags, offset, vaddr, filesz, memsz) = elf::segment(ph);
    let start = vaddr & !0xfff;
    let end = vaddr
        .checked_add(memsz)
        .and_then(|v| v.checked_add(4095))
        .ok_or(Error::BadElf)?
        & !4095;
    if filesz > memsz
        || end > high
        || start < low
        || start == 0
        || end <= start
        || offset
            .checked_add(filesz)
            .is_none_or(|end| end > image.size())
    {
        return Err(Error::BadElf);
    }
    let mut f = vm::READ;
    if flags & 2 != 0 {
        f |= vm::WRITE;
    }
    if flags & 1 != 0 {
        f |= vm::EXECUTE;
    }
    if shares_segment(image, flags, offset, vaddr, filesz, memsz) {
        // The image's pages from the one holding the segment's first byte: `end - start` bytes, as a copy's.
        p.aspace.map(image.clone(), offset - (vaddr - start), end - start, start, f)?;
    } else {
        let seg = Memory::anonymous_in(end - start, false, false, p.account.clone())?;
        seg.copy_from(vaddr - start, image, offset, filesz)
            .map_err(|_| Error::BadElf)?;
        p.aspace.map(Arc::new(seg), 0, end - start, start, f)?;
    }
    Ok(())
}

/// Maps the shared toolkit a program was linked against into its process `p`: `toolkit`, whose own TOOLKIT_ID_NOTE must
/// name `needed` (the program's TOOLKIT_NOTE), else NotFound; its segments, which must lie in [TOOLKIT_BASE,
/// TOOLKIT_END), are loaded as a program's are, its read-only ones shared from a boot module's pages.
fn load_toolkit(p: &Process, toolkit: &Arc<Memory>, needed: &[u8; TOOLKIT_ID_BYTES]) -> Result<(), Error> {
    use dross_abi::layout::{TOOLKIT_BASE, TOOLKIT_END};
    let (_, phoff, phentsize, phnum) = executable(toolkit).map_err(|_| Error::NotFound)?;
    let mut found = Notes::default();
    for i in 0..phnum {
        let ph = program_header(toolkit, phoff, phentsize, i)?;
        if u32_at(&ph, 0) == 4 {
            let (_, offset, _, filesz, _) = elf::segment(&ph);
            notes(toolkit, offset, filesz, &mut found);
        }
    }
    if found.identity.as_ref() != Some(needed) {
        return Err(Error::NotFound);
    }
    for i in 0..phnum {
        let ph = program_header(toolkit, phoff, phentsize, i)?;
        if u32_at(&ph, 0) == 1 {
            load_segment(p, toolkit, &ph, TOOLKIT_BASE, TOOLKIT_END)?;
        }
    }
    Ok(())
}

/// Preparation owns all resources locally until the first thread is published. The entry point, its argument and the
/// first thread's stack size come back with the process. A program linked against the shared toolkit (its TOOLKIT_NOTE)
/// starts only with that toolkit lent as `toolkit` (`load_toolkit`); a program that names none ignores one.
fn prepare(
    name: &str,
    image: &Arc<Memory>,
    toolkit: Option<&Arc<Memory>>,
    bootstrap: Option<Entry>,
    account: Option<Arc<crate::account::Account>>,
) -> Result<(Arc<Process>, u64, u64, u64), Error> {
    let (entry, phoff, phentsize, phnum) = executable(image)?;
    let p = match account {
        Some(account) => Process::new_in(name, account)?,
        None => Process::new(name)?,
    };
    prepare_step(0)?;
    let mut found = Notes::default();
    for i in 0..phnum {
        let ph = program_header(image, phoff, phentsize, i)?;
        match u32_at(&ph, 0) {
            // PT_NOTE: what the program says of itself.
            4 => {
                let (_, offset, _, filesz, _) = elf::segment(&ph);
                notes(image, offset, filesz, &mut found);
            }
            1 => {
                load_segment(&p, image, &ph, 0, USER_TOP)?;
                prepare_step(1)?;
            }
            _ => {}
        }
    }
    if let Some(needed) = found.toolkit {
        load_toolkit(&p, toolkit.ok_or(Error::NotFound)?, &needed)?;
    }
    let stack_size = found.stack.unwrap_or(STACK_SIZE);
    let stack = Arc::new(Memory::anonymous_in(stack_size, false, false, p.account.clone())?);
    p.aspace.map(
        stack.clone(),
        0,
        stack_size,
        STACK_TOP - stack_size,
        vm::READ | vm::WRITE,
    )?;
    prepare_step(2)?;
    let arg = match bootstrap {
        Some(e) => p.handles.lock().insert(e)? as u64,
        None => 0,
    };
    // The supported 32-bit C ABIs pass this argument on the stack: the entry function finds its one where a caller would have put it.
    #[cfg(target_pointer_width = "32")]
    stack.write(stack_size - crate::arch::ENTRY_ARGUMENT, &arg.to_ne_bytes())?;
    #[cfg(not(target_pointer_width = "32"))]
    drop(stack);
    prepare_step(3)?;
    Ok((p, entry, arg, stack_size))
}

#[cfg(feature = "audit-test")]
fn audit_elf_word(dst: &mut [u8], value: u64) {
    if dst.len() == 4 {
        dst.copy_from_slice(&(value as u32).to_ne_bytes());
    } else {
        dst.copy_from_slice(&value.to_ne_bytes());
    }
}

#[cfg(feature = "audit-test")]
pub fn audit_prepare() {
    let image = Arc::new(Memory::anonymous(4096, false, false).unwrap());
    let mut elf = [0u8; 128];
    elf[..6].copy_from_slice(&[0x7f, b'E', b'L', b'F', elf::CLASS, if cfg!(target_endian = "big") { 2 } else { 1 }]);
    elf[16..18].copy_from_slice(&2u16.to_ne_bytes());
    elf[18..20].copy_from_slice(&crate::arch::ELF_MACHINE.to_ne_bytes());
    // One readable, executable segment: the file's first 128 bytes in a page at 4 MiB.
    #[cfg(not(target_pointer_width = "32"))]
    {
        elf[24..32].copy_from_slice(&0x400000u64.to_ne_bytes());
        elf[32..40].copy_from_slice(&64u64.to_ne_bytes());
        elf[54..56].copy_from_slice(&56u16.to_ne_bytes());
        elf[56..58].copy_from_slice(&1u16.to_ne_bytes());
        elf[64..68].copy_from_slice(&1u32.to_ne_bytes());
        elf[68..72].copy_from_slice(&5u32.to_ne_bytes());
        elf[80..88].copy_from_slice(&0x400000u64.to_ne_bytes());
        elf[96..104].copy_from_slice(&128u64.to_ne_bytes());
        elf[104..112].copy_from_slice(&4096u64.to_ne_bytes());
    }
    #[cfg(target_pointer_width = "32")]
    {
        elf[24..28].copy_from_slice(&0x400000u32.to_ne_bytes());
        elf[28..32].copy_from_slice(&52u32.to_ne_bytes());
        elf[42..44].copy_from_slice(&32u16.to_ne_bytes());
        elf[44..46].copy_from_slice(&1u16.to_ne_bytes());
        elf[52..56].copy_from_slice(&1u32.to_ne_bytes());
        elf[60..64].copy_from_slice(&0x400000u32.to_ne_bytes());
        elf[68..72].copy_from_slice(&128u32.to_ne_bytes());
        elf[72..76].copy_from_slice(&4096u32.to_ne_bytes());
        elf[76..80].copy_from_slice(&5u32.to_ne_bytes());
    }
    image.write(0, &elf).unwrap();
    let account = crate::account::Account::new(8 << 20);
    for step in 0..4 {
        FAIL_STEP.store(step, Ordering::Relaxed);
        assert!(matches!(
            prepare("partial-launch", &image, None, None, Some(account.clone())),
            Err(Error::NoMemory)
        ));
        FAIL_STEP.store(-1, Ordering::Relaxed);
        assert_eq!(account.stats()[0], 0);
        let (p, entry, arg, stack) = prepare("launch-retry", &image, None, None, Some(account.clone())).unwrap();
        assert_eq!((entry, arg, stack), (0x400000, 0, STACK_SIZE));
        drop(p);
        assert_eq!(account.stats()[0], 0);
    }
    crate::println!("recovery: all 4 partial ELF preparation failures reclaim account and retry");
    audit_shared_segments(&elf, &account);
    audit_stated_stack(&elf, &account);
    audit_toolkit(&elf, &account);
}

/// A program linked against the shared toolkit starts only with that toolkit: none, or another, is NotFound; with it,
/// the toolkit's read-only segment is the boot module's own page in the process, charged to no one. A program that
/// names no toolkit ignores one, and a toolkit's segment outside [TOOLKIT_BASE, TOOLKIT_END) is BadElf.
#[cfg(feature = "audit-test")]
fn audit_toolkit(elf: &[u8; 128], account: &Arc<crate::account::Account>) {
    use dross_abi::layout::{TOOLKIT_BASE, TOOLKIT_ID_NOTE, TOOLKIT_NOTE};
    // Where the header keeps the entry and the count, where the second program header is, and the first's and the
    // second's fields (as audit_shared_segments and audit_stated_stack).
    #[cfg(not(target_pointer_width = "32"))]
    let (entry_at, count_at, ph_at, offset_at, filesz_at, vaddr_at, memsz_at, width) = (24, 56, 64 + 56, 8, 32, 80, 104, 8);
    #[cfg(target_pointer_width = "32")]
    let (entry_at, count_at, ph_at, offset_at, filesz_at, vaddr_at, memsz_at, width) = (24, 44, 52 + 32, 4, 16, 60, 72, 4);
    let set = |file: &mut [u8], at: usize, value: u64| audit_elf_word(&mut file[at..at + width], value);
    let note = |kind: u32, identity: &[u8; TOOLKIT_ID_BYTES]| {
        let mut n = [0u8; 12 + 8 + TOOLKIT_ID_BYTES];
        n[..4].copy_from_slice(&6u32.to_ne_bytes());
        n[4..8].copy_from_slice(&(TOOLKIT_ID_BYTES as u32).to_ne_bytes());
        n[8..12].copy_from_slice(&kind.to_ne_bytes());
        n[12..18].copy_from_slice(b"Dross\0");
        n[20..].copy_from_slice(identity);
        n
    };
    // An image of one page: `elf` with its one segment at `address` (whole, read-only and executable, no zero fill),
    // and a PT_NOTE over `notes` at 512.
    let file = |address: u64, notes: &[u8]| {
        let mut file = [0u8; 1024];
        file[..128].copy_from_slice(elf);
        set(&mut file, entry_at, address);
        set(&mut file, vaddr_at, address);
        set(&mut file, memsz_at, 128);
        file[count_at..count_at + 2].copy_from_slice(&2u16.to_ne_bytes());
        file[ph_at..ph_at + 4].copy_from_slice(&4u32.to_ne_bytes());
        set(&mut file, ph_at + offset_at, 512);
        set(&mut file, ph_at + filesz_at, notes.len() as u64);
        file[512..512 + notes.len()].copy_from_slice(notes);
        file
    };
    let mut frames = Vec::new();
    let mut module = |file: &[u8; 1024]| {
        let backing = Memory::anonymous(4096, true, false).unwrap();
        backing.write(0, file).unwrap();
        let image = Arc::new(Memory::module(backing.page_phys(0), 4096));
        frames.push(backing);
        image
    };
    let (one, other) = ([1u8; TOOLKIT_ID_BYTES], [2u8; TOOLKIT_ID_BYTES]);
    let program = module(&file(0x400000, &note(TOOLKIT_NOTE, &one)));
    let plain = module(&file(0x400000, &[]));
    let toolkit = module(&file(TOOLKIT_BASE, &note(TOOLKIT_ID_NOTE, &one)));
    // The same toolkit in memory that isn't a module's: its segment is copied, and the copy charged.
    let copied = Memory::anonymous(4096, false, false).unwrap();
    copied.write(0, &file(TOOLKIT_BASE, &note(TOOLKIT_ID_NOTE, &one))).unwrap();
    let copied = Arc::new(copied);
    let another = module(&file(TOOLKIT_BASE, &note(TOOLKIT_ID_NOTE, &other)));
    let misplaced = module(&file(TOOLKIT_BASE - 0x10000, &note(TOOLKIT_ID_NOTE, &one)));
    let launch = |image: &Arc<Memory>, toolkit: Option<&Arc<Memory>>| {
        prepare("toolkit-launch", image, toolkit, None, Some(account.clone())).map(|(p, ..)| p)
    };
    assert!(matches!(launch(&program, None), Err(Error::NotFound)), "a program's toolkit is needed");
    assert!(matches!(launch(&program, Some(&another)), Err(Error::NotFound)), "and no other");
    assert!(matches!(launch(&program, Some(&program)), Err(Error::NotFound)), "a program is no toolkit");
    assert!(matches!(launch(&program, Some(&misplaced)), Err(Error::BadElf)), "a toolkit lies where toolkits do");
    assert_eq!(account.stats()[0], 0);
    let before = account.stats()[0];
    let p = launch(&program, Some(&copied)).unwrap();
    let copy = account.stats()[0] - before;
    drop(p);
    let p = launch(&program, Some(&toolkit)).unwrap();
    let (backing, offset) = p.aspace.lookup(TOOLKIT_BASE).unwrap();
    assert!(Arc::ptr_eq(&backing, &toolkit) && offset == 0, "the toolkit's read-only segment is the module's page");
    // Mapping it costs the process its page tables either way; only a copy costs its page.
    assert_eq!(copy - (account.stats()[0] - before), 4096, "a shared toolkit's page is charged to no one");
    assert!(p.aspace.protect(TOOLKIT_BASE, 4096, vm::READ | vm::WRITE).is_err(), "and never becomes writable");
    drop(p);
    let p = launch(&plain, Some(&toolkit)).unwrap();
    assert!(p.aspace.lookup(TOOLKIT_BASE).is_none(), "a program that names no toolkit ignores one");
    drop(p);
    assert_eq!(account.stats()[0], 0);
    crate::println!("recovery: a program starts with the toolkit it names, shared from its module, and with no other");
}

/// A program's stated main stack (a `Dross` STACK_NOTE) is what it gets, in whole pages and at least MIN_MAIN_STACK,
/// where that is less than 1 MiB; a program stating nothing, more, or in notes that don't read as notes gets 1 MiB.
#[cfg(feature = "audit-test")]
fn audit_stated_stack(elf: &[u8; 128], account: &Arc<crate::account::Account>) {
    use dross_abi::layout::{MIN_MAIN_STACK, STACK_NOTE};
    // The one-segment program with a second program header, PT_NOTE, over `notes` at 512 in the file: where the
    // header keeps the count, where the second program header is, and its offset and size fields.
    #[cfg(not(target_pointer_width = "32"))]
    let (count_at, ph_at, offset_at, filesz_at, width) = (56, 64 + 56, 8, 32, 8);
    #[cfg(target_pointer_width = "32")]
    let (count_at, ph_at, offset_at, filesz_at, width) = (44, 52 + 32, 4, 16, 4);
    let program = |notes: &[u8]| {
        let mut file = [0u8; 1024];
        file[..128].copy_from_slice(elf);
        file[count_at..count_at + 2].copy_from_slice(&2u16.to_ne_bytes());
        file[ph_at..ph_at + 4].copy_from_slice(&4u32.to_ne_bytes());
        audit_elf_word(&mut file[ph_at + offset_at..ph_at + offset_at + width], 512);
        audit_elf_word(&mut file[ph_at + filesz_at..ph_at + filesz_at + width], notes.len() as u64);
        file[512..512 + notes.len()].copy_from_slice(notes);
        let image = Memory::anonymous(4096, false, false).unwrap();
        image.write(0, &file).unwrap();
        Arc::new(image)
    };
    let note = |owner: &[u8; 8], kind: u32, bytes: u32| {
        let mut n = [0u8; 24];
        n[..4].copy_from_slice(&6u32.to_ne_bytes());
        n[4..8].copy_from_slice(&4u32.to_ne_bytes());
        n[8..12].copy_from_slice(&kind.to_ne_bytes());
        n[12..20].copy_from_slice(owner);
        n[20..24].copy_from_slice(&bytes.to_le_bytes());
        n
    };
    let dross = b"Dross\0\0\0";
    let mut other_first = [0u8; 48];
    other_first[..24].copy_from_slice(&note(b"GNU\0\0\0\0\0", 3, 64 << 10));
    other_first[24..].copy_from_slice(&note(dross, STACK_NOTE, 96 << 10));
    let mut overlong = note(dross, STACK_NOTE, 64 << 10);
    overlong[..4].copy_from_slice(&4096u32.to_ne_bytes());
    let cases: [(&str, &[u8], u64); 8] = [
        ("64 KiB", &note(dross, STACK_NOTE, 64 << 10), 64 << 10),
        ("part of a page", &note(dross, STACK_NOTE, 40000), 40 << 10),
        ("below the least", &note(dross, STACK_NOTE, 1), MIN_MAIN_STACK),
        ("after another note", &other_first, 96 << 10),
        ("more than 1 MiB", &note(dross, STACK_NOTE, 2 << 20), STACK_SIZE),
        ("another owner", &note(b"Drosz\0\0\0", STACK_NOTE, 64 << 10), STACK_SIZE),
        ("past its segment", &overlong, STACK_SIZE),
        ("nothing", &[], STACK_SIZE),
    ];
    for (name, notes, expected) in cases {
        let before = account.stats()[0];
        let (p, _, _, stack) = prepare(name, &program(notes), None, None, Some(account.clone())).unwrap();
        assert_eq!(stack, expected, "{name}");
        let (backing, offset) = p.aspace.lookup(STACK_TOP - 4096).unwrap();
        assert_eq!((backing.size(), offset), (expected, expected - 4096), "{name}: the stack mapping");
        assert!(p.aspace.lookup(STACK_TOP - expected - 4096).is_none(), "{name}: nothing below the stack");
        assert!(account.stats()[0] - before >= expected, "{name}: charged for its stack");
        drop(p);
    }
    assert_eq!(account.stats()[0], 0);
    crate::println!("recovery: a program's stated main stack is what it gets, in pages, at least the least; 1 MiB otherwise");
}

/// A boot module's read-only segment is its own page in the process, charged to no one; a writable segment, one with
/// zero fill, one whose offset and address disagree within a page, any segment of a module that doesn't start on a
/// page and any segment of an image someone can write are copied, as before.
#[cfg(feature = "audit-test")]
fn audit_shared_segments(elf: &[u8; 128], account: &Arc<crate::account::Account>) {
    // Where the one program header keeps its flags, offset, address and sizes.
    #[cfg(not(target_pointer_width = "32"))]
    let (flags_at, offset_at, vaddr_at, filesz_at, memsz_at, width) = (68, 72, 80, 96, 104, 8);
    #[cfg(target_pointer_width = "32")]
    let (flags_at, offset_at, vaddr_at, filesz_at, memsz_at, width) = (76, 56, 60, 68, 72, 4);
    let set = |elf: &mut [u8; 128], at: usize, value: u64| audit_elf_word(&mut elf[at..at + width], value);
    // Each module names frames of its own, kept for the test's length.
    let mut frames = Vec::new();
    let mut module = |elf: &[u8; 128]| {
        let backing = Memory::anonymous(4096, true, false).unwrap();
        backing.write(0, elf).unwrap();
        let image = Arc::new(Memory::module(backing.page_phys(0), 4096));
        frames.push(backing);
        image
    };
    // What a process with a copied one-page segment is charged, less that page.
    let rest = {
        let before = account.stats()[0];
        let (p, ..) = prepare("copied-launch", &module(elf), None, None, Some(account.clone())).unwrap();
        let charged = account.stats()[0] - before;
        drop(p);
        charged - 4096
    };
    let mut whole = *elf;
    set(&mut whole, memsz_at, 128);
    let image = module(&whole);
    let before = account.stats()[0];
    let (p, entry, ..) = prepare("shared-launch", &image, None, None, Some(account.clone())).unwrap();
    assert_eq!(entry, 0x400000);
    let (backing, offset) = p.aspace.lookup(0x400000).unwrap();
    assert!(Arc::ptr_eq(&backing, &image) && offset == 0, "a module's read-only segment is mapped from the module");
    assert_eq!(account.stats()[0] - before, rest, "a shared segment is charged to no one");
    assert!(p.aspace.protect(0x400000, 4096, vm::READ | vm::WRITE).is_err(), "a module's page never becomes writable");
    drop(p);
    let mut writable = whole;
    writable[flags_at..flags_at + 4].copy_from_slice(&6u32.to_le_bytes());
    let mut misaligned = whole;
    set(&mut misaligned, offset_at, 16);
    set(&mut misaligned, filesz_at, 64);
    set(&mut misaligned, memsz_at, 64);
    set(&mut misaligned, vaddr_at, 0x400000);
    let anonymous = Memory::anonymous(4096, false, false).unwrap();
    anonymous.write(0, &whole).unwrap();
    // A module that starts part way into a page, as a program built into the kernel may: a page of it would show
    // the bytes before it.
    let unaligned_frames = Memory::anonymous(8192, true, false).unwrap();
    unaligned_frames.write(8, &whole).unwrap();
    let unaligned = Arc::new(Memory::module(unaligned_frames.page_phys(0) + 8, 4096));
    let cases: [(&str, Arc<Memory>); 5] = [
        ("writable", module(&writable)),
        ("zero-fill", module(elf)),
        ("misaligned", module(&misaligned)),
        ("anonymous", Arc::new(anonymous)),
        ("off a page", unaligned),
    ];
    for (name, image) in cases {
        let (p, ..) = prepare(name, &image, None, None, Some(account.clone())).unwrap();
        let (backing, _) = p.aspace.lookup(0x400000).unwrap();
        assert!(!Arc::ptr_eq(&backing, &image), "{name}: copied");
        drop(p);
    }
    assert_eq!(account.stats()[0], 0);
    crate::println!("recovery: a boot module's read-only segment is shared; writable, zero-filled, misaligned, off-page and writable-image segments are copied");
}

pub struct Construction<'a>(&'a WaitCell<bool>);
impl Drop for Construction<'_> {
    fn drop(&mut self) {
        self.0.update(|busy| *busy = false);
    }
}
