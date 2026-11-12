use super::*;
use crate::{
    control::{Controller, Mode},
    core::{Actuator, Error as CutError},
    low::{Low, LowActuator, LowWrite},
    object::{Entry, Object},
    process::Process,
    resource::{Kind, Resource},
};
use ::core::sync::atomic::AtomicBool;
use std::sync::{Arc as StdArc, Barrier, Mutex};
pub struct Ram {
    pub low: StdArc<AtomicU64>,
    pub hook: StdArc<Mutex<Option<Box<dyn Fn() + Send + Sync>>>>,
}
impl Actuator for Ram {
    fn now_ns(&mut self) -> u64 {
        time::now_ns()
    }
    fn home_cpu(&self) -> bool {
        cpu::index() == 0
    }
    fn read_latch(&mut self) -> Result<bool, CutError> {
        Ok(false)
    }
    fn set_latch(&mut self, high: bool) -> Result<(), CutError> {
        assert!(!high, "latency tests never request high");
        self.low.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
    fn arm_by(&mut self, t: u64) -> Result<(), CutError> {
        generic_timer::arm_by(t);
        Ok(())
    }
}
impl LowActuator for Ram {
    fn force_low(&mut self) -> Result<LowWrite, CutError> {
        let hook = self.hook.lock().unwrap().take();
        if let Some(h) = hook {
            h()
        }
        let n = time::now_ns();
        self.low.fetch_add(1, Ordering::AcqRel);
        Ok(LowWrite {
            started_ns: n,
            completed_ns: n,
            pin_before: 0x76a02,
            pin_after: 0x76a02,
            power_before: 255,
            power_after: 255,
        })
    }
    fn counts(&self) -> (u64, u64) {
        (self.low.load(Ordering::Acquire), 0)
    }
}
fn reset() {
    cpu::set(0);
    NOW.store(1, Ordering::Release);
    IPIS.store(0, Ordering::Release);
    ORDINARY.store(0, Ordering::Release);
    FOREIGN.store(false, Ordering::Release);
    ACKS.store(0, Ordering::Release);
    RESCHED.store(0, Ordering::Release);
    APPLE.store(true, Ordering::Release);
    DAIF.store(0xc0, Ordering::Release);
    CUTOFF_ACTIVE.store(false, Ordering::Release);
    STACK_SP.store(8192, Ordering::Release);
    STACK_LIMIT.store(4096, Ordering::Release);
    STACK_TOP.store(12288, Ordering::Release);
    COPY_IRQ_INJECT.store(false, Ordering::Release);
    COPY_IRQ_DELIVERED.store(false, Ordering::Release);
    while fiq::take_timer() {}
    *SOURCES.lock() = (0, 0);
    *ACTIVE.lock() = None;
    timer_model::CACHE.store(u64::MAX, Ordering::Release);
    timer_model::CVAL.store(u64::MAX, Ordering::Release);
    timer_model::INJECT.store(false, Ordering::Release);
    timer_model::PENDING.store(false, Ordering::Release);
}
fn setup() -> (
    &'static Controller<Ram>,
    Arc<Process>,
    u64,
    StdArc<AtomicU64>,
    StdArc<Mutex<Option<Box<dyn Fn() + Send + Sync>>>>,
) {
    reset();
    let low = StdArc::new(AtomicU64::new(0));
    let hook = StdArc::new(Mutex::new(None));
    let c = Box::leak(Box::new(Controller::new(
        abi::NATIVE_LOW_SCOPE,
        abi::FLAG_LOW_ONLY,
        Mode::Low(Low::new()),
        Ram {
            low: low.clone(),
            hook: hook.clone(),
        },
    )));
    let p = Arc::new(Process {
        handles: spin::Mutex::new(object::Handles::new(Entry {
            object: Object::Resource(Arc::new(Resource {
                kind: Kind::AudioCutoff,
                scope: abi::NATIVE_LOW_SCOPE,
            })),
            rights: dross_abi::rights::READ
                | dross_abi::rights::WRITE
                | dross_abi::rights::TRANSFER,
        })),
        dying: AtomicBool::new(false),
    });
    *ACTIVE.lock() = Some(c);
    let e = c.request(&p, 1, abi::CLAIM, 0, None).unwrap();
    assert!(!c.armed());
    c.request(&p, 1, abi::LOW_CHECK, e, None).unwrap();
    assert!(c.armed());
    (c, p, e, low, hook)
}
#[test]
fn urgent_context_is_only_kernel_sp1_with_irq_masked() {
    for mode in 0..16 {
        for i in [0, 128] {
            assert_eq!(fiq::urgent(mode | i), mode == 5 && i == 128)
        }
    }
}
#[test]
fn masked_copy_scope_expiry_does_not_enter_scheduler_or_foreign_lock() {
    let (c, p, e, low, _) = setup();
    let due = c.query(&p, 1, e).unwrap().armed_deadline_ns;
    FOREIGN.store(true, Ordering::Release);
    let window = cutoff_window();
    assert_eq!(DAIF.load(Ordering::Acquire), 0x80);
    NOW.store(due + 100, Ordering::Release);
    *SOURCES.lock() = (0, 5);
    aic::run(fiq::urgent(5 | DAIF.load(Ordering::Acquire)));
    assert_eq!(low.load(Ordering::Acquire), 1);
    assert!(!c.armed());
    assert_eq!(ORDINARY.load(Ordering::Acquire), 0);
    assert!(fiq::urgent(5 | 0x80));
    drop(window);
    assert_eq!(DAIF.load(Ordering::Acquire), 0xc0);
    FOREIGN.store(false, Ordering::Release);
    drain_deferred_fiq();
    assert_eq!(ORDINARY.load(Ordering::Acquire), 1);
    drain_deferred_fiq();
    assert_eq!(ORDINARY.load(Ordering::Acquire), 1);
    let s = c.query(&p, 1, e).unwrap();
    assert_eq!((s.phase, s.low_writes, s.high_writes), (3, 1, 0));
    assert_eq!(s.irq_entry_ns, due + 100);
}
#[test]
fn early_timer_is_rearmed_and_due_scheduler_work_coalesces_until_safe_point() {
    let (c, p, e, low, _) = setup();
    let due = c.query(&p, 1, e).unwrap().armed_deadline_ns;
    let window = cutoff_window();
    FOREIGN.store(true, Ordering::Release);
    NOW.store(due - 10, Ordering::Release);
    *SOURCES.lock() = (1, 5);
    aic::run(fiq::urgent(5 | DAIF.load(Ordering::Acquire)));
    assert_eq!(low.load(Ordering::Acquire), 0);
    assert!(c.armed());
    assert_eq!(timer_model::CVAL.load(Ordering::Acquire), due);
    assert_eq!(ACKS.load(Ordering::Acquire), 1);
    assert_eq!(RESCHED.load(Ordering::Acquire), 1);
    assert_eq!(ORDINARY.load(Ordering::Acquire), 0);
    NOW.store(due, Ordering::Release);
    *SOURCES.lock() = (0, 5);
    aic::run(fiq::urgent(5 | DAIF.load(Ordering::Acquire)));
    assert_eq!(low.load(Ordering::Acquire), 1);
    drop(window);
    FOREIGN.store(false, Ordering::Release);
    drain_deferred_fiq();
    assert_eq!(ORDINARY.load(Ordering::Acquire), 1);
}
#[test]
fn normal_fiq_keeps_existing_timer_and_ipi_delivery() {
    let (_, _, _, _, _) = setup();
    *SOURCES.lock() = (1, 5);
    aic::run(false);
    assert_eq!(ORDINARY.load(Ordering::Acquire), 1);
    assert_eq!(ACKS.load(Ordering::Acquire), 1);
    assert_eq!(RESCHED.load(Ordering::Acquire), 1);
    assert!(!fiq::take_timer());
}
#[test]
fn actual_gate_irq_try_never_waits_for_remote_owner_and_postunlock_notifies() {
    let (c, p, e, low, hook) = setup();
    let entered = StdArc::new(Barrier::new(2));
    let release = StdArc::new(Barrier::new(2));
    let a = entered.clone();
    let b = release.clone();
    *hook.lock().unwrap() = Some(Box::new(move || {
        a.wait();
        b.wait();
    }));
    let p2 = p.clone();
    let thread = std::thread::spawn(move || {
        cpu::set(1);
        let entry = p2.handles.lock().get(1).unwrap().clone();
        c.handle_closed(&p2, 1, &entry).unwrap();
    });
    entered.wait();
    NOW.store(200_000_000, Ordering::Release);
    c.timer(100_000_001);
    assert_eq!(
        low.load(Ordering::Acquire),
        0,
        "IRQ returned before remote actuator was released"
    );
    assert_eq!(IPIS.load(Ordering::Acquire), 0);
    release.wait();
    thread.join().unwrap();
    assert_eq!(low.load(Ordering::Acquire), 1);
    assert!(IPIS.load(Ordering::Acquire) >= 1);
    cpu::set(0);
    c.service_pending();
    let s = c.query(&p, 1, e).unwrap();
    assert_eq!(s.phase, 4);
    assert_eq!(s.high_writes, 0);
}
#[test]
fn pending_intent_precedes_try_lock_and_retains_first_irq_timestamp() {
    let pending = pending::Pending::new();
    let notified = std::cell::Cell::new(false);
    let result = pending.request(11, || {
        notified.set(pending.peek() != 0);
        None::<()>
    });
    assert!(result.is_none());
    assert!(
        notified.get(),
        "remote unlock must see an earlier published request"
    );
    pending.publish(20);
    assert_eq!(pending.take(), Some(11));
    assert_eq!(pending.take(), None);
}
#[test]
fn cache_and_comparator_cannot_be_split_by_fiq() {
    reset();
    DAIF.store(0x80, Ordering::Release);
    timer_model::INJECT.store(true, Ordering::Release);
    timer_model::arm_by(500);
    assert_eq!(timer_model::CACHE.load(Ordering::Acquire), 100);
    assert_eq!(timer_model::CVAL.load(Ordering::Acquire), 100);
    assert_eq!(DAIF.load(Ordering::Acquire), 0x80);
}
#[test]
fn copy_window_preserves_daif_and_rejects_unarmed_wrong_cpu_and_nonapple() {
    let (c, p, e, _, _) = setup();
    for flags in [0, 0x40, 0x80, 0xc0, 0x1c0, 0x2c0, 0x3c0] {
        DAIF.store(flags, Ordering::Release);
        let w = cutoff_window();
        assert_eq!(
            DAIF.load(Ordering::Acquire),
            if flags & 0xc0 == 0xc0 {
                flags & !0x40
            } else {
                flags
            }
        );
        let nested = cutoff_window();
        drop(nested);
        drop(w);
        assert_eq!(DAIF.load(Ordering::Acquire), flags);
    }
    for (cpu, apple) in [(1, true), (0, false)] {
        DAIF.store(0xc0, Ordering::Release);
        crate::cpu::set(cpu);
        APPLE.store(apple, Ordering::Release);
        drop(cutoff_window());
        assert_eq!(DAIF.load(Ordering::Acquire), 0xc0);
    }
    crate::cpu::set(0);
    APPLE.store(true, Ordering::Release);
    c.request(&p, 1, abi::REVOKE, e, None).unwrap();
    assert!(!c.armed());
    drop(cutoff_window());
    assert_eq!(DAIF.load(Ordering::Acquire), 0xc0);
}

#[test]
fn actual_ram_byte_loops_keep_bytes_and_deliver_only_cutoff_inside_foreign_lock() {
    for operation in 0..3 {
        let (c, p, e, low, _) = setup();
        let due = c.query(&p, 1, e).unwrap().armed_deadline_ns;
        NOW.store(due, Ordering::Release);
        FOREIGN.store(true, Ordering::Release);
        COPY_IRQ_INJECT.store(true, Ordering::Release);
        let src = byte_copy::Memory::new();
        let dst = byte_copy::Memory::new();
        let original = src.bytes().to_vec();
        match operation {
            0 => {
                let mut out = vec![0; 8197];
                src.read(3, &mut out).unwrap();
                assert_eq!(out, &original[3..8200]);
            }
            1 => {
                let bytes = vec![0xa5; 8197];
                dst.write(9, &bytes).unwrap();
                assert_eq!(&dst.bytes()[9..8206], &bytes);
            }
            _ => {
                dst.copy_from(17, &src, 31, 8197).unwrap();
                assert_eq!(&dst.bytes()[17..8214], &original[31..8228]);
            }
        }
        assert!(COPY_IRQ_DELIVERED.load(Ordering::Acquire));
        assert_eq!(low.load(Ordering::Acquire), 1);
        assert_eq!(ORDINARY.load(Ordering::Acquire), 0);
        assert_eq!(DAIF.load(Ordering::Acquire), 0xc0);
        FOREIGN.store(false, Ordering::Release);
        drain_deferred_fiq();
        assert_eq!(ORDINARY.load(Ordering::Acquire), 1);
    }
}

#[test]
fn actual_usercopy_callbacks_stay_masked_even_for_valid_ram() {
    for ram in [false, true] {
        let (c, p, e, low, _) = setup();
        let due = c.query(&p, 1, e).unwrap().armed_deadline_ns;
        NOW.store(due, Ordering::Release);
        let mut data = vec![0x37u8; 8193];
        let ptr = data.as_mut_ptr() as u64;
        let space = address_copy::AddressSpace::new(ptr, data.len() as u64, ram);
        FOREIGN.store(true, Ordering::Release);
        space
            .with_user(ptr, data.len() as u64, true, |raw| {
                assert!(!space.lock_available());
                assert_eq!(DAIF.load(Ordering::Acquire), 0xc0);
                unsafe {
                    raw.write(0x81);
                }
            })
            .unwrap();
        assert!(space.lock_available());
        assert_eq!(data[0], 0x81);
        assert_eq!(low.load(Ordering::Acquire), 0);
        assert_eq!(ORDINARY.load(Ordering::Acquire), 0);
        assert_eq!(DAIF.load(Ordering::Acquire), 0xc0);
        assert_eq!(
            space.with_user(ptr, 8194, false, |_| ()),
            Err(Error::InvalidArgs)
        );
        FOREIGN.store(false, Ordering::Release);
        drain_deferred_fiq();
    }
}

#[test]
fn stack_reserve_boundary_and_invalid_bounds_keep_f_masked() {
    let _ = setup();
    for (sp, limit, top, admitted) in [
        (4096 + 783, 4096, 12288, false),
        (4096 + 784, 4096, 12288, true),
        (4096 + 785, 4096, 12288, true),
        (4095, 4096, 12288, false),
        (12289, 4096, 12288, false),
        (u64::MAX, u64::MAX - 782, u64::MAX, false),
        (0, 0, 0, false),
    ] {
        STACK_SP.store(sp, Ordering::Release);
        STACK_LIMIT.store(limit, Ordering::Release);
        STACK_TOP.store(top, Ordering::Release);
        for saved in [0xc0, 0x1c0, 0x2c0, 0x3c0] {
            DAIF.store(saved, Ordering::Release);
            let w = cutoff_window();
            assert_eq!(DAIF.load(Ordering::Acquire), if admitted { saved & !0x40 } else { saved });
            drop(w);
            assert_eq!(DAIF.load(Ordering::Acquire), saved);
        }
    }
}

#[test]
fn low_stack_keeps_byte_copies_masked_and_intact() {
    for operation in 0..3 {
        let (c, p, e, low, _) = setup();
        let due = c.query(&p, 1, e).unwrap().armed_deadline_ns;
        NOW.store(due, Ordering::Release);
        STACK_SP.store(4096 + 783, Ordering::Release);
        COPY_IRQ_INJECT.store(true, Ordering::Release);
        FOREIGN.store(true, Ordering::Release);
        let src = byte_copy::Memory::new();
        let dst = byte_copy::Memory::new();
        let original = src.bytes().to_vec();
        match operation {
            0 => {
                let mut out = vec![0; 8197];
                src.read(3, &mut out).unwrap();
                assert_eq!(out, &original[3..8200]);
            }
            1 => {
                let bytes = vec![0xa5; 8197];
                dst.write(9, &bytes).unwrap();
                assert_eq!(&dst.bytes()[9..8206], &bytes);
            }
            _ => {
                dst.copy_from(17, &src, 31, 8197).unwrap();
                assert_eq!(&dst.bytes()[17..8214], &original[31..8228]);
            }
        }
        assert!(!COPY_IRQ_DELIVERED.load(Ordering::Acquire));
        assert!(COPY_IRQ_INJECT.load(Ordering::Acquire));
        assert_eq!(low.load(Ordering::Acquire), 0);
        assert!(c.armed());
        assert_eq!(ORDINARY.load(Ordering::Acquire), 0);
        assert_eq!(DAIF.load(Ordering::Acquire), 0xc0);
        FOREIGN.store(false, Ordering::Release);
    }
}

#[test]
fn unsupported_or_wrong_cpu_urgent_fiq_stops_without_ordinary_work() {
    for cpu in [0, 1, 64, u32::MAX] {
        reset();
        cpu::set(cpu);
        // The valid CPU has no recognized source; other CPUs must stop before
        // reading a source or indexing the per-CPU timer/barrier arrays.
        let stopped = std::panic::catch_unwind(|| aic::run(true)).unwrap_err();
        assert!(stopped.is::<cpu::TerminalStop>());
        assert_eq!(DAIF.load(Ordering::Acquire) & 0xc0, 0xc0);
        assert_eq!(ORDINARY.load(Ordering::Acquire), 0);
        assert_eq!(ACKS.load(Ordering::Acquire), 0);
        assert_eq!(RESCHED.load(Ordering::Acquire), 0);
    }
    reset();
    // Ordinary FIQ diagnostics retain their previous behavior.
    let ordinary = std::panic::catch_unwind(|| aic::run(false)).unwrap_err();
    assert!(!ordinary.is::<cpu::TerminalStop>());
}

#[test]
fn marker_covers_open_window_and_nested_urgent_then_restores_prior_state() {
    let (_, _, _, _, _) = setup();
    let window = cutoff_window();
    assert!(CUTOFF_ACTIVE.load(Ordering::Acquire));
    assert_eq!(DAIF.load(Ordering::Acquire) & 0x40, 0);
    // Model exception entry masks I/F; urgent return restores the outer marker.
    DAIF.store(0xc0, Ordering::Release);
    *SOURCES.lock() = (0, 5);
    aic::run(true);
    assert!(CUTOFF_ACTIVE.load(Ordering::Acquire));
    DAIF.store(0x80, Ordering::Release);
    drop(window);
    assert!(!CUTOFF_ACTIVE.load(Ordering::Acquire));
    assert_eq!(DAIF.load(Ordering::Acquire) & 0xc0, 0xc0);
    *SOURCES.lock() = (0, 5);
    aic::run(true);
    assert!(!CUTOFF_ACTIVE.load(Ordering::Acquire));
}
