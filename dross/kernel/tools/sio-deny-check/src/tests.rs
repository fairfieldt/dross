use crate::{
    Error, fixture,
    object::{Entry, Object},
    process::Process,
    resource::{Kind, Resource},
    sio::{control::Controller, core::*},
};
use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::{rights, sio_admac_deny as abi};
pub fn original() -> [u32; WORDS] {
    let mut r = [0; WORDS];
    r[..10].copy_from_slice(&[
        0xff, 0x0f0000ff, 0x0f0000ff, 0x2ff, 0x2ff, 0x2ff, 0xff, 0x0f0000ff, 0x200, 0x76a02,
    ]);
    r[10..22].copy_from_slice(&[
        0xbed01022, 0x31221003, 0x24200101, 0x40010, 0x100, 0x10900000, 0, 0x25040804, 0xe, 2, 2, 0,
    ]);
    r[22..38].copy_from_slice(&[
        1, 1, 0x106, 0x801, 0x301, 0x701, 1, 0x501, 0x201, 0x601, 0x901, 0xa01, 0x301, 0x301,
        0xd06, 0xd01,
    ]);
    r[38..].copy_from_slice(&[
        0, 0, 0, 0x66214, 0x8d21f0, 0x42420, 0x1e490, 0xc0e5b8, 0xc23c84, 0x275f44, 0x125320,
        0x6659d0, 0x553a8, 0x83e294, 0x310570, 0x913240,
    ]);
    r
}
fn index(read: Read) -> usize {
    match read {
        Read::Power(offset) => [
            0x120, 0x1b0, 0x1b8, 0x208, 0x210, 0x218, 0x2b0, 0x1c0, 0x2a8,
        ]
        .iter()
        .position(|&v| v == offset)
        .expect("fixed PMGR word"),
        Read::Shutdown => 9,
        Read::Dart(o) if (0x1000..0x1040).contains(&o) && o % 4 == 0 => {
            22 + (o as usize - 0x1000) / 4
        }
        Read::Dart(o) if (0x1400..0x1440).contains(&o) && o % 4 == 0 => {
            38 + (o as usize - 0x1400) / 4
        }
        Read::Dart(o) => {
            10 + [
                0, 4, 8, 12, 0x80, 0x100, 0x104, 0x170, 0x174, 0x200, 0x208, 0xc00,
            ]
            .iter()
            .position(|&v| v == o)
            .expect("fixed DART word; no DMA/codec/clock access")
        }
    }
}

