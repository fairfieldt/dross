//! Threads' register state on 32-bit x86: what a new thread starts with, the switch between kernel stacks, and the
//! x87 state.
//!
//! A thread's registers travel as `UserRegisters`: one 64-bit word per register (`reg`), in the order the trap
//! frame keeps them (`interrupts::Frame`), so the supervisor interface is the same shape on every architecture.
use core::arch::{asm, global_asm};

/// EM_386.
pub const ELF_MACHINE: u16 = 3;
pub type UserRegisters = [u64; 18];

/// Where each register is in `UserRegisters`.
pub mod reg {
    pub const GS: usize = 0;
    pub const FS: usize = 1;
    pub const ES: usize = 2;
    pub const DS: usize = 3;
    pub const EDI: usize = 4;
    pub const ESI: usize = 5;
    pub const EBP: usize = 6;
    pub const EBX: usize = 7;
    pub const EDX: usize = 8;
    pub const ECX: usize = 9;
    pub const EAX: usize = 10;
    pub const VECTOR: usize = 11;
    pub const ERROR: usize = 12;
    pub const EIP: usize = 13;
    pub const CS: usize = 14;
    pub const EFLAGS: usize = 15;
    pub const ESP: usize = 16;
    pub const SS: usize = 17;
}

/// The flags a program may set: the arithmetic ones, direction, and the alignment and identification bits. Never
/// the I/O privilege level, trap, nested task, virtual 8086 or interrupt bits.
const USER_FLAGS: u64 = 0x24_0cd5;
/// Interrupts on, and the bit that always reads as one.
const FIXED_FLAGS: u64 = 0x202;

/// Where in a new stack of the kernel's making the entry function's argument goes, from the top: a C function
/// takes its arguments from the stack here, so the kernel writes the one there is (`process::prepare`,
/// `sched::spawn_owned`).
pub const ENTRY_ARGUMENT: u64 = 16;

/// As if called: a return address slot, then the argument, with the stack pointer where the ABI has it at a
/// function's first instruction (4 short of a multiple of 16).
pub const fn entry_stack(top: u64) -> u64 {
    (top & !15) - ENTRY_ARGUMENT - 4
}

/// A thread's first registers. Its argument is also in EDX:EAX, for an entry point that isn't a C function.
pub fn user_registers(entry: u64, stack: u64, arg: u64) -> UserRegisters {
    let mut r = [0; 18];
    r[reg::EAX] = arg & 0xffff_ffff;
    r[reg::EDX] = arg >> 32;
    r[reg::EIP] = entry;
    r[reg::ESP] = stack;
    r
}

/// `IOPORT_ENABLE`: lets `p` use ports [base, base+count) that `resource` covers, unless the kernel uses them itself.
/// They stay enabled until the process exits.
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
    let ports = p.ioports.lock();
    let pc = crate::cpu::this();
    let owner = alloc::sync::Arc::as_ptr(p) as u64;
    // The bitmap the CPU holds for this process, if it does, is the old one.
    pc.forget_iomap(owner);
    pc.load_iomap(owner, ports.as_deref());
    Ok(())
}

