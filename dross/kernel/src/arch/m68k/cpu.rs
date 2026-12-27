//! The machine's one CPU (Motorola 68040): its per-CPU block, current pointer and idle state.
use core::sync::atomic::{AtomicPtr, Ordering};

pub const MAX_CPUS: usize = 1;
/// Pages of the panic stack allocated for this CPU.
pub const PANIC_STACK_PAGES: usize = 16;

/// Per-CPU block. Kept at a stable, page-aligned address for the current CPU pointer and scheduler state.
#[repr(C, align(4096))]
pub struct PerCpu {
    pub self_ptr: u64,
    pub kstack_top: u64,
    pub user_rsp: u64,
    /// Top of this CPU's panic stack.
    pub panic_stack: u64,
    /// The stack this CPU runs on; trap.S updates it with the stack pointer on a switch.
    pub stack: crate::arch::StackBounds,
    /// The idle thread's stack, the one the CPU started on.
    idle_stack: crate::arch::StackBounds,
    pub index: u32,
    pub hw_id: u32,
    /// Software thread pointer of the current user thread (no hardware TLS register on 68040).
    pub user_tls: u32,
    pub sched: crate::sched::Cpu,
}

static CPU: AtomicPtr<PerCpu> = AtomicPtr::new(core::ptr::null_mut());

unsafe extern "C" {
    fn m68k_set_vbr(vbr: u32);
    fn m68k_halt_forever() -> !;
    fn m68k_vectors();
}

/// The CPU's block. Only valid after `enter`.
pub fn this() -> &'static mut PerCpu {
    let p = CPU.load(Ordering::Relaxed);
    assert!(!p.is_null(), "m68k cpu::this before cpu::enter");
    // SAFETY: the block lives as long as the kernel; one CPU touches it with interrupts off.
    unsafe { &mut *p }
}

pub fn index() -> u32 {
    let p = CPU.load(Ordering::Relaxed);
    if p.is_null() { 0 } else { unsafe { (*p).index } }
}

pub fn get(i: usize) -> Option<&'static PerCpu> {
    if i != 0 {
        return None;
    }
    let p = CPU.load(Ordering::Acquire);
    if p.is_null() {
        None
    } else {
        // SAFETY: as in `this`.
        Some(unsafe { &*p })
    }
}

impl PerCpu {
    pub fn set_kernel_stack(&mut self, top: u64) {
        self.kstack_top = top;
    }
    pub fn idle_bounds(&self) -> (u64, u64) {
        (self.idle_stack.limit, self.idle_stack.top)
    }
    pub fn load_iomap(&mut self, _: u64, _: Option<&[u8; 8192]>) {}
    /// Where switch_stack records the next thread's stack, and that stack: its kernel stack, or for the idle
    /// thread the one the CPU started on.
    pub fn next_stack(
        &mut self,
        kstack: crate::arch::StackBounds,
    ) -> (*mut crate::arch::StackBounds, crate::arch::StackBounds) {
        (
            &raw mut self.stack,
            if kstack.limit != 0 { kstack } else { self.idle_stack },
        )
    }
}

/// Makes the CPU block for the CPU that will run on `stack`, including its panic stack.
pub fn prepare(index: u32, hw_id: u32, stack: crate::arch::StackBounds) -> &'static mut PerCpu {
    let p = crate::mem::alloc_zeroed(core::mem::size_of::<PerCpu>().div_ceil(4096), 4096) as *mut PerCpu;
    unsafe {
        p.write(PerCpu {
            self_ptr: p as u64,
            kstack_top: 0,
            user_rsp: 0,
            panic_stack: crate::mem::alloc_stack(PANIC_STACK_PAGES)
                + (PANIC_STACK_PAGES * 4096) as u64,
            stack,
            idle_stack: stack,
            index,
            hw_id,
            user_tls: 0,
            // Avoid a large runtime constructor frame on the bootstrap stack.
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
    crate::mem::free_virt(block, core::mem::size_of::<PerCpu>().div_ceil(4096));
}

/// Installs the CPU block and vector table for this CPU. The boot stack is the idle thread's stack.
pub fn enter(cpu: &PerCpu) {
    CPU.store(cpu as *const PerCpu as *mut PerCpu, Ordering::Release);
    crate::arch::disable_interrupts();
    // SAFETY: m68k_vectors is the 1 KiB kernel vector table in trap.S.
    unsafe { m68k_set_vbr(m68k_vectors as *const () as u32) };
}

/// Lets other code find this CPU by its index (one CPU).
pub fn publish(cpu: &PerCpu) {
    CPU.store(cpu as *const PerCpu as *mut PerCpu, Ordering::Release);
}

/// Convenience for the single-CPU boot path: prepare, enter and publish in one call.
pub fn init(stack: crate::arch::StackBounds) -> &'static mut PerCpu {
    let cpu = prepare(0, 0, stack);
    enter(cpu);
    publish(cpu);
    cpu
}

pub fn halt_forever() -> ! {
    crate::arch::disable_interrupts();
    // SAFETY: stops this CPU forever with interrupts masked.
    unsafe { m68k_halt_forever() }
}
