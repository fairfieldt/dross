// SPDX-License-Identifier: GPL-2.0-or-later
//! Diagnostic breadcrumbs, never a lease, clock sample or access guard.
//! A snapshot is one coherent word; separate user/kernel reads are not atomic
//! together. Scheduling, all-CPU stalls, reset, abort and lost log delivery can
//! hide progress. A last marker does not prove a live stall or safe access.
use core::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Stage {
    Prepared = 1,
    FinishEntry,
    PmgrEnsureRequest,
    PmgrEnsureReturn,
    MappingGuardEntry,
    MappingGuardReturn,
    PmgrReadRequest,
    PmgrReadReturn,
    MappingGroupEntry,
    MappingGroupReturn,
    SyscallRequest,
    SyscallReturn,
    WatermarkMerged,
    UserPhaseReturn,
    DiagnosticTerminal,
}

/// One writer (the hardware runner), one observer. Zero keeps ordinary modes
/// dormant. Bits 0..7 hold Stage, 8..15 hold the operation, 16..31 hold outcome
/// (0 pending, 1 success, 2 generic failure or the negative syscall error).
/// The upper half is a sequence, not elapsed time or freshness proof.
pub struct Progress(AtomicU64);
impl Progress {
    pub const fn new() -> Self { Self(AtomicU64::new(0)) }
    pub fn enable(&self) { self.0.store(Stage::Prepared as u64, Ordering::Release); }
    pub fn snapshot(&self) -> u64 { self.0.load(Ordering::Acquire) }
    pub fn note(&self, stage: Stage, op: u64, outcome: u16) {
        let prior = self.0.load(Ordering::Relaxed);
        if prior == 0 { return; }
        let sequence = ((prior >> 32) as u32).wrapping_add(1);
        self.0.store(((sequence as u64) << 32) | ((outcome as u64) << 16)
            | ((op & 255) << 8) | stage as u64, Ordering::Release);
    }
}
pub static USER: Progress = Progress::new();
pub fn note(stage: Stage, op: u64, outcome: u16) { USER.note(stage, op, outcome); }
pub fn outcome<T>(result: &Result<T, dross_abi::Error>) -> u16 {
    match result { Ok(_) => 1, Err(error) => *error as i64 as u16 }
}

pub const SAMPLES: usize = 120;
pub const LIFETIME_NS: u64 = 12_000_000_000;
const INTERVAL_NS: u64 = 100_000_000;
pub const WAIT_CHECKS: usize = 1_000_000;

/// Cooperative polling avoids PARK's per-wait allocation. It consumes CPU and
/// may resume before the nominal wake when the check budget runs out. Clock
/// regression or scheduling delays can lengthen/shorten the nominal 12s window;
/// both this loop and the outer sample loop still have finite iteration caps.
pub fn cooperative_wait_until(
    wake: u64,
    mut now: impl FnMut() -> u64,
    mut yield_now: impl FnMut(),
) {
    for _ in 0..WAIT_CHECKS {
        if now() >= wake { break; }
        yield_now();
    }
}

