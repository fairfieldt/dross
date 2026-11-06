//! Processes: an address space, a handle table, threads. `spawn` loads a static ELF executable from a memory
//! object and starts its first thread with one handle (a bootstrap channel) in rdi.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use dross_abi::{vm, Error, USER_TOP};
use spin::Mutex;

use crate::memory::Memory;
use crate::object::{Entry, HandleTable};
use crate::paging::AddressSpace;
use crate::sched::{self, Thread, WaitCell};

const STACK_SIZE: u64 = 1 << 20;
const STACK_TOP: u64 = dross_abi::layout::STACK_TOP;

pub struct Process {
    pub name: String,
    pub aspace: AddressSpace,
    pub handles: Mutex<HandleTable>,
    threads: Mutex<Vec<Weak<Thread>>>,
    /// Read and changed only while `threads` is locked, alongside publication.
    dying: AtomicBool,
    live: AtomicU32,
    /// Threads which have not yet switched away from their execution resources.
    stopping: AtomicU32,
    pub account: Arc<crate::account::Account>,
    /// The exit code, once every thread has gone.
    pub exit: WaitCell<Option<i64>>,
    pub signals: Arc<crate::events::Signals>,
    code: Mutex<Option<i64>>,
    /// Linux programs' state (fds, signal dispositions); None for dross programs.
    #[cfg(target_arch = "x86_64")]
    pub linux: Option<crate::linux::Linux>,
    /// The first thread's id (Linux `getpid`).
    pid: AtomicU32,
    /// The I/O ports this process may use (one bit per port, clear = allowed), if any.
    pub ioports: Mutex<Option<Box<[u8; 8192]>>>,
    /// Time its threads have run (TSC), and when its first thread started.
    cpu_tsc: AtomicU64,
    started_ns: AtomicU64,
}

/// Every process that has started, for /proc.
#[cfg(feature = "unix")]
static ALL: Mutex<Vec<Weak<Process>>> = Mutex::new(Vec::new());
/// Those still with a thread, or a parent yet to reap them.
#[cfg(feature = "unix")]
pub fn all() -> Vec<Arc<Process>> {
    let mut all = ALL.lock();
    all.retain(|p| p.strong_count() != 0);
    all.iter().filter_map(Weak::upgrade).collect()
}

impl Process {
    pub fn new(name: &str) -> Result<Arc<Process>, Error> {
        Self::new_in(name, crate::account::Account::inherited()?)
    }

    pub fn new_in(name: &str, account: Arc<crate::account::Account>) -> Result<Arc<Process>, Error> {
        Self::create(name, None, account)
    }

    #[cfg(target_arch = "x86_64")]
    pub fn new_linux(name: &str) -> Result<Arc<Process>, Error> {
        Self::new_linux_in(name, crate::account::Account::inherited()?)
    }

    #[cfg(target_arch = "x86_64")]
    pub fn new_linux_in(name: &str, account: Arc<crate::account::Account>) -> Result<Arc<Process>, Error> {
        Self::create(name, Some(crate::linux::Linux::new(name)), account)
    }

    #[cfg(feature = "unix")]
    pub fn live_threads(&self) -> u32 { self.live.load(Ordering::Acquire) }
    pub fn add_cpu_tsc(&self, tsc: u64) { self.cpu_tsc.fetch_add(tsc, Ordering::Relaxed); }
    pub fn cpu_tsc(&self) -> u64 { self.cpu_tsc.load(Ordering::Relaxed) }
    pub fn started_ns(&self) -> u64 { self.started_ns.load(Ordering::Relaxed) }
    /// R, S, T or Z, as in /proc.
    #[cfg(feature = "unix")]
    pub fn state_letter(&self) -> char {
        if self.live_threads() == 0 { return 'Z'; }
        if self.linux.is_some() && crate::linux::unix::state(self).stopped.with(|s| *s) { return 'T'; }
        if self.threads.lock().iter().filter_map(Weak::upgrade).any(|t| t.runnable()) { 'R' } else { 'S' }
    }

    pub fn pid(&self) -> u32 {
        self.pid.load(Ordering::Relaxed)
    }

    fn create(name: &str, _linux: Option<crate::linux::Linux>, account: Arc<crate::account::Account>) -> Result<Arc<Process>, Error> {
        Ok(Arc::new(Process {
            #[cfg(target_arch = "x86_64")]
            linux: _linux,
            pid: AtomicU32::new(0),
            name: String::from(name),
            aspace: AddressSpace::new_in(account.clone())?,
            handles: Mutex::new(HandleTable::new(account.clone())),
            threads: Mutex::new(Vec::new()),
            dying: AtomicBool::new(false),
            live: AtomicU32::new(0),
            cpu_tsc: AtomicU64::new(0),
            started_ns: AtomicU64::new(0),
            stopping: AtomicU32::new(0),
            account,
            exit: WaitCell::new(None),
            signals: crate::events::Signals::new(0),
            code: Mutex::new(None),
            ioports: Mutex::new(None),
        }))
    }

