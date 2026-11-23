//! Actual Gate/Low/Controller + exact dispatcher/timer/window Rust projections.
//! All CPU/DAIF/sysreg/Process/handle effects are ordinary RAM test adapters.
#![allow(dead_code)]
extern crate alloc;
use ::core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use alloc::sync::Arc;
use dross_abi::{Error, audio_cutoff as abi};

include!(concat!(env!("OUT_DIR"), "/modules.rs"));
pub mod cpu {
    pub const MAX_CPUS: usize = 4;
    std::thread_local! {static CPU:std::cell::Cell<u32>=const{std::cell::Cell::new(0)};}
    pub fn index() -> u32 {
        CPU.with(|v| v.get())
    }
    pub fn set(n: u32) {
        CPU.with(|v| v.set(n))
    }
    pub fn cutoff_enter() -> bool {
        crate::CUTOFF_ACTIVE.swap(true, ::core::sync::atomic::Ordering::Relaxed)
    }
    pub fn cutoff_restore(saved: bool) {
        assert_ne!(crate::DAIF.load(::core::sync::atomic::Ordering::Acquire) & 0x40, 0);
        crate::CUTOFF_ACTIVE.store(saved, ::core::sync::atomic::Ordering::Relaxed);
    }
    #[derive(Debug)]
    pub struct TerminalStop;
    pub fn halt_forever() -> ! {
        // RAM adapter for the real CPU primitive's I/F-masked WFI loop.
        crate::DAIF.fetch_or(0xc0, ::core::sync::atomic::Ordering::AcqRel);
        std::panic::panic_any(TerminalStop)
    }
}
pub static NOW: AtomicU64 = AtomicU64::new(1);
pub static IPIS: AtomicUsize = AtomicUsize::new(0);
pub static ORDINARY: AtomicUsize = AtomicUsize::new(0);
pub static FOREIGN: AtomicBool = AtomicBool::new(false);
pub static ACKS: AtomicUsize = AtomicUsize::new(0);
pub static RESCHED: AtomicUsize = AtomicUsize::new(0);
pub mod time {
    pub fn now_ns() -> u64 {
        crate::NOW.load(::core::sync::atomic::Ordering::Acquire)
    }
}
pub mod platform {
    pub mod ipi {
        pub fn reschedule(n: u32) {
            assert_eq!(n, 0);
            crate::IPIS.fetch_add(1, ::core::sync::atomic::Ordering::AcqRel);
        }
    }
}
pub mod object {
    use crate::resource::Resource;
    use alloc::{sync::Arc, vec::Vec};
    use dross_abi::Error;
    #[derive(Clone)]
    pub enum Object {
        Resource(Arc<Resource>),
        Other,
    }
    #[derive(Clone)]
    pub struct Entry {
        pub object: Object,
        pub rights: u32,
    }
    impl Entry {
        pub fn bind_owner(&mut self) {
            self.rights &= !(dross_abi::rights::TRANSFER | dross_abi::rights::DUPLICATE);
        }
    }
    pub struct Handles(Vec<Option<Entry>>);
    impl Handles {
        pub fn new(e: Entry) -> Self {
            Self(alloc::vec![None, Some(e)])
        }
        pub fn get(&self, h: u32) -> Result<&Entry, Error> {
            self.0
                .get(h as usize)
                .and_then(Option::as_ref)
                .ok_or(Error::BadHandle)
        }
        pub fn get_mut(&mut self, h: u32) -> Result<&mut Entry, Error> {
            self.0
                .get_mut(h as usize)
                .and_then(Option::as_mut)
                .ok_or(Error::BadHandle)
        }
    }
}
pub mod resource {
    use dross_abi::Error;
    #[derive(PartialEq)]
    pub enum Kind {
        AudioCutoff,
        Other,
    }
    pub struct Resource {
        pub kind: Kind,
        pub scope: u64,
    }
    impl Resource {
        pub fn audio_cutoff_scope(&self) -> Result<u64, Error> {
            if self.kind == Kind::AudioCutoff
                && self.scope == dross_abi::audio_cutoff::NATIVE_LOW_SCOPE
            {
                Ok(self.scope)
            } else {
                Err(Error::AccessDenied)
            }
        }
    }
}
pub mod process {
    use ::core::sync::atomic::{AtomicBool, Ordering};
    pub struct Process {
        pub handles: spin::Mutex<crate::object::Handles>,
        pub dying: AtomicBool,
    }
    impl Process {
        pub fn is_dying(&self) -> bool {
            self.dying.load(Ordering::Acquire)
        }
    }
}
pub mod sched {
    pub fn request_resched() {
        crate::RESCHED.fetch_add(1, ::core::sync::atomic::Ordering::AcqRel);
    }
    pub fn timer_interrupt() {
        assert!(
            !crate::FOREIGN.load(::core::sync::atomic::Ordering::Acquire),
            "ordinary scheduler reentered foreign lock"
        );
        crate::ORDINARY.fetch_add(1, ::core::sync::atomic::Ordering::AcqRel);
    }
}
pub mod barrier {
    pub fn acknowledge() {
        crate::ACKS.fetch_add(1, ::core::sync::atomic::Ordering::AcqRel);
    }
}
pub static ACTIVE: spin::Mutex<Option<&'static control::Controller<tests::Ram>>> =
    spin::Mutex::new(None);
