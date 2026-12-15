use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

pub const MAX_CPUS: usize = 64;
/// Pages of each CPU's panic stack, where a kernel stack overflow is reported from.
pub const PANIC_STACK_PAGES: usize = 16;

#[repr(C, align(4096))]
pub struct PerCpu {
    pub self_ptr: u64,
    pub kstack_top: u64,
    pub user_rsp: u64,
    /// Top of this CPU's panic stack.
    pub panic_stack: u64,
    /// The stack this CPU runs on. trap.S checks a kernel trap's stack pointer against it.
    pub stack: crate::arch::StackBounds,
    /// The idle thread's stack, the one the CPU started on.
    idle_stack: crate::arch::StackBounds,
    pub index: u32,
    /// The hart ID.
    pub hw_id: u32,
    pub sched: crate::sched::Cpu,
}

static CPUS: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

/// Tear-free 64-bit `time`/`timeh` read on RV32.
pub fn rdtime() -> u64 {
    loop {
        let hi1: u32;
        let lo: u32;
        let hi2: u32;
        unsafe {
            asm!(
                "rdtimeh {hi1}",
                "rdtime {lo}",
                "rdtimeh {hi2}",
                hi1 = out(reg) hi1,
                lo = out(reg) lo,
                hi2 = out(reg) hi2,
                options(nomem, nostack),
            );
        }
        if hi1 == hi2 {
            return ((hi1 as u64) << 32) | (lo as u64);
        }
    }
}

pub fn this() -> &'static mut PerCpu {
    let p: u32;
    unsafe {
        asm!("mv {}, tp", out(reg) p, options(nomem, nostack));
        &mut *(p as usize as *mut PerCpu)
    }
}

pub fn index() -> u32 {
    let tp: u32;
    unsafe {
        asm!("mv {}, tp", out(reg) tp, options(nomem, nostack));
    }
    if tp == 0 { 0 } else { this().index }
}

pub fn get(i: usize) -> Option<&'static PerCpu> {
    let p = CPUS.get(i)?.load(Ordering::Acquire);
    (p != 0).then(|| unsafe { &*(p as usize as *const PerCpu) })
}

impl PerCpu {
    pub fn set_kernel_stack(&mut self, top: u64) {
        self.kstack_top = top;
        // Write this CPU's PerCpu pointer into the top padding word of the kernel stack
        // (`trap.S` reloads `tp` from offset 408(sp) = top - 8 on every user trap).
        unsafe {
            ((top - 8) as usize as *mut u32).write(self.self_ptr as u32);
        }
    }
    pub fn idle_bounds(&self) -> (u64, u64) {
        (self.idle_stack.limit, self.idle_stack.top)
    }
    pub fn load_iomap(&mut self, _: u64, _: Option<&[u8; 8192]>) {}
    pub fn next_stack(
        &mut self,
        kstack: crate::arch::StackBounds,
    ) -> (*mut crate::arch::StackBounds, crate::arch::StackBounds) {
        (&raw mut self.stack, if kstack.limit != 0 { kstack } else { self.idle_stack })
    }
}

pub fn prepare(index: u32, hart: u32, stack: crate::arch::StackBounds) -> &'static mut PerCpu {
    let p = crate::mem::alloc_zeroed(size_of::<PerCpu>().div_ceil(4096), 4096) as usize as *mut PerCpu;
    unsafe {
        p.write(PerCpu {
            self_ptr: p as usize as u64,
            kstack_top: 0,
            user_rsp: 0,
            panic_stack: crate::mem::alloc_stack(PANIC_STACK_PAGES) + (PANIC_STACK_PAGES * 4096) as u64,
            stack,
            idle_stack: stack,
            index,
            hw_id: hart,
            sched: const { crate::sched::Cpu::new() },
        });
        &mut *p
    }
}

pub fn discard(cpu: &'static mut PerCpu) {
    let (block, panic_stack) = (cpu.self_ptr, cpu.panic_stack);
    // SAFETY: nothing else refers to it: it was never entered or published.
    unsafe { core::ptr::drop_in_place(&raw mut *cpu) };
    crate::mem::free_stack(panic_stack - (PANIC_STACK_PAGES * 4096) as u64, PANIC_STACK_PAGES);
    crate::mem::free_virt(block, size_of::<PerCpu>().div_ceil(4096));
}

pub fn enter(cpu: &PerCpu) {
    unsafe {
        asm!("mv tp, {}", in(reg) cpu.self_ptr as u32);
    }
    unsafe extern "C" {
        fn trap_entry();
    }
    unsafe {
        asm!(
            "csrw stvec, {}",
            "csrw sscratch, zero",
            "csrs sstatus, {}",
            "csrs sie, {}",
            in(reg) trap_entry as *const () as usize as u32,
            in(reg) 3u32 << 13,
            in(reg) (1u32 << 5) | (1 << 1) | (1 << 9),
        );
    }
}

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
