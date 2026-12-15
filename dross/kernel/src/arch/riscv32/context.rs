use core::arch::{asm, global_asm};

pub const ELF_MACHINE: u16 = 243;
pub type UserRegisters = [u64; 35];

pub const fn entry_stack(top: u64) -> u64 {
    top & !15
}

pub fn user_registers(entry: u64, stack: u64, arg: u64) -> UserRegisters {
    let mut r = [0; 35];
    r[2] = stack & 0xffff_ffff;
    // RV32 ilp32d passes a 64-bit argument in (a0, a1) = (x10, x11).
    r[10] = arg & 0xffff_ffff;
    r[11] = arg >> 32;
    r[32] = entry & 0xffff_ffff;
    r[33] = (1 << 5) | (3 << 13); // SPIE | FS=Dirty
    r
}

/// `IOPORT_ENABLE`: RISC-V has no port I/O space.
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
    unsafe {
        // WFI resumes for locally enabled interrupts even with SIE clear; open a brief window after WFI.
        asm!("wfi", "csrsi sstatus, 2", "csrci sstatus, 2");
    }
}

pub fn page_root() -> u64 {
    let v: u32;
    unsafe {
        asm!("csrr {}, satp", out(reg) v);
    }
    ((v & 0x003f_ffff) as u64) << 12
}

pub unsafe fn load_page_root(root: u64) {
    let satp: u32 = (1u32 << 31) | ((root >> 12) as u32);
    unsafe {
        asm!("csrw satp, {}", "sfence.vma", in(reg) satp);
    }
}

// User TP is saved in the trap frame; the kernel reserves TP for PerCpu.
pub fn set_tls(_: u64) {}

pub unsafe fn init_extended(_: u64) {}

pub unsafe fn switch_extended(cur: u64, next: u64) {
    unsafe {
        if cur != 0 {
            save_fp_rv32(cur as u32);
        }
        if next != 0 {
            restore_fp_rv32(next as u32);
        }
    }
}

pub unsafe fn prepare_stack(top: u64, mut regs: UserRegisters) -> u64 {
    let tls = regs[4];
    sanitize_registers(&mut regs, tls);
    let frame = top - 416; // 408-byte Frame + 8-byte PerCpu padding, 16-byte aligned.
    let sw = frame - 64;   // switch_stack_rv32 frame (13 * 4 = 52 rounded to 64).
    unsafe {
        core::ptr::write_bytes(sw as usize as *mut u8, 0, 64 + 416);
        (*(frame as usize as *mut crate::interrupts::Frame)).set_registers(&regs);
        (sw as usize as *mut u32).write(thread_start as *const () as usize as u32);
    }
    sw
}

/// Continues in `f(arg)` on `stack`, never to return, recording `stack` at `slot` if non-null.
/// SAFETY: `stack` is mapped and nothing else uses it.
pub unsafe fn run_on_stack(
    slot: *mut crate::arch::StackBounds,
    stack: crate::arch::StackBounds,
    f: extern "C" fn(u64) -> !,
    arg: u64,
) -> ! {
    unsafe {
        asm!(
            "beqz {slot}, 1f",
            "sw {limit}, 0({slot})",
            "sw zero, 4({slot})",
            "sw {top}, 8({slot})",
            "sw zero, 12({slot})",
            "1:",
            "mv sp, {top}",
            "jalr {f}",
            slot = in(reg) slot,
            limit = in(reg) stack.limit as u32,
            top = in(reg) stack.top as u32,
            f = in(reg) f,
            in("a0") arg as u32,
            in("a1") (arg >> 32) as u32,
            options(noreturn)
        )
    }
}

/// As `run_on_stack`, but `f` returns on the caller's stack with `slot` restored.
/// SAFETY: as `run_on_stack`; interrupts are off.
pub unsafe fn call_on_stack(
    slot: *mut crate::arch::StackBounds,
    stack: crate::arch::StackBounds,
    f: extern "C" fn(u64),
    arg: u64,
) {
    unsafe {
        asm!(
            "mv s2, sp",
            "mv s5, {slot}",
            "beqz s5, 1f",
            "lw s3, 0(s5)",
            "lw s4, 8(s5)",
            "sw {limit}, 0(s5)",
            "sw zero, 4(s5)",
            "sw {top}, 8(s5)",
            "sw zero, 12(s5)",
            "1:",
            "mv sp, {top}",
            "jalr {f}",
            "mv sp, s2",
            "beqz s5, 2f",
            "sw s3, 0(s5)",
            "sw zero, 4(s5)",
            "sw s4, 8(s5)",
            "sw zero, 12(s5)",
            "2:",
            slot = in(reg) slot,
            limit = in(reg) stack.limit as u32,
            top = in(reg) stack.top as u32,
            f = in(reg) f,
            in("a0") arg as u32,
            in("a1") (arg >> 32) as u32,
            out("s2") _,
            out("s3") _,
            out("s4") _,
            out("s5") _,
            clobber_abi("C"),
        )
    }
}

/// Saves this thread's stack pointer at `save` and switches to `next`, updating `slot` atomically
/// with the stack change.
pub unsafe fn switch_stack(
    save: *mut u64,
    next: u64,
    slot: *mut crate::arch::StackBounds,
    limit: u64,
    top: u64,
) {
    unsafe { switch_stack_rv32(save, next as u32, slot, limit as u32, top as u32) };
}

unsafe extern "C" {
    fn switch_stack_rv32(
        save: *mut u64,
        next: u32,
        slot: *mut crate::arch::StackBounds,
        limit: u32,
        top: u32,
    );
    fn thread_start();
    fn save_fp_rv32(at: u32);
    fn restore_fp_rv32(at: u32);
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
    regs[4] = tls & 0xffff_ffff;
    regs[33] = (1 << 5) | (3 << 13);
    regs[34] = 0;
    for word in regs.iter_mut() {
        *word &= 0xffff_ffff;
    }
}

pub unsafe fn capture_extended(at: u64) {
    unsafe { save_fp_rv32(at as u32) }
}

pub unsafe fn restore_extended(at: u64) {
    unsafe { restore_fp_rv32(at as u32) }
}

/// Install sealed initial FP/FCSR into the trap-return image as well as the scheduler image.
pub unsafe fn install_initial_extended(top: u64, image: &[u8; 4096]) {
    unsafe {
        core::ptr::copy_nonoverlapping(
            image.as_ptr(),
            (top - 416 + core::mem::offset_of!(crate::interrupts::Frame, fp) as u64) as usize as *mut u8,
            264,
        );
    }
}
