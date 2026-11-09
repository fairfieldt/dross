use crate::{EBUSY, EDEADLK, EINVAL, ENOMEM, EPERM, ETIMEDOUT, Timespec};
use dross_rt::{Error, FOREVER, Handle, sys};
use std::{
    cell::RefCell,
    ffi::{c_int, c_void},
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::*},
    },
};
#[repr(C)]
pub struct PthreadMutex {
    state: AtomicU32,
    kind: u32,
    owner: AtomicU64,
    depth: AtomicU32,
    reserved: u32,
}
#[repr(C)]
pub struct PthreadCond {
    sequence: AtomicU32,
    clock: u32,
}
#[repr(C)]
pub struct PthreadAttr {
    stack: usize,
    detached: i32,
}
fn wait(word: &AtomicU32, value: u32) {
    let _ = sys::park(word, value, FOREVER);
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_init(m: *mut PthreadMutex, a: *const u32) -> c_int {
    m.write(PthreadMutex {
        state: AtomicU32::new(0),
        kind: if a.is_null() { 0 } else { *a },
        owner: AtomicU64::new(0),
        depth: AtomicU32::new(0),
        reserved: 0,
    });
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_destroy(m: *mut PthreadMutex) -> c_int {
    if (*m).state.load(Acquire) != 0 {
        EBUSY
    } else {
        0
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_trylock(m: *mut PthreadMutex) -> c_int {
    let m = &*m;
    let tid = sys::thread_self();
    if m.kind == 1 && m.owner.load(Acquire) == tid {
        m.depth.fetch_add(1, Relaxed);
        return 0;
    }
    if m.state.compare_exchange(0, 1, Acquire, Relaxed).is_err() {
        return EBUSY;
    }
    m.owner.store(tid, Relaxed);
    m.depth.store(1, Relaxed);
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_lock(m: *mut PthreadMutex) -> c_int {
    loop {
        let n = pthread_mutex_trylock(m);
        if n == 0 {
            return 0;
        }
        if (*m).kind == 2 && (*m).owner.load(Acquire) == sys::thread_self() {
            return EDEADLK;
        }
        wait(&(*m).state, 1);
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_unlock(m: *mut PthreadMutex) -> c_int {
    let m = &*m;
    if m.owner.load(Relaxed) != sys::thread_self() {
        return EPERM;
    }
    if m.kind == 1 && m.depth.load(Relaxed) > 1 {
        m.depth.fetch_sub(1, Relaxed);
        return 0;
    }
    m.owner.store(0, Relaxed);
    m.depth.store(0, Relaxed);
    m.state.store(0, Release);
    let _ = sys::unpark(&m.state, 1);
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_init(a: *mut u32) -> c_int {
    *a = 0;
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_destroy(_: *mut u32) -> c_int {
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_settype(a: *mut u32, kind: c_int) -> c_int {
    if !(0..=2).contains(&kind) {
        return EINVAL;
    }
    *a = kind as u32;
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_init(c: *mut PthreadCond, a: *const u32) -> c_int {
    c.write(PthreadCond {
        sequence: AtomicU32::new(0),
        clock: if a.is_null() { 0 } else { *a },
    });
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn pthread_cond_destroy(_: *mut PthreadCond) -> c_int {
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_signal(c: *mut PthreadCond) -> c_int {
    (*c).sequence.fetch_add(1, Release);
    let _ = sys::unpark(&(*c).sequence, 1);
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_broadcast(c: *mut PthreadCond) -> c_int {
    (*c).sequence.fetch_add(1, Release);
    let _ = sys::unpark(&(*c).sequence, u64::MAX);
    0
}
unsafe fn cond_wait(c: *mut PthreadCond, m: *mut PthreadMutex, deadline: u64) -> c_int {
    let seq = (*c).sequence.load(Acquire);
    let status = pthread_mutex_unlock(m);
    if status != 0 {
        return status;
    }
    let r = sys::park(&(*c).sequence, seq, deadline);
    let lock = pthread_mutex_lock(m);
    if lock != 0 {
        return lock;
    }
    if r == Err(Error::TimedOut) {
        ETIMEDOUT
    } else {
        0
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_wait(c: *mut PthreadCond, m: *mut PthreadMutex) -> c_int {
    cond_wait(c, m, FOREVER)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_timedwait(
    c: *mut PthreadCond,
    m: *mut PthreadMutex,
    t: *const Timespec,
) -> c_int {
    if (*t).tv_sec < 0 || !(0..1_000_000_000).contains(&(*t).tv_nsec) {
        return EINVAL;
    }
    let target = ((*t).tv_sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add((*t).tv_nsec as u64);
    let deadline = if (*c).clock == 1 {
        target
    } else {
        let mut now = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        if crate::clock_gettime(0, &mut now) != 0 {
            return EINVAL;
        }
        let real = (now.tv_sec as u64)
            .saturating_mul(1_000_000_000)
            .saturating_add(now.tv_nsec as u64);
        sys::clock().saturating_add(target.saturating_sub(real))
    };
    cond_wait(c, m, deadline)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_condattr_init(a: *mut u32) -> c_int {
    *a = 0;
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_condattr_destroy(_: *mut u32) -> c_int {
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_condattr_setclock(a: *mut u32, clock: c_int) -> c_int {
    if clock != 0 && clock != 1 {
        return EINVAL;
    }
    *a = clock as u32;
    0
}
const WRITER: u32 = 1 << 31;
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_init(p: *mut AtomicU32, _: *const c_void) -> c_int {
    p.write(AtomicU32::new(0));
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_destroy(p: *mut AtomicU32) -> c_int {
    if (*p).load(Acquire) == 0 { 0 } else { EBUSY }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_rdlock(p: *mut AtomicU32) -> c_int {
    let p = &*p;
    loop {
        let n = p.load(Relaxed);
        if n < WRITER - 1 {
            if p.compare_exchange_weak(n, n + 1, Acquire, Relaxed).is_ok() {
                return 0;
            }
            continue;
        }
        wait(p, n);
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_wrlock(p: *mut AtomicU32) -> c_int {
    let p = &*p;
    loop {
        let n = p.load(Relaxed);
        if n == 0 {
            if p.compare_exchange_weak(0, WRITER, Acquire, Relaxed).is_ok() {
                return 0;
            }
            continue;
        }
        wait(p, n);
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_unlock(p: *mut AtomicU32) -> c_int {
    let p = &*p;
    let n = p.load(Relaxed);
    if n == WRITER {
        p.store(0, Release);
    } else if n != 0 {
        p.fetch_sub(1, Release);
    } else {
        return EPERM;
    }
    let _ = sys::unpark(p, u64::MAX);
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_once(p: *mut AtomicU32, init: extern "C" fn()) -> c_int {
    let p = &*p;
    loop {
        match p.compare_exchange(0, 1, Acquire, Acquire) {
            Ok(_) => {
                init();
                p.store(2, Release);
                let _ = sys::unpark(p, u64::MAX);
                return 0;
            }
            Err(2) => return 0,
            Err(n) => wait(p, n),
        }
    }
}
struct Record {
    handle: AtomicU32,
    value: AtomicUsize,
    entry: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    arg: usize,
}
impl Drop for Record {
    fn drop(&mut self) {
        let h = self.handle.load(Relaxed);
        if h != 0 {
            let _ = sys::close(Handle(h));
        }
    }
}
thread_local! {static CURRENT:RefCell<Option<Arc<Record>>>=const{RefCell::new(None)};}
unsafe extern "C" {
    fn dross_host_tls_cleanup();
    fn dross_host_tls_create(d: Option<unsafe extern "C" fn(*mut c_void)>) -> usize;
    fn dross_host_tls_destroy(k: usize);
    fn dross_host_tls_get(k: usize) -> *mut c_void;
    fn dross_host_tls_set(k: usize, p: *mut c_void);
}
extern "C" fn trampoline(arg: u64) -> ! {
    let record = unsafe { Arc::from_raw(arg as *const Record) };
    let (entry, arg) = (record.entry, record.arg);
    CURRENT.with(|c| *c.borrow_mut() = Some(record));
    let result = unsafe { entry(arg as *mut c_void) };
    unsafe { pthread_exit(result) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_create(
    out: *mut usize,
    attr: *const PthreadAttr,
    entry: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    arg: *mut c_void,
) -> c_int {
    let record = Arc::new(Record {
        handle: AtomicU32::new(0),
        value: AtomicUsize::new(0),
        entry,
        arg: arg as usize,
    });
    let worker = Arc::into_raw(record.clone());
    let stack = if attr.is_null() || (*attr).stack == 0 {
        2 << 20
    } else {
        (*attr).stack
    };
    match sys::thread_start(
        trampoline as *const () as u64,
        worker as u64,
        u64::MAX,
        stack as u64,
    ) {
        Ok(h) => {
            record.handle.store(h.0, Release);
            *out = Arc::into_raw(record) as usize;
            if !attr.is_null() && (*attr).detached != 0 {
                pthread_detach(*out);
            }
            0
        }
        Err(_) => {
            drop(Arc::from_raw(worker));
            ENOMEM
        }
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_exit(value: *mut c_void) -> ! {
    CURRENT.with(|c| {
        if let Some(record) = c.borrow_mut().take() {
            record.value.store(value as usize, Release);
        }
    });
    dross_host_tls_cleanup();
    sys::thread_exit()
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_join(id: usize, out: *mut *mut c_void) -> c_int {
    if id == pthread_self() {
        return EDEADLK;
    }
    if id == 0 || id & 1 != 0 {
        return EINVAL;
    }
    let r = Arc::from_raw(id as *const Record);
    if sys::thread_wait(Handle(r.handle.load(Acquire)), FOREVER).is_err() {
        return EINVAL;
    }
    if !out.is_null() {
        *out = r.value.load(Acquire) as *mut c_void;
    }
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_detach(id: usize) -> c_int {
    if id == 0 || id & 1 != 0 {
        return EINVAL;
    }
    drop(Arc::from_raw(id as *const Record));
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn pthread_self() -> usize {
    CURRENT.with(|c| {
        c.borrow()
            .as_ref()
            .map_or((sys::thread_self() as usize) << 1 | 1, |r| {
                Arc::as_ptr(r) as usize
            })
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn pthread_equal(a: usize, b: usize) -> c_int {
    (a == b) as c_int
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_attr_init(a: *mut PthreadAttr) -> c_int {
    a.write(PthreadAttr {
        stack: 2 << 20,
        detached: 0,
    });
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn pthread_attr_destroy(_: *mut PthreadAttr) -> c_int {
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_attr_setstacksize(a: *mut PthreadAttr, n: usize) -> c_int {
    if n < 16384 {
        return EINVAL;
    }
    (*a).stack = n;
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_attr_setdetachstate(a: *mut PthreadAttr, n: c_int) -> c_int {
    if n != 0 && n != 1 {
        return EINVAL;
    }
    (*a).detached = n;
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_key_create(
    out: *mut u32,
    d: Option<unsafe extern "C" fn(*mut c_void)>,
) -> c_int {
    *out = dross_host_tls_create(d) as u32;
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_key_delete(k: u32) -> c_int {
    dross_host_tls_destroy(k as usize);
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_getspecific(k: u32) -> *mut c_void {
    dross_host_tls_get(k as usize)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_setspecific(k: u32, p: *const c_void) -> c_int {
    dross_host_tls_set(k as usize, p.cast_mut());
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_tryrdlock(p: *mut AtomicU32) -> c_int {
    let p = &*p;
    let n = p.load(Relaxed);
    if n < WRITER - 1 && p.compare_exchange(n, n + 1, Acquire, Relaxed).is_ok() {
        0
    } else {
        EBUSY
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_trywrlock(p: *mut AtomicU32) -> c_int {
    if (*p).compare_exchange(0, WRITER, Acquire, Relaxed).is_ok() {
        0
    } else {
        EBUSY
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_timedlock(
    m: *mut PthreadMutex,
    t: *const Timespec,
) -> c_int {
    if (*t).tv_sec < 0 || !(0..1_000_000_000).contains(&(*t).tv_nsec) {
        return EINVAL;
    }
    let mut now = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if crate::clock_gettime(0, &mut now) != 0 {
        return EINVAL;
    }
    let target = ((*t).tv_sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add((*t).tv_nsec as u64);
    let real = (now.tv_sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(now.tv_nsec as u64);
    let deadline = sys::clock().saturating_add(target.saturating_sub(real));
    loop {
        let n = pthread_mutex_trylock(m);
        if n == 0 {
            return 0;
        }
        if sys::clock() >= deadline {
            return ETIMEDOUT;
        }
        let _ = sys::park(&(*m).state, 1, deadline);
    }
}
#[repr(C)]
pub struct PthreadBarrier {
    arrived: AtomicU32,
    epoch: AtomicU32,
    count: u32,
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_barrier_init(
    b: *mut PthreadBarrier,
    a: *const u32,
    count: u32,
) -> c_int {
    if count == 0 || (!a.is_null() && *a != 0) {
        return EINVAL;
    }
    b.write(PthreadBarrier {
        arrived: AtomicU32::new(0),
        epoch: AtomicU32::new(0),
        count,
    });
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_barrier_destroy(b: *mut PthreadBarrier) -> c_int {
    if (*b).arrived.load(Acquire) == 0 {
        0
    } else {
        EBUSY
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_barrier_wait(b: *mut PthreadBarrier) -> c_int {
    let b = &*b;
    let epoch = b.epoch.load(Acquire);
    if b.arrived.fetch_add(1, AcqRel) + 1 == b.count {
        b.arrived.store(0, Relaxed);
        b.epoch.fetch_add(1, Release);
        let _ = sys::unpark(&b.epoch, u64::MAX);
        -1
    } else {
        while b.epoch.load(Acquire) == epoch {
            wait(&b.epoch, epoch);
        }
        0
    }
}
