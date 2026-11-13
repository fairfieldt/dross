// SPDX-License-Identifier: GPL-2.0-only
//! The one secure-call lane. Dropping a guard never declares firmware stopped.
use core::sync::atomic::{AtomicBool, Ordering};
use qcom_mdt::{Error, Result};
static OWNED: AtomicBool = AtomicBool::new(false);
pub(crate) struct Serialization(());
impl Serialization {
    pub(crate) fn acquire() -> Result<Self> {
        OWNED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Error::Busy)?;
        Ok(Self(()))
    }
    /// # Safety
    /// Every issued secure frame definitively returned with no continuation
    /// remaining, or none was issued. Unknown status, limits and deadlines
    /// must quarantine this guard instead. Never expose this as a user action.
    pub(crate) unsafe fn release_definitive(self) {
        OWNED.store(false, Ordering::Release);
    }
}
// No Drop release: uncertainty is sticky until hardware reset.
