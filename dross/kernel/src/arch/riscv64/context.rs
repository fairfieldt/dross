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
        asm!("csrci sstatus, 2");
    }
}
pub fn preemption_window() {
    unsafe {
        asm!("csrsi sstatus, 2", "nop", "csrci sstatus, 2");
    }
}
pub fn idle_wait() {
    // A workaround, cause unknown. On the FU740 a hart's store has stopped for seconds, with interrupts off and
    // every other hart here in wfi, until something woke one of them. Every idle hart arms a 10 ms wake, at 100
    // wakes a second. That is no 10 ms scheduling bound, and the boots it was chosen from mix images without strict
    // alternation, so neither the cause nor a latency limit is established: one traced boot had a thread runnable
    // for 70-79 ms with the wake armed, and a later one did not repeat that lag. Its fixture measured 7,111-7,149
    // extra retired instructions per wake across three idle harts, diagnostic atomics included; power unmeasured.
    // Measurements: results/rv64-stall-followup-20261106/, reaudited in
    // results/five-idle-stall-audit-20261109/ (`rv64/IDLE-STALL.md`).
    crate::platform::timer::arm_by(crate::platform::ticks() + crate::time::ns_to_ticks(10_000_000));
    unsafe {
        // WFI resumes for locally enabled interrupts with SIE clear. Handle them after WFI so a local wake
        // during interrupt-time thread reaping returns to the idle loop's queue check, not another WFI.
        // Reproduction and ordering control: results/five-idle-reap{,-control}-20261109/.
        asm!("wfi", "csrsi sstatus, 2", "csrci sstatus, 2");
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
pub unsafe fn prepare_stack(top: u64, mut regs: UserRegisters) -> u64 {
    let tls = regs[4];
    sanitize_registers(&mut regs, tls);
    let frame = top - 560; // Frame rounded to 16-byte stack alignment.
    let sw = frame - 112;
    unsafe {
        core::ptr::write_bytes(frame as *mut u8, 0, 560);
        core::ptr::copy_nonoverlapping(regs.as_ptr(), frame as *mut u64, regs.len());
        (sw as *mut u64).write(thread_start as *const () as u64);
    }
    sw
}
/// Continues in `f(arg)` on `stack`, never to return, recording `stack` at `slot` with the stack pointer unless
/// `slot` is null.
/// SAFETY: `stack` is mapped and nothing else uses it.
pub unsafe fn run_on_stack(slot: *mut crate::arch::StackBounds, stack: crate::arch::StackBounds, f: extern "C" fn(u64) -> !, arg: u64) -> ! {
    unsafe {
        asm!(
            "beqz {slot}, 1f", "sd {limit}, 0({slot})", "sd {top}, 8({slot})", "1:", "mv sp, {top}", "jalr {f}",
            slot = in(reg) slot, limit = in(reg) stack.limit, top = in(reg) stack.top, f = in(reg) f, in("a0") arg,
            options(noreturn)
        )
    }
}
/// As `run_on_stack`, but `f` returns, and so does this, on the stack it was called on, with the bounds at `slot`
/// as they were.
/// SAFETY: as `run_on_stack`; interrupts are off.
pub unsafe fn call_on_stack(slot: *mut crate::arch::StackBounds, stack: crate::arch::StackBounds, f: extern "C" fn(u64), arg: u64) {
    unsafe {
        asm!(
            "mv s2, sp", "mv s5, {slot}",
            "beqz s5, 1f", "ld s3, 0(s5)", "ld s4, 8(s5)", "sd {limit}, 0(s5)", "sd {top}, 8(s5)", "1:",
            "mv sp, {top}", "jalr {f}", "mv sp, s2",
            "beqz s5, 2f", "sd s3, 0(s5)", "sd s4, 8(s5)", "2:",
            slot = in(reg) slot, limit = in(reg) stack.limit, top = in(reg) stack.top, f = in(reg) f, in("a0") arg,
            out("s2") _, out("s3") _, out("s4") _, out("s5") _, clobber_abi("C"),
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
    if regs[32] < 4096
        || regs[32] >= dross_abi::USER_TOP
        || regs[32] & 1 != 0
        || regs[2] >= dross_abi::USER_TOP
    {
        return Err(dross_abi::Error::InvalidArgs);
    }
    Ok(())
}
pub fn sanitize_registers(regs: &mut UserRegisters, tls: u64) {
    regs[0] = 0;
    regs[4] = tls;
    regs[33] = (1 << 5) | (3 << 13);
    regs[34] = 0;
}
pub unsafe fn capture_extended(at: u64) {
    unsafe { save_fp(at) }
}
pub unsafe fn restore_extended(at: u64) {
    unsafe { restore_fp(at) }
}

/// Install sealed initial FP/FCSR into the trap-return image as well as the scheduler image.
pub unsafe fn install_initial_extended(top: u64, image: &[u8; 4096]) {
    unsafe {
        core::ptr::copy_nonoverlapping(
            image.as_ptr(),
            (top - 560 + core::mem::offset_of!(crate::interrupts::Frame, fp) as u64) as *mut u8,
            264,
        );
    }
}
