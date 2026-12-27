//! Motorola 68040 exception entry and dispatch for the shared kernel.
//!
//! `trap.S` builds a `Frame` on the kernel stack, preserving the original CPU exception frame above it, and calls
//! `m68k_trap`. `trap_return` writes the possibly-modified SR/PC back into the original frame and executes RTE, so
//! 68040 format-7 access-error continuation state is retained. User state is in the first 22 u64 words (the
//! serialized prefix of `dross_abi::task::Context`); all fields after it are private trap bookkeeping.
use crate::arch::{reg, UserRegisters};
use crate::trap::UserFrame;

/// Vector for a reschedule IPI (unused on the single-CPU port; kept for the shared platform module).
pub const RESCHED: u8 = 1;
/// VIA1 T1 on q800 arrives at autovector level 6: vector 24 + 6 = 30.
pub const TIMER_VECTOR: u32 = 30;
/// TRAP #0 is the native system-call entry.
pub const SYSCALL_VECTOR: u32 = 32;

pub const FRAME_SIZE: usize = 288;

#[repr(C)]
pub struct Frame {
    /// D0-D7, A0-A7, PC, SR, TLS slot, reserved: the serialized user-register prefix.
    pub regs: UserRegisters,
    /// Exception vector number (0..255).
    pub vector: u64,
    /// Fault address from a format-7 access error or format-2 address error.
    pub fault_address: u64,
    /// Access-error special status word (SSW), or zero for other exceptions.
    pub fault_status: u64,
    /// CPU stack-frame format code (0, 1, 2, 3, 4, 7), parsed from the original frame.
    pub frame_format: u64,
    /// Original CPU stack-frame size in bytes.
    pub frame_size: u64,
    /// Original CPU stack-frame base pointer (S0); trap_return writes to and executes RTE from here.
    pub frame_sp: u64,
    /// Six 64-bit system-call arguments copied from the user A0 pointer.
    pub args: [u64; 6],
    /// Saved syscall number across a native result in D0.
    pub saved_syscall: u64,
    /// 1 when the exception came from user mode (stacked SR S=0).
    pub from_user: u64,
}

impl Frame {
    pub const fn zeroed() -> Self {
        Self {
            regs: [0; 22],
            vector: 0,
            fault_address: 0,
            fault_status: 0,
            frame_format: 0,
            frame_size: 0,
            frame_sp: 0,
            args: [0; 6],
            saved_syscall: 0,
            from_user: 0,
        }
    }
}

const _: () = assert!(core::mem::size_of::<Frame>() == FRAME_SIZE);
const _: () = assert!(core::mem::offset_of!(Frame, regs) == 0);
const _: () = assert!(core::mem::offset_of!(Frame, vector) == 176);
const _: () = assert!(core::mem::offset_of!(Frame, fault_address) == 184);
const _: () = assert!(core::mem::offset_of!(Frame, fault_status) == 192);
const _: () = assert!(core::mem::offset_of!(Frame, frame_format) == 200);
const _: () = assert!(core::mem::offset_of!(Frame, frame_size) == 208);
const _: () = assert!(core::mem::offset_of!(Frame, frame_sp) == 216);
const _: () = assert!(core::mem::offset_of!(Frame, args) == 224);
const _: () = assert!(core::mem::offset_of!(Frame, saved_syscall) == 272);
const _: () = assert!(core::mem::offset_of!(Frame, from_user) == 280);

fn read_be16(at: usize) -> u16 {
    // Big-endian exception frames, read bytewise to avoid misaligned 16/32-bit loads.
    unsafe {
        let p = at as *const u8;
        ((*p as u16) << 8) | (*p.add(1) as u16)
    }
}

fn read_be32(at: usize) -> u32 {
    unsafe {
        let p = at as *const u8;
        ((*p as u32) << 24)
            | ((*p.add(1) as u32) << 16)
            | ((*p.add(2) as u32) << 8)
            | (*p.add(3) as u32)
    }
}

fn frame_size(format: u64) -> u64 {
    match format {
        0 | 1 => 8,
        2 | 3 => 12,
        4 => 16,
        7 => 60,
        _ => 8,
    }
}

