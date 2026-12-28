//! Motorola 68040 context, user register state and low-level privilege operations.
//!
//! The kernel and user programs use the GNU m68k C ABI: arguments are on the stack, 64-bit values are stored
//! high 32 bits first, and 64-bit results are returned in D0:D1 (D0 high). Native system calls pass the number
//! in D0 (with `dross_abi::NATIVE`), a pointer to six big-endian u64 argument words in A0, and return the signed
//! 32-bit status in D0 and the 64-bit value in D1:D2 (D1 high, D2 low).

/// EM_68K.
pub const ELF_MACHINE: u16 = 4;
/// D0-D7, A0-A7, PC, SR, TLS slot, three reserved zero words.
pub type UserRegisters = [u64; 22];

/// Where each register is in `UserRegisters` and in the serialized prefix of `interrupts::Frame`.
pub mod reg {
    pub const D0: usize = 0;
    pub const D1: usize = 1;
    pub const D2: usize = 2;
    pub const D3: usize = 3;
    pub const D4: usize = 4;
    pub const D5: usize = 5;
    pub const D6: usize = 6;
    pub const D7: usize = 7;
    pub const A0: usize = 8;
    pub const A1: usize = 9;
    pub const A2: usize = 10;
    pub const A3: usize = 11;
    pub const A4: usize = 12;
    pub const A5: usize = 13;
    pub const A6: usize = 14;
    pub const A7: usize = 15;
    pub const SP: usize = A7;
    pub const PC: usize = 16;
    pub const SR: usize = 17;
    /// No hardware thread pointer exists on 68040; the kernel carries TLS in this frame word.
    pub const TLS: usize = 18;
    pub const RESERVED: usize = 19;
}

const REGISTER_WORDS: usize = 22;
const _: () = assert!(core::mem::size_of::<UserRegisters>() == REGISTER_WORDS * 8);
const _: () = assert!(dross_abi::task::REGISTER_WORDS == REGISTER_WORDS);
const _: () = assert!(core::mem::offset_of!(crate::arch::StackBounds, top) == 8);

/// `ENTRY_ARGUMENT`: the first C argument's 64-bit word, eight bytes below the stack top (a return-address slot
/// comes first at `top-12`). The kernel's spawn paths write the argument there in big-endian order.
pub const ENTRY_ARGUMENT: u64 = 8;

/// As if called: a return-address slot, then the 64-bit argument, 4-byte aligned.
pub const fn entry_stack(top: u64) -> u64 {
    (top & !3) - 12
}

/// A thread's first registers. The argument is also in D0:D1 (D0 high, D1 low) for an assembly entry point; a
/// GNU C `_start(u64)` reads it from the stack the spawn path writes.
pub fn user_registers(entry: u64, stack: u64, arg: u64) -> UserRegisters {
    let mut r = [0; REGISTER_WORDS];
    r[reg::D0] = (arg >> 32) & 0xffff_ffff;
    r[reg::D1] = arg & 0xffff_ffff;
    r[reg::A7] = stack & 0xffff_ffff;
    r[reg::PC] = entry & 0xffff_ffff;
    r
}

/// `IOPORT_ENABLE`: there is no port I/O space on this machine.
pub fn enable_ports(
    _: &alloc::sync::Arc<crate::process::Process>,
    _: &crate::resource::Resource,
    _: u64,
    _: u64,
) -> Result<(), dross_abi::Error> {
    Err(dross_abi::Error::NotSupported)
}

fn user_top() -> u64 {
    // The 68040 addresses 32 bits; a platform may place USER_TOP lower.
    let hardware = 0x1_0000_0000u64;
    if dross_abi::USER_TOP < hardware { dross_abi::USER_TOP } else { hardware }
}

/// The thread pointer is a 32-bit value carried in the frame's TLS word.
pub fn validate_tls(tls: u64) -> Result<(), dross_abi::Error> {
    if tls >= user_top() { Err(dross_abi::Error::OutOfRange) } else { Ok(()) }
}

