use core::arch::{asm, global_asm};

pub const RESCHED: u8 = 1;

#[repr(C)]
pub struct Frame {
    pub x: [u32; 32],
    pub pc: u32,
    pub status: u32,
    pub cause: u32,
    /// `stval` at a user fault (private: zeroed at every trap entry).
    pub tval: u32,
    /// RV32D floating-point registers `f0..f31` (64 bits each) followed by `fcsr`.
    pub fp: [u64; 33],
}

const _: () = assert!(core::mem::offset_of!(Frame, fp) == 144);
const _: () = assert!(core::mem::size_of::<Frame>() == 408);

impl Frame {
    /// Widens the 35 native 32-bit registers (`x[0..32]`, `pc`, `status`, `cause`) into
    /// `UserRegisters` for the supervisor interface.
    pub fn registers(&self) -> crate::arch::UserRegisters {
        let mut out = [0u64; 35];
        for i in 0..32 {
            out[i] = self.x[i] as u64;
        }
        out[32] = self.pc as u64;
        out[33] = self.status as u64;
        out[34] = self.cause as u64;
        out
    }

    /// Loads sanitized `UserRegisters` into this 32-bit trap frame.
    pub fn set_registers(&mut self, r: &crate::arch::UserRegisters) {
        for i in 0..32 {
            self.x[i] = r[i] as u32;
        }
        self.pc = r[32] as u32;
        self.status = r[33] as u32;
        self.cause = r[34] as u32;
    }
}

global_asm!(
    include_str!("trap.S"),
    PANIC_STACK = const core::mem::offset_of!(crate::cpu::PerCpu, panic_stack),
    STACK_LIMIT = const core::mem::offset_of!(crate::cpu::PerCpu, stack)
        + core::mem::offset_of!(crate::arch::StackBounds, limit),
    STACK_LIMIT_HI = const core::mem::offset_of!(crate::cpu::PerCpu, stack)
        + core::mem::offset_of!(crate::arch::StackBounds, limit)
        + 4,
    STACK_TOP = const core::mem::offset_of!(crate::cpu::PerCpu, stack)
        + core::mem::offset_of!(crate::arch::StackBounds, top),
    STACK_TOP_HI = const core::mem::offset_of!(crate::cpu::PerCpu, stack)
        + core::mem::offset_of!(crate::arch::StackBounds, top)
        + 4,
    PANIC_STACK_BYTES = const crate::cpu::PANIC_STACK_PAGES * 4096,
);

/// `trap.S` found a trap taken in the kernel whose frame would not fit on the stack it runs on.
#[unsafe(no_mangle)]
extern "C" fn rv_kernel_stack_fault(
    pc: u32,
    value: u32,
    sp: u32,
    cause: u32,
    above: u32,
    limit: u32,
) -> ! {
    let what = if above != 0 {
        "kernel stack pointer above its stack"
    } else {
        "kernel stack overflow"
    };
    {
        let p = crate::cpu::this();
        let (idle_limit, idle_top) = p.idle_bounds();
        crate::println!(
            "stack fault diagnostic: cpu {} recorded {:#x}..{:#x}, idle {:#x}..{:#x}",
            p.index,
            p.stack.limit,
            p.stack.top,
            idle_limit,
            idle_top
        );
        crate::sched::stack_diagnostic();
    }
    panic!("{what}: sepc {pc:#x} stval {value:#x} sp {sp:#x} limit {limit:#x} scause {cause:#x}")
}

