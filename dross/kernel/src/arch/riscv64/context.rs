use core::arch::{asm, global_asm};
pub const ELF_MACHINE: u16 = 243;
pub type UserRegisters = [u64; 35];
pub const fn entry_stack(top: u64) -> u64 {
    top & !15
}
pub fn user_registers(entry: u64, stack: u64, arg: u64) -> UserRegisters {
    let mut r = [0; 35];
    r[2] = stack;
    r[10] = arg;
    r[32] = entry;
    r[33] = (1 << 5) | (3 << 13);
    r
}
pub fn disable_interrupts() {
    unsafe {
        asm!("csrci sstatus, 2");
    }
}
pub fn preemption_window() {
    unsafe {
        asm!("csrsi sstatus, 2", "nop", "csrci sstatus, 2");
    }
}
pub fn idle_wait() {
    unsafe {
        asm!("csrsi sstatus, 2", "wfi", "csrci sstatus, 2");
    }
}
pub fn page_root() -> u64 {
    let v: u64;
    unsafe {
        asm!("csrr {}, satp", out(reg) v);
    }
    (v & ((1 << 44) - 1)) << 12
}
pub unsafe fn load_page_root(root: u64) {
    unsafe {
        asm!("csrw satp, {}", "sfence.vma", in(reg) (8u64 << 60 | root >> 12));
    }
}
// User TP is saved in the trap frame; the kernel reserves TP for PerCpu.
pub fn set_tls(_: u64) {}
pub unsafe fn init_extended(_: u64) {}
pub unsafe fn switch_extended(cur: u64, next: u64) {
    unsafe {
        if cur != 0 {
            save_fp(cur);
        }
        if next != 0 {
            restore_fp(next);
        }
    }
}
pub unsafe fn prepare_stack(top: u64, regs: UserRegisters) -> u64 {
    let frame = top - 560; // Frame rounded to 16-byte stack alignment.
    let sw = frame - 112;
    unsafe {
        core::ptr::copy_nonoverlapping(regs.as_ptr(), frame as *mut u64, regs.len());
        (sw as *mut u64).write(thread_start as *const () as u64);
    }
    sw
}
unsafe extern "C" {
    pub fn switch_stack(save: *mut u64, next: u64);
    fn thread_start();
    fn save_fp(at: u64);
    fn restore_fp(at: u64);
}
global_asm!(include_str!("context.S"));
