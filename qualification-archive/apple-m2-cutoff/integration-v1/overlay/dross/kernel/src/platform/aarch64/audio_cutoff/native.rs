// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed J413 adapter proposal. Construct only from kernel Device mappings after
//! exact DT, retained GPIO, IRQ routing and no-output/timing profile admission.
//! This file is not wired into bootstrap and supplies no admitted profile.
use super::{
    core::{Actuator, Error},
    low::{LowActuator, LowWrite},
};
use dross_abi::io;
pub const AP_PAGE: u64 = 0x23c100000;
pub const AP88_OFFSET: u64 = 88 * 4;
pub const GPIO_PMGR_PAGE: u64 = 0x23b700000;
pub const GPIO_PMGR_OFFSET: u64 = 0x120;
const LOCK: u32 = 1 << 21;
fn gpio_active(raw: u32) -> bool {
    raw & 255 == 255 && raw & ((1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) == 0
}
fn output_unlocked(raw: u32) -> bool {
    raw & LOCK == 0 && (raw >> 5) & 3 == 0 && (raw >> 1) & 7 == 1
}
pub struct Native {
    ap_page_va: u64,
    pmgr_page_va: u64,
    low_writes: u64,
    high_writes: u64,
}
impl Native {
    /// # Safety
    /// Both views are persistent kernel Device mappings of the exact fixed pages;
    /// GPIO no-off/no-reset and CPU0 no-suspend custody outlive every lease/fault.
    /// No arbitrary caller-provided address may reach this constructor.
    pub unsafe fn from_admitted_views(ap_page_va: u64, pmgr_page_va: u64) -> Self {
        Self {
            ap_page_va,
            pmgr_page_va,
            low_writes: 0,
            high_writes: 0,
        }
    }
    fn checked_word(&self) -> Result<u32, Error> {
        io::device_fence();
        let power = io::read32(self.pmgr_page_va + GPIO_PMGR_OFFSET);
        if !gpio_active(power) {
            return Err(Error::Hardware);
        }
        let pin = io::read32(self.ap_page_va + AP88_OFFSET);
        io::device_fence();
        if !output_unlocked(pin) || !gpio_active(io::read32(self.pmgr_page_va + GPIO_PMGR_OFFSET)) {
            return Err(Error::Hardware);
        }
        Ok(pin)
    }
}
impl Actuator for Native {
    fn now_ns(&mut self) -> u64 {
        crate::time::now_ns()
    }
    fn home_cpu(&self) -> bool {
        crate::cpu::index() == 0
    }
    fn read_latch(&mut self) -> Result<bool, Error> {
        Ok(self.checked_word()? & 1 != 0)
    }
    fn set_latch(&mut self, high: bool) -> Result<(), Error> {
        let before = self.checked_word()?;
        let desired = (before & !1) | u32::from(high);
        if desired != before {
            io::device_fence();
            if high {
                self.high_writes += 1
            } else {
                self.low_writes += 1
            }
            io::write32(self.ap_page_va + AP88_OFFSET, desired);
            io::device_fence();
        }
        if self.checked_word()? != desired {
            return Err(Error::Hardware);
        }
        Ok(())
    }
    fn arm_by(&mut self, absolute_ns: u64) -> Result<(), Error> {
        arm_timer(absolute_ns)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::boxed::Box;
    #[repr(C, align(4096))]
    struct Page([u32; 1024]);
    fn model() -> (Box<Page>, Box<Page>) {
        let mut ap = Box::new(Page(core::array::from_fn(|i| 0xa5000000 | i as u32)));
        let mut power = Box::new(Page([0; 1024]));
        ap.0[88] = 0x76a02;
        power.0[GPIO_PMGR_OFFSET as usize / 4] = 255;
        (ap, power)
    }
    #[test]
    fn actual_fixed_gpio_rmw_preserves_all_other_words_and_nondata_bits() {
        let (mut ap, mut power) = model();
        let before = ap.0;
        let mut native = unsafe {
            Native::from_admitted_views(ap.0.as_mut_ptr() as u64, power.0.as_mut_ptr() as u64)
        };
        assert_eq!(native.read_latch(), Ok(false));
        native.set_latch(true).unwrap();
        assert_eq!(ap.0[88], before[88] | 1);
        native.set_latch(false).unwrap();
        assert_eq!(ap.0, before);
        assert_eq!(power.0[GPIO_PMGR_OFFSET as usize / 4], 255);
    }
    #[test]
    fn lock_mux_irqmode_and_unretained_power_refuse_ap88_store() {
        for (pin, pwr) in [
            (0x76a02 | (1 << 21), 255),
            (0x76a02 | (1 << 5), 255),
            ((0x76a02 & !14) | 4, 255),
            (0x76a02, 15),
            (0x76a02, 255 | (1 << 28)),
            (0x76a02, 255 | (1 << 11)),
            (0x76a02, 255 | (1 << 31)),
            (0x76a02, 255 | (1 << 10)),
        ] {
            let (mut ap, mut power) = model();
            ap.0[88] = pin;
            power.0[GPIO_PMGR_OFFSET as usize / 4] = pwr;
            let before = ap.0;
            let mut native = unsafe {
                Native::from_admitted_views(ap.0.as_mut_ptr() as u64, power.0.as_mut_ptr() as u64)
            };
            assert_eq!(native.set_latch(true), Err(Error::Hardware));
            assert_eq!(ap.0, before);
        }
    }
}

impl LowActuator for Native {
    fn force_low(&mut self) -> Result<LowWrite, Error> {
        let started_ns = crate::time::now_ns();
        let power_before = io::read32(self.pmgr_page_va + GPIO_PMGR_OFFSET);
        let pin_before = self.checked_word()?;
        let desired = pin_before & !1;
        // Fixed DATA=0 only. Even an already-low check performs exactly one
        // store; callers cannot choose a pin, address, value, delay or mode.
        io::device_fence();
        self.low_writes += 1;
        io::write32(self.ap_page_va + AP88_OFFSET, desired);
        io::device_fence();
        let pin_after = self.checked_word()?;
        let power_after = io::read32(self.pmgr_page_va + GPIO_PMGR_OFFSET);
        io::device_fence();
        let completed_ns = crate::time::now_ns();
        if pin_after != desired || !gpio_active(power_before) || !gpio_active(power_after) {
            return Err(Error::Hardware);
        }
        Ok(LowWrite {
            started_ns,
            completed_ns,
            pin_before,
            pin_after,
            power_before,
            power_after,
        })
    }
    fn counts(&self) -> (u64, u64) {
        (self.low_writes, self.high_writes)
    }
}

/// Shared architectural timer adapter; the RAM fixture uses no MMIO mapping.
pub(super) fn arm_timer(absolute_ns: u64) -> Result<(), Error> {
    if crate::cpu::index() != 0 || crate::time::tick_hz() == 0 || absolute_ns == u64::MAX {
        return Err(Error::Timer);
    }
    let at = crate::time::ticks_at_ns(absolute_ns);
    if at == u64::MAX || at <= crate::platform::ticks() {
        return Err(Error::Timer);
    }
    crate::generic_timer::arm_by(at);
    // Actual comparator readback, not just the generic timer's cached ARMED value.
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        let cval: u64;
        let ctl: u64;
        unsafe {
            core::arch::asm!("isb","mrs {cval}, cntv_cval_el0","mrs {ctl}, cntv_ctl_el0",cval=out(reg)cval,ctl=out(reg)ctl,options(nostack,preserves_flags));
        }
        if cval > at || ctl & 3 != 1 {
            return Err(Error::Timer);
        }
        Ok(())
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    Err(Error::Unqualified)
}
#[cfg(test)]
mod low_tests {
    use super::*;
    #[repr(C, align(4096))]
    struct Page([u32; 1024]);
    #[test]
    fn fixed_same_low_write_uses_actual_word_boundary_preserves_full_pages() {
        let mut ap = std::boxed::Box::new(Page(core::array::from_fn(|i| 0xa5000000 | i as u32)));
        let mut pmgr = std::boxed::Box::new(Page([0; 1024]));
        ap.0[88] = 0x76a02;
        pmgr.0[0x120 / 4] = 255;
        let before = ap.0;
        let power = pmgr.0;
        let mut n = unsafe {
            Native::from_admitted_views(ap.0.as_mut_ptr() as u64, pmgr.0.as_mut_ptr() as u64)
        };
        let r = n.force_low().unwrap();
        assert_eq!(r.pin_before, before[88]);
        assert_eq!(r.pin_after, before[88]);
        assert_eq!(n.counts(), (1, 0));
        assert_eq!(ap.0, before);
        assert_eq!(pmgr.0, power);
    }
}
