// SPDX-License-Identifier: GPL-2.0-only
//! Fixed kernel-private views; no native MMIO escapes through the Resource.
use super::{
    control::Controller,
    core::{Barrier, FaultLatch, Io, IrqRecord, Read, Store},
};
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::io;
use spin::Once;
static RESERVED: AtomicBool = AtomicBool::new(false);
static FAULT: FaultLatch = FaultLatch::new();
static OWNER: Once<Controller<Native>> = Once::new();
pub(super) fn register() -> bool {
    let Some(source) = crate::irq::sio_fault_source() else {
        return false;
    };
    // Preallocated once, before any DART access or CLAIM. Mappings, the owner
    // and both reservations persist until reboot. No DMA/page-table allocation.
    RESERVED.store(true, Ordering::Release);
    OWNER.call_once(|| {
        Controller::new(
            unsafe {
                Native::from_admitted_views(
                    crate::mem::map_mmio(0x23b700000, 4096),
                    crate::mem::map_mmio(0x23c100000, 4096),
                    crate::mem::map_mmio(0x235004000, 8192),
                    source,
                    &FAULT,
                )
            },
            &FAULT,
        )
    });
    for source in [769, 760] {
        crate::irq::mask_reserved_dart_irq(source)
    }
    // Never unmask either source. Observe the hardware level even during SVC,
    // when exception masks prevent normal AIC delivery. No arm can reopen it.
    if source.asserted() {
        handle_fault(769);
    }
    true
}
pub(super) fn controller() -> Option<&'static Controller<Native>> {
    OWNER.get()
}
pub(crate) fn present() -> bool {
    RESERVED.load(Ordering::Acquire)
}
pub(crate) fn kernel_mmio_owned(pa: u64, len: u64) -> bool {
    present() && pa < 0x235008000 && pa.saturating_add(len) > 0x235004000
}
pub(crate) fn owns_irq(source: u32) -> bool {
    present() && matches!(source, 769 | 760)
}
pub(crate) fn handle_fault(source: u32) -> bool {
    if !owns_irq(source) {
        return false;
    }
    FAULT.record(IrqRecord {
        source,
        at_ns: crate::time::now_ns(),
        error: 0,
        address_lo: 0,
        address_hi: 0,
    });
    true
}
/// Only constructed by admitted bootstrap. ABI118 Core wraps its DART accesses
/// with the unchanged ADMAC-off guard. The separate post-wake sampler reaches
/// only ReadIo, with its own fixed ADMAC-on headers and immutable deny comparison.
/// No syscall accepts a raw offset, SID, value or publication operation.
/// Bus abort/stall is not recoverable as a Rust Err or a bounded completion.
pub(super) struct Native {
    power: u64,
    gpio: u64,
    dart: u64,
    source: crate::irq::SioFaultSource,
    latch: &'static FaultLatch,
}
impl Native {
    pub(super) unsafe fn from_admitted_views(
        power: u64,
        gpio: u64,
        dart: u64,
        source: crate::irq::SioFaultSource,
        latch: &'static FaultLatch,
    ) -> Self {
        Self {
            power,
            gpio,
            dart,
            source,
            latch,
        }
    }
    fn observe(&self) -> Result<(), ()> {
        if !self.latch.pending() && self.source.asserted() {
            self.latch.record(IrqRecord {
                source: 769,
                at_ns: crate::time::now_ns(),
                ..IrqRecord::default()
            });
        }
        if self.latch.pending() {
            Err(())
        } else {
            Ok(())
        }
    }
}
impl Io for Native {
    fn observe_fault(&mut self) {
        let _ = self.observe();
    }
    fn now(&mut self) -> u64 {
        self.observe_fault();
        crate::time::now_ns()
    }
    fn read(&mut self, r: Read) -> Result<u32, ()> {
        self.observe()?;
        let address = match r {
            Read::Power(o)
                if [
                    0x120, 0x1b0, 0x1b8, 0x208, 0x210, 0x218, 0x2b0, 0x1c0, 0x2a8,
                ]
                .contains(&o) =>
            {
                self.power + o as u64
            }
            Read::Shutdown => self.gpio + 88 * 4,
            Read::Dart(o)
                if [
                    0, 4, 8, 12, 0x80, 0x100, 0x104, 0x170, 0x174, 0x200, 0x208, 0xc00,
                ]
                .contains(&o)
                    || ((0x1000..0x1040).contains(&o) && o % 4 == 0)
                    || ((0x1400..0x1440).contains(&o) && o % 4 == 0) =>
            {
                self.dart + o as u64
            }
            _ => return Err(()),
        };
        io::device_fence();
        let v = io::read32(address);
        io::device_fence();
        self.observe()?;
        Ok(v)
    }
    fn store(&mut self, s: Store) -> Result<(), ()> {
        self.observe()?;
        let (offset, value) = match s {
            Store::DenySid2 => (0x1008, 0),
            Store::FlushSid2 => (0x80, 0x102),
            Store::EnableSid2Preserving { expected: 0 } => (0xc00, 4),
            _ => return Err(()),
        };
        io::device_fence();
        io::write32(self.dart + offset, value);
        io::device_fence();
        self.observe()
    }
    fn barrier(&mut self, b: Barrier) -> Result<(), ()> {
        self.observe()?;
        #[cfg(target_arch = "aarch64")]
        unsafe {
            match b {
                Barrier::BeforeFlush => {
                    core::arch::asm!("dsb oshst", options(nostack, preserves_flags))
                }
                Barrier::AfterFlush => {
                    core::arch::asm!("dsb sy", options(nostack, preserves_flags))
                }
            }
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            let _ = b;
            io::device_fence();
        }
        self.observe()
    }
}

impl super::fresh::ReadIo for Native {
    fn now(&mut self) -> u64 {
        crate::time::now_ns()
    }
    fn read(
        &mut self,
        r: super::fresh::Register,
        floor: u64,
        deadline: u64,
    ) -> Result<u32, super::empty_guard::Fault> {
        use super::empty_guard::Fault;
        let r = match r {
            super::fresh::Register::Power(o) => Read::Power(o),
            super::fresh::Register::Shutdown => Read::Shutdown,
            super::fresh::Register::Dart(o) => Read::Dart(o),
        };
        self.observe().map_err(|_| Fault::Guard)?;
        let address = (|| -> Result<u64, ()> {
            Ok(match r {
                Read::Power(o)
                    if [
                        0x120, 0x1b0, 0x1b8, 0x208, 0x210, 0x218, 0x2b0, 0x1c0, 0x2a8,
                    ]
                    .contains(&o) =>
                {
                    self.power + o as u64
                }
                Read::Shutdown => self.gpio + 88 * 4,
                Read::Dart(o)
                    if [
                        0, 4, 8, 12, 0x80, 0x100, 0x104, 0x170, 0x174, 0x200, 0x208, 0xc00,
                    ]
                    .contains(&o)
                        || ((0x1000..0x1040).contains(&o) && o % 4 == 0)
                        || ((0x1400..0x1440).contains(&o) && o % 4 == 0) =>
                {
                    self.dart + o as u64
                }
                _ => return Err(()),
            })
        })()
        .map_err(|_| Fault::Guard)?;
        io::device_fence();
        let now = crate::time::now_ns();
        if now < floor {
            return Err(Fault::Clock);
        }
        if now >= deadline {
            return Err(Fault::Deadline);
        }
        let value = io::read32(address);
        io::device_fence();
        self.observe().map_err(|_| Fault::Guard)?;
        Ok(value)
    }
}
