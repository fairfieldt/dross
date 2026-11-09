//! Hosted process state and native lifecycle ownership.
use crate::{
    account::Account,
    ipc::ChannelEnd,
    linux::Linux,
    object::{Cap, Entry},
    paging::AddressSpace,
    sched::{Thread, WaitCell},
};
use alloc::{
    string::String,
    sync::{Arc, Weak},
    vec::Vec,
};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use dross_abi::Error;
use dross_rt::{Handle, sys};
use crate::compat::lock::Mutex;
static ALL: Mutex<Vec<Weak<Process>>> = Mutex::new(Vec::new());
static ENDPOINT: Mutex<Option<Weak<ChannelEnd>>> = Mutex::new(None);
pub struct HandleTable {
    process: Handle,
}
impl HandleTable {
    pub fn insert(&mut self, entry: Entry) -> Result<u32, Error> {
        let cap = entry.object.cap();
        let h = cap.take(entry.rights)?;
        match sys::raw(86, [self.process.0 as u64, h.0 as u64, 0, 0, 0, 0]) {
            Ok(slot) => Ok(slot as u32),
            Err(e) => {
                let _ = sys::close(h);
                Err(e)
            }
        }
    }
}
pub struct Process {
    pub name: String,
    pub aspace: AddressSpace,
    pub handles: Mutex<HandleTable>,
    pub account: Arc<Account>,
    pub linux: Option<Linux>,
    pub exit: WaitCell<Option<i64>>,
    pub threads: Mutex<Vec<Arc<Thread>>>,
    cap: Arc<Cap>,
    endpoint: Arc<ChannelEnd>,
    pid: AtomicU32,
    watching: AtomicBool,
    pending_watch: Mutex<Option<PreparedReaper>>,
    dying: AtomicBool,
}
impl Process {
    pub fn set_endpoint(endpoint: Arc<ChannelEnd>) {
        *ENDPOINT.lock() = Some(Arc::downgrade(&endpoint))
    }
    pub fn endpoint(&self) -> Arc<ChannelEnd> {
        self.endpoint.clone()
    }
    pub fn handle(&self) -> Handle {
        self.cap.handle().expect("owned process capability")
    }
    pub fn adopt(
        handle: Handle,
        account: Arc<Account>,
        endpoint: Arc<ChannelEnd>,
        name: &str,
    ) -> Result<Arc<Self>, Error> {
        let cap = Cap::adopt(handle)?;
        if cap.info.kind != 4 {
            return Err(Error::WrongType);
        }
        let p = Arc::new(Self {
            name: String::from(name),
            aspace: AddressSpace::new(handle),
            handles: Mutex::new(HandleTable { process: handle }),
            account,
            linux: Some(Linux::new(name)),
            exit: WaitCell::new(None),
            threads: Mutex::new(Vec::new()),
            cap,
            endpoint,
            pid: AtomicU32::new(0),
            watching: AtomicBool::new(false),
            pending_watch: Mutex::new(None),
            dying: AtomicBool::new(false),
        });
        ALL.lock().push(Arc::downgrade(&p));
        Ok(p)
    }
    pub fn new_linux(name: &str) -> Result<Arc<Self>, Error> {
        Self::new_linux_in(name, Account::inherited()?)
    }
    pub fn new_linux_in(name: &str, account: Arc<Account>) -> Result<Arc<Self>, Error> {
        let endpoint = crate::sched::try_current_process()
            .map(|p| p.endpoint())
            .or_else(|| ENDPOINT.lock().as_ref().and_then(Weak::upgrade))
            .ok_or(Error::BadHandle)?;
        let handle = sys::process_create(
            Some(account.handle()),
            Some(endpoint.cap().handle()?),
            name,
            None,
        )?;
        Self::adopt(handle, account, endpoint, name)
    }
    pub fn pid(&self) -> u32 {
        let pid = self.pid.load(Ordering::Acquire);
        if pid != 0 {
            return pid;
        }
        let pid = sys::process_info(self.handle()).map_or(0, |v| v.pid as u32);
        if pid != 0 {
            self.pid.store(pid, Ordering::Release)
        }
        pid
    }
    pub fn live_threads(&self) -> u32 {
        sys::process_info(self.handle()).map_or(0, |v| v.threads as u32)
    }
    pub fn cpu_tsc(&self) -> u64 {
        sys::process_info(self.handle()).map_or(0, |v| v.cpu_ns)
    }
    pub fn started_ns(&self) -> u64 {
        sys::process_info(self.handle()).map_or(0, |v| v.started_ns)
    }
    pub fn state_letter(&self) -> char {
        if self.exit.with(|v| v.is_some()) {
            return 'Z';
        }
        if self
            .linux
            .as_ref()
            .is_some_and(|l| l.unix.stopped.with(|v| *v))
        {
            return 'T';
        }
        if self.threads.lock().iter().any(|thread| thread.runnable()) {
            'R'
        } else {
            'S'
        }
    }
    pub fn first_thread(&self) -> Option<Arc<Thread>> {
        self.threads.lock().iter().cloned().find(|t| !t.killed())
    }
    pub fn thread_with_tid(&self, tid: u32) -> Option<Arc<Thread>> {
        self.threads.lock().iter().cloned().find(|t| t.tid == tid)
    }
    pub fn wake_threads(&self) {
        for t in self.threads.lock().iter().cloned() {
            crate::sched::wake(&t);
            crate::sched::kick(&t)
        }
    }
    /// Ends the process. The kernel first: marking a thread killed ends the calls it has here, and its kernel thread
    /// must already be killed when it sees its reply go, or it returns EIO to user code (libuv then asserts).
    /// PROCESS_TERMINATE has marked every thread killed when it returns, so none can return to user after that.
    pub fn kill(&self, code: i64) {
        self.dying.store(true, Ordering::Release);
        let _ = sys::process_terminate(self.handle(), code);
        for t in self.threads.lock().iter().cloned() {
            t.mark_killed();
        }
    }
    /// Ends the other threads, for exec; the kernel first, as in `kill`.
    pub fn kill_other_threads(&self, me: &Arc<Thread>) {
        let _ = sys::raw(
            95,
            [self.handle().0 as u64, me.handle().0 as u64, 0, 0, 0, 0],
        );
        for t in self.threads.lock().iter() {
            if !Arc::ptr_eq(t, me) {
                t.mark_killed()
            }
        }
    }

