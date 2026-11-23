// SPDX-License-Identifier: GPL-2.0-or-later
//! QEMU-only kernel integration fixture. Uses the actual Controller, Process,
//! HandleTable, close_handle, begin_dying/kill and timer-entry wrappers. Its
//! actuator is typed ordinary RAM with no physical address or MMIO constructor.
//! It is not native GPIO/codec/IRQ-latency qualification.
use super::{
    control::{Controller, Mode},
    core::{self as model, Actuator, Core, Epoch, QualifiedLimits},
    low::{Low, LowActuator, LowWrite},
};
use crate::{
    object::{Entry, Object},
    process::Process,
    resource::{Kind, Resource},
};
use ::core::sync::atomic::{AtomicU64, Ordering};
use alloc::{string::String, sync::Arc, vec::Vec};
use dross_abi::{Error, audio_cutoff as abi, rights};
static ENABLED: ::core::sync::atomic::AtomicBool = ::core::sync::atomic::AtomicBool::new(false);
static LOW: spin::Once<Controller<Ram>> = spin::Once::new();
static OWNER: spin::Once<Controller<Ram>> = spin::Once::new();
static CLOSE_OWNER: spin::Once<Controller<Ram>> = spin::Once::new();
static EXIT_OWNER: spin::Once<Controller<Ram>> = spin::Once::new();
static PROGRESS: spin::Once<Arc<crate::memory::Memory>> = spin::Once::new();
static PROGRESS_VA: AtomicU64 = AtomicU64::new(0);
static RACE_RESOURCE: AtomicU64 = AtomicU64::new(0);
static RACE_ARMED: ::core::sync::atomic::AtomicBool = ::core::sync::atomic::AtomicBool::new(false);
static CASES: spin::Once<Vec<Controller<Ram>>> = spin::Once::new();
static RAN: ::core::sync::atomic::AtomicBool = ::core::sync::atomic::AtomicBool::new(false);
static POINT: AtomicU64 = AtomicU64::new(0);
static ACTION: AtomicU64 = AtomicU64::new(0);
static HOOK_PRINCIPAL: AtomicU64 = AtomicU64::new(0);
static PROBE_CASE: AtomicU64 = AtomicU64::new(u64::MAX);
pub const RESERVING: u64 = 1;
pub const CLAIM_PUBLISHED: u64 = 2;
pub const OP_VALIDATED: u64 = 3;
const CLOSE: u64 = 1;
const KILL: u64 = 2;
const PUBLISH_DEATH: u64 = 3;
const PROBE_PENDING: u64 = 4;
pub struct Ram {
    high: bool,
    lows: u64,
    highs: u64,
}
impl Ram {
    fn new() -> Self {
        Self {
            high: false,
            lows: 0,
            highs: 0,
        }
    }
}
impl Actuator for Ram {
    fn now_ns(&mut self) -> u64 {
        crate::time::now_ns()
    }
    fn home_cpu(&self) -> bool {
        crate::cpu::index() == 0
    }
    fn read_latch(&mut self) -> Result<bool, model::Error> {
        Ok(self.high)
    }
    fn set_latch(&mut self, high: bool) -> Result<(), model::Error> {
        self.high = high;
        if high {
            self.highs += 1;
            high_point()?;
        } else {
            self.lows += 1
        }
        Ok(())
    }
    fn arm_by(&mut self, n: u64) -> Result<(), model::Error> {
        super::native::arm_timer(n)
    }
}
impl LowActuator for Ram {
    fn force_low(&mut self) -> Result<LowWrite, model::Error> {
        let started_ns = crate::time::now_ns();
        let pin_before = 0x76a02 | u32::from(self.high);
        self.set_latch(false)?;
        Ok(LowWrite {
            started_ns,
            completed_ns: crate::time::now_ns(),
            pin_before,
            pin_after: 0x76a02,
            power_before: 255,
            power_after: 255,
        })
    }
    fn counts(&self) -> (u64, u64) {
        (self.lows, self.highs)
    }
}
fn owner_at(scope: u64) -> Controller<Ram> {
    // Synthetic limits qualify only the RAM Core on this fixture. This branch
    // cannot construct Native or boot on Apple and supplies no native profile.
    let synthetic = QualifiedLimits::ram_fixture();
    Controller::new(
        scope,
        abi::FLAG_RAM_ONLY,
        Mode::Protected(Core::new(synthetic)),
        Ram::new(),
    )
}
fn grant(scope: u64) -> Entry {
    Entry::with_rights(
        Object::Resource(Arc::new(Resource {
            kind: Kind::AudioCutoff,
            base: scope,
            size: 1,
        })),
        rights::READ | rights::WRITE | rights::TRANSFER,
    )
}
pub(super) fn resources(fdt: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    let qemu = fdt.find_node("/").is_some_and(|n| {
        n.compatible()
            .is_some_and(|c| c.all().any(|s| s == "linux,dummy-virt"))
    });
    assert!(qemu, "audio cutoff fixture requires exact QEMU board");
    if ENABLED.swap(true, Ordering::AcqRel) {
        return;
    }
    LOW.call_once(|| {
        Controller::new(
            abi::FIXTURE_SCOPE,
            abi::FLAG_LOW_ONLY | abi::FLAG_RAM_ONLY | abi::FLAG_NO_NATIVE_HIGH_PROFILE,
            Mode::Low(Low::new()),
            Ram::new(),
        )
    });
    OWNER.call_once(|| owner_at(abi::FIXTURE_OWNER_SCOPE));
    CLOSE_OWNER.call_once(|| owner_at(abi::FIXTURE_CLOSE_SCOPE));
    EXIT_OWNER.call_once(|| owner_at(abi::FIXTURE_EXIT_SCOPE));
    let progress = PROGRESS
        .call_once(|| Arc::new(crate::memory::Memory::anonymous(4096, false, false).unwrap()));
    PROGRESS_VA.store(crate::mem::virt(progress.page_phys(0)), Ordering::Release);
    CASES.call_once(|| {
        (0..12)
            .map(|_| owner_at(abi::FIXTURE_OWNER_SCOPE))
            .collect()
    });
    let (producer, consumer) = crate::ipc::ChannelEnd::pair();
    producer
        .write(crate::ipc::Message::new(
            b"profile qemu-cutoff-ram-v1\n@cutoff-low\n@cutoff-owner\n@cutoff-close-owner\n@cutoff-exit-owner\n@fixture-progress\n".to_vec(),
            alloc::vec![grant(abi::FIXTURE_SCOPE),grant(abi::FIXTURE_OWNER_SCOPE),grant(abi::FIXTURE_CLOSE_SCOPE),grant(abi::FIXTURE_EXIT_SCOPE),Entry::with_rights(Object::Memory(progress.clone()),rights::READ|rights::MAP|rights::TRANSFER)],
        ))
        .unwrap_or_else(|_| panic!("cutoff fixture descriptor"));
    text.push_str("@hardware/audio-cutoff-fixture\n");
    handles.push(Entry::with_rights(
        Object::Channel(consumer),
        rights::READ | rights::WAIT | rights::TRANSFER | rights::DUPLICATE,
    ));
}
fn resource_scope(p: &Arc<Process>, h: u32) -> Result<u64, Error> {
    let table = p.handles.lock();
    let e = table.get(h)?;
    if e.rights & rights::WRITE == 0 {
        return Err(Error::AccessDenied);
    }
    let Object::Resource(r) = &e.object else {
        return Err(Error::WrongType);
    };
    r.audio_cutoff_scope()
}
pub(super) fn request(
    p: &Arc<Process>,
    h: u32,
    op: u64,
    e: u64,
    f: Option<abi::Feedback>,
) -> Result<u64, Error> {
    if !ENABLED.load(Ordering::Acquire) {
        return Err(Error::NotSupported);
    }
    match resource_scope(p, h)? {
        abi::FIXTURE_SCOPE if op == abi::FIXTURE_RUN && e == 0 && f.is_none() => run(),
        abi::FIXTURE_SCOPE if op == abi::FIXTURE_REPORT_HIGH_CLOSE && e == 0 && f.is_none() => {
            report_high_close()
        }
        abi::FIXTURE_SCOPE if op == abi::FIXTURE_REPORT_EXIT && e == 0 && f.is_none() => {
            let s = EXIT_OWNER.get().unwrap().fixture_snapshot();
            assert_eq!(s.phase, 4);
            assert_eq!(s.armed_deadline_ns, 0);
            assert_eq!(s.high_writes, 1);
            assert!(s.low_writes >= 2);
            assert_eq!(s.reserved[0], 2); // OwnerLost, rather than timer expiry.
            assert!(s.low_completed_ns < s.last_deadline_ns);
            Ok(1)
        }
        abi::FIXTURE_CLOSE_SCOPE if op == abi::FIXTURE_ARM_HIGH_CLOSE && f.is_none() => {
            arm_high_close(p, h, e)
        }
        abi::FIXTURE_SCOPE => LOW.get().unwrap().request(p, h, op, e, f),
        abi::FIXTURE_OWNER_SCOPE => OWNER.get().unwrap().request(p, h, op, e, f),
        abi::FIXTURE_CLOSE_SCOPE => CLOSE_OWNER.get().unwrap().request(p, h, op, e, f),
        abi::FIXTURE_EXIT_SCOPE => EXIT_OWNER.get().unwrap().request(p, h, op, e, f),
        _ => Err(Error::AccessDenied),
    }
}
pub(super) fn query(p: &Arc<Process>, h: u32, e: u64) -> Result<abi::Snapshot, Error> {
    match resource_scope(p, h)? {
        abi::FIXTURE_SCOPE => LOW.get().unwrap().query(p, h, e),
        abi::FIXTURE_OWNER_SCOPE => OWNER.get().unwrap().query(p, h, e),
        abi::FIXTURE_CLOSE_SCOPE => CLOSE_OWNER.get().unwrap().query(p, h, e),
        abi::FIXTURE_EXIT_SCOPE => EXIT_OWNER.get().unwrap().query(p, h, e),
        _ => Err(Error::AccessDenied),
    }
}
pub(super) fn handle_closed(p: &Process, h: u32, e: &Entry) -> Result<(), Error> {
    if let Some(c) = LOW.get() {
        c.handle_closed(p, h, e)?
    }
    if let Some(c) = OWNER.get() {
        c.handle_closed(p, h, e)?
    }
    if let Some(c) = CLOSE_OWNER.get() {
        c.handle_closed(p, h, e)?;
    }
    if let Some(c) = EXIT_OWNER.get() {
        c.handle_closed(p, h, e)?;
    }
    if let Some(cs) = CASES.get() {
        for c in cs {
            c.handle_closed(p, h, e)?
        }
    }
    Ok(())
}
pub(super) fn process_dying(p: &Process) {
    if let Some(c) = LOW.get() {
        c.process_dying(p)
    }
    if let Some(c) = OWNER.get() {
        c.process_dying(p)
    }
    if let Some(c) = CLOSE_OWNER.get() {
        c.process_dying(p);
    }
    if let Some(c) = EXIT_OWNER.get() {
        c.process_dying(p);
    }
    if let Some(cs) = CASES.get() {
        for c in cs {
            c.process_dying(p)
        }
    }
}
pub(super) fn timer_irq(n: u64) {
    if let Some(c) = LOW.get() {
        c.timer(n)
    }
    if let Some(c) = OWNER.get() {
        c.timer(n)
    }
    if let Some(c) = CLOSE_OWNER.get() {
        c.timer(n);
    }
    if let Some(c) = EXIT_OWNER.get() {
        c.timer(n);
    }
    if let Some(cs) = CASES.get() {
        for c in cs {
            c.timer(n)
        }
    }
}
fn hook(p: &Arc<Process>, point: u64, action: u64) {
    HOOK_PRINCIPAL.store(Arc::as_ptr(p) as u64, Ordering::Release);
    ACTION.store(action, Ordering::Release);
    POINT.store(point, Ordering::Release)
}
pub(super) fn point(_scope: u64, point: u64, p: &Arc<Process>, h: u32) {
    if HOOK_PRINCIPAL.load(Ordering::Acquire) != Arc::as_ptr(p) as u64 {
        return;
    }
    if POINT
        .compare_exchange(point, 0, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    match ACTION.load(Ordering::Acquire) {
        CLOSE => {
            crate::syscall::close_handle(p, h).unwrap();
        }
        KILL => p.kill(0),
        // In RESERVING the identity is not published and no actuation occurred.
        // Exercise the actual death-publication function and platform hook.
        // Full kill/handle release follows after claim drops handles.lock.
        PUBLISH_DEATH => {
            assert_eq!(point, RESERVING);
            assert!(p.begin_dying());
        }
        PROBE_PENDING => {
            assert_eq!(point, CLAIM_PUBLISHED);
            let c = &CASES.get().unwrap()[PROBE_CASE.load(Ordering::Acquire) as usize];
            for guessed in [0, 1, 2, u64::MAX] {
                assert_eq!(
                    c.request(p, h, abi::BEGIN_MUTED_INIT, guessed, None),
                    Err(Error::AccessDenied)
                );
                let s = c.fixture_snapshot();
                assert_eq!(s.phase, 0);
                assert_eq!(s.high_writes, 0);
                assert_eq!(s.armed_deadline_ns, 0);
            }
        }
        _ => panic!("fixture action"),
    }
}
fn process() -> Arc<Process> {
    Process::new_in("audio-cutoff-case", crate::account::Account::new(4 << 20)).unwrap()
}
fn bind(p: &Arc<Process>) -> u32 {
    p.handles
        .lock()
        .insert(grant(abi::FIXTURE_OWNER_SCOPE))
        .unwrap()
}
fn run() -> Result<u64, Error> {
    if RAN.swap(true, Ordering::AcqRel) {
        return Err(Error::Busy);
    }
    let cs = CASES.get().unwrap();
    let mut passed = 0u64;
    // Actual handle-close and Process.kill between identity publication and
    // epoch publication. Their successful completion cannot admit late Begin.
    for (i, action) in [CLOSE, KILL, PUBLISH_DEATH].into_iter().enumerate() {
        let p = process();
        let h = bind(&p);
        hook(
            &p,
            if action == PUBLISH_DEATH {
                RESERVING
            } else {
                CLAIM_PUBLISHED
            },
            action,
        );
        assert_eq!(
            cs[i].request(&p, h, abi::CLAIM, 0, None),
            Err(Error::PeerClosed)
        );
        let s = cs[i].fixture_snapshot();
        assert_eq!(s.high_writes, 0);
        assert_eq!(s.armed_deadline_ns, 0);
        if action == PUBLISH_DEATH {
            assert!(p.is_dying());
            p.kill(0)
        }
        passed |= 1 << i;
    }
    // A prevalidated, queued high operation still meets the actual loss hook.
    for (i, action) in [CLOSE, KILL].into_iter().enumerate() {
        let c = &cs[i + 3];
        let p = process();
        let h = bind(&p);
        let e = c.request(&p, h, abi::CLAIM, 0, None)?;
        hook(&p, OP_VALIDATED, action);
        assert_eq!(
            c.request(&p, h, abi::BEGIN_MUTED_INIT, e, None),
            Err(Error::PeerClosed)
        );
        let s = c.fixture_snapshot();
        assert_eq!(s.phase, 4);
        assert_eq!(s.high_writes, 0);
        assert_eq!(s.armed_deadline_ns, 0);
        passed |= 1 << (i + 3);
    }
    // Real process termination after a RAM high must synchronously lower it.
    {
        let c = &cs[5];
        let p = process();
        let h = bind(&p);
        let e = c.request(&p, h, abi::CLAIM, 0, None)?;
        c.request(&p, h, abi::BEGIN_MUTED_INIT, e, None)?;
        p.kill(0);
        let s = c.fixture_snapshot();
        assert_eq!(s.high_writes, 1);
        assert_eq!(s.phase, 4);
        assert_eq!(s.armed_deadline_ns, 0);
        assert!(s.low_writes >= 2);
        passed |= 1 << 5;
    }
    // Claim strips movement; no derivative or copied slot/principal is accepted.
    {
        let c = &cs[6];
        let p = process();
        let h = bind(&p);
        let e = c.request(&p, h, abi::CLAIM, 0, None)?;
        let entry = p.handles.lock().get(h)?.clone();
        assert_eq!(entry.rights & rights::TRANSFER, 0);
        assert_eq!(entry.rights & rights::DUPLICATE, 0);
        let Object::Resource(r) = &entry.object else {
            unreachable!()
        };
        assert!(r.sub(r.base, 1).is_err());
        let other = process();
        let copied = other.handles.lock().insert(entry)?;
        assert_eq!(
            c.request(&other, copied, abi::BEGIN_MUTED_INIT, e, None),
            Err(Error::AccessDenied)
        );
        c.request(&p, h, abi::BEGIN_MUTED_INIT, e, None)?;
        let armed = c.fixture_snapshot();
        crate::syscall::close_handle(&other, copied)?;
        assert_eq!(c.fixture_snapshot().armed_deadline_ns, armed.armed_deadline_ns);
        assert_eq!(c.fixture_snapshot().low_writes, armed.low_writes);
        crate::syscall::close_handle(&p, h)?;
        assert_eq!(crate::syscall::close_handle(&p, h), Err(Error::BadHandle));
        assert_eq!(c.fixture_snapshot().phase, 4);
        assert_eq!(c.fixture_snapshot().low_writes, armed.low_writes + 1);
        passed |= 1 << 6;
    }
    // Exact slot/object checks ignore an unrelated resource's close callback.
    {
        let c = &cs[7];
        let p = process();
        let h = bind(&p);
        let e = c.request(&p, h, abi::CLAIM, 0, None)?;
        let unrelated = grant(abi::FIXTURE_OWNER_SCOPE);
        c.handle_closed(&p, h, &unrelated)?;
        assert_eq!(c.fixture_snapshot().phase, 1);
        c.request(&p, h, abi::BEGIN_MUTED_INIT, e, None)?;
        crate::syscall::close_handle(&p, h)?;
        assert_eq!(c.fixture_snapshot().phase, 4);
        passed |= 1 << 7;
    }
    // Malformed rights/kind never reach prepare/IO.
    {
        let c = &cs[8];
        let p = process();
        let mut r = grant(abi::FIXTURE_OWNER_SCOPE);
        r.rights = rights::READ;
        let h = p.handles.lock().insert(r)?;
        assert_eq!(
            c.request(&p, h, abi::CLAIM, 0, None),
            Err(Error::AccessDenied)
        );
        let h = p
            .handles
            .lock()
            .insert(Entry::new(Object::Resource(Arc::new(Resource {
                kind: Kind::Physical,
                base: 0,
                size: 1,
            }))))?;
        assert_eq!(c.request(&p, h, abi::CLAIM, 0, None), Err(Error::WrongType));
        assert_eq!(c.fixture_snapshot().high_writes, 0);
        passed |= 1 << 8;
    }
    // Owner reset/reuse is absent from the ABI; a closed incarnation stays dead.
    {
        let c = &cs[9];
        let p = process();
        let h = bind(&p);
        let e = c.request(&p, h, abi::CLAIM, 0, None)?;
        c.request(&p, h, abi::REVOKE, e, None)?;
        assert_eq!(
            c.request(&p, h, abi::BEGIN_MUTED_INIT, e, None),
            Err(Error::PeerClosed)
        );
        assert!(c.request(&p, h, abi::CLAIM, 0, None).is_err());
        assert_eq!(c.fixture_snapshot().high_writes, 0);
        passed |= 1 << 9;
    }
    // Public correlation errors cannot close a healthy prepared/armed epoch.
    {
        let c = &cs[10];
        let p = process();
        let h = bind(&p);
        let e = c.request(&p, h, abi::CLAIM, 0, None)?;
        for armed in [false, true] {
            if armed {
                c.request(&p, h, abi::BEGIN_MUTED_INIT, e, None)?;
            }
            let before = c.fixture_snapshot();
            for guessed in [0, 2, u64::MAX] {
                assert_eq!(
                    c.request(&p, h, abi::BEGIN_MUTED_INIT, guessed, None),
                    Err(Error::AccessDenied)
                );
                let after = c.fixture_snapshot();
                assert_eq!(
                    (
                        after.phase,
                        after.armed_deadline_ns,
                        after.low_writes,
                        after.high_writes
                    ),
                    (
                        before.phase,
                        before.armed_deadline_ns,
                        before.low_writes,
                        before.high_writes
                    )
                );
            }
        }
        c.request(&p, h, abi::REVOKE, e, None)?;
        passed |= 1 << 10;
    }
    // Actual wrapper reentry after binding publication but before CLAIM's Gate
    // preparation must reject guesses and still publish the legitimate epoch.
    {
        let c = &cs[11];
        let p = process();
        let h = bind(&p);
        PROBE_CASE.store(11, Ordering::Release);
        hook(&p, CLAIM_PUBLISHED, PROBE_PENDING);
        let e = c.request(&p, h, abi::CLAIM, 0, None)?;
        assert_eq!(e, 1);
        c.request(&p, h, abi::BEGIN_MUTED_INIT, e, None)?;
        c.request(&p, h, abi::REVOKE, e, None)?;
        passed |= 1 << 11;
    }
    assert_eq!(passed, 4095);
    crate::println!(
        "AUDIO CUTOFF KERNEL: actual capability/close/death wrappers 12 cases PASS; RAM only"
    );
    Ok(passed)
}

fn progress() -> &'static AtomicU64 {
    let va = PROGRESS_VA.load(Ordering::Acquire);
    assert_ne!(va, 0);
    // Only a boot-allocated ordinary RAM frame, retained by PROGRESS. Userspace
    // gets READ|MAP and cannot alter this coordination word.
    unsafe { &*(va as *const AtomicU64) }
}
fn arm_high_close(p: &Arc<Process>, h: u32, e: u64) -> Result<u64, Error> {
    let c = CLOSE_OWNER.get().unwrap();
    let s = c.query(p, h, e)?;
    if s.phase != 1 || RACE_RESOURCE.load(Ordering::Acquire) != 0 {
        return Err(Error::Busy);
    }
    let table = p.handles.lock();
    let entry = table.get(h)?;
    let Object::Resource(r) = &entry.object else {
        return Err(Error::WrongType);
    };
    RACE_RESOURCE.store(Arc::as_ptr(r) as u64, Ordering::Release);
    progress().store(0, Ordering::Release);
    RACE_ARMED.store(true, Ordering::Release);
    Ok(0)
}
fn high_point() -> Result<(), model::Error> {
    if !RACE_ARMED.swap(false, Ordering::AcqRel) {
        return Ok(());
    }
    // RAM fixture only. CPU1 observes this RO word after the RAM high and enters
    // actual HANDLE_CLOSE. Its permanent mark precedes waiting on this Gate.
    progress().store(1, Ordering::Release);
    let until = crate::time::now_ns().saturating_add(50_000_000);
    while progress().load(Ordering::Acquire) != 2 {
        if crate::time::now_ns() >= until {
            return Err(model::Error::Timer);
        }
        ::core::hint::spin_loop();
    }
    Ok(())
}
pub(super) fn loss_marked(key: super::admission::Key) {
    if key.resource != 0 && RACE_RESOURCE.load(Ordering::Acquire) == key.resource {
        progress().store(2, Ordering::Release)
    }
}
fn report_high_close() -> Result<u64, Error> {
    let s = CLOSE_OWNER.get().unwrap().fixture_snapshot();
    if s.phase != 4 || s.high_writes != 1 || s.low_writes < 2 || s.armed_deadline_ns != 0 {
        return Err(Error::Busy);
    }
    crate::println!(
        "AUDIO CUTOFF KERNEL: remote actual HANDLE_CLOSE during RAM high repaired low and discarded receipt PASS; max_wait={} max_hold={}",
        s.max_gate_wait_ns,
        s.max_gate_hold_ns
    );
    Ok(1)
}

pub(super) fn service_pending(){
    if let Some(c)=LOW.get(){c.service_pending()}
    if let Some(c)=OWNER.get(){c.service_pending()}
    if let Some(c)=CLOSE_OWNER.get(){c.service_pending()}
    if let Some(cases)=CASES.get(){for c in cases{c.service_pending()}}
}
