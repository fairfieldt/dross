//! Narrow kernel bridge from the board watchdog owner to the UFS IOMMU owner.
use super::qcom_watchdog_runtime;
use dross_abi::Error;

pub(crate) struct UfsHandoffGuard(qcom_watchdog_runtime::FiniteGuard);

pub(crate) fn borrow_ufs_handoff() -> Result<UfsHandoffGuard, Error> {
    qcom_watchdog_runtime::borrow_ufs_handoff().map(UfsHandoffGuard)
}

impl UfsHandoffGuard {
    pub(crate) fn deadline(&self) -> u64 {
        self.0.deadline()
    }
    pub(crate) fn verify_deadline(&self, now: u64, deadline: u64) -> Result<(), Error> {
        self.0.verify_deadline(now, deadline)
    }
    pub(crate) fn complete_after_healthy_operation(&mut self) -> Result<(), Error> {
        self.0.complete_after_healthy_operation()
    }
}
