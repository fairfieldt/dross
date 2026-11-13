//! Actual kernel early-refusal body, with hardware/memory effects replaced by
//! panic-only stubs. No provider or genuine readiness proof is manufactured.
extern crate alloc;
use dross_abi::Error;
use std::sync::Arc;
#[macro_export]
macro_rules! println {($($t:tt)*)=>{std::println!($($t)*)};}
#[path = "../../../dross/kernel/src/platform/aarch64/qcom_pas.rs"]
mod qcom_pas;
#[path = "../../../dross/kernel/src/platform/aarch64/qcom_scm_lock.rs"]
mod scm_lock;
mod resource {
    #[derive(PartialEq)]
    pub enum Kind {
        GpuZapAuth,
        Physical,
    }
    pub struct Resource {
        pub kind: Kind,
        pub base: u64,
        pub size: u64,
    }
}
mod memory {
    pub struct Memory {
        pub immutable: bool,
        pub writable: bool,
    }
    impl Memory {
        pub fn is_immutable(&self) -> bool {
            self.immutable
        }
        pub fn writable(&self) -> bool {
            self.writable
        }
        pub fn size(&self) -> u64 {
            16384
        }
        pub fn read(&self, _: u64, _: &mut [u8]) -> Result<(), dross_abi::Error> {
            panic!("ELF read before qualification")
        }
        pub fn write(&self, _: u64, _: &[u8]) -> Result<(), dross_abi::Error> {
            panic!("metadata write before qualification")
        }
        pub fn dma_noncached(_: u64) -> Result<Self, dross_abi::Error> {
            panic!("NC allocation before qualification")
        }
        pub fn dma_noncached_physical(&self) -> Option<u64> {
            panic!("physical query before qualification")
        }
    }
}
mod time {
    pub fn now_ns() -> u64 {
        panic!("clock before qualification")
    }
}
mod mem {
    pub fn map_mmio(_: u64, _: u64) -> u64 {
        panic!("MMIO before qualification")
    }
}
mod paging {
    pub unsafe fn map_pas13_staging(_: u64) -> Result<u64, dross_abi::Error> {
        panic!("staging before qualification")
    }
}
mod dma_noncached {
    pub fn barrier() {
        panic!("DMA barrier before qualification")
    }
}
mod sched {
    pub fn preemption_window() {
        panic!("secure continuation before qualification")
    }
}
mod qcom_scm {
    pub struct Engine<M, P>(core::marker::PhantomData<(M, P)>);
    impl<M, P> Engine<M, P> {
        pub unsafe fn begin(_: qcom_mdt::scm::Request, _: M, _: P, _: u64, _: u64) -> qcom_mdt::Result<Self> {
            panic!("SMC before qualification")
        }
        pub fn ever_issued(&self) -> bool {
            panic!("SMC before qualification")
        }
        pub fn step(&mut self, _: u64) -> qcom_mdt::Result<qcom_mdt::scm::State> {
            panic!("SMC before qualification")
        }
        pub fn outcome(&self) -> Option<qcom_mdt::scm::Outcome> {
            panic!("SMC before qualification")
        }
        pub fn state(&self) -> qcom_mdt::scm::State {
            panic!("SMC before qualification")
        }
        pub fn last_response(&self) -> Option<qcom_mdt::scm::Response> {
            panic!("SMC before qualification")
        }
    }
}
#[test]
fn unavailable_real_provider_leaves_slot_fresh_without_read_allocation_or_hardware() {
    use resource::{Kind, Resource};
    let image = Arc::new(memory::Memory { immutable: true, writable: false });
    let authority = Resource { kind: Kind::GpuZapAuth, base: 13, size: 1 };
    qcom_pas::test_admit_descriptor();
    for _ in 0..2 {
        assert_eq!(qcom_pas::authenticate(&authority, image.clone()), Err(Error::NotSupported));
        assert!(qcom_pas::test_slot_is_fresh());
    }
    assert_eq!(Arc::strong_count(&image), 1);
    assert_eq!(
        qcom_pas::authenticate(&Resource { kind: Kind::Physical, base: 13, size: 1 }, image.clone()),
        Err(Error::WrongType)
    );
    for (base, size) in [(0, 1), (13, 2), (14, 1)] {
        assert_eq!(
            qcom_pas::authenticate(&Resource { kind: Kind::GpuZapAuth, base, size }, image.clone()),
            Err(Error::AccessDenied)
        );
    }
    assert_eq!(
        qcom_pas::authenticate(&authority, Arc::new(memory::Memory { immutable: false, writable: false })),
        Err(Error::AccessDenied)
    );
    assert_eq!(
        qcom_pas::authenticate(&authority, Arc::new(memory::Memory { immutable: true, writable: true })),
        Err(Error::AccessDenied)
    );
}
#[test]
fn shared_secure_lane_releases_only_explicit_definitive_completion() {
    let first = scm_lock::Serialization::acquire().unwrap();
    assert!(matches!(scm_lock::Serialization::acquire(), Err(qcom_mdt::Error::Busy)));
    unsafe {
        first.release_definitive();
    }
    let uncertain = scm_lock::Serialization::acquire().unwrap();
    drop(uncertain);
    assert!(matches!(scm_lock::Serialization::acquire(), Err(qcom_mdt::Error::Busy)));
}