fn parse_cpu_frame(f: &mut Frame) {
    let s0 = f.frame_sp as usize;
    let sr = read_be16(s0);
    let pc = read_be32(s0 + 2);
    let fv = read_be16(s0 + 6);
    let format = (fv >> 12) as u64;
    let vector = ((fv & 0x0fff) >> 2) as u64;
    let size = frame_size(format);
    f.vector = vector;
    f.frame_format = format;
    f.frame_size = size;
    f.regs[reg::SR] = u64::from(sr);
    f.regs[reg::PC] = u64::from(pc);
    let from_user = sr & 0x2000 == 0;
    f.from_user = u64::from(from_user);
    if from_user {
        // trap.S saved USP in A7.
    } else {
        // The interrupted supervisor stack pointer, for diagnostics; RTE restores SP by popping the frame.
        f.regs[reg::A7] = (s0 as u64).saturating_add(size);
    }
    match format {
        7 => {
            // Format 7: SSW at +0x0C, fault address at +0x14.
            f.fault_status = u64::from(read_be16(s0 + 0x0c));
            f.fault_address = u64::from(read_be32(s0 + 0x14));
        }
        2 | 3 => {
            // Format 2 (address error) and format 3 (FP post-instruction) carry the referenced address at +8.
            f.fault_address = u64::from(read_be32(s0 + 8));
            f.fault_status = 0;
        }
        _ => {
            f.fault_address = 0;
            f.fault_status = 0;
        }
    }
}

pub fn describe_vector(vector: u64) -> &'static str {
    match vector {
        2 => "access fault",
        3 => "address error",
        4 => "illegal instruction",
        5 => "integer divide by zero",
        6 => "CHK/CHK2 instruction",
        7 => "TRAPcc/TRAPV",
        8 => "privilege violation",
        9 => "trace",
        10 => "line A emulator",
        11 => "line F emulator",
        12 => "unassigned exception",
        13 => "coprocessor protocol violation",
        14 => "format error",
        15 => "uninitialized interrupt",
        16..=23 => "reserved exception",
        24 => "spurious interrupt",
        25..=31 => "interrupt",
        32..=47 => "trap instruction",
        48..=55 => "floating-point exception",
        _ => "exception",
    }
}

fn load_syscall_args(f: &mut Frame) -> bool {
    let at = f.regs[reg::A0];
    let limit = 0x1_0000_0000u64;
    if at >= limit {
        return false;
    }
    let end = match at.checked_add(48) {
        Some(end) => end,
        None => return false,
    };
    if end > limit {
        return false;
    }
    let mut bytes = [0u8; 48];
    let process = crate::sched::current_process();
    let result = process.aspace.with_user(at, 48, false, |source| unsafe {
        core::ptr::copy_nonoverlapping(source, bytes.as_mut_ptr(), 48);
    });
    if result.is_err() {
        return false;
    }
    for (arg, chunk) in f.args.iter_mut().zip(bytes.chunks_exact(8)) {
        let mut word = [0u8; 8];
        word.copy_from_slice(chunk);
        *arg = u64::from_be_bytes(word);
    }
    true
}

fn user_fault(f: &mut Frame, address: u64) {
    if crate::supervisor::fault(f, address) {
        return;
    }
    let process = crate::sched::current_process();
    crate::println!(
        "fault: {} {} vector {} pc {:#x} address {:#x}",
        process.name,
        describe_vector(f.vector),
        f.vector,
        f.regs[reg::PC],
        address
    );
    crate::crash::user_fault(f, address, describe_vector(f.vector), "process killed");
    process.kill(-1);
}

fn kernel_panic(f: &Frame) -> ! {
    panic!(
        "kernel exception vector {} ({}) format {} pc {:#x} sr {:#x} address {:#x} status {:#x}",
        f.vector,
        describe_vector(f.vector),
        f.frame_format,
        f.regs[reg::PC],
        f.regs[reg::SR],
        f.fault_address,
        f.fault_status
    );
}