impl crate::trap::UserFrame for Frame {
    fn syscall_number(&self) -> u64 {
        self.x[17] as u64
    }
    fn syscall_args(&self) -> [u64; 6] {
        if self.x[17] & (dross_abi::NATIVE as u32) != 0 {
            let pair = |lo: u32, hi: u32| ((hi as u64) << 32) | (lo as u64);
            [
                pair(self.x[10], self.x[11]), // a0, a1
                pair(self.x[12], self.x[13]), // a2, a3
                pair(self.x[14], self.x[15]), // a4, a5
                pair(self.x[16], self.x[5]),  // a6, t0
                pair(self.x[6], self.x[7]),   // t1, t2
                pair(self.x[28], self.x[29]), // t3, t4
            ]
        } else {
            [
                self.x[10] as u64,
                self.x[11] as u64,
                self.x[12] as u64,
                self.x[13] as u64,
                self.x[14] as u64,
                self.x[15] as u64,
            ]
        }
    }
    fn user_pc_sp(&self) -> (u64, u64) {
        (self.pc as u64, self.x[2] as u64)
    }
    fn frame_link(&self) -> (u64, u64) {
        (self.x[8] as u64, self.x[1] as u64)
    }
    fn general_registers(&self, each: &mut dyn FnMut(&'static str, u64)) {
        const NAMES: [&str; 32] = [
            "zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2", "a3",
            "a4", "a5", "a6", "a7", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11",
            "t3", "t4", "t5", "t6",
        ];
        for (name, &value) in NAMES.iter().zip(&self.x).skip(1) {
            each(name, value as u64);
        }
        each("status", self.status as u64);
        each("tval", self.tval as u64);
    }
    fn set_native_result(&mut self, status: u64, value: u64) {
        self.x[10] = status as u32;
        self.x[11] = value as u32;
        self.x[12] = (value >> 32) as u32;
    }
    fn return_value(&self) -> u64 {
        self.x[10] as u64
    }
    fn set_return_value(&mut self, value: u64) {
        self.x[10] = value as u32;
    }
    fn save_original_syscall(&mut self) {
        self.cause = self.x[17];
    }
    fn original_syscall_number(&self) -> u64 {
        self.cause as u64
    }
    fn fault_number(&self) -> u64 {
        self.cause as u64
    }
    fn fault_error(&self) -> u64 {
        self.tval as u64
    }
    fn user_tls(&self) -> u64 {
        self.x[4] as u64
    }
    fn return_tls(&mut self) {
        self.x[4] = crate::sched::return_user_tls(self.x[4] as u64) as u32;
    }
}

#[unsafe(no_mangle)]
extern "C" fn rv_trap(f: &mut Frame) {
    let user = f.status & (1 << 8) == 0;
    if user {
        crate::sched::observe_user_tls(f.x[4] as u64);
    }
    match f.cause {
        0x8000_0009 => crate::irq::dispatch(),
        0x8000_0005 => {
            crate::sbi_timer::fired();
            crate::sched::timer_interrupt();
        }
        0x8000_0001 => {
            unsafe {
                asm!("csrci sip, 2");
            }
            crate::barrier::acknowledge();
            crate::sched::request_resched();
        }
        8 if user => {
            f.pc = f.pc.wrapping_add(4);
            crate::trap::handle_syscall(f);
        }
        _ if user => {
            let value: u32;
            unsafe {
                asm!("csrr {}, stval", out(reg) value);
            }
            f.tval = value;
            if matches!(f.cause, 12 | 13 | 15) && crate::paging::fault(value as u64, f.cause as u64) {
                crate::trap::return_to_user(f);
                return;
            }
            #[cfg(feature = "audit-test")]
            crate::println!(
                "rv32: user fault cause {} pc {:#x} address {:#x}",
                f.cause,
                f.pc,
                value
            );
            if crate::supervisor::fault(f, value as u64) {
                crate::trap::return_to_user(f);
                return;
            }
            crate::println!(
                "fault: {} cause {} pc {:#x} address {:#x}",
                crate::sched::current_process().name,
                f.cause,
                f.pc,
                value
            );
            crate::crash::user_fault(
                f,
                value as u64,
                crate::crash::describe_cause(f.cause as u64),
                "process killed",
            );
            crate::sched::current_process().kill(-1);
        }
        _ => {
            let value: u32;
            unsafe {
                asm!("csrr {}, stval", out(reg) value);
            }
            if matches!(f.cause, 13 | 15) && crate::paging::kernel_fault(value as u64) {
                return;
            }
            panic!(
                "supervisor trap {} pc {:#x} stval {:#x}",
                f.cause, f.pc, value
            );
        }
    }
    if user {
        crate::trap::return_to_user(f);
    } else {
        crate::sched::preempt_point();
    }
}