#[derive(Clone)]
pub struct Bus {
    pub state: Arc<spin::Mutex<State>>,
}
pub struct State {
    pub raw: [u32; WORDS],
    pub now: u64,
    pub targets: Vec<String>,
    pub calls: usize,
}
impl Bus {
    fn new() -> Self {
        Self {
            state: Arc::new(spin::Mutex::new(State {
                raw: original(),
                now: 10,
                targets: Vec::new(),
                calls: 0,
            })),
        }
    }
}
impl Io for Bus {
    fn now(&mut self) -> u64 {
        let mut s = self.state.lock();
        s.now += 100;
        s.now
    }
    fn read(&mut self, r: Read) -> Result<u32, ()> {
        let v = {
            let mut s = self.state.lock();
            let i = index(r);
            if i == 14 {
                s.raw[i] &= !(1 << 31)
            }
            if matches!(r, Read::Dart(_)) {
                s.targets.push(format!("read:{r:?}"))
            }
            s.calls += 1;
            s.raw[i]
        };
        fixture::io_point();
        Ok(v)
    }
    fn store(&mut self, v: Store) -> Result<(), ()> {
        {
            let mut s = self.state.lock();
            s.targets.push(format!("store:{v:?}"));
            match v {
                Store::DenySid2 => s.raw[24] = 0,
                Store::FlushSid2 => {
                    assert_eq!(s.raw[24], 0);
                    s.raw[14] = 0x102
                }
                Store::EnableSid2Preserving { expected } => {
                    assert_eq!(s.raw[24], 0);
                    assert_eq!(s.raw[21], expected);
                    s.raw[21] = expected | 4
                }
            }
            s.calls += 1;
        }
        fixture::io_point();
        Ok(())
    }
    fn barrier(&mut self, v: Barrier) -> Result<(), ()> {
        {
            let mut s = self.state.lock();
            s.targets.push(format!("barrier:{v:?}"));
            s.calls += 1;
        }
        fixture::io_point();
        Ok(())
    }
}
fn setup() -> (&'static Controller<Bus>, Arc<Process>, u32, Bus) {
    *fixture::HOOK.lock() = None;
    *fixture::IO_HOOK.lock() = None;
    crate::cpu::set(0);
    let bus = Bus::new();
    let c = Box::leak(Box::new(Controller::new(
        bus.clone(),
        Box::leak(Box::new(FaultLatch::new())),
    )));
    *fixture::ACTIVE.lock() = Some(c);
    let p = Process::new();
    let h = p
        .handles
        .lock()
        .insert(Entry::with_rights(
            Object::Resource(Arc::new(Resource {
                kind: Kind::SioAdmacDeny,
                base: abi::SCOPE,
                size: 1,
            })),
            rights::READ | rights::WRITE | rights::TRANSFER,
        ))
        .unwrap();
    (c, p, h, bus)
}
fn finish(c: &Controller<Bus>, p: &Arc<Process>, h: u32, e: u64) {
    for _ in 0..250 {
        if c.request(p, h, abi::ADVANCE, e).unwrap() == Phase::DenyRetained as u64 {
            return;
        }
    }
    panic!("did not complete")
}
#[test]
fn hallow_inherited_sid2_bypass_selectors_deny_and_read_back_identically() {
    for before in [0x006, 0x106] {
        let (controller, process, handle, bus) = setup();
        bus.state.lock().raw[24] = before;
        let epoch = controller.request(&process, handle, abi::CLAIM, 0).unwrap();
        finish(controller, &process, handle, epoch);
        let result = controller.query(&process, handle, epoch).unwrap();
        assert_eq!(result.phase, Phase::DenyRetained as u64);
        assert_eq!(result.before[24], before);
        assert_eq!(result.observed[24], 0);
    }
    for invalid in [0, 0x86, 0x186, 0x206, 0x107, 0x104, 0x04] {
        let mut before = original();
        before[24] = invalid;
        assert!(crate::sio::core::fixture_validate(&before, false).is_err());
        assert!(apple_pmgr::deny_admission::first(&before, false).is_some());
    }
}

