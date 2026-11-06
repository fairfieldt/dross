//! Native ordering for device registers and coherent DMA buffers. Kept with
//! the shared interface so libraries need not select a program runtime.
//! These barriers do not provide cache maintenance for non-coherent devices.

/// Order device-register accesses against each other and normal memory.
/// x86 retains its existing volatile/uncached MMIO path. FU740 needs explicit
/// I/O-domain fences; volatile alone supplies no such hardware ordering.
#[inline(always)]
pub fn device_fence() {
    #[cfg(target_arch = "riscv64")]
    unsafe {
        core::arch::asm!("fence iorw, iorw", options(nostack));
    }
}

/// Publish coherent descriptor contents before their ownership/cycle store.
#[inline(always)]
pub fn dma_release() {
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::Release);
    #[cfg(target_arch = "riscv64")]
    unsafe {
        core::arch::asm!("fence rw, w", options(nostack));
    }
}

/// Observe coherent descriptor contents after its ownership/cycle load.
#[inline(always)]
pub fn dma_acquire() {
    #[cfg(target_arch = "riscv64")]
    unsafe {
        core::arch::asm!("fence r, rw", options(nostack));
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::Acquire);
}
