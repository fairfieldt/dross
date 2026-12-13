//! Logical guest threads use native notifications; all blocking waits release locks.
use crate::{ipc::Notification, linux::call::Call, process::Process};
use alloc::{collections::BTreeMap, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use dross_abi::{Error, task};
use dross_rt::{Handle, sys};
use crate::compat::lock::Mutex;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitError {
    TimedOut,
    Killed,
}
pub trait Waiter: Send + Sync {
    fn notify(self: Arc<Self>);
    fn always(&self) -> bool {
        false
    }
}
pub struct Thread {
    pub tid: u32,
    pub cpu: u32,
    pub process: Option<Arc<Process>>,
    pub fs_base: AtomicU64,
    pub clear_tid: AtomicU64,
    pub cpu_tsc: AtomicU64,
    pub linux_signals: Mutex<crate::linux::unix::ThreadSignals>,
    pub linux_name: Mutex<[u8; 16]>,
    pub exited: WaitCell<bool>,
    handle: Handle,
    pub notification: Arc<Notification>,
    killed: AtomicBool,
    ready: WaitCell<bool>,
    deadline: AtomicU64,
    blocked: AtomicBool,
    waiting: AtomicU32,
    _charge: crate::account::Charge,
}
impl Thread {
    pub fn adopt(handle: Handle, process: Arc<Process>) -> Result<Arc<Self>, Error> {
        Self::adopt_ready(handle, process, false, None)
    }
    fn prepare(process: &Arc<Process>) -> Result<PreparedThread, Error> {
        let parent = try_current();
        let mask = parent.as_ref().map_or(0, |t| t.linux_signals.lock().mask);
        let mut signals = crate::linux::unix::ThreadSignals::new(mask);
        if let Some(parent) = &parent {
            if parent
                .process
                .as_ref()
                .is_some_and(|p| !Arc::ptr_eq(p, process))
            {
                signals.fork_from(&parent.linux_signals.lock());
            }
        }
        Ok(PreparedThread {
            charge: process.account.reserve(1024)?,
            notification: Arc::new(Notification::new()?),
            signals,
            name: parent.map_or([0; 16], |t| *t.linux_name.lock()),
            watcher: crate::compat::lifecycle::Job::prepare(Self::reap)?,
            reaper: process.prepare_watch()?,
        })
    }
    fn adopt_ready(
        handle: Handle,
        process: Arc<Process>,
        ready: bool,
        prepared: Option<PreparedThread>,
    ) -> Result<Arc<Self>, Error> {
        let mut ownership = Adopted(Some(handle));
        let mut info = [0u64; 6];
        sys::raw(87, [handle.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0])?;
        if info[5] != process.pid() as u64 {
            return Err(Error::AccessDenied);
        }
        let prepared = match prepared {
            Some(prepared) => prepared,
            None => Self::prepare(&process)?,
        };
        let watcher = prepared.watcher;
        let reaper = prepared.reaper;
        let t = Arc::new(Self {
            tid: info[0] as u32,
            cpu: info[1] as u32,
            process: Some(process),
            fs_base: AtomicU64::new(info[3]),
            clear_tid: AtomicU64::new(info[4]),
            cpu_tsc: AtomicU64::new(info[2]),
            linux_signals: Mutex::new(prepared.signals),
            linux_name: Mutex::new(prepared.name),
            exited: WaitCell::new(false),
            handle: ownership.0.take().unwrap(),
            notification: prepared.notification,
            killed: AtomicBool::new(false),
            ready: WaitCell::new(ready),
            deadline: AtomicU64::new(u64::MAX),
            blocked: AtomicBool::new(false),
            waiting: AtomicU32::new(0),
            _charge: prepared.charge,
        });
        process_install_watch(&t, reaper);
        watcher.attach(t.clone());
        Ok(t)
    }
    pub fn handle(&self) -> Handle {
        self.handle
    }
    fn reap(t: Arc<Self>) {
        if sys::thread_wait(t.handle, u64::MAX).is_err() {
            return;
        }
        t.await_ready();
        t.mark_killed();
        t.linux_signals.lock().exec();
        if let Some(p) = &t.process {
            p.threads.lock().retain(|held| !Arc::ptr_eq(held, &t));
        }
    }
    pub fn affinity(&self) -> Result<u64, Error> {
        sys::thread_affinity(self.handle)
    }
    pub fn set_affinity(&self, mask: u64) -> Result<(), Error> {
        sys::thread_set_affinity(self.handle, mask)
    }
    pub fn cpu_index(&self) -> u32 {
        let mut info = [0u64; 6];
        if sys::raw(dross_abi::sys::THREAD_INFO, [self.handle.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0]).is_ok() { info[1] as u32 } else { self.cpu }
    }
    pub fn cpu_time_ns(&self) -> u64 {
        let mut info = [0; 6];
        if sys::raw(
            87,
            [self.handle.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
        )
        .is_ok()
        {
            info[2]
        } else {
            self.cpu_tsc.load(Ordering::Relaxed)
        }
    }
    pub fn killed(&self) -> bool {
        self.killed.load(Ordering::Acquire)
            || self
                .process
                .as_ref()
                .is_some_and(|p| p.exit.with(|v| v.is_some()))
    }
    pub fn mark_killed(&self) {
        self.killed.store(true, Ordering::Release);
        self.notification.signal(1);
        self.exited.update(|v| *v = true)
    }
    /// The kernel first, as in `Process::kill`: marking ends this thread's calls here.
    pub fn kill(&self) {
        let _ = sys::thread_terminate(self.handle);
        self.mark_killed();
    }
    pub fn runnable(&self) -> bool {
        !self.killed()
            && !self.blocked.load(Ordering::Acquire)
            && self.waiting.load(Ordering::Acquire) == 0
    }
    pub fn set_clear_tid(&self, address: u64) -> Result<(), Error> {
        sys::raw(92, [self.handle.0 as u64, 1, address, 0, 0, 0])?;
        self.clear_tid.store(address, Ordering::Release);
        Ok(())
    }
    pub fn await_ready(&self) {
        let _ = self
            .ready
            .wait_uninterruptible(u64::MAX, |v| if *v { Some(()) } else { None });
    }
}
impl Drop for Thread {
    fn drop(&mut self) {
        KNOWN.lock().remove(&self.tid);
        let _ = sys::close(self.handle);
    }
}
impl Waiter for Thread {
    fn notify(self: Arc<Self>) {
        wake(&self)
    }
}
struct Context {
    thread: Arc<Thread>,
    call: Arc<Call>,
}
/// The call each worker thread is in, by the top of its stack: asking the kernel which thread this is, several times
/// a call, took a good share of a fast call. Other threads' stacks are never inside a worker's.
static CONTEXTS: Mutex<BTreeMap<u64, Option<Context>>> = Mutex::new(BTreeMap::new());
/// A worker's stack: what unixd states its threads need (main.rs, dross_rt::thread::state_stack), set before the
/// first starts.
fn worker_stack() -> u64 {
    dross_rt::thread::default_stack()
}
#[inline]
fn stack_pointer() -> u64 {
    let here = 0u8;
    core::ptr::addr_of!(here) as u64
}
/// Called at the base of a worker thread, which keeps its slot for its lifetime. Returns the slot's key, for
/// `unregister_worker`.
pub fn register_worker() -> u64 {
    let key = stack_pointer();
    CONTEXTS.lock().insert(key, None);
    key
}
/// Called by a worker that ends, outside any call: its stack goes back, and a later thread's may be where it was, so
/// its slot must not be found there.
pub fn unregister_worker(key: u64) {
    let left = CONTEXTS.lock().remove(&key);
    // Outside the lock, as in ContextGuard's drop.
    drop(left);
}
fn with_context<R>(f: impl FnOnce(&mut Option<Context>) -> R) -> Option<R> {
    let at = stack_pointer();
    let mut contexts = CONTEXTS.lock();
    let (&top, slot) = contexts.range_mut(at..).next()?;
    (top - at < worker_stack()).then(|| f(slot))
}
pub struct ContextGuard {
    _private: (),
}
impl Drop for ContextGuard {
    fn drop(&mut self) {
        let left = with_context(Option::take);
        // Outside the lock: these can be the last references.
        drop(left);
    }
}
pub fn enter_context(thread: Arc<Thread>, call: Arc<Call>) -> ContextGuard {
    let free = with_context(|slot| {
        assert!(slot.is_none());
        *slot = Some(Context { thread, call });
    });
    assert!(free.is_some(), "guest call outside a worker");
    ContextGuard { _private: () }
}
pub fn try_current() -> Option<Arc<Thread>> {
    with_context(|slot| slot.as_ref().map(|v| v.thread.clone())).flatten()
}
pub fn current() -> Arc<Thread> {
    try_current().expect("guest call context")
}
pub fn current_call() -> Arc<Call> {
    with_context(|slot| slot.as_ref().map(|v| v.call.clone())).flatten().expect("guest call context")
}
pub fn try_current_process() -> Option<Arc<Process>> {
    try_current().and_then(|t| t.process.clone())
}
pub fn current_process() -> Arc<Process> {
    try_current_process().expect("guest process context")
}
/// Mark the hosted thread asleep while its service worker waits in the kernel.
/// A counter preserves nested waits and Drop covers every error/early return.
pub(crate) struct Sleeping(Option<Arc<Thread>>);
pub(crate) fn sleeping() -> Sleeping {
    let thread = try_current();
    if let Some(thread) = &thread {
        thread.waiting.fetch_add(1, Ordering::AcqRel);
    }
    Sleeping(thread)
}
impl Drop for Sleeping {
    fn drop(&mut self) {
        if let Some(thread) = &self.0 {
            thread.waiting.fetch_sub(1, Ordering::AcqRel);
        }
    }
}
/// Published threads by native identity, which the kernel never reuses.
static KNOWN: Mutex<BTreeMap<u32, alloc::sync::Weak<Thread>>> = Mutex::new(BTreeMap::new());
pub fn publish(thread: &Arc<Thread>) {
    thread.ready.update(|v| *v = true);
    // A known thread skips the adoption wait; publish it only once ready.
    KNOWN.lock().insert(thread.tid, Arc::downgrade(thread));
}
pub fn known(tid: u32) -> Option<Arc<Thread>> {
    KNOWN.lock().get(&tid).and_then(alloc::sync::Weak::upgrade)
}
pub fn pick_cpu() -> u32 {
    0
}
pub fn spawn_user(
    process: Arc<Process>,
    cpu: u32,
    entry: u64,
    stack: u64,
    arg: u64,
) -> Result<Arc<Thread>, Error> {
    let mut frame = crate::interrupts::Frame::for_exec(entry, stack, 0);
    frame.set_syscall_args([arg, 0, 0, 0, 0, 0]);
    let regs = frame.words();
    spawn_with(process, cpu, regs, 0)
}
pub fn spawn_with(
    process: Arc<Process>,
    _cpu: u32,
    regs: [u64; task::REGISTER_WORDS],
    tls: u64,
) -> Result<Arc<Thread>, Error> {
    spawn_with_actions(process, _cpu, regs, tls, 0, 0, 0, 0)
}
pub fn spawn_with_actions(
    process: Arc<Process>,
    _cpu: u32,
    regs: [u64; task::REGISTER_WORDS],
    tls: u64,
    exit_word: u64,
    parent_tid_word: u64,
    child_tid_word: u64,
    flags: u64,
) -> Result<Arc<Thread>, Error> {
    let actions = [exit_word, parent_tid_word, child_tid_word, flags];
    let execution = if try_current().is_some() {
        Some(current_call().execution().map_err(|_| Error::InvalidArgs)?)
    } else {
        None
    };
    let mut threads = process.threads.lock();
    let prepared = Thread::prepare(&process)?;
    let context = task::Context {
        registers: regs,
        tls,
    };
    let raw = match execution {
        Some(image) => sys::raw(
            dross_abi::sys::PROCESS_START_SNAPSHOT,
            [
                process.handle().0 as u64,
                image.handle().0 as u64,
                &context as *const _ as u64,
                actions.as_ptr() as u64,
                0,
                0,
            ],
        )?,
        None => sys::raw(
            dross_abi::sys::PROCESS_START_CONTEXT,
            [
                process.handle().0 as u64,
                &context as *const _ as u64,
                u64::MAX,
                actions.as_ptr() as u64,
                0,
                0,
            ],
        )?,
    };
    let handle = Handle(raw as u32);
    let t = Thread::adopt_ready(handle, process.clone(), false, Some(prepared))?;
    threads.push(t.clone());
    drop(threads);
    process.watch();
    Ok(t)
}
pub fn copy_fpu_to(_: &Thread) {} // spawn_with installed the sealed snapshot before publication.
pub fn set_fs_base(value: u64) -> Result<(), Error> {
    if cfg!(any(target_arch = "x86_64", target_arch = "x86")) && value >= dross_abi::USER_TOP {
        return Err(Error::InvalidArgs);
    }
    current().fs_base.store(value, Ordering::Release);
    Ok(())
}
pub fn wake(thread: &Arc<Thread>) {
    thread.blocked.store(false, Ordering::Release);
    thread.notification.signal(1)
}
pub fn kick(thread: &Arc<Thread>) {
    let _ = sys::thread_interrupt(thread.handle);
}
pub fn prepare_block(thread: &Arc<Thread>, deadline: u64) {
    thread.deadline.store(deadline, Ordering::Release);
    thread.blocked.store(true, Ordering::Release);
}
pub fn cancel_block(thread: &Arc<Thread>) {
    thread.blocked.store(false, Ordering::Release);
    thread.notification.signal(1)
}
pub fn schedule() {
    let t = current();
    if t.blocked.swap(false, Ordering::AcqRel) {
        let _ = t.notification.wait(t.deadline.load(Ordering::Acquire));
    } else {
        sys::yield_now()
    }
}
pub fn request_resched() {
    sys::yield_now()
}
pub fn uncounted_tsc() -> u64 {
    0
}
pub fn busy_tsc(cpu: usize) -> u64 {
    crate::mem::system_handle()
        .and_then(|h| sys::raw(98, [h.0 as u64, cpu as u64, 0, 0, 0, 0]).ok())
        .unwrap_or(0)
}
pub fn sleep_ns(ns: u64) -> Result<(), WaitError> {
    static NOTHING: WaitCell<()> = WaitCell::new(());
    match NOTHING.wait(crate::time::now_ns().saturating_add(ns), |_| None::<()>) {
        Err(WaitError::TimedOut) => Ok(()),
        _ => Err(WaitError::Killed),
    }
}
pub fn deadline_from_ns(ns: u64) -> u64 {
    ns
}

pub struct WaitCell<T> {
    inner: Mutex<(T, Vec<Arc<dyn Waiter>>)>,
}
impl<T> WaitCell<T> {
    pub const fn new(value: T) -> Self {
        Self {
            inner: Mutex::new((value, Vec::new())),
        }
    }
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        f(&mut self.inner.lock().0)
    }
    pub fn update<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut g = self.inner.lock();
        let result = f(&mut g.0);
        for waiter in g.1.drain(..) {
            waiter.notify()
        }
        result
    }
    pub fn poll(&self, waiter: &Arc<dyn Waiter>, ready: impl FnOnce(&mut T) -> u16) -> u16 {
        let mut g = self.inner.lock();
        let bits = ready(&mut g.0);
        if bits == 0 || waiter.always() {
            g.1.push(waiter.clone())
        }
        bits
    }
    pub fn unregister(&self, waiter: &Arc<dyn Waiter>) {
        self.inner
            .lock()
            .1
            .retain(|w| !core::ptr::addr_eq(Arc::as_ptr(w), Arc::as_ptr(waiter)));
    }
    pub fn wait<R>(
        &self,
        deadline: u64,
        f: impl FnMut(&mut T) -> Option<R>,
    ) -> Result<R, WaitError> {
        self.wait_inner(deadline, f, true, None, true)
    }
    pub fn wait_uninterruptible<R>(
        &self,
        deadline: u64,
        f: impl FnMut(&mut T) -> Option<R>,
    ) -> Result<R, WaitError> {
        self.wait_inner(deadline, f, false, None, true)
    }
    pub fn wait_serialized<R>(
        &self,
        deadline: u64,
        interruptible: bool,
        serial: &Mutex<()>,
        f: impl FnMut(&mut T) -> Option<R>,
    ) -> Result<R, WaitError> {
        self.wait_inner(deadline, f, interruptible, Some(serial), true)
    }
    pub fn wait_message<R>(
        &self,
        deadline: u64,
        killable: bool,
        serial: &Mutex<()>,
        f: impl FnMut(&mut T) -> Option<R>,
    ) -> Result<R, WaitError> {
        self.wait_inner(deadline, f, false, Some(serial), killable)
    }
    fn wait_inner<R>(
        &self,
        deadline: u64,
        mut f: impl FnMut(&mut T) -> Option<R>,
        interruptible: bool,
        serial: Option<&Mutex<()>>,
        killable: bool,
    ) -> Result<R, WaitError> {
        // Most waits are over at once, with no need for a waiter.
        {
            let _serialization = serial.map(Mutex::lock);
            if let Some(value) = f(&mut self.inner.lock().0) {
                return Ok(value);
            }
        }
        let guest = try_current();
        let local = if guest.is_none() {
            Some(Arc::new(LocalWaiter(
                Notification::new().map_err(|_| WaitError::Killed)?,
            )))
        } else {
            None
        };
        let waiter: Arc<dyn Waiter> = match &guest {
            Some(t) => t.clone(),
            None => local.as_ref().unwrap().clone(),
        };
        loop {
            let serialization = serial.map(Mutex::lock);
            let mut g = self.inner.lock();
            if let Some(value) = f(&mut g.0) {
                return Ok(value);
            }
            if guest.as_ref().is_some_and(|t| {
                (killable && t.killed())
                    || (interruptible
                        && t.process
                            .as_ref()
                            .is_some_and(|p| crate::linux::unix::interrupted(p)))
            }) {
                return Err(WaitError::Killed);
            }
            if crate::time::now_ns() >= deadline {
                return Err(WaitError::TimedOut);
            }
            g.1.push(waiter.clone());
            drop(g);
            drop(serialization);
            match &guest {
                Some(t) => {
                    let _ = t.notification.wait(deadline);
                }
                None => {
                    let _ = local.as_ref().unwrap().0.wait(deadline);
                }
            }
            self.unregister(&waiter);
        }
    }
}
struct LocalWaiter(Notification);
impl Waiter for LocalWaiter {
    fn notify(self: Arc<Self>) {
        self.0.signal(1)
    }
}