/// Only cached words, an observer-local lifetime and best-effort publication.
/// This interface has no hardware call, lease or ClockGuard operation.
pub trait ObserverIo {
    fn now(&mut self) -> u64;
    fn user(&mut self) -> u64;
    fn kernel(&mut self) -> Result<u64, dross_abi::Error>;
    fn publish(&mut self, user: u64) -> Result<u64, dross_abi::Error>;
    fn ready(&mut self);
    fn wait_until(&mut self, wake: u64);
}
pub fn observe(io: &mut impl ObserverIo) {
    let stop = io.now().saturating_add(LIFETIME_NS);
    let mut previous = None;
    for _ in 0..SAMPLES {
        if io.now() >= stop { break; }
        let user = io.user();
        if let Ok(kernel) = io.kernel() {
            if previous != Some((user, kernel)) {
                if let Ok(published_kernel) = io.publish(user) {
                    previous = Some((user, published_kernel));
                    io.ready();
                }
            }
        }
        // Busy authentication/publication loses an observation, never grants
        // a retry of device work. Unpublished words may be retried, boundedly.
        let wake = io.now().saturating_add(INTERVAL_NS).min(stop);
        io.wait_until(wake);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    #[test]
    fn dormant_and_coherent_stage_word_discriminates_boundaries() {
        let progress = Progress::new();
        progress.note(Stage::SyscallRequest, 8, 0);
        assert_eq!(progress.snapshot(), 0);
        progress.enable();
        for (stage, op, outcome) in [
            (Stage::FinishEntry, 0, 0),
            (Stage::MappingGuardEntry, 0, 0),
            (Stage::PmgrReadRequest, 0, 0),
            (Stage::PmgrReadReturn, 0, (-9i16) as u16),
            (Stage::MappingGuardReturn, 0, 2),
            (Stage::SyscallRequest, 8, 0),
            (Stage::SyscallReturn, 8, 1),
            (Stage::WatermarkMerged, 8, 1),
            (Stage::UserPhaseReturn, 8, 1),
        ] {
            let before = progress.snapshot();
            progress.note(stage, op, outcome);
            let word = progress.snapshot();
            assert_eq!(word & 255, stage as u64);
            assert_eq!((word >> 8) & 255, op);
            assert_eq!((word >> 16) & 65535, outcome as u64);
            assert_eq!(word >> 32, (before >> 32) + 1);
            // No polling, clock or hardware action advances the cached word.
            assert_eq!(progress.snapshot(), word);
        }
    }

    struct Observer {
        now: u64, user: u64, kernel: u64, queries: usize, sleeps: usize,
        busy_queries: usize, busy_logs: usize, published: Vec<(u64,u64)>, ready: usize,
        frozen_clock: bool,
    }
    impl ObserverIo for Observer {
        fn now(&mut self)->u64{self.now}
        fn user(&mut self)->u64{self.user}
        fn kernel(&mut self)->Result<u64,dross_abi::Error>{
            self.queries+=1;
            if self.busy_queries>0 {self.busy_queries-=1;Err(dross_abi::Error::Busy)}else{Ok(self.kernel)}
        }
        fn publish(&mut self,user:u64)->Result<u64,dross_abi::Error>{
            if self.busy_logs>0 {self.busy_logs-=1;return Err(dross_abi::Error::Busy)}
            self.published.push((user,self.kernel));Ok(self.kernel)
        }
        fn ready(&mut self){self.ready+=1;}
        fn wait_until(&mut self,wake:u64){self.sleeps+=1;if !self.frozen_clock{self.now=wake}}
    }
    fn stalled(stage:Stage,kernel:u64)->Observer{
        let user=Progress::new();user.enable();user.note(stage,8,0);
        Observer{now:5,user:user.snapshot(),kernel,queries:0,sleeps:0,
            busy_queries:0,busy_logs:0,published:Vec::new(),ready:0,frozen_clock:false}
    }
    #[test]
    fn actual_observer_distinguishes_cached_stalls_and_never_advances_them(){
        for (stage,kernel) in [(Stage::FinishEntry,0),(Stage::PmgrReadRequest,0),
            (Stage::MappingGuardEntry,0),(Stage::SyscallRequest,1),
            (Stage::SyscallRequest,2),(Stage::SyscallReturn,4),
            (Stage::WatermarkMerged,4),(Stage::UserPhaseReturn,4)]{
            let mut io=stalled(stage,kernel);
            let original=(io.user,io.kernel);
            observe(&mut io);
            assert_eq!(io.published,[original]);
            assert_eq!((io.user,io.kernel),original);
            assert_eq!(io.ready,1);
            assert_eq!(io.queries,SAMPLES);
            assert_eq!(io.sleeps,SAMPLES);
            assert_eq!(io.now,5+LIFETIME_NS);
        }
    }
    #[test]
    fn busy_sampling_and_logging_retry_only_cached_publication_with_finite_budget(){
        let mut io=stalled(Stage::SyscallRequest,2);
        io.busy_queries=2;io.busy_logs=2;io.frozen_clock=true;
        observe(&mut io);
        assert_eq!(io.queries,SAMPLES);
        assert_eq!(io.sleeps,SAMPLES);
        assert_eq!(io.ready,1);
        assert_eq!(io.published,[(io.user,io.kernel)]);
        assert_eq!(io.now,5); // Even a frozen observer clock cannot renew polling.
    }
    #[test]
    fn cooperative_wait_stops_at_wake_and_caps_frozen_or_regressing_clock(){
        use core::cell::Cell;
        let reads=Cell::new(0);
        let yields=Cell::new(0);
        cooperative_wait_until(5,||{let old=reads.get();reads.set(old+1);old},
            ||yields.set(yields.get()+1));
        assert_eq!(reads.get(),6);
        assert_eq!(yields.get(),5);
        for regress in [false,true]{
            reads.set(0);yields.set(0);
            cooperative_wait_until(100,||{
                let old=reads.get();reads.set(old+1);
                if regress && old==0{99}else{0}
            },||yields.set(yields.get()+1));
            assert_eq!(reads.get(),WAIT_CHECKS as u64);
            assert_eq!(yields.get(),WAIT_CHECKS);
        }
    }
    #[test]
    fn source_boundaries_keep_original_floor_merge_and_admission_order(){
        let main=include_str!("main.rs");
        let startup=main.find("start_progress_observer()?").unwrap();
        assert!(startup<main.find("let deadline = sys::clock()").unwrap());
        let caller=include_str!("cold_deny.rs");
        let request=caller.find("progress::note(Stage::SyscallRequest").unwrap();
        let call=caller.find("self.calls.call(&self.factory").unwrap();
        let returned=caller.find("progress::note(Stage::SyscallReturn").unwrap();
        assert!(request<call && call<returned);
        for op in ["TOPOLOGY","PASSIVE1"]{
            let marker=alloc::format!("progress::note(Stage::WatermarkMerged, abi::{op}, 1);");
            let at=caller.find(&marker).unwrap();
            assert!(caller[..at].ends_with("self.clock.observe(watermark,original_deadline)?;\n            "));
            assert!(caller[at+marker.len()..].starts_with("\n            self.clock.observe(self.hardware.cold_now(),original_deadline)?;"));
        }
        let native=include_str!("native_progress.rs");
        assert!(native.contains("thread::ANY_CPU"));
        assert!(native.contains("link::cold_progress::observe"));
        assert!(native.contains("cooperative_wait_until(wake, sys::clock, sys::yield_now)"));
        for prohibited in ["thread::sleep_until", "println!", "sys::log(", "ClockGuard", ".begin(", ".check(", ".topology(", ".passive1("]{
            assert!(!native.contains(prohibited),"{prohibited}");
        }
    }
}
