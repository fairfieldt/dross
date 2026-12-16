//! Threads and the scheduler. Each CPU has its own run queue, timers and idle thread, so scheduling never touches
//! another CPU's state except to wake a thread there (its run queue lock, then a reschedule IPI), or, idle, to take a
//! thread waiting there (`steal`). A thread stays on one CPU unless the kernel chose it and it waits preempted. The kernel runs with interrupts off; a thread enters the scheduler when it
//! blocks, yields or exits, or at the end of an interrupt (timer, reschedule IPI) taken in user mode or idle.
//!
//! A CPU arms its timer only when something needs it: the end of the running thread's time slice when others
//! are waiting, or the earliest deadline of a thread sleeping there. An idle CPU with no deadlines takes at most
//! one timer interrupt, for a deadline that went away.

use alloc::collections::VecDeque;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use crate::arch;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use dross_abi::Error;
use spin::{Mutex, MutexGuard};

use crate::cpu::{self, PerCpu};
use crate::process::Process;
use crate::{platform, mem, time};

/// Debug builds take a lot of stack in the system call paths: 64 KiB of it left a few hundred bytes to spare when
/// mapping memory. Optimized builds use far less: on 32-bit x86, whose words are half the size, the deepest of any
/// thread was 7.5 KiB, through the selftest and through a desktop session with Lichess and webb3 opened and closed
/// (the memory census), so its stacks are 32 KiB, four times that, and the VAIO's 61 threads hold 1.9 MiB less
/// (results/vaio-c1msx-slim-20261212). A stack that overflows reaches its guard page.
const KSTACK_PAGES: usize = if cfg!(debug_assertions) { 20 } else if cfg!(target_arch = "x86") { 8 } else { 16 };
/// A thread's kernel stack, in frames of its own (the memory census's).
pub const KSTACK_BYTES: u64 = KSTACK_PAGES as u64 * 4096;
/// The most of its kernel stack any thread that has gone used (`Thread::kstack_depth`), on a 32-bit machine.
pub static DEEPEST_KSTACK: AtomicU64 = AtomicU64::new(0);
/// Time slice when other threads wait for the CPU.
const SLICE_NS: u64 = 10_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
enum State {
    Running = 0,
    Runnable = 1,
    /// Registered with a wait cell, still on the CPU.
    Blocking = 2,
    Blocked = 3,
    /// Woken between `Blocking` and leaving the CPU: it keeps running.
    Woken = 4,
    Dead = 5,
}

struct UserStack {
    process: alloc::sync::Weak<Process>,
    memory: Arc<crate::memory::Memory>,
    base: u64,
    len: u64,
}
impl Drop for UserStack {
    fn drop(&mut self) {
        if let Some(process) = self.process.upgrade() {
            process
                .aspace
                .release_stack(self.base, self.len, &self.memory);
        }
    }
}

mod affinity;
mod placement;
pub use placement::MOVES as PLACEMENT_MOVES;
pub use affinity::{online_mask, set_thread_affinity, thread_affinity};

pub struct Thread {
    pub upcall: AtomicBool,
    /// Stable native thread identity.
    pub tid: u32,
    pub signals: Arc<crate::events::Signals>,
    pub exited: WaitCell<bool>,
    user_stack: Mutex<Option<UserStack>>,
    /// Exact registered allocation, excluding guards; unknown for raw caller-owned stacks.
    stack_bounds: Option<arch::StackBounds>,
    kernel_charge: Mutex<Option<crate::account::Charge>>,
    /// How long this thread has run, as of its last switch (platform ticks).
    pub cpu_ticks: AtomicU64,
    /// Its recent share of a CPU (1/1024ths), and the time and `cpu_ticks` its next sample counts from (`placement`).
    util: AtomicU32,
    util_since: AtomicU64,
    util_base: AtomicU64,
    /// User TLS base; RV64 live TP is observed at each user trap.
    pub tls: AtomicU64,
    #[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
    pending_tls: Mutex<Option<u64>>,
    /// `tls` changed while the thread may be running: load it before returning to user mode.
    #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
    tls_changed: AtomicBool,
    /// Optional user word zeroed and woken when the thread exits.
    pub clear_tid: AtomicU64,
    /// None for the idle threads.
    pub process: Option<Arc<Process>>,
    /// The CPU whose run queue holds the thread. It changes only under that run queue's lock, while the thread waits
    /// there off every CPU (`steal`).
    cpu: AtomicU32,
    /// The kernel chose its CPU (`ANY_CPU`): an idle CPU may take it from a busy one.
    movable: bool,
    affinity: AtomicU64,
    migrate_to: AtomicU32,
    /// On the CPU it last ran on: from being picked until the switch away from it has saved its state.
    on_cpu: AtomicBool,
    /// Queued because its time slice ended while it still had work: waiting for a CPU. Not set when a woken thread
    /// takes the CPU, as when a pipe's reader wakes its writer: the two hand the CPU back and forth, and are best left
    /// together (a pipe on the Mac Pro lost 13-19% when such a thread could move).
    preempted: AtomicBool,
    kstack: AtomicU64,
    ksp: UnsafeCell<u64>,
    /// Changed only under the run queue lock of `cpu`.
    state: AtomicU8,
    killed: AtomicBool,
    /// XSAVE area (one page, 64-byte aligned), 0 for kernel threads.
    xsave: AtomicU64,
    /// What it is doing, for `dump_blocked`: the system call it is in (number + 1; 0 when not in one) and its first
    /// argument, and where in the kernel it last blocked (a `prepare_block` caller's `Location`) and since when (ns).
    pub syscall: AtomicU64,
    pub syscall_arg: AtomicU64,
    /// The user's program counter and stack pointer at that call.
    pub syscall_pc: AtomicU64,
    pub syscall_sp: AtomicU64,
    wait_at: core::sync::atomic::AtomicPtr<core::panic::Location<'static>>,
    wait_since: AtomicU64,
}

// SAFETY: `ksp` is only touched by the thread's own CPU in `schedule`, with interrupts off.
unsafe impl Sync for Thread {}
unsafe impl Send for Thread {}

impl Thread {
    pub fn cpu_index(&self) -> u32 {
        self.cpu.load(Ordering::Acquire)
    }
    pub fn runnable(&self) -> bool {
        matches!(
            self.state(),
            State::Running | State::Runnable | State::Woken
        )
    }
    pub fn kstack_top(&self) -> u64 {
        self.kstack.load(Ordering::Relaxed) + (KSTACK_PAGES * 4096) as u64
    }

    /// The most of its kernel stack it has used, in bytes: the stack starts zeroed, so this is from the lowest word
    /// no longer zero to the top (the memory census's). Only while the stack can't go: the thread itself, or one
    /// that can't exit meanwhile (a machine with one CPU, in a system call).
    pub fn kstack_depth(&self) -> u64 {
        let base = self.kstack.load(Ordering::Relaxed);
        if base == 0 {
            return 0;
        }
        let words = KSTACK_BYTES as usize / core::mem::size_of::<usize>();
        // SAFETY: the thread's own stack pages, mapped until `release_execution_resources`.
        let stack = unsafe { core::slice::from_raw_parts(base as *const usize, words) };
        stack.iter().position(|&word| word != 0).map_or(0, |i| KSTACK_BYTES - (i * core::mem::size_of::<usize>()) as u64)
    }

    pub fn stack_bounds(&self) -> Result<arch::StackBounds, Error> {
        self.stack_bounds.ok_or(Error::NotSupported)
    }

    fn state(&self) -> State {
        // SAFETY: only valid values are stored.
        unsafe { core::mem::transmute(self.state.load(Ordering::Acquire)) }
    }

    fn set(&self, s: State) {
        self.state.store(s as u8, Ordering::Release);
    }

    pub fn killed(&self) -> bool {
        self.killed.load(Ordering::Acquire)
    }

    /// Makes the thread leave at its next return from the kernel (waking it if it waits).
    pub fn kill(self: &Arc<Self>) {
        self.killed.store(true, Ordering::Release);
        wake(self);
        kick(self);
    }

    /// Called only after this thread has stopped executing on its stack. Handles
    /// may retain the thread's identity without retaining its execution storage.
    fn release_execution_resources(&self) {
        // A 32-bit machine's kernel stacks are the most RAM's worth (the memory census): how deep any went.
        #[cfg(target_pointer_width = "32")]
        DEEPEST_KSTACK.fetch_max(self.kstack_depth(), Ordering::Relaxed);
        let stack = self.kstack.swap(0, Ordering::Relaxed);
        if stack != 0 {
            mem::free_stack(stack, KSTACK_PAGES);
        }
        let xsave = self.xsave.swap(0, Ordering::Relaxed);
        if xsave != 0 {
            mem::free_virt(xsave, 1);
        }
        let stack = self.user_stack.lock().take();
        drop(stack);
        self.kernel_charge.lock().take();
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        self.release_execution_resources();
    }
}