    pub(crate) fn prepare_watch(self: &Arc<Self>) -> Result<Option<PreparedReaper>, Error> {
        if self.watching.swap(true, Ordering::AcqRel) {
            return Ok(None);
        }
        match crate::compat::lifecycle::Job::prepare(Self::reap) {
            Ok(job) => Ok(Some(PreparedReaper {
                owner: Arc::downgrade(self),
                job: Some(job),
            })),
            Err(error) => {
                self.watching.store(false, Ordering::Release);
                Err(error)
            }
        }
    }
    pub(crate) fn install_watch(&self, watch: Option<PreparedReaper>) {
        if let Some(watch) = watch {
            let mut pending = self.pending_watch.lock();
            assert!(pending.is_none());
            *pending = Some(watch);
        }
    }
    pub fn watch(self: &Arc<Self>) {
        if let Some(mut pending) = self.pending_watch.lock().take() {
            pending.job.take().unwrap().attach(self.clone());
        } else {
            assert!(
                self.watching.load(Ordering::Acquire),
                "lifecycle observer reserved before startup"
            );
        }
    }
    fn reap(p: Arc<Self>) {
        let code = match sys::process_wait(p.handle(), u64::MAX) {
            Ok(code) => code,
            Err(_) => return,
        };
        let threads = p.threads.lock().iter().cloned().collect::<Vec<_>>();
        for t in &threads {
            t.await_ready();
            t.mark_killed();
        }
        if let Some(l) = &p.linux {
            l.files.release_all();
            crate::linux::unix::locks::process_gone(p.pid());
        }
        p.exit.update(|v| *v = Some(code));
        crate::linux::unix::exited(&p);
        if let Some(l) = &p.linux {
            l.unix.ctty.lock().take();
            l.unix.children.with(core::mem::take);
        }
        p.threads.lock().clear();
    }
}
pub fn all() -> Vec<Arc<Process>> {
    let mut all = ALL.lock();
    all.retain(|p| p.strong_count() != 0);
    all.iter().filter_map(Weak::upgrade).collect()
}
pub fn find(pid: u32) -> Option<Arc<Process>> {
    all().into_iter().find(|p| p.pid() == pid)
}

pub fn default_endpoint() -> Option<Arc<ChannelEnd>> {
    ENDPOINT.lock().as_ref().and_then(Weak::upgrade)
}

/// Native task metadata without delegating any task authority to the caller.
pub struct Snapshot {
    pub pid: u64,
    pub threads: usize,
    pub cpu_ns: u64,
    pub started_ns: u64,
    pub virtual_bytes: u64,
    pub mapped_bytes: u64,
    pub runnable: bool,
    pub name: [u8; 32],
}
impl Snapshot {
    pub fn name(&self) -> String {
        let end = self
            .name
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(self.name.len());
        String::from_utf8_lossy(&self.name[..end]).into_owned()
    }
    pub fn state_letter(&self) -> char {
        if self.threads == 0 {
            'Z'
        } else if self.runnable {
            'R'
        } else {
            'S'
        }
    }
}
pub fn snapshots() -> Vec<Snapshot> {
    let Some(system) = crate::mem::system_handle() else {
        return Vec::new();
    };
    let mut result = Vec::new();
    let mut after = 0;
    loop {
        let mut task = dross_abi::task::Snapshot::default();
        let Ok(next) = sys::raw(
            101,
            [system.0 as u64, after, &mut task as *mut _ as u64, 0, 0, 0],
        ) else {
            break;
        };
        if next == 0 || next <= after {
            break;
        }
        result.push(Snapshot {
            pid: task.pid,
            threads: task.threads as usize,
            cpu_ns: task.cpu_ns,
            started_ns: task.started_ns,
            virtual_bytes: task.virtual_bytes,
            mapped_bytes: task.mapped_bytes,
            runnable: task.runnable != 0,
            name: task.name,
        });
        after = next;
    }
    result
}

pub(crate) struct PreparedReaper {
    owner: Weak<Process>,
    job: Option<crate::compat::lifecycle::Job<Process>>,
}
impl Drop for PreparedReaper {
    fn drop(&mut self) {
        if self.job.is_some() {
            if let Some(owner) = self.owner.upgrade() {
                owner.watching.store(false, Ordering::Release);
            }
        }
    }
}
