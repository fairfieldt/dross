pub fn rdtsc() -> u64 {
    crate::time::now_ns()
}
pub fn index() -> u32 {
    crate::sched::try_current().map_or(0, |t| t.cpu)
}
pub struct Cpu {
    pub index: usize,
}
pub fn this() -> Cpu {
    Cpu {
        index: index() as usize,
    }
}
pub fn cpuid(leaf: u32, sub: u32) -> (u32, u32, u32, u32) {
    #[cfg(target_arch = "x86_64")]
    {
        let r = core::arch::x86_64::__cpuid_count(leaf, sub);
        (r.eax, r.ebx, r.ecx, r.edx)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (leaf, sub);
        (0, 0, 0, 0)
    }
}
