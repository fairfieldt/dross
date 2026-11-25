use core::arch::{asm, global_asm};
pub const RESCHED: u8 = 1;
#[repr(C)]
pub struct Frame {
    pub x: [u64; 32],
    pub pc: u64,
    pub status: u64,
    pub cause: u64,
    /// stval at a user fault (private: after the serialized words; zeroed at every trap entry).
    pub tval: u64,
    pub fp: [u64; 33],
}
const _: () = assert!(core::mem::offset_of!(Frame,fp) == 288);
global_asm!(
    include_str!("trap.S"),
    PANIC_STACK = const core::mem::offset_of!(crate::cpu::PerCpu, panic_stack),
    STACK_LIMIT = const core::mem::offset_of!(crate::cpu::PerCpu, stack) + core::mem::offset_of!(crate::arch::StackBounds, limit),
    STACK_TOP = const core::mem::offset_of!(crate::cpu::PerCpu, stack) + core::mem::offset_of!(crate::arch::StackBounds, top),
    PANIC_STACK_BYTES = const crate::cpu::PANIC_STACK_PAGES * 4096,
);
/// trap.S found a trap taken in the kernel whose frame wouldn't fit on the stack it runs on: below it, or with the
/// stack pointer above its top.
#[unsafe(no_mangle)]
extern "C" fn rv_kernel_stack_fault(pc: u64, value: u64, sp: u64, cause: u64, above: u64, limit: u64) -> ! {
    let what = if above != 0 { "kernel stack pointer above its stack" } else { "kernel stack overflow" };
    {
        let pc = crate::cpu::this();
        let (idle_limit, idle_top) = pc.idle_bounds();
        crate::println!("stack fault diagnostic: cpu {} recorded {:#x}..{:#x}, idle {:#x}..{:#x}", pc.index, pc.stack.limit, pc.stack.top, idle_limit, idle_top);
        crate::sched::stack_diagnostic();
    }
    panic!("{what}: sepc {pc:#x} stval {value:#x} sp {sp:#x} limit {limit:#x} scause {cause:#x}")
}
impl crate::trap::UserFrame for Frame {
    fn syscall_number(&self) -> u64 {
        self.x[17]
    }
    fn syscall_args(&self) -> [u64; 6] {
        self.x[10..16].try_into().unwrap()
    }
    fn user_pc_sp(&self) -> (u64, u64) {
        (self.pc, self.x[2])
    }
    fn frame_link(&self) -> (u64, u64) {
        (self.x[8], self.x[1])
    }
    fn general_registers(&self, each: &mut dyn FnMut(&'static str, u64)) {
        const NAMES: [&str; 32] = ["zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2",
            "a3", "a4", "a5", "a6", "a7", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "t3", "t4",
            "t5", "t6"];
        for (name, &value) in NAMES.iter().zip(&self.x).skip(1) {
            each(name, value);
        }
        each("status", self.status);
        each("tval", self.tval);
    }
    fn set_native_result(&mut self, status: u64, value: u64) {
        self.x[10] = status;
        self.x[11] = value;
    }
    fn return_value(&self) -> u64 {
        self.x[10]
    }
    fn set_return_value(&mut self, value: u64) {
        self.x[10] = value;
    }
    fn save_original_syscall(&mut self) {
        self.cause = self.x[17];
    }
    fn original_syscall_number(&self) -> u64 {
        self.cause
    }
    fn fault_number(&self) -> u64 {
        self.cause
    }
    fn fault_error(&self) -> u64 {
        self.tval
    }
    fn user_tls(&self) -> u64 {
        self.x[4]
    }
    fn return_tls(&mut self) {
        self.x[4] = crate::sched::return_user_tls(self.x[4]);
    }
}
#[unsafe(no_mangle)]
extern "C" fn rv_trap(f: &mut Frame) {
    let user = f.status & (1 << 8) == 0;
    if user { crate::sched::observe_user_tls(f.x[4]); }
    match f.cause {
        0x8000_0000_0000_0009 => crate::irq::dispatch(),
        0x8000_0000_0000_0005 => {
            crate::sbi_timer::fired();
            crate::sched::timer_interrupt();
        }
        0x8000_0000_0000_0001 => {
            unsafe {
                asm!("csrci sip, 2");
            }
            crate::barrier::acknowledge();
            crate::sched::request_resched();
        }
        8 if user => {
            f.pc += 4;
            crate::trap::handle_syscall(f);
        }
        _ if user => {
            let value: u64;
            unsafe {
                asm!("csrr {}, stval",out(reg) value);
            }
            f.tval = value;
            if matches!(f.cause,12|13|15) && crate::paging::fault(value,f.cause) {
                crate::trap::return_to_user(f);
                return;
            }
            #[cfg(feature = "audit-test")]
            crate::println!("rv64: user fault cause {} pc {:#x} address {:#x}", f.cause, f.pc, value);
            if crate::supervisor::fault(f,value) {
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
            crate::crash::user_fault(f, value, crate::crash::describe_cause(f.cause), "process killed");
            crate::sched::current_process().kill(-1);
        }
        _ => {
            let value: u64;
            unsafe {
                asm!("csrr {}, stval",out(reg) value);
            }
            if matches!(f.cause, 13 | 15) && crate::paging::kernel_fault(value) {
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
