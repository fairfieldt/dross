use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
pub const MAX_CPUS: usize = 64;
/// Pages of each CPU's panic stack, where a fatal kernel exception is reported from.
pub const PANIC_STACK_PAGES: usize = 16;
#[repr(C, align(4096))]
pub struct PerCpu {
    pub self_ptr: u64,
    pub kstack_top: u64,
    pub user_rsp: u64,
    /// Where a fatal kernel exception reports from.
    pub panic_stack: u64,
    /// The stack this CPU runs on, which says whether a fault was an overflow. trap.S checks an interrupt's stack
    /// pointer against it, and it changes only with the stack pointer.
    pub stack: crate::arch::StackBounds,
    /// The idle thread's stack, the one the CPU started on.
    idle_stack: crate::arch::StackBounds,
    pub index: u32,
    /// MPIDR_EL1's affinity fields, packed Aff3.Aff2.Aff1.Aff0.
    pub hw_id: u32,
    /// Local I/F-masked guarded-window/urgent-handler lifetime. Exception entry
    /// reads this before any synchronous fatal formatting or stack descent.
    pub cutoff_active: AtomicBool,
    pub sched: crate::sched::Cpu,
}
static CPUS: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static DATA_CACHE_LINE_MIN: AtomicU64 = AtomicU64::new(u64::MAX);
static INSTRUCTION_FEATURES: AtomicU64 = AtomicU64::new(u64::MAX);
fn decode_instruction_features(pfr0: u64, isar0: u64) -> u64 {
    use dross_abi::cpu_features::aarch64::{NEON, LSE, RDM};
    // Arm ID_AA64PFR0_EL1.AdvSIMD and ID_AA64ISAR0_EL1.Atomic/RDM.
    // Reject reserved encodings instead of advertising unrecognized features.
    let neon = matches!((pfr0 >> 20) & 15, 0 | 1);
    let lse = matches!((isar0 >> 20) & 15, 2 | 3);
    let rdm = (isar0 >> 28) & 15 == 1;
    if !neon { return if lse { LSE } else { 0 }; }
    NEON | if lse { LSE } else { 0 } | if rdm { RDM } else { 0 }
}
/// All boot CPUs enter before user processes start. Cache only the intersection
/// so optional instructions remain valid when a thread migrates between cores.
pub fn instruction_features() -> u64 {
    let features = INSTRUCTION_FEATURES.load(Ordering::Acquire);
    if features == u64::MAX { 0 } else { features }
}
fn data_cache_line(ctr: u64) -> u64 { 4 << ((ctr >> 16) & 15) }
/// All boot CPUs enter before device capabilities are issued. Retain the
/// smallest line even if a core later goes idle; owner threads can migrate.
pub fn minimum_data_cache_line() -> Option<u64> {
    let line=DATA_CACHE_LINE_MIN.load(Ordering::Acquire);
    (line!=u64::MAX).then_some(line)
}
/// The virtual counter, CNTVCT_EL0.
pub fn cntvct() -> u64 {
    let v;
    unsafe {
        asm!("isb", "mrs {}, cntvct_el0", out(reg) v, options(nomem, nostack));
    }
    v
}
pub fn this() -> &'static mut PerCpu {
    let p: u64;
    unsafe {
        asm!("mrs {}, tpidr_el1", out(reg) p, options(nomem, nostack));
        &mut *(p as *mut PerCpu)
    }
}
pub fn index() -> u32 {
    let p: u64;
    unsafe {
        asm!("mrs {}, tpidr_el1", out(reg) p, options(nomem, nostack));
    }
    if p == 0 { 0 } else { this().index }
}

/// Local only, with I/F masked. Preserve an enclosing guarded window when an
/// urgent handler marks its own lifetime. No lock or allocator participates.
#[inline(always)]
pub(crate) fn cutoff_enter() -> bool {
    let active = &this().cutoff_active;
    let saved = active.load(Ordering::Relaxed);
    active.store(true, Ordering::Relaxed);
    saved
}
#[inline(always)]
pub(crate) fn cutoff_restore(saved: bool) {
    this().cutoff_active.store(saved, Ordering::Relaxed);
}

