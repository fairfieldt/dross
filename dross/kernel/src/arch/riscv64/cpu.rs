use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};
pub const MAX_CPUS: usize = 64;
#[repr(C, align(4096))]
pub struct PerCpu {
    pub self_ptr: u64,
    pub kstack_top: u64,
    pub user_rsp: u64,
    pub index: u32,
    pub apic_id: u32,
    pub sched: crate::sched::Cpu,
}
static CPUS: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
pub fn rdtsc() -> u64 {
    let v;
    unsafe {
        asm!("rdtime {}", out(reg) v, options(nomem, nostack));
    }
    v
}
pub fn this() -> &'static mut PerCpu {
    let p: u64;
    unsafe {
        asm!("mv {}, tp", out(reg) p, options(nomem, nostack));
        &mut *(p as *mut PerCpu)
    }
}
pub fn index() -> u32 {
    let tp: u64;
    unsafe {
        asm!("mv {}, tp",out(reg) tp);
    }
    if tp == 0 { 0 } else { this().index }
}
pub fn get(i: usize) -> Option<&'static PerCpu> {
    let p = CPUS.get(i)?.load(Ordering::Acquire);
    (p != 0).then(|| unsafe { &*(p as *const PerCpu) })
}
impl PerCpu {
    pub fn set_kernel_stack(&mut self, top: u64) {
        self.kstack_top = top;
        unsafe {
            ((top - 8) as *mut u64).write(self.self_ptr);
        }
    }
    pub fn load_iomap(&mut self, _: u64, _: Option<&[u8; 8192]>) {}
}
/// Sets up this CPU. Others find it once it's published.
pub fn init(index: u32, hart: u32) {
    let p = crate::mem::alloc_zeroed(size_of::<PerCpu>().div_ceil(4096), 4096) as *mut PerCpu;
    unsafe {
        p.write(PerCpu {
            self_ptr: p as u64,
            kstack_top: 0,
            user_rsp: 0,
            index,
            apic_id: hart,
            // Avoid a large runtime constructor frame on the bootstrap/AP stacks.
            sched: const { crate::sched::Cpu::new() },
        });
        asm!("mv tp, {}", in(reg) p);
    }
    unsafe extern "C" {
        fn trap_entry();
    }
    unsafe {
        asm!("csrw stvec, {}", "csrw sscratch, zero", "csrs sstatus, {}", "csrs sie, {}",in(reg) trap_entry as *const () as u64,in(reg) 3u64<<13,in(reg) (1u64<<5)|(1<<1)|(1<<9));
    }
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