struct ObjectTimer {
    owner: Weak<crate::timer::Timer>,
    deadline: u64,
    generation: u64,
}
struct RunQueue {
    current: Option<Arc<Thread>>,
    idle: Option<Arc<Thread>>,
    queue: VecDeque<Arc<Thread>>,
    /// Sleeping threads with a deadline (platform ticks), unordered: few at a time.
    timers: Vec<(u64, Arc<Thread>)>,
    object_timers: [Option<ObjectTimer>; dross_abi::TIMER_LIMIT],
    /// A thread that exited on this CPU, freed once the CPU is off its stack.
    reap: Option<Arc<Thread>>,
    /// The thread this CPU switched away from, off it once the switch is done (`Thread::on_cpu`).
    prev: Option<Arc<Thread>>,
    /// The page table root loaded on this CPU.
    page_root: u64,
    slice_end: u64,
    /// The CPU runs a thread rather than its idle loop: the platform may want a timer interrupt while it does
    /// (`platform::cpu_tick_due`).
    working: bool,
}

pub struct Cpu {
    rq: Mutex<RunQueue>,
    need_resched: AtomicBool,
    /// When the timer last asked for a reschedule (platform ticks; 0 once served), to report long non-preemptible stretches.
    resched_at: AtomicU64,
    /// The last system call entered on this CPU (for that report).
    pub last_syscall: AtomicU64,
    /// Time threads have run here, and when that was last counted (platform ticks).
    busy: AtomicU64,
    counted: AtomicU64,
    /// Set by another CPU asking this one to flush its TLB.
    pub flush_pending: AtomicBool,
}

impl Cpu {
    pub const fn new() -> Self {
        Cpu {
            rq: Mutex::new(RunQueue {
                current: None,
                idle: None,
                queue: VecDeque::new(),
                timers: Vec::new(),
                object_timers: [const { None }; dross_abi::TIMER_LIMIT],
                reap: None,
                prev: None,
                page_root: 0,
                slice_end: 0,
                working: false,
            }),
            need_resched: AtomicBool::new(false),
            resched_at: AtomicU64::new(0),
            last_syscall: AtomicU64::new(0),
            busy: AtomicU64::new(0),
            counted: AtomicU64::new(0),
            flush_pending: AtomicBool::new(false),
        }
    }

    /// Fold time since the last accounting point into the running thread. Caller holds this CPU's run queue.
    fn account_run(&self, thread: &Thread, now: u64) {
        let counted = self.counted.load(Ordering::Relaxed);
        if now <= counted {
            return;
        }
        self.counted.store(now, Ordering::Relaxed);
        let ran = now - counted;
        thread.cpu_ticks.fetch_add(ran, Ordering::Relaxed);
        if let Some(process) = &thread.process {
            process.add_cpu_ticks(ran);
            self.busy.fetch_add(ran, Ordering::Relaxed);
        }
    }
}

fn cpu_of(t: &Thread) -> &'static PerCpu {
    cpu::get(t.cpu_index() as usize).expect("thread on a CPU that is not up")
}

/// The run queue that holds `t`, locked: until it is, the thread can move.
fn lock_queue_of(t: &Thread) -> (&'static PerCpu, MutexGuard<'static, RunQueue>) {
    loop {
        let pc = cpu_of(t);
        let rq = pc.sched.rq.lock();
        if t.cpu_index() == pc.index {
            return (pc, rq);
        }
    }
}

/// For a kernel stack fault's report: the thread this CPU thinks it runs, and its own stack.
pub fn stack_diagnostic() {
    match cpu::this().sched.rq.try_lock() {
        Some(rq) => match rq.current.as_ref() {
            Some(t) => crate::println!("stack fault diagnostic: current tid {} kstack {:#x}..{:#x} ksp {:#x} state {:?}", t.tid,
                t.kstack.load(Ordering::Relaxed), t.kstack_top(), unsafe { *t.ksp.get() }, t.state()),
            None => crate::println!("stack fault diagnostic: no current thread"),
        },
        None => crate::println!("stack fault diagnostic: run queue held"),
    }
}

/// The thread running on this CPU.
pub fn current() -> Arc<Thread> {
    cpu::this()
        .sched
        .rq
        .lock()
        .current
        .clone()
        .expect("no current thread")
}

pub fn current_process() -> Arc<Process> {
    current().process.clone().expect("not in a process")
}

/// Bounded principal lookup for diagnostics that must never wait on a lock.
pub fn try_current_process_nonblocking() -> Result<Option<Arc<Process>>, Error> {
    let rq = cpu::this().sched.rq.try_lock().ok_or(Error::Busy)?;
    Ok(rq.current.as_ref().and_then(|t| t.process.clone()))
}

pub fn try_current_process() -> Option<Arc<Process>> {
    cpu::this()
        .sched
        .rq
        .lock()
        .current
        .as_ref()
        .and_then(|t| t.process.clone())
}

#[cfg(feature = "audit-test")]
static FAIL_SPAWN: core::sync::atomic::AtomicIsize = core::sync::atomic::AtomicIsize::new(-1);
fn spawn_step(step: isize) -> Result<(), Error> {
    #[cfg(feature = "audit-test")]
    if FAIL_SPAWN.load(Ordering::Relaxed) == step {
        return Err(Error::NoMemory);
    }
    let _ = step;
    Ok(())
}

#[cfg(feature = "audit-test")]
pub fn audit_test() {
    let account = crate::account::Account::new(8 << 20);
    let count = THREADS[0].load(Ordering::Relaxed);
    for step in 0..4 {
        let process = Process::new_in("partial-thread", account.clone()).unwrap();
        FAIL_SPAWN.store(step, Ordering::Relaxed);
        assert!(matches!(
            spawn_owned(process.clone(), 0, 0x400000, 0, 4096),
            Err(Error::NoMemory)
        ));
        FAIL_SPAWN.store(-1, Ordering::Relaxed);
        assert_eq!(THREADS[0].load(Ordering::Relaxed), count);
        // Complete every preparation stage on retry, then reject publication.
        // Actual successful publication/join is checked by the native selftest.
        process.kill(0);
        assert!(matches!(
            spawn_owned(process.clone(), 0, 0x400000, 0, 4096),
            Err(Error::PeerClosed)
        ));
        drop(process);
        assert_eq!(THREADS[0].load(Ordering::Relaxed), count);
        assert_eq!(account.stats()[0], 0);
    }
    crate::println!("recovery: all 4 partial thread failures reclaim account and scheduler count");
    let process = Process::new("stopped-thread-publication").unwrap();
    process.kill(0);
    assert!(matches!(
        spawn_user(process, 0, 0x400000, 0, 0),
        Err(Error::PeerClosed)
    ));
    crate::println!("sched: stopped process rejects thread publication");
}

/// Makes `pc`'s idle thread, which runs on the stack the CPU starts on. Device-tree boards do this for each CPU
/// before starting it, so that the CPU itself allocates nothing.
pub fn prepare_cpu(pc: &cpu::PerCpu) {
    let idle = Arc::new(Thread {
        upcall: AtomicBool::new(false),
        tid: 0,
        signals: crate::events::Signals::new(0),
        exited: WaitCell::new(false),
        user_stack: Mutex::new(None),
        stack_bounds: None,
        kernel_charge: Mutex::new(None),
        syscall: AtomicU64::new(0),
        syscall_arg: AtomicU64::new(0),
        syscall_pc: AtomicU64::new(0),
        syscall_sp: AtomicU64::new(0),
        wait_at: core::sync::atomic::AtomicPtr::new(core::ptr::null_mut()),
        wait_since: AtomicU64::new(0),
        cpu_ticks: AtomicU64::new(0),
        util: AtomicU32::new(0),
        util_since: AtomicU64::new(0),
        util_base: AtomicU64::new(0),
        tls: AtomicU64::new(0),
        #[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
        pending_tls: Mutex::new(None),
        #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
        tls_changed: AtomicBool::new(false),
        clear_tid: AtomicU64::new(0),
        process: None,
        cpu: AtomicU32::new(pc.index),
        movable: false,
        affinity: AtomicU64::new(1u64 << pc.index),
        migrate_to: AtomicU32::new(ANY_CPU),
        on_cpu: AtomicBool::new(false),
        preempted: AtomicBool::new(false),
        kstack: AtomicU64::new(0),
        ksp: UnsafeCell::new(0),
        state: AtomicU8::new(State::Running as u8),
        killed: AtomicBool::new(false),
        xsave: AtomicU64::new(0),
    });
    pc.sched.rq.lock().idle = Some(idle);
}

