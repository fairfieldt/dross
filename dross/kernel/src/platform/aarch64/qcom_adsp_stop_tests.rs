//! Actual stopped-session/backend code on CPU-only power/guard/SMC decisions.
//! No positive native provider or memory mapping exists in this fixture.
use super::*;
use qcom_audio::pas_stop::{Request, Response};
use std::{
    collections::VecDeque,
    sync::{Mutex as StdMutex, OnceLock},
};
#[derive(Default)]
struct Wire {
    frames: alloc::vec::Vec<[u64; 8]>,
    responses: VecDeque<Response>,
    case: std::string::String,
}
static WIRE: OnceLock<StdMutex<Wire>> = OnceLock::new();
fn wire() -> &'static StdMutex<Wire> {
    WIRE.get_or_init(|| StdMutex::new(Wire::default()))
}
pub(super) fn invoke(frame: [u64; 8]) -> Response {
    let mut w = wire().lock().unwrap();
    w.frames.push(frame);
    if matches!(w.case.as_str(), "preempted-observer" | "preempted-quarantine")
        && frame == Request::Shutdown.registers()
    {
        let session = RETAINED.lock().as_ref().unwrap().clone();
        let quarantine = w.case == "preempted-quarantine";
        std::thread::spawn(move || {
            assert!(matches!(session.transaction(), Err(Error::Busy)));
            assert_eq!(session.verify_owner(&session.process), Err(Error::Busy));
            if quarantine {
                session.quarantine();
            }
        })
        .join()
        .unwrap();
    }
    if w.case == "busy-exhausted" {
        // The production executor no longer opens an IRQ/preemption window
        // while its session spinlock is held. Model a progressing hardware
        // clock independently from scheduler entry on the busy/backoff path.
        crate::fixture::TICK_ON_READ.store(true, Ordering::Release);
    }
    if w.case == "guard-after" && frame[0] == 0x42000206 {
        crate::fixture::GUARD_HEALTHY.store(false, Ordering::Release);
    }
    if w.case == "interrupted-deadline" && frame[0] == 0x42000206 {
        crate::fixture::set_now(2_000_000_001);
    }
    w.responses
        .pop_front()
        .expect("unexpected actual backend issue in CPU fixture")
}
fn r(a0: i64, a1: u64, a6: u64) -> Response {
    Response {
        a0: a0 as u64,
        a1,
        a2: 0,
        a3: 0,
        a6,
    }
}
#[test]
fn actual_fixed_input_boundary_rejects_alias_overflow_and_every_extra_operand() {
    assert_eq!(input_handles([1, 2, 0, 0, 0, 0]), Ok((1, 2)));
    assert_eq!(input_handles([2, 2, 0, 0, 0, 0]), Err(Error::InvalidArgs));
    assert_eq!(
        input_handles([1 << 32, 2, 0, 0, 0, 0]),
        Err(Error::BadHandle)
    );
    assert_eq!(
        input_handles([1, 1 << 32, 0, 0, 0, 0]),
        Err(Error::BadHandle)
    );
    for index in 2..6 {
        let mut args = [1, 2, 0, 0, 0, 0];
        args[index] = u64::MAX;
        assert_eq!(input_handles(args), Err(Error::InvalidArgs));
    }
}
fn tree(name: &str) -> alloc::vec::Vec<u8> {
    std::fs::read(std::path::Path::new(&std::env::var("ADSP_STOP_FIXTURES").unwrap()).join(name))
        .unwrap()
}
#[test]
fn actual_stopped_session_backend_custody_and_publication() {
    use super::super::qcom_scm::Serialization;
    let case = std::env::var("ADSP_STOP_CASE").unwrap_or_else(|_| "healthy".into());
    crate::fixture::reset();
    wire().lock().unwrap().case = case.clone();
    for name in [
        "preloader-board.dtb",
        "no-auth.dtb",
        "active-clock.dtb",
        "wrong-pas.dtb",
        "wrong-carveout.dtb",
        "vmid.dtb",
        "duplicate-pas.dtb",
    ] {
        let bytes = tree(name);
        assert!(register(&fdt::Fdt::new(&bytes).unwrap()).is_err());
        assert!(!ADMITTED.load(Ordering::Acquire));
        assert!(!USED.load(Ordering::Acquire));
    }
    let bytes = tree("board.dtb");
    register(&fdt::Fdt::new(&bytes).unwrap()).unwrap();
    let process = crate::process::Process::fixture();
    let other = crate::process::Process::fixture();
    let power = crate::board::qcom_power::Lease::fixture(&process);
    for grant in [
        Resource {
            kind: Kind::System,
            base: 1,
            size: 1,
        },
        Resource {
            kind: Kind::AdspPrepare,
            base: 0,
            size: 1,
        },
        Resource {
            kind: Kind::AdspPrepare,
            base: 1,
            size: 2,
        },
    ] {
        assert!(prepare(&process, &grant, power.clone()).is_err());
        assert!(!USED.load(Ordering::Acquire));
    }
    let grant = Resource {
        kind: Kind::AdspPrepare,
        base: 1,
        size: 1,
    };
    assert!(prepare(&other, &grant, power.clone()).is_err());
    assert!(!USED.load(Ordering::Acquire));
    power.live.store(false, Ordering::Release);
    assert!(prepare(&process, &grant, power.clone()).is_err());
    assert!(!USED.load(Ordering::Acquire));
    power.live.store(true, Ordering::Release);
    if case == "lane-busy" {
        let lane = Serialization::acquire().unwrap();
        assert!(matches!(
            prepare(&process, &grant, power.clone()),
            Err(Error::Busy)
        ));
        assert!(!USED.load(Ordering::Acquire));
        assert_eq!(crate::fixture::BORROWS.load(Ordering::Acquire), 0);
        unsafe {
            lane.release_definitive();
        }
    }
    {
        let mut w = wire().lock().unwrap();
        w.responses
            .push_back(r(0, if case == "probe-unavailable" { 0 } else { 1 }, 0));
        if case == "busy-exhausted" {
            for _ in 0..21 {
                w.responses.push_back(r(-12, 0, 0));
            }
        } else if case == "continuation" {
            w.responses.push_back(r(1, 0, 0xfeed));
            w.responses.push_back(r(0, 0, 0));
        } else {
            w.responses.push_back(match case.as_str() {
                "secure-error" => r(0, 7, 0),
                "transport-error" => r(-4, 0, 0),
                "unknown-positive" => r(2, 0, 0),
                "interrupted-deadline" => r(1, 0, 0xfeed),
                _ => r(0, 0, 0),
            });
        }
    }
    if case == "no-guard" {
        crate::fixture::GUARD_AVAILABLE.store(false, Ordering::Release);
    }
    if case == "guard-before" {
        crate::fixture::GUARD_HEALTHY.store(false, Ordering::Release);
    }
    if case == "syscall" {
        use crate::object::{Entry, Object};
        use dross_abi::rights;
        let authority = process
            .handles
            .lock()
            .insert(Entry::with_rights(
                Object::Resource(Arc::new(Resource {
                    kind: Kind::AdspPrepare,
                    base: 1,
                    size: 1,
                })),
                rights::WRITE,
            ))
            .unwrap() as u64;
        let lease = process
            .handles
            .lock()
            .insert(Entry::new(Object::PowerLease(power.clone())))
            .unwrap() as u64;
        assert!(matches!(grant.sub(1, 1), Err(Error::AccessDenied)));
        for args in [
            [authority, authority, 0, 0, 0, 0],
            [authority | (1 << 32), lease, 0, 0, 0, 0],
            [authority, lease, 1, 0, 0, 0],
            [lease, authority, 0, 0, 0, 0],
        ] {
            assert!(crate::syscall::dispatch(&process, args).is_err());
            assert!(!USED.load(Ordering::Acquire));
        }
        for (object, access) in [
            (
                Object::Resource(Arc::new(Resource {
                    kind: Kind::System,
                    base: 1,
                    size: 1,
                })),
                rights::WRITE,
            ),
            (
                Object::Resource(Arc::new(Resource {
                    kind: Kind::AdspPrepare,
                    base: 1,
                    size: 1,
                })),
                rights::READ,
            ),
        ] {
            let h = process
                .handles
                .lock()
                .insert(Entry::with_rights(object, access))
                .unwrap() as u64;
            assert!(crate::syscall::dispatch(&process, [h, lease, 0, 0, 0, 0]).is_err());
            assert!(!USED.load(Ordering::Acquire));
        }
        let readonly = process
            .handles
            .lock()
            .insert(Entry::with_rights(
                Object::PowerLease(power.clone()),
                rights::READ,
            ))
            .unwrap() as u64;
        assert_eq!(
            crate::syscall::dispatch(&process, [authority, readonly, 0, 0, 0, 0]),
            Err(Error::AccessDenied)
        );
        assert_eq!(crate::fixture::BORROWS.load(Ordering::Acquire), 0);
        assert!(wire().lock().unwrap().frames.is_empty());
        let h = crate::syscall::dispatch(&process, [authority, lease, 0, 0, 0, 0]).unwrap() as u32;
        {
            let table = process.handles.lock();
            let entry = table.get(h).unwrap();
            assert_eq!(entry.rights, rights::READ | rights::DUPLICATE);
            let Object::AdspStopped(session) = &entry.object else {
                panic!("not opaque stopped object")
            };
            session.verify_owner(&process).unwrap();
            assert_eq!(session.verify_owner(&other), Err(Error::AccessDenied));
        }
        drop(process.handles.lock().remove(h));
        assert!(RETAINED.lock().is_some());
        assert_eq!(wire().lock().unwrap().frames.len(), 2);
        assert_eq!(crate::fixture::GUARD_DROPS.load(Ordering::Acquire), 0);
        return;
    }
    let result = prepare(&process, &grant, power.clone());
    let failed = matches!(
        case.as_str(),
        "no-guard"
            | "guard-before"
            | "guard-after"
            | "probe-unavailable"
            | "secure-error"
            | "transport-error"
            | "unknown-positive"
            | "interrupted-deadline"
            | "busy-exhausted"
            | "preempted-quarantine"
    );
    if failed {
        assert!(result.is_err());
        let writes = wire().lock().unwrap().frames.len();
        assert!(prepare(&process, &grant, power.clone()).is_err());
        assert_eq!(wire().lock().unwrap().frames.len(), writes);
        let uncertain = case == "unknown-positive" || case == "interrupted-deadline";
        if uncertain {
            assert!(Serialization::acquire().is_err());
        } else {
            let lane = Serialization::acquire().unwrap();
            unsafe {
                lane.release_definitive();
            }
        }
        if let Some(session) = RETAINED.lock().as_ref() {
            let i = session.transaction().unwrap();
            assert_eq!(i.publication, Publication::Quarantined);
            assert!(i.receipt.is_none());
        }
        if case == "no-guard" || case == "guard-before" {
            assert_eq!(writes, 0);
        }
        assert_eq!(crate::fixture::GUARD_DROPS.load(Ordering::Acquire), 0);
        return;
    }
    let mut pending = result.unwrap();
    let session = pending.session();
    assert_eq!(session.verify_owner(&process), Err(Error::Busy));
    assert_eq!(session.verify_owner(&other), Err(Error::AccessDenied));
    assert!(prepare(&process, &grant, power.clone()).is_err());
    if matches!(
        case.as_str(),
        "observer" | "observer-failure" | "publication-cancel"
    ) {
        let entry = crate::object::Entry::new(crate::object::Object::AdspStopped(session.clone()));
        let (mut_completed, observed) = crate::syscall::fixture_publication(
            &process,
            entry,
            || pending.complete_after_install(),
            &case,
        );
        assert_eq!(mut_completed.is_ok(), case == "observer");
        assert_eq!(observed, case == "observer");
        drop(pending);
        assert_eq!(
            session.transaction().unwrap().publication,
            if case == "observer" {
                Publication::Published
            } else {
                Publication::Quarantined
            }
        );
    } else if case == "publication-drop" {
        drop(pending);
        assert_eq!(session.transaction().unwrap().publication, Publication::Quarantined);
    } else if case == "publication-deadline" {
        crate::fixture::set_now(12_000_000_000);
        assert_eq!(pending.complete_after_install(), Err(Error::TimedOut));
        assert_eq!(session.transaction().unwrap().publication, Publication::Quarantined);
    } else {
        pending.complete_after_install().unwrap();
        session.verify_owner(&process).unwrap();
        assert!(pending.complete_after_install().is_err());
        assert_eq!(session.transaction().unwrap().publication, Publication::Published);
        drop(pending);
    }
    let frames = &wire().lock().unwrap().frames;
    assert_eq!(frames[0], Request::Probe64.registers());
    assert_eq!(frames[1], Request::Shutdown.registers());
    if case == "continuation" {
        assert_eq!(frames[2], [1, 1, 1, 0, 0, 0, 0xfeed, 0]);
    } else {
        assert_eq!(frames.len(), 2);
    }
    let lane = Serialization::acquire().unwrap();
    unsafe {
        lane.release_definitive();
    }
    let weak = Arc::downgrade(&process);
    drop(process);
    drop(power);
    drop(session);
    assert!(
        weak.upgrade().is_some(),
        "static actual session must retain process/power"
    );
    assert_eq!(crate::fixture::GUARD_DROPS.load(Ordering::Acquire), 0);
    assert_eq!(
        crate::fixture::HEALTHY_COMPLETIONS.load(Ordering::Acquire),
        0,
        "publication cannot release/renew session ticket"
    );
}
