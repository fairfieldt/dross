//! Fixed private native68 diagnostic. No GPU, transport, payload or authority API.
//! Only two selected render callbacks can record. Nothing emits while active.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};
use std::time::Instant;
use std::{cell::Cell, marker::PhantomData, rc::Rc, thread::ThreadId};

pub const CAPACITY: usize = 8192;
#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Callback = 1,
    Submission = 2,
    CoreSubmit = 3,
    RawVkSubmit = 4,
    Maintenance = 5,
    Ioctl = 6,
    Rpc = 7,
    RpcPrepare = 8,
    RpcReply = 9,
    ExchangePrepare = 10,
    ExchangeRoundtrip = 11,
    ExchangeReply = 12,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Cell = 1,
    Whole = 2,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Context {
    id: u64,
    sample: usize,
    owner: ThreadId,
}

/// Numeric metadata only. No pointer, payload, descriptor, path or error string.
#[derive(Clone, Copy, Debug, Default)]
pub struct Event {
    pub sample: u16,
    pub context: u64,
    pub submission: u16,
    pub kind: u16,
    pub op: u32,
    pub request: u64,
    pub id: u64,
    pub begin_ns: u64,
    pub end_ns: u64,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Sample {
    pub frame: u64,
    pub context: u64,
    pub class: u16,
    pub complete: bool,
    pub submissions: u16,
    pub eligible: u8,
}
pub struct Store {
    pub events: [Event; CAPACITY],
    pub len: usize,
    pub dropped: u64,
    pub foreign: u64,
    pub stale: u64,
    pub samples: [Sample; 2],
    pub count: usize,
    next: u64,
    active: Option<Context>,
    origin: Option<Instant>,
    submission: u16,
    seen: [u8; 2],
}
impl Store {
    pub const fn new() -> Self {
        Self {
            events: [Event {
                sample: 0,
                context: 0,
                submission: 0,
                kind: 0,
                op: 0,
                request: 0,
                id: 0,
                begin_ns: 0,
                end_ns: 0,
            }; CAPACITY],
            len: 0,
            dropped: 0,
            foreign: 0,
            stale: 0,
            samples: [Sample {
                frame: 0,
                context: 0,
                class: 0,
                complete: false,
                submissions: 0,
                eligible: 0,
            }; 2],
            count: 0,
            next: 1,
            active: None,
            origin: None,
            submission: 0,
            seen: [0; 2],
        }
    }
    fn select(&mut self, frame: u64, class: Class, origin: Instant) -> bool {
        if frame < 4
            || self.active.is_some()
            || self.count == 2
            || self.samples[..self.count]
                .iter()
                .any(|s| s.class == class as u16)
        {
            return false;
        }
        let class_index = class as usize - 1;
        self.seen[class_index] = self.seen[class_index].saturating_add(1);
        if self.seen[class_index] < 3 {
            return false;
        }
        let at = self.count;
        self.count += 1;
        self.samples[at] = Sample {
            frame,
            context: at as u64 + 1,
            class: class as u16,
            complete: false,
            submissions: 0,
            eligible: self.seen[class_index],
        };
        self.active = Some(Context {
            id: at as u64 + 1,
            sample: at,
            owner: std::thread::current().id(),
        });
        self.origin = Some(origin);
        self.submission = 0;
        true
    }
    pub fn observe(&mut self, event: Event) {
        if self.len < CAPACITY {
            self.events[self.len] = event;
            self.len += 1
        } else {
            self.dropped = self.dropped.saturating_add(1)
        }
    }
}
impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}
static STORE: Mutex<Store> = Mutex::new(Store::new());
static ACTIVE: AtomicBool = AtomicBool::new(false);
thread_local! { static THREAD_CONTEXT: Cell<Option<u64>> = const {Cell::new(None)}; }
fn owns(context: Context) -> bool {
    THREAD_CONTEXT.with(Cell::get) == Some(context.id)
        && std::thread::current().id() == context.owner
}
fn state() -> std::sync::MutexGuard<'static, Store> {
    STORE.lock().unwrap_or_else(|e| e.into_inner())
}
fn ns(origin: Instant, at: Instant) -> u64 {
    at.saturating_duration_since(origin)
        .as_nanos()
        .min(u64::MAX as u128) as u64
}

