extern crate alloc;
use alloc::sync::Arc;
pub use dross_abi::Error;
#[path = "../../../src/account.rs"]
pub mod account;
#[path = "../../../src/object.rs"]
pub mod object;
#[path = "../../../src/resource.rs"]
pub mod resource;
pub mod irq {
    pub fn configure(_:u32,_:bool) {}
    pub(crate) use crate::aic_source::SioFaultSource;
    pub(crate) fn sio_fault_source()->Option<SioFaultSource> {
        let aic=EARLY_AIC.call_once(||vec![0u32;0x8000/4].into_boxed_slice());
        SioFaultSource::new(aic.as_ptr() as u64,0x8000,1024,896)
    }
    static EARLY_AIC: spin::Once<Box<[u32]>> = spin::Once::new();
    pub fn raise_before_owner() {
        assert!(crate::native_test::owns(769));
        let aic=EARLY_AIC.get().unwrap();
        dross_abi::io::write32(aic.as_ptr() as u64+0x3260,2);
    }
    pub struct Interrupt;
    pub fn mask_reserved_dart_irq(source: u32) {
        assert!(crate::native_test::owns(source));
        crate::MASKS.lock().push(source)
    }
}
pub mod memory {
    pub struct Memory;
    impl Memory {
        pub fn writable(&self) -> bool {
            false
        }
        pub fn is_normal_noncached(&self) -> bool {
            false
        }
    }
}
pub mod iommu {
    pub(crate) use crate::dart_groups::{sio_available,reserve_sio,pcie_available,reserve_pcie,register,register_asc};
    pub struct Domain;
    impl Domain {
        pub fn close_for(&self, _: &crate::process::Process) {}
    }
}
pub mod timer {
    pub struct Timer;
}
pub mod events {
    #[derive(Clone)]
    pub struct HandleLease;
    impl HandleLease {
        pub fn new() -> Self {
            Self
        }
    }
    pub struct EventQueue;
}
pub mod control {
    pub struct Execution;
}
pub mod sched {
    pub struct Thread;
    pub fn try_current_process() -> Option<alloc::sync::Arc<crate::process::Process>> {
        None
    }
}
pub mod ipc {
    use alloc::{sync::Arc, vec::Vec};
    pub struct Notification;
    pub struct Message {
        pub data: Vec<u8>,
        pub handles: Vec<crate::object::Entry>,
    }
    impl Message {
        pub fn new(data: Vec<u8>, handles: Vec<crate::object::Entry>) -> Self {
            Self { data, handles }
        }
    }
    pub struct ChannelEnd(Arc<spin::Mutex<Option<Message>>>);
    impl ChannelEnd {
        pub fn pair() -> (Arc<Self>, Arc<Self>) {
            let v = Arc::new(spin::Mutex::new(None));
            (Arc::new(Self(v.clone())), Arc::new(Self(v)))
        }
        pub fn write(&self, m: Message) -> Result<(), ()> {
            *self.0.lock() = Some(m);
            Ok(())
        }
        pub fn take(&self) -> Message {
            self.0.lock().take().unwrap()
        }
    }
    pub fn closing(_: &crate::object::Entry) {}
    pub fn collected(_: &crate::object::Entry) {}
    pub fn closed(_: ()) {}
}
pub mod process {
    use alloc::sync::Arc;
    use core::sync::atomic::{AtomicBool, AtomicU32};
    pub struct Process {
        pub account: Arc<crate::account::Account>,
        pub threads: spin::Mutex<()>,
        pub dying: AtomicBool,
        pub live: AtomicU32,
        pub handles: spin::Mutex<crate::object::HandleTable>,
    }
    impl Process {
        pub fn new() -> Arc<Self> {
            let a = crate::account::Account::new(1 << 20);
            Arc::new(Self {
                account: a.clone(),
                threads: spin::Mutex::new(()),
                dying: AtomicBool::new(false),
                live: AtomicU32::new(1),
                handles: spin::Mutex::new(crate::object::HandleTable::new(a)),
            })
        }
        fn release_references(&self) {
            drop(self.handles.lock().clear());
        }
    }
    include!(concat!(env!("OUT_DIR"), "/process.rs"));
}
pub mod cpu {
    std::thread_local! {static CPU:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};}
    pub fn index() -> usize {
        CPU.with(|v| v.get())
    }
    pub fn set(n: usize) {
        CPU.with(|v| v.set(n))
    }
}
pub static MAPS: spin::Mutex<Vec<(u64, u64)>> = spin::Mutex::new(Vec::new());
pub static MASKS: spin::Mutex<Vec<u32>> = spin::Mutex::new(Vec::new());
pub static REGISTERED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
pub static OVERLAP: spin::Mutex<Option<(u64, u64)>> = spin::Mutex::new(None);
pub mod time {
    std::thread_local! {pub static CLOCK:core::cell::Cell<u64>=const {core::cell::Cell::new(100)};}
    pub fn now_ns()->u64 {CLOCK.with(|c|c.get())}
}
pub mod mem {
    pub fn map_mmio(pa: u64, len: u64) -> u64 {
        assert!(
            [
                (0x23b700000, 4096),
                (0x23c100000, 4096),
                (0x235004000, 8192)
            ]
            .contains(&(pa, len))
        );
        crate::MAPS.lock().push((pa, len));
        if pa == 0x23b700000 {
            crate::irq::raise_before_owner();
        }
        Box::leak(vec![0u32; len as usize / 4].into_boxed_slice()).as_mut_ptr() as u64
    }
    pub fn overlaps_ram(pa: u64, len: u64) -> bool {
        crate::OVERLAP
            .lock()
            .is_some_and(|(b, l)| pa < b + l && pa + len > b)
    }
}
pub mod fixture {
    use crate::process::Process;
    use alloc::sync::Arc;
    pub static ACTIVE: spin::Mutex<
        Option<&'static crate::sio::control::Controller<crate::tests::Bus>>,
    > = spin::Mutex::new(None);
    pub static HOOK: spin::Mutex<Option<Box<dyn Fn(u32, &Arc<Process>, u32) + Send + Sync>>> =
        spin::Mutex::new(None);
    pub static IO_HOOK: spin::Mutex<Option<Box<dyn Fn() + Send + Sync>>> = spin::Mutex::new(None);
    pub fn io_point() {
        let hook = IO_HOOK.lock().take();
        if let Some(f) = hook {
            f();
            *IO_HOOK.lock() = Some(f)
        }
    }
    pub fn point(n: u32, p: &Arc<Process>, h: u32) {
        let hook = HOOK.lock().take();
        if let Some(f) = hook {
            f(n, p, h);
            *HOOK.lock() = Some(f)
        }
    }
}
pub mod platform {
    pub fn pmgr_handle_closed(_: &crate::process::Process,_:u32,_:&crate::object::Entry){}
    use crate::{Error, object::Entry, process::Process};
    fn owner() -> Option<&'static crate::sio::control::Controller<crate::tests::Bus>> {
        *crate::fixture::ACTIVE.lock()
    }
    pub mod owner {
        use super::{Entry, Error, Process};
        pub enum ProcessEvent { Dying, LastThreadExited }

        pub fn handle_closed(p: &Process, h: u32, e: &Entry) -> Result<(), Error> {
            if let Some(c) = super::owner() {
                c.handle_closed(p, h, e);
            }
            Ok(())
        }

        pub fn process_event(p: &Process, _: ProcessEvent) {
            if let Some(c) = super::owner() {
                c.process_dying(p);
            }
        }
    }
    pub fn pcie_dma_process_dying(_: &Process) {}
    // A kept SMMU domain's holder leaving (platform/aarch64/iommu.rs): nothing here holds one.
    pub(crate) fn process_gone(_: &Process) {}
    pub fn pcie_cold_deny_handle_closed(_: &Process, _: u32, _: &Entry) {}
    pub fn sio_admac_deny_home() -> Result<(), Error> {
        crate::sio::control::Controller::<crate::tests::Bus>::home()
    }
    pub fn sio_admac_deny_request(
        p: &alloc::sync::Arc<Process>,
        h: u32,
        op: u64,
        e: u64,
    ) -> Result<u64, Error> {
        owner().unwrap().request(p, h, op, e)
    }
    pub fn sio_admac_deny_query(
        p: &alloc::sync::Arc<Process>,
        h: u32,
        e: u64,
    ) -> Result<dross_abi::sio_admac_deny::Snapshot, Error> {
        owner().unwrap().query(p, h, e)
    }

}
mod syscall {
    use crate::{object::Object, process::Process};
    use alloc::sync::Arc;
    use dross_abi::Error;
    type R = Result<u64, dross_abi::Error>;
    fn copy_out(_: &Arc<Process>, at: u64, b: &[u8]) -> Result<(), Error> {
        if at == 0 {
            return Err(Error::InvalidArgs);
        }
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), at as *mut u8, b.len()) }
        Ok(())
    }
    pub(crate) fn call(p: &Arc<Process>, a: [u64; 6]) -> R {
        sio_admac_deny(p, a)
    }
    include!(concat!(env!("OUT_DIR"), "/close.rs"));
}
include!(concat!(env!("OUT_DIR"), "/modules.rs"));
pub mod tests;