    pub fn add_thread(&self, t: &Arc<Thread>) -> Result<(), Error> {
        let mut v = self.threads.lock();
        if self.dying.load(Ordering::Relaxed) { return Err(Error::PeerClosed); }
        v.retain(|w| w.strong_count() > 0);
        v.try_reserve(1).map_err(|_| Error::NoMemory)?;
        if self.pid.compare_exchange(0, t.tid, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
            self.started_ns.store(crate::time::now_ns(), Ordering::Relaxed);
            #[cfg(feature = "unix")]
            if let Some(process) = &t.process {
                let mut all = ALL.lock();
                if all.try_reserve(1).is_ok() { all.push(Arc::downgrade(process)); }
            }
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
            if last { self.dying.store(true, Ordering::Relaxed); }
            last
        };
        if last {
            #[cfg(feature = "unix")]
            crate::linux::unix::locks::process_gone(self.pid());
            let dropped = self.handles.lock().clear();
            drop(dropped);
            crate::ipc::collect_cycles();
            #[cfg(target_arch = "x86_64")]
            if let Some(l) = &self.linux {
                l.files.release_all();
            }
        }
    }

    /// Called only after a dead thread has switched to another stack and address space.
    pub fn thread_stopped(&self) {
        if self.stopping.fetch_sub(1, Ordering::AcqRel) == 1 && self.live.load(Ordering::Acquire) == 0 {
            self.aspace.clear();
            let threads = core::mem::take(&mut *self.threads.lock());
            drop(threads);
            self.ioports.lock().take();
            #[cfg(feature = "unix")]
            if self.linux.is_some() {
                let state = crate::linux::unix::state(self);
                state.ctty.lock().take();
                let children = state.children.with(core::mem::take);
                drop(children);
            }
            let code = self.code.lock().unwrap_or(0);
            self.exit.update(|c| { *c = Some(code); self.signals.set(dross_abi::event::EXITED, dross_abi::event::EXITED); });
            #[cfg(feature = "unix")]
            crate::linux::unix::exited(self);
        }
    }

    /// Ends the process: every thread leaves at its next return from the kernel.
    pub fn kill(&self, code: i64) {
        self.code.lock().get_or_insert(code);
        {
            let _threads = self.threads.lock();
            self.dying.store(true, Ordering::Relaxed);
        }
        // Publication is closed, so the list cannot grow or be compacted. Visit
        // without allocating, and release the process lock before waking a CPU.
        let mut index = 0;
        loop {
            let thread = {
                let threads = self.threads.lock();
                let Some(thread) = threads.get(index) else { break };
                thread.upgrade()
            };
            if let Some(thread) = thread { thread.kill(); }
            index += 1;
        }
    }

    /// Wakes every thread, and gets any running on another CPU back into the kernel.
    #[cfg(feature = "unix")]
    pub fn wake_threads(&self) {
        let threads: Vec<_> = self.threads.lock().iter().filter_map(Weak::upgrade).collect();
        for t in threads {
            sched::wake(&t);
            sched::kick(&t);
        }
    }

    /// The first thread still here.
    #[cfg(feature = "unix")]
    pub fn first_thread(&self) -> Option<Arc<Thread>> {
        self.threads.lock().iter().find_map(Weak::upgrade).filter(|t| !t.killed())
    }

    #[cfg(feature = "unix")]
    pub fn thread_with_tid(&self, tid: u32) -> Option<Arc<Thread>> {
        self.threads.lock().iter().filter_map(Weak::upgrade).find(|t| t.tid == tid && !t.killed())
    }

