use core::arch::{asm, global_asm};
use dross_abi::vm;
pub const RESCHED: u8 = 1;
const SYNC: u64 = 0;
const IRQ: u64 = 1;
const FIQ: u64 = 3;
const EC_SVC: u64 = 0x15;
const EC_INSTRUCTION_ABORT: u64 = 0x20;
const EC_DATA_ABORT: u64 = 0x24;
const EC_DATA_ABORT_KERNEL: u64 = 0x25;
/// The first REGISTER_WORDS are serialized for process controllers; `cause` (ESR_EL1) is private.
#[repr(C)]
pub struct Frame {
    pub x: [u64; 31],
    pub sp: u64,
    pub pc: u64,
    pub pstate: u64,
    pub tls: u64,
    pub cause: u64,
}
const _: () = assert!(size_of::<Frame>() == 288);
global_asm!(
    include_str!("trap.S"),
    CUTOFF_ACTIVE = const core::mem::offset_of!(crate::cpu::PerCpu, cutoff_active),
    PANIC_STACK = const core::mem::offset_of!(crate::cpu::PerCpu, panic_stack),
    PANIC_STACK_BYTES = const crate::cpu::PANIC_STACK_PAGES * 4096,
    STACK_LIMIT = const core::mem::offset_of!(crate::cpu::PerCpu, stack) + core::mem::offset_of!(crate::arch::StackBounds, limit),
    STACK_TOP = const core::mem::offset_of!(crate::cpu::PerCpu, stack) + core::mem::offset_of!(crate::arch::StackBounds, top),
);
/// Which access a translation, access flag or permission abort needs, if it is one of those.
fn abort_access(esr: u64) -> Option<u64> {
    if !matches!(esr & 0x3f, 0x04..=0x0f) {
        return None;
    }
    if esr >> 26 == EC_INSTRUCTION_ABORT {
        return Some(vm::EXECUTE);
    }
    // Cache maintenance reports as a write but needs only read access (CM, WnR).
    Some(if esr & (1 << 6) != 0 && esr & (1 << 8) == 0 { vm::WRITE } else { vm::READ })
}
#[unsafe(no_mangle)]
extern "C" fn a64_trap(f: &mut Frame, kind: u64) {
    let user = f.pstate & 0xf == 0;
    if user { crate::sched::observe_user_tls(f.tls); }
    let class = f.cause >> 26;
    match kind {
        IRQ => crate::irq::dispatch(),
        FIQ if crate::irq::urgent_fiq_context(f.pstate)=>{
            #[cfg(feature="apple-urgent-low-qualification")]
            crate::board::audio_cutoff::urgent::capture(f.pc, f.pstate,
                crate::cpu::this().cutoff_active.load(core::sync::atomic::Ordering::Relaxed));
            crate::irq::dispatch_fiq_urgent();
            return; // No scheduler/preemption while an interrupted EL1 lock is held.
        }
        FIQ => crate::irq::dispatch_fiq(),
        SYNC if user && class == EC_SVC => crate::trap::handle_syscall(f),
        SYNC if user => {
            let value: u64;
            unsafe {
                asm!("mrs {}, far_el1", out(reg) value);
            }
            if matches!(class, EC_INSTRUCTION_ABORT | EC_DATA_ABORT)
                && abort_access(f.cause).is_some_and(|access| crate::paging::fault(value, access))
            {
                return_to_user(f);
                return;
            }
            #[cfg(feature = "audit-test")]
            crate::println!("aarch64: user fault esr {:#x} pc {:#x} address {:#x}", f.cause, f.pc, value);
            if crate::supervisor::fault(f, value) {
                return_to_user(f);
                return;
            }
            crate::println!(
                "fault: {} esr {:#x} pc {:#x} address {:#x}",
                crate::sched::current_process().name,
                f.cause,
                f.pc,
                value
            );
            crate::crash::user_fault(f, value, crate::crash::describe_esr(f.cause), "process killed");
            crate::sched::current_process().kill(-1);
        }
        _ => {
            let value: u64;
            unsafe {
                asm!("mrs {}, far_el1", out(reg) value);
            }
            if kind == SYNC && !user {
                // trap.S moved to the panic stack, leaving the stack pointer it had above this frame.
                let sp = unsafe { *(f as *const Frame).add(1).cast::<u64>() };
                let stack = crate::cpu::this().stack;
                // A push that faults leaves the stack pointer where it was, so the address says it too.
                let guard = class == EC_DATA_ABORT_KERNEL && value < stack.limit && value >= stack.limit.saturating_sub(4096);
                let what = if sp < stack.limit || guard {
                    "kernel stack overflow"
                } else if sp > stack.top {
                    "kernel stack pointer above its stack"
                } else {
                    ""
                };
                if !what.is_empty() {
                    panic!("{what}: pc {:#x} far {:#x} sp {sp:#x} limit {:#x} esr {:#x}", f.pc, value, stack.limit, f.cause);
                }
            }
            panic!(
                "kernel exception kind {} esr {:#x} pc {:#x} far {:#x}",
                kind, f.cause, f.pc, value
            );
        }
    }
    if user {
        return_to_user(f);
    } else {
        crate::sched::preempt_point();
    }
}
use crate::trap::return_to_user;
impl crate::trap::UserFrame for Frame {
    fn syscall_number(&self) -> u64 {
        self.x[8]
    }
    fn syscall_args(&self) -> [u64; 6] {
        self.x[..6].try_into().unwrap()
    }
    fn user_pc_sp(&self) -> (u64, u64) {
        (self.pc, self.sp)
    }
    fn frame_link(&self) -> (u64, u64) {
        (self.x[29], self.x[30])
    }
    fn general_registers(&self, each: &mut dyn FnMut(&'static str, u64)) {
        const NAMES: [&str; 31] = ["x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7", "x8", "x9", "x10", "x11", "x12",
            "x13", "x14", "x15", "x16", "x17", "x18", "x19", "x20", "x21", "x22", "x23", "x24", "x25", "x26", "x27",
            "x28", "fp", "lr"];
        for (name, &value) in NAMES.iter().zip(&self.x) {
            each(name, value);
        }
        each("sp", self.sp);
        each("pstate", self.pstate);
        each("tpidr", self.tls);
    }
    fn set_native_result(&mut self, status: u64, value: u64) {
        self.x[0] = status;
        self.x[1] = value;
    }
    fn return_value(&self) -> u64 {
        self.x[0]
    }
    fn set_return_value(&mut self, value: u64) {
        self.x[0] = value;
    }
    fn save_original_syscall(&mut self) {
        self.cause = self.x[8];
    }
    fn original_syscall_number(&self) -> u64 {
        self.cause
    }
    fn fault_number(&self) -> u64 {
        self.cause
    }
    /// ESR_EL1's instruction-specific syndrome.
    fn fault_error(&self) -> u64 {
        self.cause & 0x1ff_ffff
    }
    fn user_tls(&self) -> u64 {
        self.tls
    }
    fn return_tls(&mut self) {
        self.tls = crate::sched::return_user_tls(self.tls);
    }
}