#[test]
fn actual_controller_claim_advance_query_and_resource_bounds() {
    let (c, p, h, b) = setup();
    let e = c.request(&p, h, abi::CLAIM, 0).unwrap();
    assert_eq!(e, 1);
    assert_eq!(
        p.handles.lock().get(h).unwrap().rights,
        rights::READ | rights::WRITE
    );
    finish(c, &p, h, e);
    let s = c.query(&p, h, e).unwrap();
    assert_eq!(s.phase, Phase::DenyRetained as u64);
    assert_eq!(s.error, 0);
    assert_eq!(s.before, original());
    assert_eq!(s.observed[24], 0);
    assert_eq!(s.observed[21], 4);
    assert_eq!(abi::Snapshot::decode(&s.encode()), Some(s));
    assert_eq!(
        b.state
            .lock()
            .targets
            .iter()
            .filter(|v| v.starts_with("store"))
            .count(),
        4
    );
    assert!(c.request(&p, h, abi::CLAIM, 0).is_err());
    let r = Resource {
        kind: Kind::SioAdmacDeny,
        base: abi::SCOPE,
        size: 1,
    };
    assert_eq!(r.sub(abi::SCOPE, 1).err(), Some(Error::AccessDenied));
    for (base, size) in [(abi::SCOPE, 2), (0, 1), (abi::SCOPE + 1, 1)] {
        assert_eq!(
            Resource {
                kind: Kind::SioAdmacDeny,
                base,
                size
            }
            .sio_admac_deny_scope(),
            Err(Error::AccessDenied)
        );
    }
}
#[test]
fn wrong_cpu_and_denied_rights_reject_before_any_device_or_binding_change() {
    for op in [abi::CLAIM, abi::ADVANCE] {
        let (c, p, h, b) = setup();
        crate::cpu::set(1);
        assert_eq!(c.request(&p, h, op, 0), Err(Error::AccessDenied));
        assert_eq!(c.query(&p, h, 1).err(), Some(Error::AccessDenied));
        assert_eq!(b.state.lock().calls, 0);
        crate::cpu::set(0);
        assert_eq!(c.request(&p, h, abi::CLAIM, 0), Ok(1));
    }
    let (c, p, h, b) = setup();
    p.handles.lock().get_mut(h).unwrap().rights = rights::READ;
    assert_eq!(c.request(&p, h, abi::CLAIM, 0), Err(Error::AccessDenied));
    assert_eq!(b.state.lock().calls, 0);
}
#[test]
fn exact_process_resource_and_slot_wrong_public_epochs_never_poison() {
    let (c, p, h, _) = setup();
    let e = c.request(&p, h, abi::CLAIM, 0).unwrap();
    for raw in [0, 2, u64::MAX] {
        assert!(c.request(&p, h, abi::ADVANCE, raw).is_err());
        assert!(c.query(&p, h, raw).is_err());
    }
    let other = Process::new();
    let copy = p.handles.lock().get(h).unwrap().clone();
    let oh = other.handles.lock().insert(copy.clone()).unwrap();
    assert_eq!(
        c.request(&other, oh, abi::ADVANCE, e),
        Err(Error::AccessDenied)
    );
    let hh = p.handles.lock().insert(copy).unwrap();
    assert_eq!(c.request(&p, hh, abi::ADVANCE, e), Err(Error::AccessDenied));
    finish(c, &p, h, e);
}
#[test]
fn pending_guess_does_not_poison_claim_and_actual_close_in_claim_gap_is_permanent() {
    for close in [false, true] {
        let (c, p, h, b) = setup();
        *fixture::HOOK.lock() = Some(Box::new(move |point, p, h| {
            if point == 2 {
                assert!(p.handles.try_lock().is_some());
                for raw in [0, 1, 2, u64::MAX] {
                    assert!(c.request(p, h, abi::ADVANCE, raw).is_err());
                }
                if close {
                    crate::syscall::close_handle(p, h).unwrap();
                }
            }
        }));
        let result = c.request(&p, h, abi::CLAIM, 0);
        *fixture::HOOK.lock() = None;
        if close {
            assert!(result.is_err());
            assert_eq!(b.state.lock().calls, 0);
            assert!(c.request(&p, h, abi::ADVANCE, 1).is_err());
        } else {
            let e = result.unwrap();
            finish(c, &p, h, e);
        }
    }
}
#[test]
fn actual_process_dying_reserving_claim_published_and_validated_advance_gaps() {
    for stage in [0, 1, 2, 3, 4] {
        let (c, p, h, b) = setup();
        if stage == 0 {
            p.begin_dying();
            assert!(c.request(&p, h, abi::CLAIM, 0).is_err());
            continue;
        }
        if stage <= 2 {
            *fixture::HOOK.lock() = Some(Box::new(move |n, p, _| {
                if n == stage {
                    p.begin_dying();
                }
            }));
            assert!(c.request(&p, h, abi::CLAIM, 0).is_err());
            *fixture::HOOK.lock() = None;
            assert_eq!(b.state.lock().calls, 0);
        } else {
            let e = c.request(&p, h, abi::CLAIM, 0).unwrap();
            *fixture::HOOK.lock() = Some(Box::new(move |n, p, _| {
                if n == stage {
                    p.begin_dying();
                }
            }));
            assert!(c.request(&p, h, abi::ADVANCE, e).is_err());
            *fixture::HOOK.lock() = None;
            let s = c.query(&p, h, e).unwrap();
            assert_eq!(s.phase, Phase::FaultRetained as u64);
            let calls = b.state.lock().calls;
            assert!(c.request(&p, h, abi::ADVANCE, e).is_err());
            assert_eq!(calls, b.state.lock().calls);
        }
    }
}
#[test]
fn actual_handle_close_during_io_or_final_success_retains_and_suppresses_receipt() {
    for stage in [0, 4] {
        let (c, p, h, b) = setup();
        let e = c.request(&p, h, abi::CLAIM, 0).unwrap();
        let p2 = p.clone();
        let once = Arc::new(AtomicBool::new(false));
        let done = once.clone();
        if stage == 0 {
            *fixture::IO_HOOK.lock() = Some(Box::new(move || {
                if !done.swap(true, Ordering::AcqRel) {
                    crate::syscall::close_handle(&p2, h).unwrap();
                }
            }));
        } else {
            *fixture::HOOK.lock() = Some(Box::new(move |n, p, h| {
                if n == stage && !done.swap(true, Ordering::AcqRel) {
                    crate::syscall::close_handle(p, h).unwrap();
                }
            }));
        }
        assert!(c.request(&p, h, abi::ADVANCE, e).is_err());
        *fixture::HOOK.lock() = None;
        *fixture::IO_HOOK.lock() = None;
        assert!(once.load(Ordering::Acquire));
        let calls = b.state.lock().calls;
        assert!(c.request(&p, h, abi::ADVANCE, e).is_err());
        assert_eq!(calls, b.state.lock().calls);
        // A reused numeric handle with another exact Resource cannot reopen the epoch.
        let fresh = p
            .handles
            .lock()
            .insert(Entry::with_rights(
                Object::Resource(Arc::new(Resource {
                    kind: Kind::SioAdmacDeny,
                    base: abi::SCOPE,
                    size: 1,
                })),
                rights::READ | rights::WRITE | rights::TRANSFER,
            ))
            .unwrap();
        assert_eq!(fresh, h);
        assert!(c.request(&p, fresh, abi::CLAIM, 0).is_err());
        assert!(c.request(&p, fresh, abi::ADVANCE, e).is_err());
    }
}
#[test]
fn shared_irq_before_claim_during_action_or_late_after_success_never_acks_or_reopens() {
    for stage in [0, 1, 2] {
        let (c, p, h, b) = setup();
        if stage == 0 {
            c.fault(769, 11);
            assert!(c.request(&p, h, abi::CLAIM, 0).is_err());
            assert_eq!(b.state.lock().calls, 0);
            continue;
        }
        let e = c.request(&p, h, abi::CLAIM, 0).unwrap();
        if stage == 1 {
            *fixture::IO_HOOK.lock() = Some(Box::new(move || c.fault(769, 12)));
            assert!(c.request(&p, h, abi::ADVANCE, e).is_err());
            *fixture::IO_HOOK.lock() = None;
        } else {
            finish(c, &p, h, e);
            c.fault(760, 13);
            c.fault(769, 14);
        }
        let s = c.query(&p, h, e).unwrap();
        assert_eq!(s.phase, Phase::FaultRetained as u64);
        assert_eq!(s.irq_source, if stage == 1 { 769 } else { 760 });
        assert_eq!(s.irq_seen, 1);
        assert_eq!(s.error, Fault::Irq as u64 + 1);
        assert_eq!(s.irq_duplicate, if stage == 1 { 0 } else { 1 });
        let calls = b.state.lock().calls;
        assert!(c.request(&p, h, abi::ADVANCE, e).is_err());
        assert_eq!(calls, b.state.lock().calls);
        assert_eq!(b.state.lock().raw[15], original()[15]);
    }
}
#[test]
fn actual_last_thread_exit_uses_same_permanent_death_hook() {
    let (c, p, h, b) = setup();
    let e = c.request(&p, h, abi::CLAIM, 0).unwrap();
    p.thread_exited(&crate::sched::Thread);
    assert!(p.is_dying());
    assert!(c.request(&p, h, abi::ADVANCE, e).is_err());
    assert_eq!(b.state.lock().calls, 0);
}

