// SPDX-License-Identifier: GPL-2.0-only
//! Owned fixed MSS watchdog interrupt. No user notification or ACK authority.
use super::qcom_mss_io::Resources;
use crate::{ipc::Notification, irq::Interrupt};
use alloc::sync::Arc;
use core::mem::ManuallyDrop;
use dross_abi::Error;
const SOURCE: u32 = qcom_mss::WATCHDOG_INTID;
const WATCHDOG: u64 = 1;
pub(super) struct Watchdog {
    _binding: ManuallyDrop<Interrupt>,
    notification: ManuallyDrop<Arc<Notification>>,
}
impl Watchdog {
    /// # Safety
    /// The actual exclusive MSS lease and finite whole-boot guard are held, and
    /// Resources came from the exact stock watchdog SPI266/edge-rising admission.
    /// No MSS reset/boot has started yet. Route is fixed to kernel CPU0.
    pub(super) unsafe fn bind(_resources: &Resources) -> Result<Self, Error> {
        let notification = Arc::new(Notification::new()?);
        // Claim first: a failed bind must never reconfigure another owner's source.
        let binding = Interrupt::bind(SOURCE, 0, notification.clone(), WATCHDOG)?;
        let owner = Self {
            _binding: ManuallyDrop::new(binding),
            notification: ManuallyDrop::new(notification),
        };
        // FDT source tuple flags1, matching R11 request_irq IRQF_TRIGGER_RISING.
        // An earlier delivered interrupt remains latched; it is never cleared to
        // manufacture a quiet/fresh epoch. No IRQ ACK is exposed by this object.
        crate::irq::configure(SOURCE, true);
        Ok(owner)
    }
    pub(super) fn verify_quiet(&self) -> Result<(), Error> {
        if self.seen() {
            Err(Error::Busy)
        } else {
            Ok(())
        }
    }
    pub(super) fn seen(&self) -> bool {
        self.notification.pending_bits() & WATCHDOG != 0 || self._binding.pending().unwrap_or(true)
    }
}
// No Drop unbind or notification clear. A pending watchdog makes the session
// quarantine; GIC dispatch masks the delivered source until actual system reset.