/// The access a 68040 format-7 SSW reports, as `dross_abi::vm` flags. TM=2/6 is an instruction fetch; RW (bit
/// 8) with LK (bit 9) clear is a plain read; locked/read-modify-write and writes are writes.
fn access_from_ssw(ssw: u64) -> u64 {
    use dross_abi::vm;
    let tm = ssw & 7;
    if tm == 2 || tm == 6 {
        vm::EXECUTE
    } else if ssw & (1 << 8) != 0 && ssw & (1 << 9) == 0 {
        vm::READ
    } else {
        vm::WRITE
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn m68k_trap(f: &mut Frame) {
    parse_cpu_frame(f);
    let user = f.from_user != 0;
    if user {
        let tls = u64::from(crate::cpu::this().user_tls);
        f.regs[reg::TLS] = tls;
        crate::sched::observe_user_tls(tls);
    }
    // parse_cpu_frame masks the format/vector offset to 8 bits; avoid u32::try_from here because the
    // m68k LLVM backend has miscompiled its select sequence (CMPI leaves X, SUBX consumes it).
    let vector = (f.vector & 0xffff_ffff) as u32;
    match vector {
        // Spurious interrupt: acknowledge by doing nothing.
        24 => {}
        TIMER_VECTOR => crate::board::timer::fire(),
        SYSCALL_VECTOR if user => {
            if load_syscall_args(f) {
                crate::trap::handle_syscall(f);
            } else {
                f.set_native_result(dross_abi::Error::InvalidArgs as i64 as u64, 0);
            }
        }
        v if user => {
            if v == 2 && f.fault_status & (1 << 10) != 0 {
                // ATC access fault (MMU translation or protection): let paging handle it.
                let access = access_from_ssw(f.fault_status);
                if crate::paging::fault(f.fault_address, access) {
                    // Mapping installed; return through the original format-7 frame.
                } else {
                    user_fault(f, f.fault_address);
                }
            } else if v == 2 {
                // Bus error, not an address-translation fault.
                user_fault(f, f.fault_address);
            } else {
                user_fault(f, f.fault_address);
            }
        }
        _ => kernel_panic(f),
    }
    if user {
        crate::trap::return_to_user(f);
        crate::cpu::this().user_tls = f.regs[reg::TLS] as u32;
    } else {
        unsafe extern "C" {
            fn m68k_trap_entry();
        }
        // An IPL6 interrupt can land at the first instruction of a synchronous
        // trap, before trap.S masks interrupts and snapshots USP. A context
        // switch here would lose the outer trap's live USP. Defer scheduling
        // until the outer trap completes; timer deadlines were still processed.
        if f.regs[reg::PC] != m68k_trap_entry as *const () as u64 {
            crate::sched::preempt_point();
        }
    }
}

impl UserFrame for Frame {
    fn syscall_number(&self) -> u64 {
        self.regs[reg::D0]
    }
    fn syscall_args(&self) -> [u64; 6] {
        self.args
    }
    fn user_pc_sp(&self) -> (u64, u64) {
        (self.regs[reg::PC], self.regs[reg::A7])
    }
    fn frame_link(&self) -> (u64, u64) {
        (self.regs[reg::A6], 0)
    }
    fn general_registers(&self, each: &mut dyn FnMut(&'static str, u64)) {
        const NAMES: [&str; 18] = [
            "d0", "d1", "d2", "d3", "d4", "d5", "d6", "d7",
            "a0", "a1", "a2", "a3", "a4", "a5", "a6", "sp",
            "pc", "sr",
        ];
        for (index, name) in NAMES.iter().enumerate() {
            each(name, self.regs[index]);
        }
    }
    fn set_native_result(&mut self, status: u64, value: u64) {
        self.regs[reg::D0] = status & 0xffff_ffff;
        self.regs[reg::D1] = (value >> 32) & 0xffff_ffff;
        self.regs[reg::D2] = value & 0xffff_ffff;
    }
    fn return_value(&self) -> u64 {
        self.regs[reg::D0] & 0xffff_ffff
    }
    fn set_return_value(&mut self, value: u64) {
        self.regs[reg::D0] = value & 0xffff_ffff;
    }
    fn save_original_syscall(&mut self) {
        self.saved_syscall = self.regs[reg::D0];
    }
    fn original_syscall_number(&self) -> u64 {
        self.saved_syscall
    }
    fn fault_number(&self) -> u64 {
        self.vector
    }
    fn fault_error(&self) -> u64 {
        self.fault_status
    }
    fn user_tls(&self) -> u64 {
        self.regs[reg::TLS]
    }
    fn return_tls(&mut self) {
        self.regs[reg::TLS] = crate::sched::return_user_tls(self.regs[reg::TLS]);
    }
}