pub fn disable_interrupts() {
    // SAFETY: masks supervisor interrupts (IPL 7).
    unsafe { m68k_disable_interrupts() };
}

pub fn preemption_window() {
    // SAFETY: opens the supervisor interrupt mask for one instruction window.
    unsafe { m68k_preemption_window() };
}

pub fn idle_wait() {
    // SAFETY: stops the CPU with supervisor interrupts unmasked until a wake arrives, then masks again.
    unsafe { m68k_idle_wait() };
}

/// The currently loaded user root pointer (SRP is the fixed kernel root).
pub fn page_root() -> u64 {
    let v: u32;
    // SAFETY: reading the supervisor MMU root register.
    unsafe { v = m68k_get_urp() };
    v as u64
}

/// Loads a process's user root pointer and flushes the ATCs. The supervisor root is fixed at boot;
/// a URP change still needs the global `PFLUSHA`, since every user translation of the old root is stale.
pub unsafe fn load_page_root(root: u64) {
    // SAFETY: `root` is a 512-byte aligned root table, as the paging code guarantees.
    unsafe { m68k_load_urp(root as u32) };
}

/// Updates the current thread's software TLS word; 68040 has no user thread-pointer register.
pub fn set_tls(v: u64) {
    crate::cpu::this().user_tls = v as u32;
}

// Soft-float first: extended state functions have no hardware registers to preserve.
/// # Safety
/// `at` is an aligned state page.
pub unsafe fn init_extended(_at: u64) {}
/// # Safety
/// Each nonzero address is an aligned state page.
pub unsafe fn switch_extended(_cur: u64, _next: u64) {}
/// # Safety
/// `at` is an aligned state buffer.
pub unsafe fn capture_extended(_at: u64) {}
/// # Safety
/// `at` is an aligned state buffer.
pub unsafe fn restore_extended(_at: u64) {}
/// # Safety
/// `top` is the kernel stack top; the initial image is written below it.
pub unsafe fn install_initial_extended(_top: u64, _image: &[u8; 4096]) {}

/// Builds the initial kernel stack image for a thread: the trap-return `Frame` plus a synthetic switch frame whose
/// return address is `thread_start`. Returns the stack pointer `switch_stack` resumes on first schedule.
///
/// # Safety
/// `top` is the mapped top of a new kernel stack.
pub unsafe fn prepare_stack(top: u64, regs: UserRegisters) -> u64 {
    use crate::interrupts::{Frame, FRAME_SIZE};
    let frame_addr = (top - 8 - FRAME_SIZE as u64) as usize;
    let mut frame = Frame::zeroed();
    for (dst, src) in frame.regs.iter_mut().zip(regs) {
        *dst = src & 0xffff_ffff;
    }
    frame.regs[reg::SR] = (frame.regs[reg::SR] & 0x1f) | USER_SR_MASK;
    frame.regs[reg::TLS] = regs[reg::TLS] & 0xffff_ffff;
    frame.from_user = 1;
    frame.frame_sp = top - 8;
    // The synthetic format-0 exception frame at top-8; trap_return fills SR and PC and RTE consumes it.
    unsafe {
        core::ptr::write_bytes((top - 8) as *mut u8, 0, 8);
        (frame_addr as *mut Frame).write(frame);
    }
    // switch_stack saves 11 callee-saved longs (44 bytes), then returns through the word at sw+44.
    let sw = frame_addr - 48;
    unsafe {
        core::ptr::write_bytes(sw as *mut u8, 0, 48);
        (sw as *mut u32).add(11).write(thread_start as *const () as u32);
    }
    sw as u64
}

