//! Execution mechanisms supplied by the selected board/firmware backend.
pub(crate) mod device_timestamp;

/// Read one platform-selected device timer. Authority is checked separately;
/// unsupported boards must not fall back to the scheduler's virtual counter.
pub fn device_timestamp(scope: u64) -> Result<u64, dross_abi::Error> {
    #[cfg(target_arch = "aarch64")]
    return crate::board::device_timestamp(scope);
    #[cfg(not(target_arch = "aarch64"))]
    { let _ = scope; Err(dross_abi::Error::NotSupported) }
}

/// Fixed backing budget for a validated device's private allocation-custody
/// scope. This is allocation policy, not DMA or translation authority.
pub fn private_dma_budget(scope: u64) -> u64 {
    #[cfg(target_arch = "aarch64")]
    return crate::board::private_dma_budget(scope);
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = scope;
        dross_abi::dma::private::MAX_PINNED
    }
}
/// A dedicated device owner may invalidate only its platform-selected
/// translation mechanism. This is independent of allocation custody authority.
pub fn device_translation_invalidate(scope: u64) -> Result<(), dross_abi::Error> {
    #[cfg(target_arch = "aarch64")]
    return crate::board::device_translation_invalidate(scope);
    #[cfg(not(target_arch = "aarch64"))]
    { let _ = scope; Err(dross_abi::Error::NotSupported) }
}
/// Monotonic counter ticks. Units are converted by `time`, never assumed to be CPU cycles.
pub fn ticks() -> u64 {
    #[cfg(target_arch = "x86_64")]
    return crate::cpu::rdtsc();
    #[cfg(target_arch = "riscv64")]
    return crate::cpu::rdtime();
    #[cfg(target_arch = "aarch64")]
    return crate::cpu::cntvct();
}
/// This CPU's timer interrupt, at a deadline in `ticks`: the local APIC on x86, SBI on rv64, the generic timer on aarch64.
pub mod timer {
    #[cfg(target_arch = "x86_64")]
    use crate::apic::{timer_arm as backend_arm, timer_arm_by as backend_arm_by, timer_disarm as backend_disarm};
    #[cfg(target_arch = "aarch64")]
    use crate::generic_timer::{arm as backend_arm, arm_by as backend_arm_by, disarm as backend_disarm};
    #[cfg(target_arch = "riscv64")]
    use crate::sbi_timer::{arm as backend_arm, arm_by as backend_arm_by, disarm as backend_disarm};
    pub fn arm(deadline: u64) {
        backend_arm(deadline);
    }
    /// Keep an earlier timer armed; one obsolete deadline may fire before the next one.
    pub fn arm_by(deadline: u64) {
        backend_arm_by(deadline);
    }
    pub fn disarm() {
        backend_disarm();
    }
}
/// Interrupts between CPUs, through each platform's interrupt controller.
pub mod ipi {
    #[cfg(target_arch = "x86_64")]
    use crate::apic::send_ipi;
    #[cfg(not(target_arch = "x86_64"))]
    use crate::irq::send_ipi;
    pub fn reschedule(cpu: u32) {
        let pc = crate::cpu::get(cpu as usize).expect("online target CPU");
        send_ipi(pc.hw_id, crate::interrupts::RESCHED as u64);
    }
}