/// Turns the code running on this CPU (boot flow) into its idle thread.
pub fn init_cpu() {
    let pc = cpu::this();
    if pc.sched.rq.lock().idle.is_none() {
        prepare_cpu(pc);
    }
    let mut rq = pc.sched.rq.lock();
    let idle = rq.idle.clone().expect("idle thread");
    // The idle thread runs on the CPU's boot stack, which is never freed: keep it out of `Drop`.
    core::mem::forget(idle.clone());
    rq.current = Some(idle);
    rq.page_root = arch::page_root();
}

/// Creates a user thread of `process` on `cpu`, starting at `rip` with `rsp` and `arg` in rdi, and makes it
/// runnable.
pub fn spawn_user(
    process: Arc<Process>,
    cpu_index: u32,
    rip: u64,
    rsp: u64,
    arg: u64,
) -> Result<Arc<Thread>, Error> {
    let regs = arch::user_registers(rip, rsp, arg);
    spawn_with(process, cpu_index, regs, 0)
}

/// Native ELF loader's exact main-stack allocation, without inferred SP ranges.
pub fn spawn_user_with_bounds(
    process: Arc<Process>, cpu_index: u32, rip: u64, rsp: u64, arg: u64,
    bounds: arch::StackBounds,
) -> Result<Arc<Thread>, Error> {
    if bounds.limit < 4096 || bounds.limit >= bounds.top || bounds.top > dross_abi::USER_TOP
        || rsp < bounds.limit || rsp > bounds.top
    {
        return Err(Error::InvalidArgs);
    }
    let regs = arch::user_registers(rip, rsp, arg);
    spawn_with_stack(process, cpu_index, regs, 0, None, None, None, Some(bounds))
}

/// A stack with a thread lifetime. Existing caller-owned THREAD_CREATE is unchanged.
pub fn spawn_owned(
    process: Arc<Process>,
    cpu_index: u32,
    entry: u64,
    arg: u64,
    size: u64,
) -> Result<Arc<Thread>, Error> {
    if (cpu_index != ANY_CPU && cpu::get(cpu_index as usize).is_none()) || size < 4096 || size > 64 << 20 || size % 4096 != 0
    {
        return Err(Error::InvalidArgs);
    }
    // Language runtimes reserve large stacks for deeply nested documents. Keep
    // their backing demand-zero, charged on first touch, and owned by the same
    // thread-stack reaper as eagerly allocated smaller stacks.
    let memory = Arc::new(if size > 16 << 20 {
        crate::memory::Memory::anonymous_paged_in(size, process.account.clone())?
    } else { crate::memory::Memory::anonymous_in(
        size,
        false,
        false,
        process.account.clone(),
    )? });
    // 32-bit x86 passes arguments on the stack: the entry function finds its one where a caller would have put it.
    #[cfg(target_arch = "x86")]
    memory.write(size - arch::ENTRY_ARGUMENT, &arg.to_le_bytes())?;
    let base = process.aspace.map(
        memory.clone(),
        0,
        size,
        0,
        dross_abi::vm::READ | dross_abi::vm::WRITE,
    )?;
    let stack = UserStack {
        process: Arc::downgrade(&process),
        memory,
        base,
        len: size,
    };
    let regs = arch::user_registers(entry, arch::entry_stack(base + size), arg);
    spawn_with_stack(process, cpu_index, regs, 0, Some(stack), None, None, None)
}

/// Creates a user thread that starts with the registers `regs` (`interrupts::Frame` layout; segment selectors
/// and flags are set here) and TLS base `tls`.
pub fn spawn_with(
    process: Arc<Process>,
    cpu_index: u32,
    regs: arch::UserRegisters,
    tls: u64,
) -> Result<Arc<Thread>, Error> {
    spawn_with_stack(process, cpu_index, regs, tls, None, None, None, None)
}
pub fn spawn_with_actions(
    process: Arc<Process>,
    cpu_index: u32,
    regs: arch::UserRegisters,
    tls: u64,
    actions: Option<dross_abi::task::StartupActions>,
) -> Result<Arc<Thread>, Error> {
    spawn_with_stack(process, cpu_index, regs, tls, None, actions, None, None)
}
pub fn spawn_snapshot(
    process: Arc<Process>,
    cpu_index: u32,
    regs: arch::UserRegisters,
    tls: u64,
    actions: Option<dross_abi::task::StartupActions>,
    snapshot: &crate::control::Execution,
) -> Result<Arc<Thread>, Error> {
    spawn_with_stack(
        process,
        cpu_index,
        regs,
        tls,
        None,
        actions,
        Some(snapshot),
        None,
    )
}
fn spawn_with_stack(
    process: Arc<Process>,
    cpu_index: u32,
    mut regs: arch::UserRegisters,
    tls: u64,
    user_stack: Option<UserStack>,
    actions: Option<dross_abi::task::StartupActions>,
    snapshot: Option<&crate::control::Execution>,
    known_stack: Option<arch::StackBounds>,
) -> Result<Arc<Thread>, Error> {
    if cpu_index != ANY_CPU && cpu_index >= 64 { return Err(Error::InvalidArgs); }
    let movable = cpu_index == ANY_CPU;
    let mask = if movable { snapshot.map_or_else(online_mask, |s| s.affinity) & online_mask() } else { 1u64 << cpu_index };
    let cpu_index = if movable { affinity::pick(mask) } else { cpu_index };
    arch::validate_registers(&regs, tls)?;
    arch::sanitize_registers(&mut regs, tls);
    let _construction = process.construction()?;
    let actions = actions.unwrap_or_default();
    if actions.flags & !3 != 0 || actions.exit_word >= dross_abi::USER_TOP {
        return Err(Error::OutOfRange);
    }
    let parent = if actions.flags & 1 != 0 {
        Some(process.aspace.prepare_remote(actions.parent_tid, 4, true)?)
    } else {
        None
    };
    let child = if actions.flags & 2 != 0 {
        Some(process.aspace.prepare_remote(actions.child_tid, 4, true)?)
    } else {
        None
    };
    if cpu::get(cpu_index as usize).is_none() {
        return Err(Error::InvalidArgs);
    }
    let kernel_charge = process
        .account
        .reserve(((KSTACK_PAGES + 1) * 4096) as u64)?;
    spawn_step(0)?;
    let kstack = mem::try_alloc_stack(KSTACK_PAGES)?;
    let xsave = match spawn_step(1).and_then(|_| mem::try_alloc_zeroed(1, 4096)) {
        Ok(xsave) => xsave,
        Err(e) => {
            mem::free_stack(kstack, KSTACK_PAGES);
            return Err(e);
        }
    };
    // SAFETY: fresh zeroed pages owned by the unpublished thread.
    unsafe { arch::init_extended(xsave); }
    let top = kstack + (KSTACK_PAGES * 4096) as u64;
    let initial_sp = unsafe { arch::prepare_stack(top, regs) };
    if let Some(snapshot) = snapshot {
        unsafe { arch::install_initial_extended(top, snapshot.bytes()); }
    }
    let stack_bounds = known_stack.or_else(|| user_stack.as_ref().map(|stack| arch::StackBounds {
        limit: stack.base, top: stack.base + stack.len,
    }));
    let t = Arc::new(Thread {
        upcall: AtomicBool::new(false),
        tid: NEXT_TID.fetch_add(1, Ordering::Relaxed),
        signals: crate::events::Signals::new(0),
        exited: WaitCell::new(false),
        user_stack: Mutex::new(user_stack),
        stack_bounds,
        kernel_charge: Mutex::new(Some(kernel_charge)),
        syscall: AtomicU64::new(0),
        syscall_arg: AtomicU64::new(0),
        syscall_pc: AtomicU64::new(0),
        syscall_sp: AtomicU64::new(0),
        wait_at: core::sync::atomic::AtomicPtr::new(core::ptr::null_mut()),
        wait_since: AtomicU64::new(0),
        cpu_ticks: AtomicU64::new(0),
        util: AtomicU32::new(0),
        util_since: AtomicU64::new(0),
        util_base: AtomicU64::new(0),
        tls: AtomicU64::new(tls),
        #[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
        pending_tls: Mutex::new(None),
        #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
        tls_changed: AtomicBool::new(false),
        clear_tid: AtomicU64::new(actions.exit_word),
        process: Some(process.clone()),
        cpu: AtomicU32::new(cpu_index),
        movable,
        affinity: AtomicU64::new(mask),
        migrate_to: AtomicU32::new(ANY_CPU),
        on_cpu: AtomicBool::new(false),
        preempted: AtomicBool::new(false),
        kstack: AtomicU64::new(kstack),
        ksp: UnsafeCell::new(initial_sp),
        state: AtomicU8::new(State::Blocked as u8),
        killed: AtomicBool::new(false),
        xsave: AtomicU64::new(xsave),
    });
    if let Some(snapshot) = snapshot {
        install_fpu(&t, snapshot);
    }
    spawn_step(2)?;
    // Once published, kill() may wake it on another CPU before our wake below.
    // Its exit must already have a matching scheduler count to remove.
    let count = THREADS[cpu_index as usize].fetch_add(1, Ordering::Relaxed) as usize + 1;
    // Reserve scheduling/wait storage before publication. IRQ wakeups and timed
    // blocking then use at most one slot per live thread without allocation.
    let reserved = {
        let mut rq = cpu::get(cpu_index as usize).unwrap().sched.rq.lock();
        let count = count + affinity::INCOMING[cpu_index as usize].load(Ordering::Relaxed) as usize;
        let queue_extra = (count + 1).saturating_sub(rq.queue.len());
        let timer_extra = (count + 1).saturating_sub(rq.timers.len());
        rq.queue
            .try_reserve(queue_extra)
            .and_then(|_| rq.timers.try_reserve(timer_extra))
    };
    if reserved.is_err() || spawn_step(3).is_err() {
        THREADS[cpu_index as usize].fetch_sub(1, Ordering::Relaxed);
        return Err(Error::NoMemory);
    }
    if let Err(e) = process.add_thread_with(&t, || {
        let bytes = t.tid.to_le_bytes();
        if let Some(parent) = &parent {
            parent.write(&bytes);
        }
        if let Some(child) = &child {
            child.write(&bytes);
        }
        Ok(())
    }) {
        THREADS[cpu_index as usize].fetch_sub(1, Ordering::Relaxed);
        return Err(e);
    }
    wake(&t);
    Ok(t)
}