/// The thread segment's base is a linear address below the kernel.
pub fn validate_tls(tls: u64) -> Result<(), dross_abi::Error> {
    if tls >= dross_abi::USER_TOP {
        return Err(dross_abi::Error::OutOfRange);
    }
    Ok(())
}
pub fn disable_interrupts() {
    // SAFETY: masks interrupts.
    unsafe { asm!("cli", options(nomem, nostack)) };
}
pub fn preemption_window() {
    // SAFETY: lets a pending interrupt in between two instructions.
    unsafe { asm!("sti", "nop", "cli", options(nomem, nostack)) };
}
pub fn idle_wait() {
    // SAFETY: STI takes effect after the next instruction, so no interrupt arrives between it and the halt.
    unsafe { asm!("sti", "hlt", "cli", options(nomem, nostack)) };
}
pub fn page_root() -> u64 {
    let root: u32;
    // SAFETY: reading a control register.
    unsafe { asm!("mov {}, cr3", out(reg) root, options(nomem, nostack)) };
    (root & !0xfff) as u64
}
/// # Safety
/// `root` is a page directory with the kernel's quarter.
pub unsafe fn load_page_root(root: u64) {
    unsafe { asm!("mov cr3, {}", in(reg) root as u32, options(nostack)) };
}
pub fn set_tls(v: u64) {
    crate::cpu::set_tls_base(v as u32);
}
/// An FNSAVE image of a reset x87: double extended precision, every exception masked, every register empty.
/// # Safety
/// `at` is a thread's zeroed state page.
pub unsafe fn init_extended(at: u64) {
    unsafe {
        (at as *mut u32).write(0x037f);
        ((at + 8) as *mut u32).write(0xffff);
    }
}
/// # Safety
/// Each nonzero address is a thread's state page.
pub unsafe fn switch_extended(cur: u64, next: u64) {
    unsafe {
        if cur != 0 {
            asm!("fnsave [{}]", in(reg) cur as u32, options(nostack));
        }
        if next != 0 {
            asm!("frstor [{}]", in(reg) next as u32, options(nostack));
        }
    }
}
/// # Safety
/// `top` is the top of a new thread's kernel stack.
pub unsafe fn prepare_stack(top: u64, mut regs: UserRegisters) -> u64 {
    use crate::interrupts::Frame;
    sanitize_registers(&mut regs, 0);
    regs[reg::VECTOR] = crate::cpu::SYSCALL_VECTOR as u64;
    regs[reg::ERROR] = 0;
    regs[reg::EFLAGS] = FIXED_FLAGS;
    let frame = top as u32 - size_of::<Frame>() as u32;
    // Below the frame, what `switch_stack` pops: EDI, ESI, EBX, EBP and where it returns to.
    let switch = frame - 20;
    unsafe {
        core::ptr::write_bytes(switch as *mut u8, 0, 20 + size_of::<Frame>());
        (*(frame as *mut Frame)).set_registers(&regs);
        ((switch + 16) as *mut u32).write(thread_start as *const () as u32);
    }
    switch as u64
}
/// Continues in `f(arg)` on `stack`, never to return. There are no stack bounds to keep, so `slot` must be null.
/// # Safety
/// `stack` is mapped and nothing else uses it.
pub unsafe fn run_on_stack(slot: *mut crate::arch::StackBounds, stack: crate::arch::StackBounds, f: extern "C" fn(u64) -> !, arg: u64) -> ! {
    debug_assert!(slot.is_null());
    unsafe {
        asm!(
            "mov esp, ecx", "sub esp, 16", "mov [esp], eax", "mov [esp + 4], edx", "call {f}",
            f = in(reg) f, in("ecx") stack.top as u32, in("eax") arg as u32, in("edx") (arg >> 32) as u32,
            options(noreturn)
        )
    }
}
/// As `run_on_stack`, but `f` returns, and so does this, on the stack it was called on.
/// # Safety
/// As `run_on_stack`; interrupts are off.
pub unsafe fn call_on_stack(slot: *mut crate::arch::StackBounds, stack: crate::arch::StackBounds, f: extern "C" fn(u64), arg: u64) {
    debug_assert!(slot.is_null());
    unsafe {
        asm!(
            "mov edi, esp", "mov esp, ecx", "sub esp, 16", "mov [esp], eax", "mov [esp + 4], edx", "call {f}",
            "mov esp, edi",
            f = in(reg) f, in("ecx") stack.top as u32, in("eax") arg as u32, in("edx") (arg >> 32) as u32,
            out("edi") _, clobber_abi("C"),
        )
    }
}
unsafe extern "C" {
    /// Saves this thread's stack pointer at `save` and continues on `next`. No stack bounds are kept here, so the
    /// last three are ignored.
    pub fn switch_stack(save: *mut u64, next: u64, slot: *mut crate::arch::StackBounds, limit: u64, top: u64);
    fn thread_start();
}
global_asm!(
    r#"
.global switch_stack
switch_stack:
    push ebp
    push ebx
    push esi
    push edi
    mov eax, [esp + 20]
    mov [eax], esp
    mov dword ptr [eax + 4], 0
    mov esp, [esp + 24]
    pop edi
    pop esi
    pop ebx
    pop ebp
    ret
.global thread_start
thread_start:
    mov ebx, esp
    and esp, -16
    call thread_entry
    mov esp, ebx
    jmp isr_return
"#
);

pub fn validate_registers(regs: &UserRegisters, tls: u64) -> Result<(), dross_abi::Error> {
    if regs[reg::EIP] < 4096
        || regs[reg::EIP] >= dross_abi::USER_TOP
        || regs[reg::ESP] >= dross_abi::USER_TOP
        || tls >= dross_abi::USER_TOP
    {
        return Err(dross_abi::Error::InvalidArgs);
    }
    Ok(())
}
/// Makes registers from outside the kernel safe to return to user mode with: user segments only, since the return
/// path loads them in the kernel, where a bad selector's fault would be the kernel's.
pub fn sanitize_registers(regs: &mut UserRegisters, _tls: u64) {
    let (data, thread) = (crate::cpu::USER_DATA as u64, crate::cpu::USER_TLS as u64);
    regs[reg::CS] = crate::cpu::USER_CODE as u64;
    for segment in [reg::SS, reg::DS, reg::ES] {
        regs[segment] = data;
    }
    // Nothing a program is built with here uses FS: the flat segment or none.
    if regs[reg::FS] != 0 {
        regs[reg::FS] = data;
    }
    // The thread segment by default; a program may have chosen the flat one.
    if regs[reg::GS] != data {
        regs[reg::GS] = thread;
    }
    regs[reg::EFLAGS] = (regs[reg::EFLAGS] & USER_FLAGS) | FIXED_FLAGS;
    for word in regs.iter_mut() {
        *word &= 0xffff_ffff;
    }
}
/// FNSAVE resets the x87 after storing it, so the image goes straight back.
/// # Safety
/// `at` is a writable page.
pub unsafe fn capture_extended(at: u64) {
    unsafe { asm!("fnsave [{0}]", "frstor [{0}]", in(reg) at as u32, options(nostack)) };
}
/// # Safety
/// `at` holds an image `capture_extended` or `init_extended` made.
pub unsafe fn restore_extended(at: u64) {
    unsafe { switch_extended(0, at) }
}

/// The trap return doesn't reload the x87; the scheduler restores the sealed image.
pub unsafe fn install_initial_extended(_top: u64, _image: &[u8; 4096]) {}