pub mod board {
    pub mod audio_cutoff {
        pub fn armed() -> bool {
            crate::ACTIVE.lock().is_some_and(|c| c.armed())
        }
        pub fn timer_irq(t: u64) {
            let c = *crate::ACTIVE.lock();
            if let Some(c) = c {
                c.timer(t)
            }
        }
        pub fn service_pending() {
            let c = *crate::ACTIVE.lock();
            if let Some(c) = c {
                c.service_pending()
            }
        }
    }
}
pub mod generic_timer {
    pub fn fired() {
        crate::timer_model::fired()
    }
    pub fn arm_by(at: u64) {
        crate::timer_model::arm_by(at)
    }
}
pub static APPLE: AtomicBool = AtomicBool::new(true);
pub static CUTOFF_ACTIVE: AtomicBool = AtomicBool::new(false);
pub static DAIF: AtomicU64 = AtomicU64::new(0xc0);
pub static STACK_SP: AtomicU64 = AtomicU64::new(8192);
pub static STACK_LIMIT: AtomicU64 = AtomicU64::new(4096);
pub static STACK_TOP: AtomicU64 = AtomicU64::new(12288);
pub static COPY_IRQ_INJECT: AtomicBool = AtomicBool::new(false);
pub static COPY_IRQ_DELIVERED: AtomicBool = AtomicBool::new(false);
pub fn read_stack() -> (u64, u64, u64) {
    (STACK_SP.load(Ordering::Acquire), STACK_LIMIT.load(Ordering::Acquire), STACK_TOP.load(Ordering::Acquire))
}
pub fn read_daif() -> u64 {
    DAIF.load(Ordering::Acquire)
}
pub fn mask_fiq(masked: bool) {
    if masked {
        DAIF.fetch_or(0x40, Ordering::AcqRel);
    } else {
        DAIF.fetch_and(!0x40, Ordering::AcqRel);
        if COPY_IRQ_INJECT.swap(false, Ordering::AcqRel) {
            let saved = DAIF.swap(0xc0, Ordering::AcqRel);
            *SOURCES.lock() = (0, 5);
            aic::run(fiq::urgent(5 | saved));
            DAIF.store(saved, Ordering::Release);
            COPY_IRQ_DELIVERED.store(true, Ordering::Release);
        }
    }
}
pub fn fiq_sync() {}
include!(concat!(env!("OUT_DIR"), "/window.rs"));
pub fn drain_deferred_fiq() {
    if APPLE.load(Ordering::Acquire) && fiq::take_timer() {
        sched::timer_interrupt();
    }
}
pub static SOURCES: spin::Mutex<(u64, u64)> = spin::Mutex::new((0, 0));
pub mod aic {
    fn fiq_sources() -> (u64, u64) {
        *crate::SOURCES.lock()
    }
    fn clear_fiq_ipi() {
        crate::SOURCES.lock().0 = 0;
    }
    include!(concat!(env!("OUT_DIR"), "/dispatch.rs"));
    pub fn run(urgent: bool) {
        // Hardware exception entry masks I/F; return restores saved PSTATE.
        let saved = crate::DAIF.fetch_or(0xc0, ::core::sync::atomic::Ordering::AcqRel);
        dispatch_fiq_inner(urgent);
        crate::DAIF.store(saved, ::core::sync::atomic::Ordering::Release);
    }
}
pub mod timer_model {
    use super::*;
    pub static CACHE: AtomicU64 = AtomicU64::new(u64::MAX);
    pub static CVAL: AtomicU64 = AtomicU64::new(u64::MAX);
    pub static INJECT: AtomicBool = AtomicBool::new(false);
    pub static PENDING: AtomicBool = AtomicBool::new(false);
    fn armed() -> &'static AtomicU64 {
        &CACHE
    }
    struct Mask(u64);
    impl Mask {
        fn new() -> Self {
            let saved = DAIF.fetch_or(0xc0, Ordering::AcqRel);
            Self(saved)
        }
    }
    impl Drop for Mask {
        fn drop(&mut self) {
            DAIF.store(self.0, Ordering::Release);
            if self.0 & 0x40 == 0 && PENDING.swap(false, Ordering::AcqRel) {
                interrupt();
            }
        }
    }
    fn program(at: u64) {
        if INJECT.swap(false, Ordering::AcqRel) {
            if DAIF.load(Ordering::Acquire) & 0x40 == 0 {
                interrupt()
            } else {
                PENDING.store(true, Ordering::Release)
            }
        }
        CVAL.store(at, Ordering::Release);
    }
    fn interrupt() {
        let saved = DAIF.swap(0xc0, Ordering::AcqRel);
        fired();
        arm_by(100);
        DAIF.store(saved, Ordering::Release);
    }
    include!(concat!(env!("OUT_DIR"), "/timer.rs"));
}
pub mod tests;