static NEXT_TID: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(100);

/// Records current user TLS alongside an architecture-specific context update.
pub fn set_tls(v: u64) {
    current().tls.store(v, Ordering::Relaxed);
    // SAFETY: the user TLS register (FS base on x86); user code reads TLS through it.
    arch::set_tls(v);
}

/// Request a TLS update even if the target is currently running in user mode.
pub fn set_thread_tls(thread: &Arc<Thread>, value: u64) {
    #[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
    {
        // Serialize the requested value with trap observations: user TP can
        // change without a syscall and must not overwrite a pending update.
        let mut pending = thread.pending_tls.lock();
        *pending = Some(value);
        thread.tls.store(value, Ordering::Release);
    }
    #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
    {
        thread.tls.store(value, Ordering::Release);
        if Arc::ptr_eq(thread, &current()) {
            arch::set_tls(value);
        } else {
            // A switch loads FS base, but the thread may keep its CPU through the kick.
            thread.tls_changed.store(true, Ordering::Release);
        }
    }
    kick(thread);
}

/// Loads a TLS base another thread set while this one held its CPU. Called on the way to user mode.
pub fn load_changed_tls() {
    #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
    {
        let me = current();
        if me.tls_changed.swap(false, Ordering::AcqRel) {
            arch::set_tls(me.tls.load(Ordering::Acquire));
        }
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
pub fn observe_user_tls(observed: u64) {
    #[cfg(all(feature="cold-progress-fixture",target_arch="aarch64"))]
    crate::board::pcie_dma::progress_fixture::tls_in();
    let thread = current();
    let pending = thread.pending_tls.lock();
    if pending.is_none() {
        thread.tls.store(observed, Ordering::Release);
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
pub fn return_user_tls(observed: u64) -> u64 {
    #[cfg(all(feature="cold-progress-fixture",target_arch="aarch64"))]
    crate::board::pcie_dma::progress_fixture::tls_out();
    let thread = current();
    let mut pending = thread.pending_tls.lock();
    let value = pending.take().unwrap_or(observed);
    thread.tls.store(value, Ordering::Release);
    value
}

/// User threads living on each CPU.
static THREADS: [core::sync::atomic::AtomicU32; cpu::MAX_CPUS] =
    [const { core::sync::atomic::AtomicU32::new(0) }; cpu::MAX_CPUS];

/// A spawn's CPU when its creator doesn't choose: `pick_cpu`'s, and the thread may move later (`steal`).
pub const ANY_CPU: u32 = u32::MAX;

/// The CPU for a thread whose creator doesn't choose: the one with the fewest threads, the highest-numbered on a
/// tie (CPU 0 takes the boot work and most interrupts).
pub fn pick_cpu() -> u32 {
    let n = crate::smp::online() as usize;
    (0..n)
        .rev()
        .min_by_key(|&c| THREADS[c].load(Ordering::Relaxed))
        .unwrap_or(0) as u32
}

/// Makes `t` runnable (or keeps it running if it hasn't left its CPU yet).
pub fn wake(t: &Arc<Thread>) {
    let (pc, mut rq) = lock_queue_of(t);
    match t.state() {
        State::Blocking => {
            t.set(State::Woken);
            rq.timers.retain(|(_, w)| !Arc::ptr_eq(w, t));
        }
        State::Blocked => {
            t.set(State::Runnable);
            rq.timers.retain(|(_, w)| !Arc::ptr_eq(w, t));
            rq.queue.push_front(t.clone());
            drop(rq);
            if pc.index == cpu::this().index {
                pc.sched.need_resched.store(true, Ordering::Release);
            } else {
                platform::ipi::reschedule(pc.index);
            }
        }
        _ => {}
    }
}

/// Interrupt a remote running thread so it observes termination or pending signals.
/// A thread on this CPU has already entered the kernel.
pub fn kick(t: &Arc<Thread>) {
    let at = t.cpu_index();
    if at != cpu::this().index && t.state() == State::Running {
        platform::ipi::reschedule(at);
    }
}

/// Registers the current thread as about to block, with a deadline (platform ticks, `u64::MAX` for none). Then either
/// `schedule()` (blocks unless woken meanwhile) or `cancel_block()`.
#[track_caller]
pub fn prepare_block(me: &Arc<Thread>, deadline_ticks: u64) {
    me.waiting_at(core::panic::Location::caller());
    prepare_block_inner(me, deadline_ticks, false);
}

/// Register a killable wait atomically with wake's run-queue transaction. A kill
/// before registration may have found a Running thread and had nothing to wake;
/// checking under this same lock prevents subsequently putting it to sleep.
#[track_caller]
pub fn prepare_block_unless_killed(me: &Arc<Thread>, deadline_ticks: u64) {
    me.waiting_at(core::panic::Location::caller());
    prepare_block_inner(me, deadline_ticks, true);
}

/// Set by an NMI from outside (QEMU's monitor `nmi`, a watchdog): an idle CPU logs every blocked thread
/// (`dump_blocked`). An NMI may land anywhere, even before GS is the kernel's, so it touches only this.
pub static DUMP_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Logs every thread of every process that is not running: its state, the system call it is in and where it waits
/// in the kernel, and for how long; then how many run. For a machine that has stopped making progress
/// (`SYSTEM_THREADS`, `initctl threads`, or an NMI). Locks it can't take at once are skipped and said so. It does
/// allocate (the lists it copies, a line): if the stuck CPU holds the heap's lock, the dump waits on it, which costs only
/// a machine already stuck its dump.
pub fn dump_blocked() {
    // One at a time: several CPUs may see the request.
    static DUMPING: AtomicBool = AtomicBool::new(false);
    if DUMPING.swap(true, Ordering::AcqRel) {
        return;
    }
    dump_blocked_inner();
    DUMPING.store(false, Ordering::Release);
}

fn dump_blocked_inner() {
    let now = time::now_ns();
    let Some(processes) = crate::process::snapshot() else {
        crate::report!("threads: the process list is locked; nothing to show");
        return;
    };
    let (mut running, mut shown) = (0u32, 0u32);
    for p in &processes {
        let Some(threads) = p.threads_snapshot() else {
            crate::report!("threads: pid {} {}: its thread list is locked", p.pid(), p.name);
            continue;
        };
        for t in threads {
            let state = t.state();
            if matches!(state, State::Running | State::Runnable | State::Woken) {
                running += 1;
                // Which CPU's queue holds it and whether it is on that CPU: a thread runnable for long and never run
                // is a scheduling fault.
                crate::report!("threads: pid {} {} tid {} {:?} on cpu{} (on the cpu: {}, preempted: {})", p.pid(), p.name, t.tid,
                    state, t.cpu_index(), t.on_cpu.load(Ordering::Relaxed), t.preempted.load(Ordering::Relaxed));
                continue;
            }
            if state == State::Dead {
                continue;
            }
            shown += 1;
            let at = t.wait_at.load(Ordering::Acquire);
            // SAFETY: only `Location::caller()` values, which are 'static, are stored.
            let at = (!at.is_null()).then(|| unsafe { &*at });
            // A native call shows its number without the NATIVE bit, marked `n`.
            let raw = t.syscall.load(Ordering::Acquire);
            let call = if raw != 0 && (raw - 1) & dross_abi::NATIVE != 0 { raw & !dross_abi::NATIVE } else { raw };
            let native = if raw != call { "n" } else { "" };
            let since = now.saturating_sub(t.wait_since.load(Ordering::Acquire)) / 1_000_000;
            match (call, at) {
                (0, Some(at)) => crate::report!("threads: pid {} {} tid {} {:?} in the kernel at {}:{} for {} ms",
                    p.pid(), p.name, t.tid, state, at.file(), at.line(), since),
                (n, Some(at)) => crate::report!("threads: pid {} {} tid {} {:?} in system call {native}{} ({:#x}) at {}:{} for {} ms",
                    p.pid(), p.name, t.tid, state, n - 1, t.syscall_arg.load(Ordering::Relaxed), at.file(), at.line(), since),
                (n, None) => crate::report!("threads: pid {} {} tid {} {:?} in system call {native}{} ({:#x})",
                    p.pid(), p.name, t.tid, state, n.wrapping_sub(1), t.syscall_arg.load(Ordering::Relaxed)),
            }
            // Where the program was: its pc, then the words on its stack that point into code it has mapped, the return
            // addresses among them (symbolize against the program's ELF).
            if call != 0 {
                let (pc, sp) = (t.syscall_pc.load(Ordering::Relaxed), t.syscall_sp.load(Ordering::Relaxed));
                let mut line = alloc::string::String::new();
                let mut found = 0;
                if let Some(words) = p.aspace.peek_code_words(sp, 512, 16) {
                    for w in words {
                        let _ = core::fmt::write(&mut line, format_args!(" {w:#x}"));
                        found += 1;
                    }
                }
                crate::report!("threads:   tid {} pc {pc:#x} sp {sp:#x}; code on its stack ({found}):{line}", t.tid);
            }
        }
    }
    crate::report!("threads: {shown} waiting, {running} running or runnable, in {} processes", processes.len());
}

impl Thread {
    fn waiting_at(&self, at: &'static core::panic::Location<'static>) {
        self.wait_at.store(at as *const _ as *mut _, Ordering::Release);
        self.wait_since.store(time::now_ns(), Ordering::Release);
    }
}

fn prepare_block_inner(me: &Arc<Thread>, deadline_ticks: u64, killable: bool) {
    let mut rq = cpu::this().sched.rq.lock();
    if killable && me.killed() { return; }
    me.set(State::Blocking);
    if deadline_ticks != u64::MAX {
        rq.timers.push((deadline_ticks, me.clone()));
    }
}

/// Takes back a `prepare_block` that turned out not to be needed.
pub fn cancel_block(me: &Arc<Thread>) {
    let mut rq = cpu::this().sched.rq.lock();
    if matches!(me.state(), State::Blocking | State::Woken) {
        me.set(State::Running);
    }
    rq.timers.retain(|(_, w)| !Arc::ptr_eq(w, me));
}

/// Leaves the CPU for good.
pub fn exit_current() -> ! {
    let me = current();
    if let Some(p) = &me.process {
        let word = me.clear_tid.swap(0, Ordering::AcqRel);
        if word != 0 {
            let _ = p.aspace.copy_remote(word, &mut 0u32.to_le_bytes(), true);
            let _ = crate::park::wake(p, word, u64::MAX);
        }
        p.thread_exited(&me);
        THREADS[me.cpu_index() as usize].fetch_sub(1, Ordering::Relaxed);
    }
    me.set(State::Dead);
    drop(me);
    schedule();
    unreachable!("a dead thread was scheduled");
}

/// Called at the end of every interrupt and system call: reschedules while asked to. The work after a switch can wake
/// a thread here, which only sets the flag again; leaving with it set would let the current thread run on in user mode,
/// with no slice timer armed if the queue was empty when it was picked. Says whether it switched.
pub fn preempt_point() -> bool {
    crate::watch::beat();
    #[cfg(target_arch="aarch64")]
    crate::irq::drain_deferred_fiq();
    let mut switched = false;
    loop {
        // A switch may resume this stack on another CPU.
        let pc = cpu::this();
        if !pc.sched.need_resched.swap(false, Ordering::AcqRel) { break; }
        let asked = pc.sched.resched_at.swap(0, Ordering::Relaxed);
        if asked != 0 && time::ms_since(asked) > 5.0 {
            let me = current();
            let name = me.process.as_ref().map_or("idle", |p| p.name.as_str());
            crate::println!(
                "sched: cpu{} rescheduled {:.1} ms after its timer ({}, last system call {})",
                pc.index,
                time::ms_since(asked),
                name,
                pc.sched.last_syscall.load(Ordering::Relaxed)
            );
        }
        schedule();
        switched = true;
    }
    switched
}

pub fn request_resched() {
    cpu::this()
        .sched
        .need_resched
        .store(true, Ordering::Release);
}

/// The timer fired: wake expired sleepers; the time slice may be over.
pub fn timer_interrupt() {
    platform::cpu_tick();
    crate::watch::check();
    let pc = cpu::this();
    let now = platform::ticks();
    // Bound each interrupt and allocate no temporary expiry list. Remaining due
    // work keeps the timer deadline armed for the next interrupt.
    for _ in 0..32 {
        let due = {
            let mut rq = pc.sched.rq.lock();
            let Some(entry) = rq
                .object_timers
                .iter_mut()
                .flatten()
                .find(|e| e.deadline != u64::MAX && e.deadline <= now)
            else {
                break;
            };
            let deadline = core::mem::replace(&mut entry.deadline, u64::MAX);
            entry
                .owner
                .upgrade()
                .map(|timer| (timer, entry.generation, deadline))
        };
        if let Some((timer, generation, deadline)) = due {
            timer.expire(generation, deadline, now);
        }
    }
    for _ in 0..64 {
        let due = {
            let mut rq = pc.sched.rq.lock();
            let Some(index) = rq.timers.iter().position(|(deadline, _)| *deadline <= now) else {
                break;
            };
            rq.timers.swap_remove(index).1
        };
        wake(&due);
    }
    let _ = pc
        .sched
        .resched_at
        .compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed);
    pc.sched.need_resched.store(true, Ordering::Release);
}

/// Picks the next thread on this CPU and switches to it.
/// How long threads have run on a CPU (platform ticks).
pub fn busy_ticks(index: usize) -> u64 {
    cpu::get(index).map_or(0, |pc| pc.sched.busy.load(Ordering::Relaxed))
}

/// Telemetry includes the open slice, even on a CPU with no competitor and hence no slice timer.
pub fn sample_busy_ticks(index: usize) -> u64 {
    let Some(pc) = cpu::get(index) else { return 0 };
    let rq = pc.sched.rq.lock();
    if let Some(current) = &rq.current {
        pc.sched.account_run(current, platform::ticks());
    }
    pc.sched.busy.load(Ordering::Relaxed)
}

pub fn schedule() {
    let pc: &'static PerCpu = cpu::this();
    pc.sched.resched_at.store(0, Ordering::Relaxed);
    let mut rq = pc.sched.rq.lock();
    let cur = rq.current.clone().expect("no current thread");
    let is_idle = cur.process.is_none();
    let now = platform::ticks();
    pc.sched.account_run(&cur, now);
    match cur.state() {
        State::Running if !is_idle => {
            cur.set(State::Runnable);
            // Its slice ran out with work left: another CPU can take it.
            if now >= rq.slice_end && cur.movable {
                cur.preempted.store(true, Ordering::Relaxed);
                STEALABLE.fetch_add(1, Ordering::AcqRel);
            }
            rq.queue.push_back(cur.clone());
        }
        State::Running => {}
        State::Blocking => cur.set(State::Blocked),
        State::Woken if cur.migrate_to.load(Ordering::Acquire) != ANY_CPU => {
            cur.set(State::Runnable);
            rq.queue.push_back(cur.clone());
        }
        State::Woken => {
            cur.set(State::Running);
            rq.working = !is_idle;
            arm_timer(&mut rq);
            return;
        }
        State::Dead => {}
        s => panic!("current thread in state {s:?}"),
    }
    // Whoever asked for this is at the front of the queue.
    pc.sched.need_resched.store(false, Ordering::Release);
    let at = rq.queue.iter().position(|t| t.migrate_to.load(Ordering::Acquire) == ANY_CPU);
    let next = at.and_then(|at| rq.queue.remove(at)).unwrap_or_else(|| rq.idle.clone().unwrap());
    next.set(State::Running);
    if next.preempted.swap(false, Ordering::Relaxed) {
        STEALABLE.fetch_sub(1, Ordering::AcqRel);
    }
    next.on_cpu.store(true, Ordering::Relaxed);
    rq.working = !rq.idle.as_ref().is_some_and(|idle| Arc::ptr_eq(&next, idle));
    if Arc::ptr_eq(&next, &cur) {
        arm_timer(&mut rq);
        return;
    }
    // Two threads handing the CPU to each other, like a caller and its server, stay at the front of the queue. The
    // slice runs on through their switches, so that it ends for whoever else waits here.
    if rq.queue.is_empty() || now >= rq.slice_end {
        rq.slice_end = now + time::ns_to_ticks(SLICE_NS);
    }
    arm_timer(&mut rq);
    if cur.state() == State::Dead {
        rq.reap = Some(cur.clone());
    } else if !is_idle {
        rq.prev = Some(cur.clone());
    }
    rq.current = Some(next.clone());

    // Address space, kernel stack, ports, extended state.
    let root = match &next.process {
        Some(p) => p.aspace.root(),
        None => crate::paging::idle_user_root(),
    };
    if root != rq.page_root {
        rq.page_root = root;
        if let Some(p) = &next.process {
            p.aspace.loaded_on(pc.index);
        }
        // SAFETY: a root with the kernel half shared.
        unsafe { arch::load_page_root(root) };
        // load_page_root also invalidates this CPU's translations of the old space.
        if let Some(p) = &cur.process {
            p.aspace.unloaded_on(pc.index);
        }
    }
    if let Some(p) = &next.process {
        // SAFETY: the user TLS register (FS base on x86), the next thread's TLS pointer.
        arch::set_tls(next.tls.load(Ordering::Relaxed));
        let me = cpu::this();
        me.set_kernel_stack(next.kstack_top());
        let ports = p.ioports.lock();
        me.load_iomap(Arc::as_ptr(p) as u64, ports.as_deref());
    }
    // SAFETY: each area is an aligned page owned by its thread.
    unsafe { arch::switch_extended(if cur.state() == State::Dead { 0 } else { cur.xsave.load(Ordering::Relaxed) }, next.xsave.load(Ordering::Relaxed)); }
    let save = cur.ksp.get();
    // SAFETY: next's ksp was saved when it left its CPU (this one) or prepared by spawn_user.
    let next_sp = unsafe { *next.ksp.get() };
    let next_stack = match next.kstack.load(Ordering::Relaxed) {
        0 => crate::arch::StackBounds::default(),
        limit => crate::arch::StackBounds { limit, top: next.kstack_top() },
    };
    drop(next);
    drop(cur);
    MutexGuard::leak(rq);
    // SAFETY: the guard was leaked above; release the lock before leaving this stack. Interrupts are off, so
    // nothing on this CPU can take it in between; other CPUs only queue threads here.
    unsafe { pc.sched.rq.force_unlock() };
    let (slot, stack) = cpu::this().next_stack(next_stack);
    // SAFETY: switches stacks; `save` stays valid (the thread is referenced from the run queue or reap slot).
    unsafe { arch::switch_stack(save, next_sp, slot, stack.limit, stack.top) };
    after_switch();
}

/// Runs on the new thread right after a switch: frees a thread that exited.
fn after_switch() {
    let (r, prev) = {
        let mut rq = cpu::this().sched.rq.lock();
        (rq.reap.take(), rq.prev.take())
    };
    if let Some(prev) = prev {
        prev.on_cpu.store(false, Ordering::Release);
        placement::after_run(&prev);
        affinity::finish(&prev);
        // Left waiting for this CPU: a halted one can take it.
        if prev.preempted.load(Ordering::Relaxed) && prev.state() == State::Runnable {
            call_idle_cpu();
        }
    }
    if let Some(t) = &r {
        t.on_cpu.store(false, Ordering::Release);
        affinity::finish(t);
        t.release_execution_resources();
        t.exited.update(|exited| {
            *exited = true;
            t.signals
                .set(dross_abi::event::EXITED, dross_abi::event::EXITED);
        });
        if let Some(p) = &t.process {
            p.thread_stopped();
        }
    }
    drop(r);
    crate::memory::retirement_safe_point();
    crate::ipc::reap_deferred();
    crate::mem::reap_stack_tables();
    crate::heap::reap_deferred();
}

/// A new thread's first code: finish the switch, then return to user mode as a system call does.
#[unsafe(no_mangle)]
extern "C" fn thread_entry() {
    after_switch();
    crate::syscall::complete();
}

/// Programs this CPU's timer for the earliest of: the slice end (only when others wait), sleep deadlines.
fn arm_timer(rq: &mut RunQueue) {
    let mut at = rq
        .timers
        .iter()
        .map(|(d, _)| *d)
        .chain(rq.object_timers.iter().flatten().map(|e| e.deadline))
        .min()
        .unwrap_or(u64::MAX);
    if !rq.queue.is_empty() {
        at = at.min(rq.slice_end);
    }
    if rq.working && let Some(due) = platform::cpu_tick_due() {
        at = at.min(due);
    }
    if at != u64::MAX {
        platform::timer::arm_by(at);
    }
}

/// Timer slots are reserved once. Arm/reset/expiry never allocate entries.
pub fn register_timer(timer: &Arc<crate::timer::Timer>) -> Result<usize, Error> {
    let mut rq = cpu::this().sched.rq.lock();
    let slot = rq
        .object_timers
        .iter_mut()
        .position(|entry| entry.as_ref().is_none_or(|e| e.owner.strong_count() == 0))
        .ok_or(Error::NoResources)?;
    rq.object_timers[slot] = Some(ObjectTimer {
        owner: Arc::downgrade(timer),
        deadline: u64::MAX,
        generation: 0,
    });
    Ok(slot)
}
pub fn set_timer(timer: &crate::timer::Timer, generation: u64, deadline: u64) {
    let pc = cpu::get(timer.cpu as usize).unwrap();
    {
        let mut rq = pc.sched.rq.lock();
        let slot = timer.slot.load(Ordering::Relaxed);
        let entry = rq.object_timers[slot].as_mut().unwrap();
        assert_eq!(entry.owner.as_ptr(), timer as *const _);
        entry.generation = generation;
        entry.deadline = deadline;
        if pc.index == cpu::index() {
            arm_timer(&mut rq);
        }
    }
    if pc.index != cpu::index() {
        platform::ipi::reschedule(pc.index);
    }
}
pub fn unregister_timer(timer: &crate::timer::Timer) {
    let slot = timer.slot.load(Ordering::Relaxed);
    if slot == usize::MAX {
        return;
    }
    let pc = cpu::get(timer.cpu as usize).unwrap();
    {
        let mut rq = pc.sched.rq.lock();
        if rq.object_timers[slot]
            .as_ref()
            .is_some_and(|e| core::ptr::eq(e.owner.as_ptr(), timer))
        {
            rq.object_timers[slot] = None;
        }
        if pc.index == cpu::index() {
            arm_timer(&mut rq);
        }
    }
    if pc.index != cpu::index() {
        platform::ipi::reschedule(pc.index);
    }
}

/// Lets this CPU take pending interrupts (timers, wakeups, TLB shootdowns) and run other threads in the middle of
/// long kernel work, which otherwise runs with interrupts off. The caller holds no spin lock: another thread on this
/// CPU may want it, and a CPU spinning with interrupts off would never come back here to release it.
pub fn preemption_window() {
    // SAFETY: an interrupt taken here is handled as in the idle loop, on this thread's kernel stack. STI takes effect
    // after the next instruction.
    arch::preemption_window();
}

/// The idle loop of a CPU: halt until an interrupt leaves something to run.
pub fn idle() -> ! {
    loop {
        crate::watch::beat();
        #[cfg(feature = "audit-test")]
        crate::watch::lockup_test_point();
        if DUMP_REQUESTED.swap(false, Ordering::AcqRel) {
            dump_blocked();
        }
        crate::pm::idle_safe_point();
        // The checks below can repeat the loop for as long as another CPU reclaims memory, which can wait for a busy
        // CPU. This CPU's sleepers and shootdowns must not wait with it.
        preemption_window();
        schedule();
        // Post-switch reclamation can publish process exit and wake a waiter on
        // this CPU after schedule selected idle. Run it before halting.
        crate::ipc::collect_idle();
        crate::memory::retirement_idle_point();
        crate::mem::reap_stack_tables();
        crate::heap::reap_deferred();
        // Programs' log lines, a slice at a time so that a woken thread runs between them.
        crate::log_ring::flush_due_partials();
        crate::log_ring::drain(1);
        let splash = crate::fbcon::splash_idle();
        let collection = crate::ipc::collection_due();
        let partial = crate::log_ring::partial_due();
        if collection.is_some_and(|due| crate::time::now_ns() >= due)
            || partial.is_some_and(|due| crate::time::now_ns() >= due)
            || crate::log_ring::pending()
            || crate::memory::retirement_pending()
            || crate::heap::has_retired()
            || crate::mem::stack_reclaim_pending()
            || !cpu::this().sched.rq.lock().queue.is_empty()
        {
            continue;
        }
        // Halted from here: a CPU that leaves a thread waiting calls one of these (`call_idle_cpu`). Then one last
        // look, for a thread left waiting before this one said so.
        let bit = 1u64 << cpu::this().index;
        HALTED.fetch_or(bit, Ordering::AcqRel);
        if steal() {
            HALTED.fetch_and(!bit, Ordering::AcqRel);
            continue;
        }
        // Wake when the collection may run, and when a program's unfinished log line is due.
        for due in [collection, partial, splash].into_iter().flatten() {
            crate::platform::timer::arm_by(crate::time::ticks_at_ns(due));
        }
        // While another CPU runs, one halted CPU wakes for the lockup check.
        if let Some(due) = crate::watch::idle_due(HALTED.load(Ordering::Acquire), cpu::this().index) {
            crate::platform::timer::arm_by(due);
        }
        // A cluster performance state may drop after its CPUs stay halted for a while: wake to do it.
        if let Some(due) = crate::platform::cpu_idle_enter() {
            crate::platform::timer::arm_by(due);
        }
        arch::idle_wait();
        crate::platform::cpu_idle_exit();
        HALTED.fetch_and(!bit, Ordering::AcqRel);
    }
}

/// CPUs halted in `idle`.
static HALTED: AtomicU64 = AtomicU64::new(0);

/// CPU `index` is halted in `idle` (`watch::check` leaves it be).
pub fn halted(index: usize) -> bool {
    HALTED.load(Ordering::Relaxed) & (1 << index) != 0
}

/// User threads on all CPUs.
pub fn thread_count() -> u32 {
    THREADS.iter().map(|n| n.load(Ordering::Relaxed)).sum()
}

/// For a lockup report (`watch::check`): what CPU `index` runs, from what it published, taking no lock that it may
/// hold. The thread's system call and wait site are its last ones; while it runs they may be stale.
pub fn describe_cpu(index: usize, emit: &mut dyn FnMut(core::fmt::Arguments)) {
    let Some(pc) = cpu::get(index) else { return };
    let last = pc.sched.last_syscall.load(Ordering::Relaxed);
    let asked = pc.sched.resched_at.load(Ordering::Relaxed);
    let native = if last & dross_abi::NATIVE != 0 { "n" } else { "" };
    let last_short = last & !dross_abi::NATIVE;
    let asked = if asked == 0 { alloc::string::String::from("none") } else { alloc::format!("{:.0} ms ago", time::ms_since(asked)) };
    let Some(rq) = pc.sched.rq.try_lock() else {
        emit(format_args!("holds its run queue (last system call {native}{last_short}, reschedule asked {asked})"));
        return;
    };
    let Some(t) = rq.current.clone() else {
        drop(rq);
        emit(format_args!("runs no thread"));
        return;
    };
    drop(rq);
    let Some(process) = t.process.as_ref() else {
        emit(format_args!("runs its idle thread (in the kernel's idle loop); last system call on the cpu {native}{last_short}; \
            reschedule asked {asked}"));
        return;
    };
    let (pid, name) = (process.pid(), process.name.as_str());
    let raw = t.syscall.load(Ordering::Acquire);
    let call = if raw != 0 && (raw - 1) & dross_abi::NATIVE != 0 { raw & !dross_abi::NATIVE } else { raw };
    let at = t.wait_at.load(Ordering::Acquire);
    // SAFETY: only `Location::caller()` values, which are 'static, are stored.
    let at = (!at.is_null()).then(|| unsafe { &*at });
    let (file, line) = at.map_or(("none", 0), |at| (at.file(), at.line()));
    if call == 0 {
        emit(format_args!("runs pid {pid} {name} tid {} {:?}, in no system call; last waited at {file}:{line}; \
            last system call on the cpu {native}{last_short}; reschedule asked {asked}", t.tid, t.state()));
        return;
    }
    emit(format_args!("runs pid {pid} {name} tid {} {:?}, in system call {} ({:#x}); last waited at {file}:{line}; \
        reschedule asked {asked}", t.tid, t.state(), call - 1, t.syscall_arg.load(Ordering::Relaxed)));
    if let Some(p) = &t.process {
        let (upc, sp) = (t.syscall_pc.load(Ordering::Relaxed), t.syscall_sp.load(Ordering::Relaxed));
        let mut words = alloc::string::String::new();
        for w in p.aspace.peek_code_words(sp, 512, 16).iter().flatten() {
            let _ = core::fmt::write(&mut words, format_args!(" {w:#x}"));
        }
        emit(format_args!("  tid {} called from pc {upc:#x} sp {sp:#x}; code on its stack:{words}", t.tid));
    }
}
/// Threads queued with their slice run out (`Thread::preempted`), that an idle CPU may take: while there are none, as
/// when threads only hand the CPU to each other, an idle CPU looks no further than this.
static STEALABLE: AtomicU32 = AtomicU32::new(0);

/// Wakes one halted CPU, to take a thread left waiting here (`steal`).
fn call_idle_cpu() {
    let me = 1u64 << cpu::this().index;
    let halted = HALTED.load(Ordering::Acquire) & !me;
    if halted == 0 {
        return;
    }
    let chosen = halted.trailing_zeros();
    // Claimed, so that one waiting thread wakes one CPU.
    if HALTED.fetch_and(!(1 << chosen), Ordering::AcqRel) & (1 << chosen) != 0 {
        platform::ipi::reschedule(chosen);
    }
}

/// On an idle CPU: takes a thread that the kernel placed and that waits preempted on another CPU, off it, into this
/// CPU's queue. Its CPU changes under the run queue lock it leaves, so `wake` finds it either way. True if it took one.
fn steal() -> bool {
    if STEALABLE.load(Ordering::Acquire) == 0 {
        return false;
    }
    let me = cpu::this();
    let n = crate::smp::online() as usize;
    let here = me.index as usize;
    // Room for one more first: waking and blocking never allocate (`spawn_with_stack`).
    {
        let mut rq = me.sched.rq.lock();
        if !rq.queue.is_empty() {
            return true;
        }
        let want = THREADS[here].load(Ordering::Relaxed) as usize + affinity::INCOMING[here].load(Ordering::Relaxed) as usize + 2;
        let (queued, timers) = (rq.queue.len(), rq.timers.len());
        if rq.queue.try_reserve(want.saturating_sub(queued)).is_err()
            || rq.timers.try_reserve(want.saturating_sub(timers)).is_err()
        {
            return false;
        }
    }
    for step in 1..n {
        let from = (here + step) % n;
        let Some(pc) = cpu::get(from) else { continue };
        let Some(mut rq) = pc.sched.rq.try_lock() else { continue };
        let Some(at) = rq.queue.iter().rposition(|t| t.preempted.load(Ordering::Relaxed) && !t.on_cpu.load(Ordering::Acquire)
            && t.migrate_to.load(Ordering::Acquire) == ANY_CPU && thread_affinity(t) & (1u64 << here) != 0)
        else {
            continue;
        };
        let t = rq.queue.remove(at).unwrap();
        // Here it is only waiting: it was preempted to wait for a CPU, and it has one.
        t.preempted.store(false, Ordering::Relaxed);
        STEALABLE.fetch_sub(1, Ordering::AcqRel);
        t.cpu.store(me.index, Ordering::Release);
        THREADS[from].fetch_sub(1, Ordering::Relaxed);
        THREADS[here].fetch_add(1, Ordering::Relaxed);
        drop(rq);
        let mut mine = me.sched.rq.lock();
        mine.queue.push_back(t);
        let taken = STOLEN.fetch_add(1, Ordering::Relaxed) + 1;
        drop(mine);
        if taken.is_power_of_two() && taken >= 64 {
            crate::println!("sched: idle CPUs have taken {taken} waiting threads");
        }
        return true;
    }
    false
}

/// Threads taken by idle CPUs since boot.
pub static STOLEN: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitError {
    TimedOut,
    Killed,
}

/// Something a state change tells: a thread waiting, or an event queue's registration. Told once, then forgotten, and
/// told with the lock of what changed held.
pub trait Waiter: Send + Sync {
    fn notify(self: Arc<Self>);
    /// The CPU this waiter would run on, if it is a thread.
    fn cpu(&self) -> Option<u32> {
        None
    }
    /// Keeps it told of changes even when it finds its answer ready: an edge-triggered registration.
    fn always(&self) -> bool {
        false
    }
}
impl Waiter for Thread {
    fn notify(self: Arc<Self>) {
        wake(&self);
    }
    fn cpu(&self) -> Option<u32> {
        Some(self.cpu_index())
    }
}

/// Object state and the threads waiting on it, under one lock: a waiter checks the state and registers
/// atomically, and every change through `update` wakes the waiters, so no wakeup is lost.
pub struct WaitCell<T> {
    inner: Mutex<(T, Vec<Arc<dyn Waiter>>)>,
}

#[cfg(feature = "audit-test")]
static WAITER_RESERVATIONS_BEFORE_FAILURE: core::sync::atomic::AtomicIsize =
    core::sync::atomic::AtomicIsize::new(-1);
#[cfg(feature = "audit-test")]
pub(crate) fn audit_fail_waiter_reservation(after: isize) {
    WAITER_RESERVATIONS_BEFORE_FAILURE.store(after, Ordering::Relaxed);
}

impl<T> WaitCell<T> {
    /// Owned IPC objects reserve their first waiter storage at creation. Whether
    /// the first reply arrives before or after a read must not change their
    /// retained kernel footprint.
    pub fn try_new(v: T) -> Result<Self, Error> {
        #[cfg(feature = "audit-test")]
        if WAITER_RESERVATIONS_BEFORE_FAILURE.load(Ordering::Relaxed) >= 0
            && WAITER_RESERVATIONS_BEFORE_FAILURE.fetch_sub(1, Ordering::Relaxed) == 0
        {
            return Err(Error::NoMemory);
        }
        let mut waiters = Vec::new();
        waiters.try_reserve_exact(4).map_err(|_| Error::NoMemory)?;
        Ok(Self { inner: Mutex::new((v, waiters)) })
    }

    pub const fn new(v: T) -> Self {
        WaitCell {
            inner: Mutex::new((v, Vec::new())),
        }
    }

    /// Reads or changes the state without waking anyone.
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        f(&mut self.inner.lock().0)
    }

    /// Changes the state and wakes every waiter (they re-check).
    pub fn update<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut g = self.inner.lock();
        let r = f(&mut g.0);
        for t in g.1.drain(..) {
            t.notify();
        }
        r
    }

    /// Wake every waiter and release the registration buffer. Global completion
    /// cells have no owner whose destruction would otherwise free this storage.
    /// Keep the cell locked through notification, as in `update`, so concurrent
    /// registrations belong to the next wake and cannot be discarded.
    pub fn wake_all_and_reclaim(&self) {
        let mut g = self.inner.lock();
        for t in core::mem::take(&mut g.1) {
            t.notify();
        }
    }

    /// Changes the state and wakes one waiter, for state any one of them can consume. One on this CPU runs as soon as
    /// the caller blocks, with no interrupt to wake that CPU; otherwise the one that waited last has the warmest cache.
    pub fn update_one<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut g = self.inner.lock();
        let r = f(&mut g.0);
        let here = cpu::this().index;
        let chosen = g
            .1
            .iter()
            .rposition(|t| t.cpu() == Some(here))
            .or(g.1.len().checked_sub(1));
        if let Some(chosen) = chosen {
            g.1.swap_remove(chosen).notify();
        }
        r
    }

    /// For waiting on several cells (poll): checks the state with `ready`; if it reports nothing (0), registers
    /// `me` to be woken by the next `update`. The caller has called `prepare_block` already.
    pub fn poll(&self, me: &Arc<dyn Waiter>, ready: impl FnOnce(&mut T) -> u16) -> u16 {
        let mut g = self.inner.lock();
        let r = ready(&mut g.0);
        if r == 0 || me.always() {
            g.1.push(me.clone());
        }
        r
    }

    pub fn unregister(&self, me: &Arc<dyn Waiter>) {
        self.inner
            .lock()
            .1
            .retain(|t| !core::ptr::addr_eq(Arc::as_ptr(t), Arc::as_ptr(me)));
    }

    /// Blocks until `f` returns `Some`, the deadline (platform ticks) passes or the thread is killed.
    #[track_caller]
    pub fn wait<R>(
        &self,
        deadline_ticks: u64,
        f: impl FnMut(&mut T) -> Option<R>,
    ) -> Result<R, WaitError> {
        self.wait_inner(deadline_ticks, f, true, None)
    }

    /// Kernel transactions defer ordinary signals until their reply is consumed.
    /// Process death and the deadline still interrupt the wait.
    #[track_caller]
    pub fn wait_uninterruptible<R>(
        &self,
        deadline_ticks: u64,
        f: impl FnMut(&mut T) -> Option<R>,
    ) -> Result<R, WaitError> {
        self.wait_inner(deadline_ticks, f, false, None)
    }

    /// Serialize a state transaction with an external ownership graph, but
    /// release that lock before sleeping. State check and waiter registration
    /// remain atomic with writers.
    #[track_caller]
    pub fn wait_serialized<R>(
        &self,
        deadline_ticks: u64,
        interruptible: bool,
        serial: &Mutex<()>,
        f: impl FnMut(&mut T) -> Option<R>,
    ) -> Result<R, WaitError> {
        self.wait_inner(deadline_ticks, f, interruptible, Some(serial))
    }

    #[track_caller]
    fn wait_inner<R>(
        &self,
        deadline_ticks: u64,
        f: impl FnMut(&mut T) -> Option<R>,
        interruptible: bool,
        serial: Option<&Mutex<()>>,
    ) -> Result<R, WaitError> {
        self.wait_inner_killable(deadline_ticks, f, interruptible, serial, true)
    }

    #[track_caller]
    fn wait_inner_killable<R>(
        &self,
        deadline_ticks: u64,
        mut f: impl FnMut(&mut T) -> Option<R>,
        _interruptible: bool,
        serial: Option<&Mutex<()>>,
        killable: bool,
    ) -> Result<R, WaitError> {
        let me = current();
        loop {
            let serial = serial.map(Mutex::lock);
            let mut g = self.inner.lock();
            if let Some(r) = f(&mut g.0) {
                return Ok(r);
            }
            if killable && me.killed() {
                return Err(WaitError::Killed);
            }
            if platform::ticks() >= deadline_ticks {
                return Err(WaitError::TimedOut);
            }
            g.1.push(me.clone());
            if killable {
                prepare_block_unless_killed(&me, deadline_ticks);
            } else {
                prepare_block(&me, deadline_ticks);
            }
            drop(g);
            drop(serial);
            schedule();
            self.inner
                .lock()
                .1
                .retain(|t| !core::ptr::addr_eq(Arc::as_ptr(t), Arc::as_ptr(&me)));
        }
    }
}

/// Sleeps `ns` nanoseconds (or until killed).
pub fn sleep_ns(ns: u64) -> Result<(), WaitError> {
    static NOTHING: WaitCell<()> = WaitCell::new(());
    let deadline = time::ticks_at_ns(time::now_ns().saturating_add(ns));
    match NOTHING.wait(deadline, |_| None::<()>) {
        Err(WaitError::TimedOut) => Ok(()),
        Err(e) => Err(e),
        Ok(()) => Ok(()),
    }
}

/// A deadline in platform ticks from a deadline in ns of `time::now_ns` (`u64::MAX` stays forever).
pub fn deadline_from_ns(ns: u64) -> u64 {
    if ns == u64::MAX {
        u64::MAX
    } else {
        time::ticks_at_ns(ns)
    }
}

/// Install immutable saved FPU state before publishing a new child.
pub fn install_fpu(child: &Thread, image: &crate::control::Execution) {
    // SAFETY: the child has not been published and its XSAVE page is private.
    unsafe {
        core::ptr::copy_nonoverlapping(
            image.bytes().as_ptr(),
            child.xsave.load(Ordering::Relaxed) as *mut u8,
            4096,
        );
    }
}