/// Selection is geometry-only, after CPU recording. No workload/phase change.
/// 8x16 is the unchanged client's cell; 640x480 its unchanged primary surface.
pub fn begin_callback(frame: u64, rects: &[(u32, u32)]) -> Option<Callback> {
    let class = match rects {
        [(8, 16)] => Class::Cell,
        [(640, 480)] => Class::Whole,
        _ => return None,
    };
    let context = {
        let mut s = state();
        if !s.select(frame, class, Instant::now()) {
            return None;
        }
        s.active.unwrap()
    };
    THREAD_CONTEXT.with(|slot| slot.set(Some(context.id)));
    ACTIVE.store(true, Ordering::Release);
    Some(Callback {
        scope: Some(scope(Kind::Callback, 0, 0)),
        complete: false,
        context,
    })
}
// The contained Scope is deliberately !Send/!Sync; a callback cannot migrate.
pub struct Callback {
    scope: Option<Scope>,
    complete: bool,
    context: Context,
}
impl Callback {
    pub fn finish(mut self) {
        self.complete = true
    }
}
impl Drop for Callback {
    fn drop(&mut self) {
        drop(self.scope.take());
        let mut s = state();
        if s.active == Some(self.context) && owns(self.context) {
            s.samples[self.context.sample].complete = self.complete;
            s.active = None;
            ACTIVE.store(false, Ordering::Release);
            THREAD_CONTEXT.with(|slot| slot.set(None));
        } else {
            s.stale = s.stale.saturating_add(1)
        }
    }
}
pub struct Scope {
    event: Option<(Event, Instant, Context)>,
    // Prevent moving a live observation to another thread. No Rc is allocated.
    _owner: PhantomData<Rc<()>>,
}
impl Scope {
    fn empty() -> Self {
        Self {
            event: None,
            _owner: PhantomData,
        }
    }
}
pub fn scope(kind: Kind, op: u32, request: u64) -> Scope {
    if !ACTIVE.load(Ordering::Acquire) {
        return Scope::empty();
    }
    let now = Instant::now();
    let mut s = state();
    let Some(context) = s.active else {
        return Scope::empty();
    };
    if !owns(context) {
        // Do not guess attribution for Mesa workers or other calling threads.
        s.foreign = s.foreign.saturating_add(1);
        return Scope::empty();
    }
    let origin = s.origin.unwrap();
    let id = s.next;
    s.next = s.next.saturating_add(1);
    Scope {
        event: Some((
            Event {
                sample: context.sample as u16,
                context: context.id,
                submission: s.submission,
                kind: kind as u16,
                op,
                request,
                id,
                begin_ns: ns(origin, now),
                end_ns: 0,
            },
            origin,
            context,
        )),
        _owner: PhantomData,
    }
}
impl Drop for Scope {
    fn drop(&mut self) {
        if let Some((mut event, origin, context)) = self.event.take() {
            event.end_ns = ns(origin, Instant::now());
            let mut s = state();
            if s.active == Some(context) && owns(context) {
                s.observe(event)
            } else {
                s.stale = s.stale.saturating_add(1)
            }
        }
    }
}
/// Tags the existing submit/finish/wait interval; adds no command or wait.
pub fn submission(kind: u32) -> Scope {
    if ACTIVE.load(Ordering::Acquire) {
        let mut s = state();
        if let Some(context) = s.active {
            if owns(context) {
                s.submission = s.submission.saturating_add(1);
                s.samples[context.sample].submissions = s.submission;
            }
        }
    }
    scope(Kind::Submission, kind, 0)
}
/// Call only after windowd has returned and all sampled callback guards ended.
/// Reading one copied row at a time avoids a large stack snapshot or timed I/O.
pub fn emit() {
    assert!(
        !ACTIVE.load(Ordering::Acquire),
        "trace emission during active callback"
    );
    let (count, len, dropped, foreign, stale) = {
        let s = state();
        (s.count, s.len, s.dropped, s.foreign, s.stale)
    };
    eprintln!("submit-trace: version=2 samples={count} records={len} dropped={dropped} capacity={CAPACITY} foreign={foreign} stale={stale}");
    for i in 0..count {
        let s = state().samples[i];
        eprintln!(
            "submit-trace-sample: {i},{},{},{},{},{},{}",
            s.frame,
            s.class,
            u8::from(s.complete),
            s.submissions,
            s.eligible,
            s.context
        )
    }
    eprintln!("submit-trace-csv: sample,context,submission,kind,op,request,id,begin_ns,end_ns");
    for i in 0..len {
        let r = state().events[i];
        eprintln!(
            "submit-trace-csv: {},{},{},{},{},{},{},{},{}",
            r.sample, r.context, r.submission, r.kind, r.op, r.request, r.id, r.begin_ns, r.end_ns
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_is_fixed_warm_bounded_and_never_repeats_a_class() {
        let mut s = Box::new(Store::new());
        let now = Instant::now();
        assert!(!s.select(3, Class::Cell, now));
        assert!(!s.select(4, Class::Cell, now));
        assert!(!s.select(5, Class::Cell, now));
        assert!(s.select(6, Class::Cell, now));
        assert!(!s.select(5, Class::Whole, now));
        s.active = None;
        assert!(!s.select(6, Class::Cell, now));
        assert!(!s.select(7, Class::Whole, now));
        assert!(!s.select(8, Class::Whole, now));
        assert!(s.select(9, Class::Whole, now));
        s.active = None;
        assert!(!s.select(8, Class::Whole, now));
        assert_eq!(s.count, 2);
    }
    #[test]
    fn fixed_storage_overflow_is_visible_and_never_stops_the_caller() {
        let mut s = Box::new(Store::new());
        let mut original_calls = 0;
        for i in 0..CAPACITY + 5 {
            original_calls += 1;
            s.observe(Event {
                id: i as u64,
                ..Event::default()
            })
        }
        assert_eq!(original_calls, CAPACITY + 5);
        assert_eq!(s.len, CAPACITY);
        assert_eq!(s.dropped, 5);
        assert_eq!(s.events[CAPACITY - 1].id, (CAPACITY - 1) as u64);
    }
    #[test]
    fn real_nested_scopes_preserve_errors_ids_and_disabled_calls() {
        {
            let disabled = scope(Kind::Ioctl, 99, 0);
            assert!(disabled.event.is_none())
        }
        assert!(begin_callback(4, &[(8, 16)]).is_none());
        assert!(begin_callback(5, &[(8, 16)]).is_none());
        let sample = begin_callback(6, &[(8, 16)]).unwrap();
        let result: Result<(), u8> = {
            let _submit = submission(3);
            let _core = scope(Kind::CoreSubmit, 0, 0);
            let _vk = scope(Kind::RawVkSubmit, 0, 0);
            let _rpc = scope(Kind::Rpc, 11, 12345);
            Err(7)
        };
        assert_eq!(result, Err(7));
        let before = state().len;
        let foreign_result = std::thread::spawn(|| {
            let _tag = submission(4);
            let _ioctl = scope(Kind::Ioctl, 999, 0);
            let _rpc = scope(Kind::Rpc, 15, 999999);
            Err::<(), u8>(42)
        })
        .join()
        .unwrap();
        assert_eq!(foreign_result, Err(42));
        {
            let s = state();
            assert_eq!(s.len, before);
            assert_eq!(s.foreign, 3);
            assert_eq!(s.samples[0].submissions, 1);
            assert!(!s.events[..s.len].iter().any(|r| r.request == 999999));
        }
        sample.finish();
        assert!(!ACTIVE.load(Ordering::Acquire));
        let s = state();
        assert!(s.samples[0].complete);
        assert_eq!(s.samples[0].submissions, 1);
        let events = &s.events[..s.len];
        let rpc = events.iter().find(|r| r.request == 12345).unwrap();
        assert_eq!(rpc.op, 11);
        assert_eq!(rpc.submission, 1);
        assert!(events.iter().all(|r| r.end_ns >= r.begin_ns));
        let core = events
            .iter()
            .find(|r| r.kind == Kind::CoreSubmit as u16)
            .unwrap();
        assert!(core.begin_ns <= rpc.begin_ns && core.end_ns >= rpc.end_ns);
    }
}