#[test]
fn actual_typed_syscall_handler_checks_operands_cpu_and_copies_exact_readonly_receipt() {
    let (c, p, h, b) = setup();
    assert_eq!(dross_abi::sys::SIO_ADMAC_DENY, 118);
    assert_ne!(dross_abi::sys::AUDIO_CUTOFF, dross_abi::sys::SIO_ADMAC_DENY);
    for a in [
        [h as u64, 0, 0, 0, 0, 1],
        [h as u64, 0, 0, 1, 0, 0],
        [h as u64, 99, 0, 0, 0, 0],
        [h as u64, 2, 1, 0, 535, 0],
        [u64::MAX, 0, 0, 0, 0, 0],
    ] {
        assert!(crate::syscall::call(&p, a).is_err());
    }
    assert_eq!(b.state.lock().calls, 0);
    crate::cpu::set(1);
    assert_eq!(
        crate::syscall::call(&p, [h as u64, 0, 0, 0, 0, 0]),
        Err(Error::AccessDenied)
    );
    crate::cpu::set(0);
    let e = crate::syscall::call(&p, [h as u64, 0, 0, 0, 0, 0]).unwrap();
    let mut out = [0; abi::Snapshot::BYTES];
    assert_eq!(
        crate::syscall::call(
            &p,
            [h as u64, 2, e, out.as_mut_ptr() as u64, out.len() as u64, 0]
        ),
        Ok(Phase::Before as u64)
    );
    assert_eq!(abi::Snapshot::decode(&out).unwrap().epoch, e);
    assert_eq!(b.state.lock().calls, 0);
    finish(c, &p, h, e);
}
#[test]
fn actual_native_volatile_views_over_ram_preserve_every_non_sid2_word() {
    let mut power = Box::new([0u32; 1024]);
    let mut gpio = Box::new([0u32; 1024]);
    let mut dart = Box::new([0u32; 2048]);
    let before = original();
    for (i, o) in [
        0x120, 0x1b0, 0x1b8, 0x208, 0x210, 0x218, 0x2b0, 0x1c0, 0x2a8,
    ]
    .into_iter()
    .enumerate()
    {
        power[o / 4] = before[i]
    }
    gpio[88] = before[9];
    for (o, v) in [
        0, 4, 8, 12, 0x80, 0x100, 0x104, 0x170, 0x174, 0x200, 0x208, 0xc00,
    ]
    .into_iter()
    .zip(&before[10..22])
    {
        dart[o / 4] = *v
    }
    for sid in 0..16 {
        dart[0x1000 / 4 + sid] = before[22 + sid];
        dart[0x1400 / 4 + sid] = before[38 + sid];
    }
    let untouched = *dart;
    let mut io = crate::native_test::views(
        power.as_ptr() as u64,
        gpio.as_ptr() as u64,
        dart.as_ptr() as u64,
    );
    let latch = FaultLatch::new();
    let mut engine = Engine::new();
    let owner = Principal {
        process: 7,
        incarnation: 11,
    };
    let e = unsafe { engine.claim_after_containment(owner, 0).unwrap() };
    for _ in 0..250 {
        if engine.advance(owner, e, &mut io, &latch).unwrap() == Phase::DenyRetained {
            break;
        }
    }
    assert_eq!(engine.phase(), Phase::DenyRetained);
    for i in 0..2048 {
        assert_eq!(
            dart[i],
            match i {
                0x20 => 0x102,
                0x300 => 4,
                0x402 => 0,
                _ => untouched[i],
            },
            "word{i}"
        );
    }
    assert_eq!(power[0x2a8 / 4], 0x200);
    assert_eq!(gpio[88], 0x76a02);
    assert!(io.read(Read::Dart(0x1040)).is_err());
    assert!(io.read(Read::Power(0x300)).is_err());
    assert!(
        io.store(Store::EnableSid2Preserving { expected: 1 })
            .is_err()
    );
}
#[test]
fn close_or_irq_during_actual_guard_cannot_reach_next_dart_store() {
    for irq in [false, true] {
        let (c, p, h, b) = setup();
        let e = c.request(&p, h, abi::CLAIM, 0).unwrap();
        while c.query(&p, h, e).unwrap().phase != Phase::Deny as u64 {
            c.request(&p, h, abi::ADVANCE, e).unwrap();
        }
        let targets = b.state.lock().targets.len();
        let p2 = p.clone();
        let once = Arc::new(AtomicBool::new(false));
        let done = once.clone();
        *fixture::IO_HOOK.lock() = Some(Box::new(move || {
            if !done.swap(true, Ordering::AcqRel) {
                if irq {
                    c.fault(769, 22)
                } else {
                    crate::syscall::close_handle(&p2, h).unwrap();
                }
            }
        }));
        assert!(c.request(&p, h, abi::ADVANCE, e).is_err());
        *fixture::IO_HOOK.lock() = None;
        assert!(once.load(Ordering::Acquire));
        assert_eq!(
            b.state.lock().targets.len(),
            targets,
            "permanent cancellation precedes denied target access"
        );
        assert_eq!(b.state.lock().raw[24], 0x106);
    }
}

