use core::arch::{asm, global_asm};
pub const ELF_MACHINE: u16 = 183;
/// x0-x30, sp, pc, pstate, tpidr_el0: the serialized prefix of `interrupts::Frame`.
pub type UserRegisters = [u64; 35];
const SP: usize = 31;
const PC: usize = 32;
const PSTATE: usize = 33;
const TLS: usize = 34;
/// Condition flags are all that user code controls in the saved PSTATE; EL0t with interrupts on is 0.
const USER_PSTATE: u64 = 0xf000_0000;
pub const fn entry_stack(top: u64) -> u64 {
    top & !15
}
pub fn user_registers(entry: u64, stack: u64, arg: u64) -> UserRegisters {
    let mut r = [0; 35];
    r[0] = arg;
    r[SP] = stack;
    r[PC] = entry;
    r
}
/// `IOPORT_ENABLE`: there is no port I/O space.
pub fn enable_ports(
    _: &alloc::sync::Arc<crate::process::Process>,
    _: &crate::resource::Resource,
    _: u64,
    _: u64,
) -> Result<(), dross_abi::Error> {
    Err(dross_abi::Error::NotSupported)
}
/// The thread pointer is an ordinary register: any value is valid.
pub fn validate_tls(_: u64) -> Result<(), dross_abi::Error> {
    Ok(())
}
pub fn disable_interrupts() {
    unsafe {
        asm!("msr daifset, #3");
    }
}
pub fn preemption_window() {
    unsafe {
        asm!("msr daifclr, #3", "isb", "msr daifset, #3");
    }
}
/// WFI wakes for a pending interrupt even while masked, so one arriving after the idle loop's checks isn't missed.
/// On Apple CPUs this WFI is deep (CYC_OVRD, set at boot): like m1n1's _deep_wfi_helper, keep the callee-saved
/// registers on the stack across it, and treat the rest as clobbered.
pub fn idle_wait() {
    unsafe {
        asm!(
            "stp x29, x30, [sp, #-16]!",
            "stp x27, x28, [sp, #-16]!",
            "stp x25, x26, [sp, #-16]!",
            "stp x23, x24, [sp, #-16]!",
            "stp x21, x22, [sp, #-16]!",
            "stp x19, x20, [sp, #-16]!",
            "str x18, [sp, #-16]!",
            "wfi",
            "ldr x18, [sp], #16",
            "ldp x19, x20, [sp], #16",
            "ldp x21, x22, [sp], #16",
            "ldp x23, x24, [sp], #16",
            "ldp x25, x26, [sp], #16",
            "ldp x27, x28, [sp], #16",
            "ldp x29, x30, [sp], #16",
            "msr daifclr, #3",
            "isb",
            "msr daifset, #3",
            clobber_abi("C"),
        );
    }
}
pub fn page_root() -> u64 {
    let v: u64;
    unsafe {
        asm!("mrs {}, ttbr0_el1", out(reg) v);
    }
    v & 0x0000_ffff_ffff_f000
}
/// User translations all carry ASID 0, so this drops the old space's and keeps the kernel's global ones.
pub unsafe fn load_page_root(root: u64) {
    unsafe {
        asm!("dsb ish", "msr ttbr0_el1, {}", "isb", "tlbi aside1, xzr", "dsb nsh", "isb", in(reg) root);
    }
}
// TPIDR_EL0 is saved in the trap frame and reloaded on every return to user mode.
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
    let size = size_of::<crate::interrupts::Frame>() as u64;
    let frame = top - size;
    let sw = frame - 96;
    unsafe {
        core::ptr::write_bytes(frame as *mut u8, 0, size as usize);
        core::ptr::copy_nonoverlapping(regs.as_ptr(), frame as *mut u64, regs.len());
        ((sw + 88) as *mut u64).write(thread_start as *const () as u64);
    }
    sw
}
/// Continues in `f(arg)` on `stack`, never to return, recording `stack` at `slot` with the stack pointer unless
/// `slot` is null.
/// SAFETY: `stack` is mapped and nothing else uses it.
pub unsafe fn run_on_stack(slot: *mut crate::arch::StackBounds, stack: crate::arch::StackBounds, f: extern "C" fn(u64) -> !, arg: u64) -> ! {
    unsafe {
        core::arch::asm!(
            "cbz {slot}, 1f", "stp {limit}, {top}, [{slot}]", "1:", "mov sp, {top}", "blr {f}",
            slot = in(reg) slot, limit = in(reg) stack.limit, top = in(reg) stack.top, f = in(reg) f, in("x0") arg,
            options(noreturn)
        )
    }
}
/// As `run_on_stack`, but `f` returns, and so does this, on the stack it was called on, with the bounds at `slot`
/// as they were.
/// SAFETY: as `run_on_stack`; interrupts are off.
pub unsafe fn call_on_stack(slot: *mut crate::arch::StackBounds, stack: crate::arch::StackBounds, f: extern "C" fn(u64), arg: u64) {
    unsafe {
        core::arch::asm!(
            "mov x20, sp", "mov x23, {slot}",
            "cbz x23, 1f", "ldp x21, x22, [x23]", "stp {limit}, {top}, [x23]", "1:",
            "mov sp, {top}", "blr {f}", "mov sp, x20",
            "cbz x23, 2f", "stp x21, x22, [x23]", "2:",
            slot = in(reg) slot, limit = in(reg) stack.limit, top = in(reg) stack.top, f = in(reg) f, in("x0") arg,
            out("x20") _, out("x21") _, out("x22") _, out("x23") _, clobber_abi("C"),
        )
    }
}
unsafe extern "C" {
    /// Saves this thread's stack pointer at `save` and continues on `next`, recording `stack` at `slot` with it. x86
    /// keeps no stack bounds and ignores the last two.
    pub fn switch_stack(save: *mut u64, next: u64, slot: *mut crate::arch::StackBounds, limit: u64, top: u64);
    fn thread_start();
    fn save_fp(at: u64);
    fn restore_fp(at: u64);
}
global_asm!(include_str!("context.S"));

pub fn validate_registers(regs: &UserRegisters, _tls: u64) -> Result<(), dross_abi::Error> {
    if regs[PC] < 4096
        || regs[PC] >= dross_abi::USER_TOP
        || regs[PC] & 3 != 0
        || regs[SP] >= dross_abi::USER_TOP
    {
        return Err(dross_abi::Error::InvalidArgs);
    }
    Ok(())
}
pub fn sanitize_registers(regs: &mut UserRegisters, tls: u64) {
    regs[PSTATE] &= USER_PSTATE;
    regs[TLS] = tls;
}
pub unsafe fn capture_extended(at: u64) {
    unsafe { save_fp(at) }
}
pub unsafe fn restore_extended(at: u64) {
    unsafe { restore_fp(at) }
}

/// Trap return does not reload FP; the scheduler restores the sealed image.
pub unsafe fn install_initial_extended(_top: u64, _image: &[u8; 4096]) {}