    #[cfg(feature = "unix")]
    pub fn kill_other_threads(&self, me: &Arc<Thread>) {
        let threads: Vec<_> = self.threads.lock().iter().filter_map(Weak::upgrade).collect();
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

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// Loads the ELF executable in `image` into a new process, gives it `bootstrap` as handle 1 and starts its
/// first thread on `cpu`.
pub fn spawn(name: &str, image: &Memory, cpu: u32, bootstrap: Option<Entry>) -> Result<Arc<Process>, Error> {
    spawn_in(name, image, cpu, bootstrap, None)
}
pub fn spawn_in(name: &str, image: &Memory, cpu: u32, bootstrap: Option<Entry>, account: Option<Arc<crate::account::Account>>) -> Result<Arc<Process>, Error> {
    let (p, entry, arg) = prepare(name, image, bootstrap, account)?;
    // As if called: the return address slot keeps rsp 8 mod 16 at entry.
    sched::spawn_user(p.clone(), cpu, entry, crate::arch::entry_stack(STACK_TOP), arg)?;
    Ok(p)
}

#[cfg(feature = "audit-test")]
static FAIL_STEP: core::sync::atomic::AtomicIsize = core::sync::atomic::AtomicIsize::new(-1);
fn prepare_step(step: isize) -> Result<(), Error> {
    #[cfg(feature = "audit-test")]
    if FAIL_STEP.load(Ordering::Relaxed) == step { return Err(Error::NoMemory); }
    let _ = step;
    Ok(())
}

/// Preparation owns all resources locally until the first thread is published.
fn prepare(name: &str, image: &Memory, bootstrap: Option<Entry>, account: Option<Arc<crate::account::Account>>) -> Result<(Arc<Process>, u64, u64), Error> {
    let mut hdr = [0u8; 64];
    image.read(0, &mut hdr).map_err(|_| Error::BadElf)?;
    if &hdr[..4] != b"\x7fELF" || hdr[4] != 2 || hdr[5] != 1 || u16_at(&hdr, 16) != 2 || u16_at(&hdr, 18) != crate::arch::ELF_MACHINE {
        return Err(Error::BadElf);
    }
    let entry = u64_at(&hdr, 24);
    let (phoff, phentsize, phnum) = (u64_at(&hdr, 32), u16_at(&hdr, 54) as u64, u16_at(&hdr, 56) as u64);
    if phentsize < 56 || phnum > 64 {
        return Err(Error::BadElf);
    }
    let p = match account { Some(account) => Process::new_in(name, account)?, None => Process::new(name)? };
    prepare_step(0)?;
    for i in 0..phnum {
        let mut ph = [0u8; 56];
        let phaddr = phoff.checked_add(i * phentsize).ok_or(Error::BadElf)?;
        image.read(phaddr, &mut ph).map_err(|_| Error::BadElf)?;
        if u32_at(&ph, 0) != 1 {
            continue;
        }
        let (flags, offset, vaddr, filesz, memsz) = (u32_at(&ph, 4), u64_at(&ph, 8), u64_at(&ph, 16), u64_at(&ph, 32), u64_at(&ph, 40));
        let start = vaddr & !0xfff;
        let end = vaddr.checked_add(memsz).and_then(|v| v.checked_add(4095)).ok_or(Error::BadElf)? & !4095;
        if filesz > memsz || end > USER_TOP || start == 0 || end <= start
            || offset.checked_add(filesz).is_none_or(|end| end > image.size()) {
            return Err(Error::BadElf);
        }
        let seg = Memory::anonymous_in(end - start, false, false, p.account.clone())?;
        seg.copy_from(vaddr - start, image, offset, filesz).map_err(|_| Error::BadElf)?;
        let mut f = vm::READ;
        if flags & 2 != 0 {
            f |= vm::WRITE;
        }
        if flags & 1 != 0 {
            f |= vm::EXECUTE;
        }
        p.aspace.map(Arc::new(seg), 0, end - start, start, f)?;
        prepare_step(1)?;
    }
    let stack = Memory::anonymous_in(STACK_SIZE, false, false, p.account.clone())?;
    p.aspace.map(Arc::new(stack), 0, STACK_SIZE, STACK_TOP - STACK_SIZE, vm::READ | vm::WRITE)?;
    prepare_step(2)?;
    let arg = match bootstrap {
        Some(e) => p.handles.lock().insert(e)? as u64,
        None => 0,
    };
    prepare_step(3)?;
    Ok((p, entry, arg))
}

#[cfg(feature = "audit-test")]
pub fn audit_prepare() {
    let image = Memory::anonymous(4096, false, false).unwrap();
    let mut elf = [0u8; 128];
    elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
    elf[16..18].copy_from_slice(&2u16.to_le_bytes());
    elf[18..20].copy_from_slice(&crate::arch::ELF_MACHINE.to_le_bytes());
    elf[24..32].copy_from_slice(&0x400000u64.to_le_bytes());
    elf[32..40].copy_from_slice(&64u64.to_le_bytes());
    elf[54..56].copy_from_slice(&56u16.to_le_bytes());
    elf[56..58].copy_from_slice(&1u16.to_le_bytes());
    elf[64..68].copy_from_slice(&1u32.to_le_bytes());
    elf[68..72].copy_from_slice(&5u32.to_le_bytes());
    elf[80..88].copy_from_slice(&0x400000u64.to_le_bytes());
    elf[96..104].copy_from_slice(&128u64.to_le_bytes());
    elf[104..112].copy_from_slice(&4096u64.to_le_bytes());
    image.write(0, &elf).unwrap();
    let account = crate::account::Account::new(8 << 20);
    for step in 0..4 {
        FAIL_STEP.store(step, Ordering::Relaxed);
        assert!(matches!(prepare("partial-launch", &image, None, Some(account.clone())), Err(Error::NoMemory)));
        FAIL_STEP.store(-1, Ordering::Relaxed);
        assert_eq!(account.stats()[0], 0);
        let (p, entry, arg) = prepare("launch-retry", &image, None, Some(account.clone())).unwrap();
        assert_eq!((entry, arg), (0x400000, 0));
        drop(p);
        assert_eq!(account.stats()[0], 0);
    }
    crate::println!("recovery: all 4 partial ELF preparation failures reclaim account and retry");
}
