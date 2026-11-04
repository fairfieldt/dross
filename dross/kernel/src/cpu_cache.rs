//! Establish the CPU's architectural cache/write-protection policy after INIT.
//! Read every memory-type MSR before enabling caches; an AP must agree with
//! the BSP rather than silently caching shared memory with a different type.
use super::{Features, cpuid, rdmsr, wrmsr};

const FIXED: [u32; 11] = [
    0x250, 0x258, 0x259, 0x268, 0x269, 0x26a, 0x26b, 0x26c, 0x26d, 0x26e, 0x26f,
];
const MAX_VARIABLE: usize = 32;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Policy {
    pat: u64,
    cap: u64,
    default: u64,
    variable: [[u64; 2]; MAX_VARIABLE],
    fixed: [u64; 11],
    has_mtrr: bool,
    has_amd_memory: bool,
    amd_syscfg: u64,
    amd_top_mem: u64,
    amd_top_mem2: u64,
}
static BSP: spin::Once<Policy> = spin::Once::new();
impl Policy {
    fn capture() -> Self {
        let mut p = Self {
            pat: rdmsr(0x277),
            cap: 0,
            default: 0,
            variable: [[0; 2]; MAX_VARIABLE],
            fixed: [0; 11],
            has_mtrr: cpuid(1, 0).3 & (1 << 12) != 0,
            has_amd_memory: false,
            amd_syscfg: 0,
            amd_top_mem: 0,
            amd_top_mem2: 0,
        };
        if p.has_mtrr {
            p.cap = rdmsr(0xfe);
            p.default = rdmsr(0x2ff);
            let count = (p.cap & 255) as usize;
            assert!(count <= MAX_VARIABLE, "more variable MTRRs than supported");
            for index in 0..count {
                p.variable[index] = [
                    rdmsr(0x200 + index as u32 * 2),
                    rdmsr(0x201 + index as u32 * 2),
                ];
            }
            if p.cap & (1 << 8) != 0 {
                for (value, msr) in p.fixed.iter_mut().zip(FIXED) {
                    *value = rdmsr(msr);
                }
            }
        }
        let features = Features::detect();
        p.has_amd_memory =
            features.vendor == *b"AuthenticAMD" && !features.hypervisor && features.family >= 0x10;
        if p.has_amd_memory {
            p.amd_syscfg = rdmsr(0xc0010010);
            p.amd_top_mem = rdmsr(0xc001001a);
            p.amd_top_mem2 = rdmsr(0xc001001d);
        }
        p
    }
    fn fingerprint(&self) -> u64 {
        let mut hash = 0xcbf29ce484222325u64;
        for value in [
            self.pat,
            self.cap,
            self.default,
            self.amd_syscfg,
            self.amd_top_mem,
            self.amd_top_mem2,
        ]
        .into_iter()
        .chain(self.variable.iter().flatten().copied())
        .chain(self.fixed)
        {
            for byte in value.to_le_bytes() {
                hash = (hash ^ byte as u64).wrapping_mul(0x100000001b3);
            }
        }
        hash
    }
    fn log_bsp(&self) {
        crate::println!(
            "cpu0: cache policy PAT={:#018x} MTRRcap={:#x} default={:#x}",
            self.pat,
            self.cap,
            self.default
        );
        for (index, [base, mask]) in self
            .variable
            .iter()
            .copied()
            .enumerate()
            .take((self.cap & 255) as usize)
        {
            crate::println!("cpu0: MTRR{index} base={base:#018x} mask={mask:#018x}");
        }
        if self.cap & (1 << 8) != 0 {
            crate::println!("cpu0: fixed MTRRs {:x?}", self.fixed);
        }
        if self.has_amd_memory {
            crate::println!(
                "cpu0: AMD memory SYSCFG={:#x} TOP_MEM={:#x} TOP_MEM2={:#x}",
                self.amd_syscfg,
                self.amd_top_mem,
                self.amd_top_mem2
            );
        }
    }
    fn log_difference(&self, expected: &Self, index: u32) {
        crate::println!(
            "cpu{index}: initial memory-type policy {:#018x}, PAT={:#x}, MTRRdefault={:#x}; installing BSP policy",
            self.fingerprint(),
            self.pat,
            self.default
        );
        for (i, (old, new)) in self.variable.iter().zip(&expected.variable).enumerate() {
            if old != new {
                crate::println!(
                    "cpu{index}: prior MTRR{i} base={:#018x} mask={:#018x}",
                    old[0],
                    old[1]
                );
            }
        }
        for (i, (old, new)) in self.fixed.iter().zip(&expected.fixed).enumerate() {
            if old != new {
                crate::println!("cpu{index}: prior fixed MTRR{:#x}={old:#018x}", FIXED[i]);
            }
        }
        if self.has_amd_memory
            && (self.amd_syscfg, self.amd_top_mem, self.amd_top_mem2)
                != (
                    expected.amd_syscfg,
                    expected.amd_top_mem,
                    expected.amd_top_mem2,
                )
        {
            crate::println!(
                "cpu{index}: prior AMD memory SYSCFG={:#x} TOP_MEM={:#x} TOP_MEM2={:#x}",
                self.amd_syscfg,
                self.amd_top_mem,
                self.amd_top_mem2
            );
        }
    }
    /// Caller has CD=1,NW=0 and has flushed this CPU. Other CPUs already use
    /// this BSP policy; the joining AP remains uncached until readback agrees.
    unsafe fn install(&self) {
        unsafe {
            let cr4: u64;
            let cr3: u64;
            core::arch::asm!("mov {}, cr4",out(reg)cr4);
            core::arch::asm!("mov {}, cr3",out(reg)cr3);
            core::arch::asm!("mov cr4, {}",in(reg)cr4&!(1<<7));
            core::arch::asm!("mov cr3, {}",in(reg)cr3);
            if self.has_mtrr {
                wrmsr(0x2ff, self.default & !(1 << 11));
                if self.has_amd_memory {
                    wrmsr(0xc0010010, self.amd_syscfg | 1 << 19);
                    wrmsr(0xc001001a, self.amd_top_mem);
                    wrmsr(0xc001001d, self.amd_top_mem2);
                }
                for (i, [base, mask]) in self
                    .variable
                    .iter()
                    .copied()
                    .enumerate()
                    .take((self.cap & 255) as usize)
                {
                    wrmsr(0x201 + i as u32 * 2, 0);
                    wrmsr(0x200 + i as u32 * 2, base);
                    wrmsr(0x201 + i as u32 * 2, mask);
                }
                if self.cap & (1 << 8) != 0 {
                    for (msr, value) in FIXED.into_iter().zip(self.fixed) {
                        wrmsr(msr, value);
                    }
                }
                if self.has_amd_memory {
                    wrmsr(0xc0010010, self.amd_syscfg);
                }
                wrmsr(0x2ff, self.default);
            }
            wrmsr(0x277, self.pat);
            core::arch::asm!("wbinvd", options(nostack));
            core::arch::asm!("mov cr3, {}",in(reg)cr3);
            core::arch::asm!("mov cr4, {}",in(reg)cr4);
        }
    }
}

