//! Private native73 successor: bounded owner-side attribution, no scheduling change.
//! results/apple-m2/20261110-preflight/composition-next/damage-next/submit-trace/native-submit-1/
//! has client IDs1365..1397 and5602..5754. Fixed margins below are observation
//! filters only. Missing coverage/overflow/foreign calls are diagnostic nonpasses.
use alloc::rc::Rc;
use core::marker::PhantomData;
const ROWS: usize = 768;
const PASSES: usize = 3072;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Key {
    pub realm: u64,
    pub id: u64,
    pub op: u32,
}
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Metric {
    pub first: u64,
    pub last: u64,
    pub ns: u64,
    pub calls: u64,
}
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Pending {
    pub first: u64,
    pub last: u64,
    pub calls: u64,
}
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Row {
    pub key: Key,
    pub receive_begin: u64,
    pub receive_end: u64,
    pub enqueue: u64,
    pub ready: u64,
    pub errno: i32,
    pub sent: bool,
    pub receive_pass: u64,
    pub dispatch_pass: u64,
    pub ready_pass: u64,
    pub sent_pass: u64,
    pub phases: [Metric; 4],
    pub pending: [Pending; 6],
}
impl Row {
    const EMPTY: Self = Self {
        key: Key {
            realm: 0,
            id: 0,
            op: 0,
        },
        receive_begin: 0,
        receive_end: 0,
        enqueue: 0,
        ready: 0,
        errno: 0,
        sent: false,
        receive_pass: 0,
        dispatch_pass: 0,
        ready_pass: 0,
        sent_pass: 0,
        phases: [Metric {
            first: 0,
            last: 0,
            ns: 0,
            calls: 0,
        }; 4],
        pending: [Pending {
            first: 0,
            last: 0,
            calls: 0,
        }; 6],
    };
}
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Pass {
    pub id: u64,
    pub wake: u64,
    pub owner_end: u64,
    pub broker_end: u64,
    pub sleep_begin: u64,
    pub due: u64,
    pub sleep_end: u64,
    pub wait_error: u64,
}
impl Pass {
    const EMPTY: Self = Self {
        id: 0,
        wake: 0,
        owner_end: 0,
        broker_end: 0,
        sleep_begin: 0,
        due: 0,
        sleep_end: 0,
        wait_error: 0,
    };
}
pub(crate) struct Store<const R: usize, const P: usize> {
    pub rows: [Row; R],
    pub row_count: usize,
    pub passes: [Pass; P],
    pub pass_count: usize,
    pub dropped: u64,
    pub foreign: u64,
    pub malformed: u64,
    pub emitted: bool,
    owner: u64,
    done: bool,
    open: usize,
    current: Pass,
    previous: Pass,
    relevant: bool,
}
impl<const R: usize, const P: usize> Store<R, P> {
    pub const fn new() -> Self {
        Self {
            rows: [Row::EMPTY; R],
            row_count: 0,
            passes: [Pass::EMPTY; P],
            pass_count: 0,
            dropped: 0,
            foreign: 0,
            malformed: 0,
            emitted: false,
            owner: 0,
            done: false,
            open: 0,
            current: Pass::EMPTY,
            previous: Pass::EMPTY,
            relevant: false,
        }
    }
    fn owns(&mut self, thread: u64) -> bool {
        if self.owner == 0 || self.emitted {
            return false;
        }
        if self.owner != thread {
            self.foreign = self.foreign.saturating_add(1);
            false
        } else {
            true
        }
    }
    fn index(&self, key: Key) -> Option<usize> {
        self.rows[..self.row_count]
            .iter()
            .position(|r| r.key == key)
    }
    fn selected(key: Key) -> bool {
        key.realm == 2 && ((1280..=1470).contains(&key.id) || (5480..=5880).contains(&key.id))
    }
    fn commit(&mut self, pass: Pass) {
        if pass.id == 0 || self.pass_count > 0 && self.passes[self.pass_count - 1].id >= pass.id {
            return;
        }
        if self.pass_count < P {
            self.passes[self.pass_count] = pass;
            self.pass_count += 1
        } else {
            self.dropped = self.dropped.saturating_add(1)
        }
    }
    pub fn begin(&mut self, thread: u64, now: u64) {
        if !self.owns(thread) {
            return;
        }
        self.current = Pass {
            id: self.current.id.saturating_add(1),
            wake: now,
            ..Pass::EMPTY
        };
        self.relevant = self.open != 0;
    }
    pub fn receive(&mut self, thread: u64, key: Key, begin: u64, end: u64) {
        if !self.owns(thread) || !Self::selected(key) {
            return;
        }
        if begin > end || self.index(key).is_some() {
            self.malformed += 1;
            return;
        }
        if self.row_count == R {
            self.dropped += 1;
            return;
        }
        self.commit(self.previous);
        self.relevant = true;
        self.rows[self.row_count] = Row {
            key,
            receive_begin: begin,
            receive_end: end,
            receive_pass: self.current.id,
            ..Row::EMPTY
        };
        self.row_count += 1;
        self.open += 1;
    }
    pub fn mark(&mut self, thread: u64, key: Key, kind: u8, now: u64, value: i32) {
        if !self.owns(thread) {
            return;
        }
        let Some(i) = self.index(key) else { return };
        let r = &mut self.rows[i];
        match kind {
            0 => r.enqueue = now,
            1 => {
                r.ready = now;
                r.ready_pass = self.current.id;
                r.errno = value
            }
            2 => {
                if !r.sent {
                    r.sent = true;
                    self.open -= 1
                }
                r.sent_pass = self.current.id
            }
            _ => self.malformed += 1,
        }
    }
    pub fn span(&mut self, thread: u64, key: Key, kind: usize, begin: u64, end: u64) {
        if !self.owns(thread) {
            return;
        }
        let Some(i) = self.index(key) else { return };
        if kind >= 4 || begin > end {
            self.malformed += 1;
            return;
        }
        if self.rows[i].sent {
            return;
        }
        let r = &mut self.rows[i];
        let m = &mut r.phases[kind];
        if m.calls == 0 {
            m.first = begin
        }
        m.last = end;
        m.ns = m.ns.saturating_add(end - begin);
        m.calls += 1;
        if kind == 0 && r.dispatch_pass == 0 {
            r.dispatch_pass = self.current.id
        }
    }
    pub fn pending(&mut self, thread: u64, key: Key, kind: usize, now: u64) {
        if !self.owns(thread) {
            return;
        }
        let Some(i) = self.index(key) else { return };
        if kind >= 6 {
            self.malformed += 1;
            return;
        }
        let m = &mut self.rows[i].pending[kind];
        if m.calls == 0 {
            m.first = now
        }
        m.last = now;
        m.calls += 1;
    }
    pub fn sleep_end(&mut self, thread: u64, now: u64, error: u64) {
        if !self.owns(thread) {
            return;
        }
        self.current.sleep_end = now;
        self.current.wait_error = error;
        if self.relevant {
            self.commit(self.current)
        }
        self.previous = self.current;
    }
}
#[cfg(not(test))]
static STORE: dross_rt::Lock<Store<ROWS, PASSES>> = dross_rt::Lock::new(Store::new());
#[cfg(test)]
static STORE: std::sync::Mutex<Store<ROWS, PASSES>> = std::sync::Mutex::new(Store::new());
fn with<T>(f: impl FnOnce(&mut Store<ROWS, PASSES>) -> T) -> T {
    #[cfg(not(test))]
    {
        STORE.with(f)
    }
    #[cfg(test)]
    {
        f(&mut STORE.lock().unwrap())
    }
}
use core::sync::atomic::{AtomicBool, Ordering};
static ENABLED: AtomicBool = AtomicBool::new(false);
#[cfg(not(test))]
pub(crate) fn clock() -> u64 {
    dross_rt::sys::clock()
}
#[cfg(test)]
pub(crate) fn clock() -> u64 {
    use core::sync::atomic::{AtomicU64, Ordering};
    static CLOCK: AtomicU64 = AtomicU64::new(1);
    CLOCK.fetch_add(1, Ordering::Relaxed)
}
#[cfg(not(test))]
fn thread() -> u64 {
    dross_rt::sys::thread_self()
}
#[cfg(test)]
fn thread() -> u64 {
    use core::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    std::thread_local! {static ID:u64=NEXT.fetch_add(1,Ordering::Relaxed);}
    ID.with(|id| *id)
}
pub(crate) fn init() {
    with(|s| {
        if s.owner == 0 {
            s.owner = thread()
        }
    });
    ENABLED.store(true, Ordering::Release)
}
pub(crate) fn receive_clock() -> u64 {
    if ENABLED.load(Ordering::Acquire) {
        clock()
    } else {
        0
    }
}
pub(crate) fn begin(now: u64) {
    if ENABLED.load(Ordering::Acquire) {
        with(|s| s.begin(thread(), now))
    }
}
pub(crate) fn owner_end() {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    let now = clock();
    with(|s| {
        if s.owns(thread()) {
            s.current.owner_end = now
        }
    })
}
pub(crate) fn broker_end() {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    let now = clock();
    with(|s| {
        if s.owns(thread()) {
            s.current.broker_end = now
        }
    })
}
pub(crate) fn sleep_begin(due: u64) {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    let now = clock();
    with(|s| {
        if s.owns(thread()) {
            s.current.sleep_begin = now;
            s.current.due = due
        }
    })
}
pub(crate) fn sleep_end(error: u64) {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    let now = clock();
    let done = with(|s| {
        s.sleep_end(thread(), now, error);
        s.done
    });
    if done {
        ENABLED.store(false, Ordering::Release)
    }
}
pub(crate) fn receive(key: Key, begin: u64) {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    if key.realm == 2 && key.id > 5880 {
        with(|s| {
            if s.owns(thread()) && s.open == 0 {
                s.done = true
            }
        });
        return;
    }
    if !Store::<ROWS, PASSES>::selected(key) {
        return;
    }
    let end = clock();
    with(|s| s.receive(thread(), key, begin, end))
}
pub(crate) fn mark(key: Key, kind: u8, value: i32) {
    if !ENABLED.load(Ordering::Acquire) || !Store::<ROWS, PASSES>::selected(key) {
        return;
    }
    let now = clock();
    with(|s| s.mark(thread(), key, kind, now, value))
}
pub(crate) fn pending(key: Key, kind: usize) {
    if !ENABLED.load(Ordering::Acquire) || !Store::<ROWS, PASSES>::selected(key) {
        return;
    }
    let now = clock();
    with(|s| s.pending(thread(), key, kind, now))
}
pub(crate) struct Span {
    key: Key,
    kind: usize,
    begin: u64,
    _owner: PhantomData<Rc<()>>,
}
pub(crate) fn scope(key: Key, kind: usize) -> Span {
    Span {
        key,
        kind,
        begin: if ENABLED.load(Ordering::Acquire) && Store::<ROWS, PASSES>::selected(key) {
            clock()
        } else {
            0
        },
        _owner: PhantomData,
    }
}
impl Drop for Span {
    fn drop(&mut self) {
        if self.begin == 0 {
            return;
        }
        let end = clock();
        with(|s| s.span(thread(), self.key, self.kind, self.begin, end))
    }
}
#[cfg(test)]
pub(crate) fn test_row(key: Key) -> Option<Row> {
    with(|s| s.index(key).map(|i| s.rows[i]))
}
#[cfg(test)]
pub(crate) fn test_disable() {
    ENABLED.store(false, Ordering::Release);
    with(|s| s.owner = 0)
}
const CHUNK: usize = 720;
const PRINT_BUDGET: usize = 192 * 1024;
fn relative(value: u64, base: u64) -> u64 {
    if value == 0 {
        0
    } else {
        value
            .checked_sub(base)
            .and_then(|n| n.checked_add(1))
            .unwrap_or(u64::MAX)
    }
}
pub(crate) fn row_values(r: Row) -> [u64; 48] {
    let mut v = [0; 48];
    v[..14].copy_from_slice(&[
        1,
        r.key.realm,
        r.key.id,
        r.key.op as u64,
        r.receive_begin,
        relative(r.receive_end, r.receive_begin),
        relative(r.enqueue, r.receive_begin),
        relative(r.ready, r.receive_begin),
        ((r.errno as i64) << 1 ^ (r.errno as i64) >> 63) as u64,
        u64::from(r.sent),
        r.receive_pass,
        r.dispatch_pass,
        r.ready_pass,
        r.sent_pass,
    ]);
    let mut at = 14;
    for m in r.phases {
        v[at..at + 4].copy_from_slice(&[
            relative(m.first, r.receive_begin),
            relative(m.last, r.receive_begin),
            m.ns,
            m.calls,
        ]);
        at += 4
    }
    for m in r.pending {
        v[at..at + 3].copy_from_slice(&[
            relative(m.first, r.receive_begin),
            relative(m.last, r.receive_begin),
            m.calls,
        ]);
        at += 3
    }
    v
}
pub(crate) fn pass_values(p: Pass) -> [u64; 9] {
    [
        2,
        p.id,
        p.wake,
        relative(p.owner_end, p.wake),
        relative(p.broker_end, p.wake),
        relative(p.sleep_begin, p.wake),
        relative(p.due, p.wake),
        relative(p.sleep_end, p.wake),
        p.wait_error,
    ]
}
pub(crate) fn varint(mut value: u64, mut put: impl FnMut(u8)) {
    while value >= 128 {
        put((value as u8 & 127) | 128);
        value >>= 7
    }
    put(value as u8)
}
pub(crate) fn base64(input: &[u8], out: &mut [u8]) -> usize {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut at = 0;
    for c in input.chunks(3) {
        let a = c[0] as u32;
        let b = c.get(1).copied().unwrap_or(0) as u32;
        let d = c.get(2).copied().unwrap_or(0) as u32;
        let n = a << 16 | b << 8 | d;
        out[at] = A[(n >> 18) as usize];
        out[at + 1] = A[(n >> 12 & 63) as usize];
        out[at + 2] = if c.len() > 1 {
            A[(n >> 6 & 63) as usize]
        } else {
            b'='
        };
        out[at + 3] = if c.len() > 2 {
            A[(n & 63) as usize]
        } else {
            b'='
        };
        at += 4
    }
    at
}
#[cfg(not(test))]
struct Output {
    bytes: [u8; CHUNK],
    len: usize,
    seq: usize,
    printed: usize,
    exhausted: bool,
    hash: sha2::Sha256,
}
#[cfg(not(test))]
impl Output {
    fn new() -> Self {
        use sha2::Digest;
        Self {
            bytes: [0; CHUNK],
            len: 0,
            seq: 0,
            printed: 0,
            exhausted: false,
            hash: sha2::Sha256::new(),
        }
    }
    fn put(&mut self, b: u8) {
        if self.exhausted {
            return;
        }
        self.bytes[self.len] = b;
        self.len += 1;
        if self.len == CHUNK {
            self.flush()
        }
    }
    fn flush(&mut self) {
        if self.len == 0 || self.exhausted {
            return;
        }
        let mut encoded = [0u8; CHUNK / 3 * 4];
        let n = base64(&self.bytes[..self.len], &mut encoded);
        if self.printed + n + 96 > PRINT_BUDGET {
            self.exhausted = true;
            return;
        }
        use sha2::Digest;
        self.hash.update(&self.bytes[..self.len]);
        dross_rt::println!(
            "owner-latency-bin: {},{}",
            self.seq,
            core::str::from_utf8(&encoded[..n]).unwrap()
        );
        self.printed += n + 96;
        self.seq += 1;
        self.len = 0
    }
}
/// Emit only after the existing renderer retirement proof. Varints/base64 keep
/// the complete bounded stream below the unchanged kernel log burst budget.
pub(crate) fn emit(realm: u64) {
    if realm != 2 {
        return;
    }
    let header = with(|s| {
        if !s.owns(thread()) {
            return None;
        }
        s.emitted = true;
        Some((s.row_count, s.pass_count, s.dropped, s.foreign, s.malformed))
    });
    let Some((rows, passes, dropped, foreign, malformed)) = header else {
        return;
    };
    #[cfg(not(test))]
    {
        dross_rt::println!(
            "owner-latency: version=1 source={} realm=2 rows={rows} passes={passes} dropped={dropped} foreign={foreign} malformed={malformed} capacity={ROWS}/{PASSES}",
            option_env!("DROSS_SOURCE_SHA").unwrap_or("unrecorded")
        );
        let mut out = Output::new();
        for i in 0..rows {
            let r = with(|s| s.rows[i]);
            for v in row_values(r) {
                varint(v, |b| out.put(b))
            }
        }
        for i in 0..passes {
            let p = with(|s| s.passes[i]);
            for v in pass_values(p) {
                varint(v, |b| out.put(b))
            }
        }
        out.flush();
        use sha2::Digest;
        let digest = out.hash.finalize();
        let mut hex = [0u8; 64];
        for (i, b) in digest.iter().enumerate() {
            hex[i * 2] = b"0123456789abcdef"[(b >> 4) as usize];
            hex[i * 2 + 1] = b"0123456789abcdef"[(b & 15) as usize]
        }
        dross_rt::println!(
            "owner-latency-end: chunks={} exhausted={} sha256={}",
            out.seq,
            u8::from(out.exhausted),
            core::str::from_utf8(&hex).unwrap()
        );
    }
    #[cfg(test)]
    let _ = (rows, passes, dropped, foreign, malformed);
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codec_values_are_bounded_and_known_vectors_are_exact() {
        let mut bytes = alloc::vec::Vec::new();
        for value in [0, 127, 128, u64::MAX] {
            varint(value, |b| bytes.push(b))
        }
        assert_eq!(&bytes[..4], &[0, 127, 128, 1]);
        assert_eq!(bytes.len(), 14);
        let mut output = [0; 8];
        assert_eq!(base64(b"Man", &mut output), 4);
        assert_eq!(&output[..4], b"TWFu");
        assert_eq!(base64(b"M", &mut output), 4);
        assert_eq!(&output[..4], b"TQ==");
        assert_eq!(row_values(Row::EMPTY).len(), 48);
        assert_eq!(pass_values(Pass::EMPTY).len(), 9);
        assert!(CHUNK / 3 * 4 + 96 < 8192);
        assert!(PRINT_BUDGET + 65536 <= 262144);
    }
    #[test]
    fn causal_passes_and_foreign_thread_are_explicit() {
        let mut s = Store::<4, 8>::new();
        s.owner = 7;
        let k = Key {
            realm: 2,
            id: 1365,
            op: 15,
        };
        s.begin(7, 10);
        s.current.sleep_begin = 11;
        s.current.due = 21;
        s.sleep_end(7, 22, 1);
        s.begin(7, 23);
        s.receive(7, k, 24, 25);
        s.mark(7, k, 0, 26, 0);
        s.current.sleep_begin = 27;
        s.current.due = 37;
        s.sleep_end(7, 38, 1);
        s.begin(7, 39);
        s.span(7, k, 0, 40, 42);
        s.mark(7, k, 1, 43, 0);
        s.span(7, k, 2, 44, 45);
        s.span(7, k, 3, 46, 47);
        s.mark(7, k, 2, 48, 0);
        s.current.sleep_begin = 49;
        s.sleep_end(7, 60, 1);
        assert_eq!(
            (
                s.rows[0].receive_pass,
                s.rows[0].dispatch_pass,
                s.rows[0].sent_pass
            ),
            (2, 3, 3)
        );
        assert_eq!(s.pass_count, 3);
        assert_eq!(s.rows[0].phases[0].ns, 2);
        s.span(8, k, 0, 61, 90);
        assert_eq!(s.foreign, 1);
        assert_eq!(s.rows[0].phases[0].ns, 2);
    }
    #[test]
    fn bounds_duplicates_and_missing_windows_fail_visibly() {
        let mut s = Store::<1, 1>::new();
        s.owner = 1;
        s.begin(1, 1);
        let k = Key {
            realm: 2,
            id: 1365,
            op: 22,
        };
        s.receive(1, k, 2, 3);
        s.receive(1, k, 4, 5);
        assert_eq!(s.malformed, 1);
        s.receive(1, Key { id: 1366, ..k }, 6, 7);
        assert_eq!(s.dropped, 1);
        s.receive(1, Key { id: 2000, ..k }, 8, 9);
        assert_eq!(s.row_count, 1);
        s.commit(Pass {
            id: 1,
            ..Pass::EMPTY
        });
        s.commit(Pass {
            id: 2,
            ..Pass::EMPTY
        });
        assert_eq!(s.dropped, 2);
    }
}