struct PreparedThread {
    charge: crate::account::Charge,
    notification: Arc<Notification>,
    signals: crate::linux::unix::ThreadSignals,
    name: [u8; 16],
    watcher: crate::compat::lifecycle::Job<Thread>,
    reaper: Option<crate::process::PreparedReaper>,
}
struct Adopted(Option<Handle>);
impl Drop for Adopted {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            let _ = sys::close(handle);
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    struct Counter(AtomicU64);
    impl Waiter for Counter {
        fn notify(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    #[test]
    fn registration_and_state_change_cannot_lose_a_wakeup() {
        for _ in 0..256 {
            let cell = Arc::new(WaitCell::new(false));
            let counter = Arc::new(Counter(AtomicU64::new(0)));
            let waiter: Arc<dyn Waiter> = counter.clone();
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let changed = cell.clone();
            let go = barrier.clone();
            let worker = std::thread::spawn(move || {
                go.wait();
                changed.update(|ready| *ready = true);
            });
            barrier.wait();
            let ready = cell.poll(&waiter, |ready| u16::from(*ready));
            worker.join().unwrap();
            if ready == 0 {
                assert_eq!(counter.0.load(Ordering::SeqCst), 1);
            }
            assert!(cell.with(|ready| *ready));
            cell.unregister(&waiter);
        }
    }
    #[test]
    fn removing_a_registration_releases_its_owner() {
        let cell = WaitCell::new(false);
        let counter = Arc::new(Counter(AtomicU64::new(0)));
        let waiter: Arc<dyn Waiter> = counter.clone();
        cell.poll(&waiter, |_| 0);
        assert_eq!(Arc::strong_count(&counter), 3);
        cell.unregister(&waiter);
        assert_eq!(Arc::strong_count(&counter), 2);
        cell.update(|ready| *ready = true);
        assert_eq!(counter.0.load(Ordering::SeqCst), 0);
    }
}

fn process_install_watch(thread: &Arc<Thread>, watch: Option<crate::process::PreparedReaper>) {
    thread.process.as_ref().unwrap().install_watch(watch);
}
