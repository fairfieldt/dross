pub fn rdtsc() -> u64 {
    crate::time::now_ns()
}
pub fn index() -> u32 {
    crate::sched::try_current().map_or(0, |t| t.cpu_index())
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

#[cfg(target_arch = "x86_64")]
pub const PLATFORM: &[u8] = b"x86_64";
#[cfg(target_arch = "riscv64")]
pub const PLATFORM: &[u8] = b"riscv64";
#[cfg(target_arch = "aarch64")]
pub const PLATFORM: &[u8] = b"aarch64";
#[cfg(target_arch = "x86_64")]
pub const ELF_MACHINE: u16 = 62;
#[cfg(target_arch = "riscv64")]
pub const ELF_MACHINE: u16 = 243;
#[cfg(target_arch = "aarch64")]
pub const ELF_MACHINE: u16 = 183;
#[cfg(not(target_arch = "riscv64"))]
pub const PIE_BASE: u64 = 0x0000_5555_0000_0000;
#[cfg(target_arch = "riscv64")]
pub const PIE_BASE: u64 = 0x2000_0000;
#[cfg(not(target_arch = "riscv64"))]
pub const INTERP_BASE: u64 = 0x0000_7f00_0000_0000;
#[cfg(target_arch = "riscv64")]
pub const INTERP_BASE: u64 = 0x6000_0000;
pub const STACK_TOP: u64 = dross_abi::USER_TOP - 0x10000;
#[cfg(not(target_arch = "x86_64"))]
pub const SIGRETURN_ADDRESS: u64 = dross_abi::USER_TOP - 4096;
/// addi a7,zero,139; ecall. RISC-V has no sa_restorer kernel ABI field.
#[cfg(target_arch = "riscv64")]
pub const SIGRETURN_CODE: [u8; 8] = [0x93, 0x08, 0xb0, 0x08, 0x73, 0, 0, 0];
/// mov x8,#139; svc #0. Linux's vDSO has this for programs without an sa_restorer.
#[cfg(target_arch = "aarch64")]
pub const SIGRETURN_CODE: [u8; 8] = [0x68, 0x11, 0x80, 0xd2, 0x01, 0, 0, 0xd4];

pub fn hwcap() -> u64 {
    #[cfg(target_arch = "x86_64")]
    {
        cpuid(1, 0).3 as u64
    }
    // FP and ASIMD, which the kernel enables and the architecture's programs may assume. Nothing beyond the baseline.
    #[cfg(target_arch = "aarch64")]
    {
        0b11
    }
    // Native RV64GC supports IMAFDC; advertise neither Q nor vector state.
    #[cfg(target_arch = "riscv64")]
    {
        0x112d
    }
}
pub fn elf_flags_supported(flags: u32) -> bool {
    #[cfg(not(target_arch = "riscv64"))]
    {
        let _ = flags;
        true
    }
    // LP64 soft/single/double float are compatible with RV64GC. RVE, Q and
    // unadvertised mandatory extensions use different execution contracts.
    #[cfg(target_arch = "riscv64")]
    {
        flags & !7 == 0 && flags & 6 != 6
    }
}