/// Continues in `f(arg)` on `stack`, never to return, recording `stack` at `slot` with the stack pointer unless
/// `slot` is null.
/// SAFETY: `stack` is mapped and nothing else uses it.
pub unsafe fn run_on_stack(
    slot: *mut crate::arch::StackBounds,
    stack: crate::arch::StackBounds,
    f: extern "C" fn(u64) -> !,
    arg: u64,
) -> ! {
    unsafe {
        m68k_run_on_stack(
            slot,
            stack.limit as u32,
            stack.top as u32,
            f,
            (arg >> 32) as u32,
            arg as u32,
        )
    }
}

/// As `run_on_stack`, but `f` returns, and so does this, on the stack it was called on, with the bounds at `slot`
/// as they were.
/// SAFETY: as `run_on_stack`; interrupts are off.
pub unsafe fn call_on_stack(
    slot: *mut crate::arch::StackBounds,
    stack: crate::arch::StackBounds,
    f: extern "C" fn(u64),
    arg: u64,
) {
    unsafe {
        m68k_call_on_stack(
            slot,
            stack.limit as u32,
            stack.top as u32,
            f,
            (arg >> 32) as u32,
            arg as u32,
        );
    }
}

/// Saves this thread's kernel stack pointer at `save` and continues on `next`, recording the new stack bounds at
/// `slot` (as 64-bit fields, zero-extended).
///
/// # Safety
/// `save` is a live u64 owned by the thread; `next` is a mapped kernel stack pointer.
pub unsafe fn switch_stack(
    save: *mut u64,
    next: u64,
    slot: *mut crate::arch::StackBounds,
    limit: u64,
    top: u64,
) {
    unsafe { m68k_switch_stack(save, next as u32, slot, limit as u32, top as u32) };
}

unsafe extern "C" {
    fn m68k_switch_stack(
        save: *mut u64,
        next: u32,
        slot: *mut crate::arch::StackBounds,
        limit: u32,
        top: u32,
    );
    fn thread_start();
    fn m68k_disable_interrupts();
    fn m68k_preemption_window();
    fn m68k_idle_wait();
    fn m68k_get_urp() -> u32;
    fn m68k_load_urp(urp: u32);
    fn m68k_run_on_stack(
        slot: *mut crate::arch::StackBounds,
        limit: u32,
        top: u32,
        f: extern "C" fn(u64) -> !,
        arg_hi: u32,
        arg_lo: u32,
    ) -> !;
    fn m68k_call_on_stack(
        slot: *mut crate::arch::StackBounds,
        limit: u32,
        top: u32,
        f: extern "C" fn(u64),
        arg_hi: u32,
        arg_lo: u32,
    );
}


pub fn validate_registers(regs: &UserRegisters, tls: u64) -> Result<(), dross_abi::Error> {
    let top = user_top();
    let pc = regs[reg::PC];
    let sp = regs[reg::A7];
    if pc < 4096 || pc >= top || pc & 1 != 0 || sp >= top || sp & 1 != 0 || tls >= top {
        return Err(dross_abi::Error::InvalidArgs);
    }
    Ok(())
}

/// User-mode SR: condition codes plus interrupt mask 5. Only levels 6 and 7 can interrupt user code, so the
/// VIA1 timer's level 6 still preempts, while q800's level-5 ASC interrupt (A/UX glue routing, polled by the
/// audio driver) and lower device lines cannot reach an unhandled vector.
pub const USER_SR_MASK: u64 = 0x0500;

/// Restricts user state to what user mode may hold: 32-bit registers, condition codes and the fixed interrupt
/// mask in SR (supervisor, master and trace bits cleared), and the TLS/RESERVED frame words.
pub fn sanitize_registers(regs: &mut UserRegisters, tls: u64) {
    for r in regs.iter_mut() {
        *r &= 0xffff_ffff;
    }
    regs[reg::SR] = (regs[reg::SR] & 0x1f) | USER_SR_MASK;
    regs[reg::PC] &= !1;
    regs[reg::A7] &= !1;
    regs[reg::TLS] = tls & 0xffff_ffff;
    for r in &mut regs[reg::RESERVED..REGISTER_WORDS] {
        *r = 0;
    }
}
