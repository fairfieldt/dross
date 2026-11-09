use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};
pub const MAX_CPUS: usize = 64;
/// Pages of each CPU's panic stack, where a fatal kernel exception is reported from.
pub const PANIC_STACK_PAGES: usize = 16;
#[repr(C, align(4096))]
pub struct PerCpu {
    pub self_ptr: u64,
    pub kstack_top: u64,
    pub user_rsp: u64,
    /// Where a fatal kernel exception reports from. trap.S knows this offset.
    pub panic_stack: u64,
    /// The lowest address of the stack this CPU runs on, which says whether a fault was an overflow.
    pub stack_limit: u64,
    /// The lowest address of the idle thread's stack, the one the CPU started on.
    idle_stack_limit: u64,
    pub index: u32,
    /// MPIDR_EL1's affinity fields, packed Aff3.Aff2.Aff1.Aff0.
    pub apic_id: u32,
    pub sched: crate::sched::Cpu,
}
const _: () = assert!(core::mem::offset_of!(PerCpu, panic_stack) == 24);
static CPUS: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
pub fn rdtsc() -> u64 {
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
    /// Records the stack the next thread runs on: its kernel stack's base, or 0 for the idle thread.
    pub fn set_stack_limit(&mut self, base: u64) {
        self.stack_limit = if base != 0 { base } else { self.idle_stack_limit };
    }
}
/// Packs MPIDR_EL1's affinity fields.
pub fn mpidr_affinity(mpidr: u64) -> u32 {
    (mpidr & 0xff_ffff) as u32 | (((mpidr >> 32) & 0xff) as u32) << 24
}
/// Sets up this CPU, running on the stack whose lowest address is `stack_base`. Others find it once it's published.
pub fn init(index: u32, affinity: u32, stack_base: u64) {
    let p = crate::mem::alloc_zeroed(size_of::<PerCpu>().div_ceil(4096), 4096) as *mut PerCpu;
    unsafe {
        p.write(PerCpu {
            self_ptr: p as u64,
            kstack_top: 0,
            user_rsp: 0,
            panic_stack: crate::mem::alloc_stack(PANIC_STACK_PAGES) + (PANIC_STACK_PAGES * 4096) as u64,
            stack_limit: stack_base,
            idle_stack_limit: stack_base,
            index,
            apic_id: affinity,
            // Avoid a large runtime constructor frame on the bootstrap/AP stacks.
            sched: const { crate::sched::Cpu::new() },
        });
        asm!("msr tpidr_el1, {}", in(reg) p);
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
