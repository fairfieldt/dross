//! Execution mechanisms supplied by the selected board/firmware backend.
pub(crate) mod device_timestamp;

/// Cache maintenance is privileged on AArch64. The caller first validates an
/// owned RAM object/range; no user VA or physical-address operand reaches here.
/// PoC operations and barriers follow Linux v6.12 arch/arm64/mm/cache.S.
pub(crate) fn dma_cache_sync(address: u64, bytes: u64, operation: u64) -> Result<(), dross_abi::Error> {
    #[cfg(target_arch = "aarch64")]
    {
        use core::arch::asm;
        use dross_abi::{Error, dma::sync};
        let ctr: u64;
        unsafe { asm!("mrs {}, ctr_el0", out(reg) ctr); }
        let stride = 4u64 << ((ctr >> 16) & 15);
        let cwg = (ctr >> 24) & 15;
        if stride > sync::ALIGN || (cwg != 0 && 4u64 << cwg > sync::ALIGN) {
            return Err(Error::NotSupported);
        }
        unsafe { asm!("dsb sy"); }
        let mut at = address;
        while at < address + bytes {
            unsafe {
                match operation {
                    sync::CLEAN => asm!("dc cvac, {}", in(reg) at),
                    sync::INVALIDATE => asm!("dc ivac, {}", in(reg) at),
                    sync::CLEAN_INVALIDATE => asm!("dc civac, {}", in(reg) at),
                    _ => return Err(Error::InvalidArgs),
                }
            }
            at += stride;
        }
        unsafe { asm!("dsb sy"); }
    }
    #[cfg(target_arch = "x86_64")]
    {
        let _ = (address, bytes, operation);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    { let _ = (address, bytes, operation); return Err(dross_abi::Error::NotSupported); }
    Ok(())
}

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
/// Just before a CPU halts in the idle loop, for platform CPU performance states: a counter tick by which the CPU
/// must wake again, if the platform needs one.
pub fn cpu_idle_enter() -> Option<u64> {
    #[cfg(target_arch = "aarch64")]
    return crate::board::cpufreq::idle_enter();
    #[cfg(not(target_arch = "aarch64"))]
    None
}
/// Just after a CPU wakes in the idle loop, before it takes the interrupt that woke it.
pub fn cpu_idle_exit() {
    #[cfg(target_arch = "aarch64")]
    crate::board::cpufreq::idle_exit();
}
/// The CPUs that do less work per clock (and use less energy for it), where light threads belong; zero where all CPUs
/// are alike or the platform doesn't know.
pub fn cpu_little_mask() -> u64 {
    #[cfg(target_arch = "aarch64")]
    return crate::board::cpufreq::little_mask();
    #[cfg(not(target_arch = "aarch64"))]
    0
}
/// From the scheduler's timer interrupt, for platform CPU performance states.
pub fn cpu_tick() {
    #[cfg(target_arch = "aarch64")]
    crate::board::cpufreq::tick();
}
/// While a CPU runs a thread: a counter tick by which the timer must interrupt it, for platform CPU performance
/// states, if the platform needs one.
pub fn cpu_tick_due() -> Option<u64> {
    #[cfg(target_arch = "aarch64")]
    return crate::board::cpufreq::tick_due();
    #[cfg(not(target_arch = "aarch64"))]
    None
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


pub(crate) fn audio_cutoff_home()->Result<(),dross_abi::Error>{
    #[cfg(target_arch="aarch64")] return crate::board::audio_cutoff::home();
    #[cfg(not(target_arch="aarch64"))] Err(dross_abi::Error::NotSupported)
}
pub(crate) fn audio_cutoff_request(p:&alloc::sync::Arc<crate::process::Process>,h:u32,op:u64,epoch:u64,feedback:Option<dross_abi::audio_cutoff::Feedback>)->Result<u64,dross_abi::Error>{
    #[cfg(target_arch="aarch64")] return crate::board::audio_cutoff::request(p,h,op,epoch,feedback);
    #[cfg(not(target_arch="aarch64"))] {let _=(p,h,op,epoch,feedback);Err(dross_abi::Error::NotSupported)}
}
pub(crate) fn audio_cutoff_query(p:&alloc::sync::Arc<crate::process::Process>,h:u32,epoch:u64)->Result<dross_abi::audio_cutoff::Snapshot,dross_abi::Error>{
    #[cfg(target_arch="aarch64")] return crate::board::audio_cutoff::query(p,h,epoch);
    #[cfg(not(target_arch="aarch64"))] {let _=(p,h,epoch);Err(dross_abi::Error::NotSupported)}
}
pub(crate) fn audio_cutoff_handle_closed(p:&crate::process::Process,h:u32,e:&crate::object::Entry)->Result<(),dross_abi::Error>{
    #[cfg(target_arch="aarch64")] return crate::board::audio_cutoff::handle_closed(p,h,e);
    #[cfg(not(target_arch="aarch64"))] {let _=(p,h,e);Ok(())}
}
pub(crate) fn audio_cutoff_process_dying(p:&crate::process::Process){
    #[cfg(target_arch="aarch64")] crate::board::audio_cutoff::process_dying(p);
    #[cfg(not(target_arch="aarch64"))] let _=p;
}

/// A process with no threads left: platform authority it held is released after a proof (DRIVER-RESTART.md section 3).
pub(crate) fn process_gone(p:&crate::process::Process){
    #[cfg(target_arch="aarch64")] crate::iommu::process_gone(p);
    // Then its power leases, which the next holder of a released domain must show.
    #[cfg(target_arch="aarch64")] crate::board::qcom_power::process_gone(p);
    #[cfg(not(target_arch="aarch64"))] let _=p;
}

/// PCIe has no runtime stop receipt. Death seals the exact epoch and retains.
pub(crate) fn pcie_dma_process_dying(p:&crate::process::Process){
    #[cfg(target_arch="aarch64")] crate::iommu::pcie_process_dying(p);
    #[cfg(not(target_arch="aarch64"))] let _=p;
}

pub(crate) fn sio_admac_deny_home()->Result<(),dross_abi::Error>{
    #[cfg(target_arch="aarch64")] return crate::board::sio_admac_deny::home();
    #[cfg(not(target_arch="aarch64"))] Err(dross_abi::Error::NotSupported)
}
pub(crate) fn sio_admac_deny_request(p:&alloc::sync::Arc<crate::process::Process>,h:u32,op:u64,epoch:u64)->Result<u64,dross_abi::Error>{
    #[cfg(target_arch="aarch64")] return crate::board::sio_admac_deny::request(p,h,op,epoch);
    #[cfg(not(target_arch="aarch64"))] {let _=(p,h,op,epoch);Err(dross_abi::Error::NotSupported)}
}
pub(crate) fn sio_admac_deny_query(p:&alloc::sync::Arc<crate::process::Process>,h:u32,epoch:u64)->Result<dross_abi::sio_admac_deny::Snapshot,dross_abi::Error>{
    #[cfg(target_arch="aarch64")] return crate::board::sio_admac_deny::query(p,h,epoch);
    #[cfg(not(target_arch="aarch64"))] {let _=(p,h,epoch);Err(dross_abi::Error::NotSupported)}
}
pub(crate) fn sio_admac_deny_handle_closed(p:&crate::process::Process,h:u32,e:&crate::object::Entry){
    #[cfg(target_arch="aarch64")] crate::board::sio_admac_deny::handle_closed(p,h,e);
    #[cfg(not(target_arch="aarch64"))] let _=(p,h,e);
}
pub(crate) fn sio_admac_deny_process_dying(p:&crate::process::Process){
    #[cfg(target_arch="aarch64")] crate::board::sio_admac_deny::process_dying(p);
    #[cfg(not(target_arch="aarch64"))] let _=p;
}

pub(crate) fn pcie_dependent(p:&alloc::sync::Arc<crate::process::Process>,a:[u64;6])->Result<u64,dross_abi::Error>{
    #[cfg(target_arch="aarch64")] return crate::board::pcie_dma::dependent(p,a);
    #[cfg(not(target_arch="aarch64"))] {let _=(p,a);Err(dross_abi::Error::NotSupported)}
}
pub(crate) fn pcie_cold_deny_request(p:&alloc::sync::Arc<crate::process::Process>,h:u32,op:u64,epoch:u64,arg:u64,index:u64,floor:u64)->Result<u64,dross_abi::Error>{
    #[cfg(target_arch="aarch64")] return crate::board::pcie_dma::cold_request(p,h,op,epoch,arg,index,floor);
    #[cfg(not(target_arch="aarch64"))] {let _=(p,h,op,epoch,arg,index,floor);Err(dross_abi::Error::NotSupported)}
}
pub(crate) fn pcie_cold_deny_progress(p:&alloc::sync::Arc<crate::process::Process>,h:u32,op:u64,epoch:u64,index:u64,stage:u8,outcome:u16){
    #[cfg(target_arch="aarch64")] crate::board::pcie_dma::cold_progress(p,h,op,epoch,index,stage,outcome);
    #[cfg(not(target_arch="aarch64"))] let _=(p,h,op,epoch,index,stage,outcome);
}
pub(crate) fn pcie_cold_deny_handle_closed(p:&crate::process::Process,h:u32,e:&crate::object::Entry){
    #[cfg(target_arch="aarch64")] crate::board::pcie_dma::cold_handle_closed(p,h,e);
    #[cfg(not(target_arch="aarch64"))] let _=(p,h,e);
}

pub(crate) fn pmgr_handle_closed(p:&crate::process::Process,h:u32,e:&crate::object::Entry){
    #[cfg(target_arch="aarch64")] crate::board::pmgr_owner::closed(p,h,e);
    #[cfg(not(target_arch="aarch64"))] let _=(p,h,e);
}

pub(crate) fn sio_guard(p:&alloc::sync::Arc<crate::process::Process>,r:dross_abi::sio_admac_guard::Request)->Result<dross_abi::sio_admac_guard::Reply,dross_abi::Error>{
    #[cfg(target_arch="aarch64")] return crate::board::sio_admac_deny::guard(p,r);
    #[cfg(not(target_arch="aarch64"))] {let _=(p,r);Err(dross_abi::Error::NotSupported)}
}
pub(crate) fn sio_guard_output_failed(){
    #[cfg(target_arch="aarch64")] crate::board::sio_admac_deny::guard_output_failed();
}
/// Reserved shared platform controls cannot be recovered through a broader physical grant.
pub fn platform_power_mmio_owned(physical:u64,bytes:u64)->bool {
    #[cfg(target_arch = "aarch64")]
    return crate::board::qcom_power::kernel_mmio_owned(physical,bytes)
        || crate::board::finite_watchdog_mmio_owned(physical,bytes)
        || crate::board::adsp_inventory_mmio_owned(physical,bytes)
        || crate::board::qcom_pmic::kernel_mmio_owned(physical,bytes)
        || crate::board::qcom_adsp_start::kernel_mmio_owned(physical,bytes);
    #[cfg(not(target_arch = "aarch64"))]
    {let _=(physical,bytes);false}
}