#[cfg(test)]
mod bootstrap_tests;

pub mod legacy_devices {
    use alloc::{sync::Arc, string::String, vec::Vec};
    use crate::{object::{Entry,Object},resource::{Resource,Kind}};
    static WINDOWS: spin::Mutex<Vec<(u64,u64)>> = spin::Mutex::new(Vec::new());
    include!(concat!(env!("OUT_DIR"),"/mtp.rs"));
    pub fn usb(t:&fdt::Fdt<'_>)->(String,Vec<Entry>) {
        let (mut text,mut handles)=(String::new(),Vec::new());
        usb_resources(t,&mut text,&mut handles); (text,handles)
    }
    pub fn mtp(t:&fdt::Fdt<'_>)->(String,Vec<Entry>) {
        let (mut text,mut handles)=(String::new(),Vec::new());
        mtp_resources(t,&mut text,&mut handles); (text,handles)
    }
}
pub mod native_bus {
    std::thread_local! {pub static HOOK: std::cell::RefCell<Option<Box<dyn FnMut(bool,u64)>>> = const {std::cell::RefCell::new(None)};}
    fn point(write:bool,at:u64) { HOOK.with(|h| { if let Some(f)=h.borrow_mut().as_mut() {f(write,at)} }); }
    pub mod io {
        pub use dross_abi::io::device_fence;
        pub fn read32(at:u64)->u32 {let v=dross_abi::io::read32(at);super::point(false,at);v}
        pub fn write32(at:u64,v:u32) {dross_abi::io::write32(at,v);super::point(true,at)}
    }
}
#[cfg(test)] mod native_fault_tests;

/// J413's PCIe host as its device tree gives it (pcie-retained-check proves the tree yields exactly this).
#[cfg(test)]
pub(crate) fn j413_pcie() -> crate::board::pcie_inventory::layout::Geometry {
    crate::board::pcie_inventory::layout::Geometry {
        pmgr: 0x23b700000, ecam: 0x690000000, rc: 0x680000000, port: 0x681000000, dart: (0x681008000, 0x4000),
        dart_irq: 782, port_irq: 781, msi: (793, 32), bus: 1,
    }
}