pub mod irq {
    pub use crate::cutoff_window;
}
pub mod mem {
    pub fn virt(p: u64) -> u64 {
        p
    }
}
// Host stand-in for the kernel's Normal-NC pool. No model Memory is DmaNoncached, so neither is reached.
pub mod dma_noncached {
    pub fn alias(_: u64) -> u64 {
        unreachable!("NC pool absent in the host model")
    }
    pub fn barrier() {
        unreachable!("NC pool absent in the host model")
    }
}
pub mod byte_copy {
    use crate::mem;
    use ::core::cell::UnsafeCell;
    use dross_abi::Error;
    const PAGE: u64 = 4096;
    enum Kind {
        Pages(()),
        SharedPages(()),
        Contiguous(u64),
        // Production's private Normal-NC pool kind. The model never builds one: read/write take its alias and
        // barrier only for it, so the projected bodies compile unchanged and the RAM path stays the one tested.
        DmaNoncached(u64),
        Device,
    }
    pub struct Memory {
        kind: Kind,
        size: u64,
        paged: bool,
        bytes: UnsafeCell<Vec<u8>>,
    }
    impl Memory {
        pub fn new() -> Self {
            Self {
                kind: Kind::Pages(()),
                size: 16384,
                paged: false,
                bytes: UnsafeCell::new((0..16384).map(|n| (n % 251) as u8).collect()),
            }
        }
        pub fn bytes(&self) -> &[u8] {
            unsafe { &*self.bytes.get() }
        }
        fn is_ram(&self) -> bool {
            !matches!(self.kind, Kind::Device | Kind::DmaNoncached(_))
        }
        fn is_dma_noncached(&self) -> bool {
            matches!(self.kind, Kind::DmaNoncached(_))
        }
        fn fault_in_with(&self, _: u64, _: u64, _: bool) -> Result<(), Error> {
            Ok(())
        }
        fn fault_in(&self, _: u64, _: u64) -> Result<(), Error> {
            Ok(())
        }
        fn private_for_write(&self, _: u64, _: u64) -> Result<(), Error> {
            Ok(())
        }
        fn page_phys(&self, n: usize) -> u64 {
            assert_ne!(crate::DAIF.load(::core::sync::atomic::Ordering::Acquire) & 0x40, 0,
                       "page lookup must remain F-masked");
            unsafe { (&mut *self.bytes.get()).as_mut_ptr() as u64 + n as u64 * PAGE }
        }
    }
    include!(concat!(env!("OUT_DIR"), "/memory.rs"));
}

// Exact AddressSpace::with_user body; only mapping/page preflight is a RAM
// adapter. The real mapping lock and gate decision remain in the projection.
pub mod address_copy {
    use alloc::{collections::BTreeMap, sync::Arc};
    use dross_abi::{Error, vm};
    const PAGE: u64 = 4096;
    pub struct Memory {
        pub ram: bool,
    }
    impl Memory {
        fn is_ram(&self) -> bool {
            self.ram
        }
        fn writable(&self) -> bool {
            true
        }
        fn fault_in(&self, _: u64, _: u64) -> Result<(), Error> {
            Ok(())
        }
    }
    struct Mapping {
        mem: Option<Arc<Memory>>,
        flags: u64,
        len: u64,
    }
    struct Inner {
        mappings: BTreeMap<u64, Mapping>,
    }
    pub struct AddressSpace {
        inner: spin::Mutex<Inner>,
    }
    impl AddressSpace {
        pub fn new(ptr: u64, len: u64, ram: bool) -> Self {
            let mut mappings = BTreeMap::new();
            mappings.insert(
                ptr,
                Mapping {
                    mem: Some(Arc::new(Memory { ram })),
                    flags: vm::READ | vm::WRITE,
                    len,
                },
            );
            Self {
                inner: spin::Mutex::new(Inner { mappings }),
            }
        }
        pub fn lock_available(&self) -> bool {
            self.inner.try_lock().is_some()
        }
        fn prepare_user(
            &self,
            _: u64,
            _: &Mapping,
            _: u64,
            _: u64,
        ) -> Result<Option<(Arc<Memory>, u64)>, Error> {
            Ok(None)
        }
        fn cow_mapping(_: u64, _: &Mapping, _: u64, _: u64, _: bool) -> Option<u64> {
            None
        }
        fn unshare(&self, _: u64) -> Result<(), Error> {
            unreachable!()
        }
    }
    fn with_sum<R>(f: impl FnOnce() -> R) -> R {
        f()
    }
    include!(concat!(env!("OUT_DIR"), "/address_space.rs"));
}