#[test]
fn actual_native_reserves_and_latches_early_irq_before_mmio_views_publish() {
    let (_, p, h, _) = setup();
    assert!(!crate::native_test::event(769));
    assert!(crate::native_test::registered_claim(&p, h).is_err());
    assert_eq!(
        *crate::MAPS.lock(),
        [
            (0x23b700000, 4096),
            (0x23c100000, 4096),
            (0x235004000, 8192)
        ]
    );
    assert_eq!(*crate::MASKS.lock(), [769, 760]);
    assert!(crate::native_test::owns(769));
    assert!(crate::native_test::owns(760));
    assert!(!crate::native_test::owns(782));
    assert!(!crate::native_test::event(782));
}

#[test]
fn published_process_death_inside_guard_stops_io_before_later_loss_hook() {
    let (c, p, h, b) = setup();
    let e = c.request(&p, h, abi::CLAIM, 0).unwrap();
    while c.query(&p, h, e).unwrap().phase != Phase::Deny as u64 {
        c.request(&p, h, abi::ADVANCE, e).unwrap();
    }
    let before = b.state.lock().targets.len();
    let dying = p.clone();
    // Exact flag publication, deliberately before platform callbacks: models an
    // earlier cutoff hook delaying the eventual SIO callback after begin_dying.
    *fixture::IO_HOOK.lock() = Some(Box::new(move || {
        dying.dying.store(true, Ordering::Release);
    }));
    assert_eq!(c.request(&p, h, abi::ADVANCE, e), Err(Error::PeerClosed));
    *fixture::IO_HOOK.lock() = None;
    assert_eq!(b.state.lock().targets.len(), before);
    assert_eq!(b.state.lock().raw[24], 0x106);
    assert_eq!(
        c.query(&p, h, e).unwrap().error,
        Fault::OwnerLost as u64 + 1
    );
}

