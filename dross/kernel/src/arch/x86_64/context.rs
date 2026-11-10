use core::arch::global_asm;
pub const ELF_MACHINE: u16 = 62;
pub type UserRegisters = [u64; 22];
pub const fn entry_stack(top: u64) -> u64 {
    top - 8
}
pub fn user_registers(entry: u64, stack: u64, arg: u64) -> UserRegisters {
    let mut r = [0; 22];
    r[9] = arg;
    r[17] = entry;
    r[20] = stack;
    r
}
/// `IOPORT_ENABLE`: lets `p` use ports [base, base+count) that `resource` covers, unless the kernel's power
/// management owns them. They stay enabled until the process exits.
pub fn enable_ports(
    p: &alloc::sync::Arc<crate::process::Process>,
    resource: &crate::resource::Resource,
    base: u64,
    count: u64,
) -> Result<(), dross_abi::Error> {
    resource.check(crate::resource::Kind::IoPort, base, count)?;
    if count == 0 || base + count > 0x10000 {
        return Err(dross_abi::Error::InvalidArgs);
    }
    if crate::pm::controller_io_owned(base, count) {
        return Err(dross_abi::Error::AccessDenied);
    }
    p.enable_ports(base as u16, count as u32);
    // Reload this CPU's bitmap now; other CPUs load it at their next switch.
    let ports = p.ioports.lock();
    let pc = crate::cpu::this();
    pc.load_iomap(0, None);
    pc.load_iomap(alloc::sync::Arc::as_ptr(p) as u64, ports.as_deref());
    Ok(())
}
/// FS base is a linear address: it must be canonical, so below the user half's top.
pub fn validate_tls(tls: u64) -> Result<(), dross_abi::Error> {
    if tls >= dross_abi::USER_TOP {
        return Err(dross_abi::Error::OutOfRange);
    }
    Ok(())
}
pub fn disable_interrupts() {
    x86_64::instructions::interrupts::disable();
}
pub fn preemption_window() {
    unsafe {
        core::arch::asm!("sti", "nop", "cli");
    }
}
pub fn idle_wait() {
    x86_64::instructions::interrupts::enable_and_hlt();
    disable_interrupts();
}
pub fn page_root() -> u64 {
    x86_64::registers::control::Cr3::read()
        .0
        .start_address()
        .as_u64()
}
pub unsafe fn load_page_root(root: u64) {
    unsafe {
        core::arch::asm!("mov cr3, {}", in(reg) root);
    }
}
pub fn set_tls(v: u64) {
    unsafe {
        crate::cpu::wrmsr(0xc000_0100, v);
    }
}
pub unsafe fn init_extended(at: u64) {
    unsafe {
        (at as *mut u16).write(0x037f);
        ((at + 24) as *mut u32).write(0x1f80);
    }
}
pub unsafe fn switch_extended(cur: u64, next: u64) {
    let mask = crate::cpu::xsave_mask();
    unsafe {
        if cur != 0 {
            core::arch::asm!("xsave64 [{}]", in(reg) cur, in("eax") mask as u32, in("edx") (mask >> 32) as u32);
        }
        if next != 0 {
            core::arch::asm!("xrstor64 [{}]", in(reg) next, in("eax") mask as u32, in("edx") (mask >> 32) as u32);
        }
    }
}
pub unsafe fn prepare_stack(top: u64, mut regs: UserRegisters) -> u64 {
    regs[15] = 0x100;
    regs[16] = 0;
    regs[18] = crate::cpu::USER_CODE as u64;
    regs[19] = 0x202;
    regs[21] = crate::cpu::USER_DATA as u64;
    let frame = top - (regs.len() * 8) as u64;
    unsafe {
        core::ptr::copy_nonoverlapping(regs.as_ptr(), frame as *mut u64, regs.len());
        ((frame - 56) as *mut u64)
            .add(6)
            .write(thread_start as *const () as u64);
    }
    frame - 56
}
/// Continues in `f(arg)` on `stack`, never to return. x86 keeps no stack bounds, so `slot` must be null.
/// SAFETY: `stack` is mapped and nothing else uses it.
pub unsafe fn run_on_stack(slot: *mut crate::arch::StackBounds, stack: crate::arch::StackBounds, f: extern "C" fn(u64) -> !, arg: u64) -> ! {
    debug_assert!(slot.is_null());
    unsafe {
        core::arch::asm!("mov rsp, {top}", "call {f}", top = in(reg) stack.top, f = in(reg) f, in("rdi") arg, options(noreturn))
    }
}
/// As `run_on_stack`, but `f` returns, and so does this, on the stack it was called on.
/// SAFETY: as `run_on_stack`; interrupts are off.
pub unsafe fn call_on_stack(slot: *mut crate::arch::StackBounds, stack: crate::arch::StackBounds, f: extern "C" fn(u64), arg: u64) {
    debug_assert!(slot.is_null());
    unsafe {
        core::arch::asm!(
            "mov r12, rsp", "mov rsp, {top}", "call {f}", "mov rsp, r12",
            top = in(reg) stack.top, f = in(reg) f, in("rdi") arg, out("r12") _, clobber_abi("C"),
        )
    }
}
unsafe extern "C" {
    /// Saves this thread's stack pointer at `save` and continues on `next`, recording `stack` at `slot` with it. x86
    /// keeps no stack bounds and ignores the last two.
    pub fn switch_stack(save: *mut u64, next: u64, slot: *mut crate::arch::StackBounds, limit: u64, top: u64);
    fn thread_start();
}
global_asm!(
    r#"
.global switch_stack
switch_stack:
    push rbp
    push rbx
    push r12
    push r13
    push r14
    push r15
    mov [rdi], rsp
    mov rsp, rsi
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    pop rbp
    ret
.global thread_start
thread_start:
    call thread_entry
    jmp isr_return
"#
);

pub fn validate_registers(regs: &UserRegisters, tls: u64) -> Result<(), dross_abi::Error> {
    if regs[17] < 4096
        || regs[17] >= dross_abi::USER_TOP
        || regs[20] >= dross_abi::USER_TOP
        || tls >= dross_abi::USER_TOP
    {
        return Err(dross_abi::Error::InvalidArgs);
    }
    Ok(())
}
pub fn sanitize_registers(regs: &mut UserRegisters, _tls: u64) {
    regs[18] = crate::cpu::USER_CODE as u64;
    regs[21] = crate::cpu::USER_DATA as u64;
    regs[19] = (regs[19] & 0xcd5) | 0x202;
}
pub unsafe fn capture_extended(at: u64) {
    unsafe { switch_extended(at, 0) }
}
pub unsafe fn restore_extended(at: u64) {
    unsafe { switch_extended(0, at) }
}

/// x86 trap return does not reload FP; the scheduler restores the sealed image.
pub unsafe fn install_initial_extended(_top: u64, _image: &[u8; 4096]) {}
