//! Actual native Boundary and View method bodies, with CPU policy/MMIO and
//! explicitly stubbed IRQ callbacks. This qualifies refusal, never native AIC,
//! all-stream isolation, a deadline session or an enabled cold executor.
use crate::{Process, owner, policy, tests};
use core::sync::atomic::{AtomicUsize, Ordering};
use dross_abi::Error;
use std::sync::Arc;
static ARMS: AtomicUsize = AtomicUsize::new(0);
static CLOSES: AtomicUsize = AtomicUsize::new(0);
static QUALIFIES: AtomicUsize = AtomicUsize::new(0);
static REPORTS: AtomicUsize = AtomicUsize::new(0);
pub(crate) mod irq {
    pub struct Interrupt;
    use super::*;
    pub fn poison_pcie(_: &crate::board::aic_bindings::Scope) {
        CLOSES.fetch_add(1, Ordering::SeqCst);
    }
    pub fn arm_pcie_fault(_: &crate::board::aic_bindings::Scope) -> Result<(), Error> {
        ARMS.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    pub fn renew_pcie(_: &crate::board::aic_bindings::Scope) -> Result<(), Error> {
        Err(Error::NotSupported)
    }
}
pub(crate) mod time {
    pub fn now_ns() -> u64 {
        panic!("no native fault observation in refusal fixture")
    }
}
mod carrier {
    use super::*;
    use spin::Once;
    type Native = tests::Cpu;
    type Memory = tests::Memory;
    static IRQ_SCOPE: crate::board::aic_bindings::Scope =
        crate::board::aic_bindings::Scope::new(policy::SCOPE, 1);
    struct LegacyFaultStub;
    impl LegacyFaultStub {
        fn owner_lost(&self) {}
        fn event(&self, _: u32, _: u64) {
            panic!("cold refusal must not call legacy fault capture")
        }
        fn qualify(&self) -> Result<(), Error> {
            QUALIFIES.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn reopen(&self) -> bool {
            false
        }
    }
    static FAULT: Once<LegacyFaultStub> = Once::new();
    struct ColdStub;
    impl ColdStub {
        fn passive_word(&self, _:u64)->Result<u64,Error>{Err(Error::NotFound)}
        fn topology_word(&self, _: u64) -> Result<u64, Error> { Err(Error::NotFound) }
        fn cached_fault_word(&self, _: u64) -> Result<u64, Error> {
            Err(Error::NotFound)
        }
        fn close(&self) {
            panic!("closed native cold opt-in")
        }
        fn event(&self, _: u32, _: u64) {
            panic!("closed native cold opt-in")
        }
    }
    static COLD: Once<ColdStub> = Once::new();
    static GROUP: Once<owner::Group<Native>> = Once::new();
    fn report(_: &str, _: Error, _: crate::trace::Trace) {
        REPORTS.fetch_add(1, Ordering::SeqCst);
    }
    fn release_line(_: Result<owner::Released, Error>) {}
    fn reset_lines(_: &policy::ResetLog) {}
    fn signal_dependent() -> bool {
        false
    }
    // Both complete bodies come verbatim from pcie_dma/native.rs at build time.
    include!(concat!(env!("OUT_DIR"), "/native-surface.rs"));
    pub fn setup(engine: policy::Engine<Native>) -> &'static owner::Group<Native> {
        FAULT.call_once(|| LegacyFaultStub);
        GROUP.call_once(|| owner::Group::with_boundary(engine, &BOUNDARY))
    }
}

#[test]
fn actual_native_surface_refuses_cold_before_claim_or_io_and_preserves_legacy_map() {
    let (engine, device, account, _) = tests::make();
    let group = carrier::setup(engine);
    let process = Process::new(account.clone());
    let foreign = Process::new(account.clone());
    foreign.dying.store(true, Ordering::Release);
    for p in [&process, &foreign] {
        for scope in [policy::SCOPE, 0, policy::SCOPE + 1] {
            for deadline in [0, 1_000_000_000, u64::MAX] {
                assert!(matches!(
                    owner::ColdDenyOnlyV1::consume(group, p, scope, deadline, 0),
                    Err(Error::NotSupported)
                ));
                assert_eq!(tests::io_counts(&device), (0, 0));
                assert_eq!(account.stats()[0], 0);
                assert_eq!(
                    (
                        ARMS.load(Ordering::SeqCst),
                        CLOSES.load(Ordering::SeqCst),
                        QUALIFIES.load(Ordering::SeqCst)
                    ),
                    (0, 0, 0)
                );
            }
        }
    }
    // Success through the same actual native View body proves cold refusal did
    // not consume the shared one-use owner CAS. IRQ callbacks here are stubs.
    let legacy = carrier::View::create(&process, policy::SCOPE).unwrap();
    assert_eq!(QUALIFIES.load(Ordering::SeqCst), 1);
    assert_eq!(ARMS.load(Ordering::SeqCst), 1);
    assert_eq!(legacy.authorize(&foreign), Err(Error::AccessDenied));
    let before = tests::io_counts(&device);
    legacy.close_for(&foreign);
    assert_eq!(tests::io_counts(&device), before);
    let memory = tests::memory(&account, 0x800800000, policy::GRANULE);
    legacy
        .map(&process, memory, 0, policy::GRANULE, policy::GRANULE, 3)
        .unwrap();
    assert_eq!(REPORTS.load(Ordering::SeqCst), 0);
    let before = tests::io_counts(&device);
    assert!(matches!(
        owner::ColdDenyOnlyV1::consume(group, &process, policy::SCOPE, 1_000_000_000, 0),
        Err(Error::NotSupported)
    ));
    assert_eq!(tests::io_counts(&device), before);
    legacy.close_for(&process);
    assert_eq!(legacy.authorize(&process), Err(Error::AccessDenied));
}