// A coupled test uses the actual kernel controller and the actual PMGR deny
// loop. Its wrong values are injected CPU fixtures, not Native81 measurements.
#[cfg(test)]
struct DenyDiagnosticOps {
    c: &'static Controller<Bus>,
    p: Arc<Process>,
    h: u32,
    bus: Bus,
    advances: usize,
    queries: usize,
    fail_phase: u64,
    word: usize,
    value: u32,
    changed: bool,
}
#[cfg(test)]
impl apple_pmgr::muted_deny::Ops for DenyDiagnosticOps {
    fn clock(&mut self) -> u64 {
        100
    }
    fn claim(&mut self, h: u32) -> Result<u64, Error> {
        assert_eq!(h, self.h);
        self.c.request(&self.p, h, abi::CLAIM, 0)
    }
    fn info(&mut self, _: u32) -> Result<[u64; 6], Error> {
        Ok([
            8,
            (rights::READ | rights::WRITE) as u64,
            1,
            12,
            0,
            abi::SCOPE,
        ])
    }
    fn advance(&mut self, h: u32, e: u64) -> Result<u64, Error> {
        if !self.changed && self.fail_phase == 1 {
            self.bus.state.lock().raw[self.word] = self.value;
            self.changed = true;
        }
        self.advances += 1;
        let result = self.c.request(&self.p, h, abi::ADVANCE, e);
        if result == Ok(self.fail_phase) && !self.changed {
            self.bus.state.lock().raw[self.word] = self.value;
            self.changed = true;
        }
        result
    }
    fn query(&mut self, h: u32, e: u64) -> Result<abi::Snapshot, Error> {
        self.queries += 1;
        self.c.query(&self.p, h, e)
    }
}
#[test]
fn actual_kernel_first_scan_refusal_is_explained_without_retry_or_enrollment() {
    use apple_pmgr::{
        deny_admission::Rule,
        diagnostic::{Diagnostic, Site},
    };
    for (word, value, rule) in [
        (10, 0, Rule::Parameters),
        (16, 0x80, Rule::ErrorMaskZero),
        (24, 0, Rule::Sid2Tcr),
        (40, 2, Rule::Sid2TtbrZero),
        (41, 1, Rule::InheritedTtbrInvalid),
    ] {
        let (c, p, h, bus) = setup();
        let mut io = DenyDiagnosticOps {
            c,
            p,
            h,
            bus,
            advances: 0,
            queries: 0,
            fail_phase: 1,
            word,
            value,
            changed: false,
        };
        let mut d = Diagnostic::default();
        assert!(apple_pmgr::muted_deny::run(h, 100_000_000, &mut d, &mut io).is_err());
        assert_eq!((io.advances, io.queries), (54, 1));
        assert_eq!(
            (d.site, d.advance_phase, d.phase, d.error, d.attempted_store),
            (Site::DenyAdvance, 1, 12, 5, 0)
        );
        assert_eq!(d.call_error, Error::Busy as u64);
        assert_eq!(d.irq_seen, 0);
        let m = d.cached_admission().unwrap();
        assert_eq!((m.rule, m.word, m.raw), (rule, word, value));
        assert_eq!(
            Diagnostic::decode(&d.encode()).unwrap().cached_admission(),
            Some(m)
        );
        let snapshot = io.c.query(&io.p, h, 1).unwrap();
        assert_eq!(snapshot.before, [0; 54]);
        assert_eq!(snapshot.observed[word], value);
        let before = io.bus.state.lock().targets.clone();
        assert!(!before.iter().any(|v| v.starts_with("store:")));
        assert!(io.c.request(&io.p, h, abi::ADVANCE, 1).is_err());
        assert_eq!(
            io.bus.state.lock().targets,
            before,
            "retained refusal cannot read/store again"
        );
    }
}
#[test]
fn actual_second_and_final_scan_explanations_use_the_right_masked_expected_value() {
    for phase in [2, 10] {
        let (c, p, h, bus) = setup();
        let mut io = DenyDiagnosticOps {
            c,
            p,
            h,
            bus,
            advances: 0,
            queries: 0,
            fail_phase: phase,
            word: 16,
            value: 0x400,
            changed: false,
        };
        let mut d = apple_pmgr::diagnostic::Diagnostic::default();
        assert!(apple_pmgr::muted_deny::run(h, 100_000_000, &mut d, &mut io).is_err());
        assert_eq!(io.queries, 1);
        assert_eq!(d.advance_phase, phase);
        assert_eq!(d.error, 5);
        let m = d.cached_admission().unwrap();
        assert_eq!((m.word, m.expected, m.raw), (16, 0, 0x400));
    }
}
#[test]
fn cached_admission_decoder_agrees_with_actual_unchanged_validator_for_every_bit() {
    use apple_pmgr::deny_admission::first;
    for after in [false, true] {
        let mut accepted = original();
        if after {
            accepted[14] = 0x102;
            accepted[21] = 4;
            accepted[24] = 0;
        }
        assert_eq!(crate::sio::core::fixture_validate(&accepted, after), Ok(()));
        assert_eq!(first(&accepted, after), None);
        for i in 0..54 {
            for bit in 0..32 {
                let mut v = accepted;
                v[i] ^= 1 << bit;
                let rejection = crate::sio::core::fixture_validate(&v, after).is_err();
                assert_eq!(
                    first(&v, after).is_some(),
                    rejection,
                    "after={after} word={i} bit={bit}"
                );
                if let Some(m) = first(&v, after) {
                    assert_ne!(v[m.word] & m.mask, m.expected);
                    assert_eq!(m.raw, v[m.word]);
                }
            }
        }
        // The dedicated SID2 TTBR predicate precedes the inherited-valid scan.
        let mut v = accepted;
        v[38] = 1;
        v[40] = 2;
        assert_eq!(first(&v, after).unwrap().word, 40);
    }
}

#[test]
fn actual_partial_guard_refusal_never_claims_a_full_cached_admission_frame() {
    for (word, value) in [(0, 0), (8, 0x2ff), (9, 0x76a03)] {
        let (c, p, h, bus) = setup();
        let mut io = DenyDiagnosticOps {
            c,
            p,
            h,
            bus,
            advances: 0,
            queries: 0,
            fail_phase: 1,
            word,
            value,
            changed: false,
        };
        let mut d = apple_pmgr::diagnostic::Diagnostic::default();
        assert!(apple_pmgr::muted_deny::run(h, 100_000_000, &mut d, &mut io).is_err());
        assert_eq!(io.queries, 1);
        assert_eq!(d.error, 10);
        assert!(io.advances < 54);
        assert!(d.cached_admission().is_none());
        assert_eq!(d.flags & 2, 0);
        assert!(
            !io.bus
                .state
                .lock()
                .targets
                .iter()
                .any(|v| v.starts_with("store:"))
        );
    }
}