pub(super) fn initialize(index: u32) {
    assert!(
        !x86_64::instructions::interrupts::are_enabled(),
        "cache policy requires interrupts disabled"
    );
    let mut policy = Policy::capture();
    if index == 0 {
        BSP.call_once(|| policy);
        policy.log_bsp();
    }
    let expected = BSP.get().expect("BSP memory-type policy initialized first");
    assert_eq!(
        (policy.cap, policy.has_mtrr, policy.has_amd_memory),
        (expected.cap, expected.has_mtrr, expected.has_amd_memory),
        "AP memory-type capabilities differ from BSP"
    );
    let original: u64;
    // INIT leaves CD/NW set. Flush with CD=1,NW=0 before enabling cache fills;
    // a joining AP must have the same memory-type MSRs as the BSP.
    // WP enforces kernel read-only mappings, NE routes x87 faults to #MF, and
    // MP plus clear EM/TS selects eager native FPU switching.
    unsafe {
        core::arch::asm!("mov {}, cr0",out(reg)original);
        core::arch::asm!("mov cr0, {}",in(reg)(original|1<<30)&!(1<<29));
        core::arch::asm!("wbinvd", options(nostack));
        if policy != *expected {
            policy.log_difference(expected, index);
            expected.install();
            policy = Policy::capture();
        }
        assert_eq!(
            &policy, expected,
            "AP memory-type readback differs before cache enable"
        );
        let enabled =
            (original | 1 << 1 | 1 << 5 | 1 << 16) & !(1 << 2 | 1 << 3 | 1 << 29 | 1 << 30);
        core::arch::asm!("mov cr0, {}",in(reg)enabled);
        crate::println!(
            "cpu{index}: CR0 {original:#x}->{enabled:#x}, memory-type policy {:#018x}",
            policy.fingerprint()
        );
    }
}