pub fn get(i: usize) -> Option<&'static PerCpu> {
    let p = CPUS.get(i)?.load(Ordering::Acquire);
    (p != 0).then(|| unsafe { &*(p as *const PerCpu) })
}
impl PerCpu {
    // SP_EL1 returns to the top of the frame on the way to user mode, which is where the next exception pushes.
    pub fn set_kernel_stack(&mut self, top: u64) {
        self.kstack_top = top;
    }
    pub fn load_iomap(&mut self, _: u64, _: Option<&[u8; 8192]>) {}
    /// Where switch_stack records the next thread's stack, and that stack: its kernel stack, or for the idle
    /// thread the one the CPU started on.
    pub fn next_stack(&mut self, kstack: crate::arch::StackBounds) -> (*mut crate::arch::StackBounds, crate::arch::StackBounds) {
        (&raw mut self.stack, if kstack.limit != 0 { kstack } else { self.idle_stack })
    }
}
/// Packs MPIDR_EL1's affinity fields.
pub fn mpidr_affinity(mpidr: u64) -> u32 {
    (mpidr & 0xff_ffff) as u32 | (((mpidr >> 32) & 0xff) as u32) << 24
}
/// Makes a CPU's block, for the CPU that will run on `stack`, and its panic stack. The boot CPU does this for every
/// CPU, so that one starting allocates nothing.
pub fn prepare(index: u32, affinity: u32, stack: crate::arch::StackBounds) -> &'static mut PerCpu {
    let p = crate::mem::alloc_zeroed(size_of::<PerCpu>().div_ceil(4096), 4096) as *mut PerCpu;
    unsafe {
        p.write(PerCpu {
            self_ptr: p as u64,
            kstack_top: 0,
            user_rsp: 0,
            panic_stack: crate::mem::alloc_stack(PANIC_STACK_PAGES) + (PANIC_STACK_PAGES * 4096) as u64,
            stack,
            idle_stack: stack,
            index,
            hw_id: affinity,
            cutoff_active: AtomicBool::new(false),
            // Avoid a large runtime constructor frame on the bootstrap/AP stacks.
            sched: const { crate::sched::Cpu::new() },
        });
        &mut *p
    }
}
/// Frees what `prepare` made for a CPU that never ran with it.
pub fn discard(cpu: &'static mut PerCpu) {
    let (block, panic_stack) = (cpu.self_ptr, cpu.panic_stack);
    // SAFETY: nothing else refers to it: it was never entered or published.
    unsafe { core::ptr::drop_in_place(&raw mut *cpu) };
    crate::mem::free_stack(panic_stack - (PANIC_STACK_PAGES * 4096) as u64, PANIC_STACK_PAGES);
    crate::mem::free_virt(block, size_of::<PerCpu>().div_ceil(4096));
}
/// Sets up this CPU, running on its block's stack, with that block. Others find it once it's published.
pub fn enter(cpu: &PerCpu) {
    let (pfr0, isar0): (u64, u64);
    unsafe {
        asm!("mrs {}, id_aa64pfr0_el1", out(reg) pfr0, options(nomem, nostack, preserves_flags));
        asm!("mrs {}, id_aa64isar0_el1", out(reg) isar0, options(nomem, nostack, preserves_flags));
    }
    INSTRUCTION_FEATURES.fetch_and(decode_instruction_features(pfr0, isar0), Ordering::AcqRel);
    let ctr:u64;
    // SAFETY: fixed architectural read on the CPU being admitted. No controls
    // change; publication below follows this system-minimum update.
    unsafe { asm!("mrs {}, ctr_el0",out(reg) ctr,options(nomem,nostack,preserves_flags)); }
    DATA_CACHE_LINE_MIN.fetch_min(data_cache_line(ctr),Ordering::AcqRel);
    unsafe {
        asm!("msr tpidr_el1, {}", in(reg) cpu.self_ptr);
    }
    unsafe extern "C" {
        fn a64_vectors();
    }
    unsafe {
        asm!(
            "msr vbar_el1, {vectors}",
            // User and kernel FP and SIMD without traps; the kernel itself is soft-float.
            "msr cpacr_el1, {cpacr}",
            // User mode may read the virtual counter.
            "msr cntkctl_el1, {cntkctl}",
            "isb",
            vectors = in(reg) a64_vectors as *const () as u64,
            cpacr = in(reg) 3u64 << 20,
            cntkctl = in(reg) 1u64 << 1,
        );
    }
    crate::paging::init_cpu();
}
#[cfg(feature="audit-test")]
pub fn audit_data_cache_lines() {
    use dross_abi::cpu_features::aarch64::{NEON, LSE, RDM};
    assert_eq!(decode_instruction_features(0, 0), NEON);
    assert_eq!(decode_instruction_features(15 << 20, 0), 0);
    assert_eq!(decode_instruction_features(1 << 20, (2 << 20) | (1 << 28)), NEON | LSE | RDM);
    assert_eq!(decode_instruction_features(0, (1 << 20) | (15 << 28)), NEON);
    assert_eq!(decode_instruction_features(15 << 20, (3 << 20) | (1 << 28)), LSE);
    for (encoding,bytes) in [(0,4),(4,64),(5,128),(15,131072)] {
        assert_eq!(data_cache_line(encoding<<16),bytes);
        assert_eq!(data_cache_line((u64::MAX&!(15<<16))|(encoding<<16)),bytes);
    }
    let ctr:u64;
    unsafe {asm!("mrs {}, ctr_el0",out(reg) ctr,options(nomem,nostack,preserves_flags));}
    let minimum=minimum_data_cache_line().expect("CPU entered before DMA audit");
    assert!(minimum.is_power_of_two() && (4..=131072).contains(&minimum));
    assert!(minimum<=data_cache_line(ctr));
    crate::println!("cache: admitted-CPU data-line minimum {minimum} bytes; migration-safe clean stride");
}
/// Lets other CPUs find this one by its index.
pub fn publish(cpu: &PerCpu) {
    CPUS[cpu.index as usize].store(cpu.self_ptr, Ordering::Release);
}
pub fn halt_forever() -> ! {
    crate::arch::disable_interrupts();
    loop {
        unsafe {
            asm!("wfi");
        }
    }
}
