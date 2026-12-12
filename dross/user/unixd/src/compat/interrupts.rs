//! Architecture register images, with semantic accessors for shared Unix policy.
use dross_abi::task::REGISTER_WORDS;

#[cfg(target_arch = "x86_64")]
#[derive(Clone, Copy, Default, Debug)]
#[repr(C)]
pub struct Frame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}
/// 32-bit x86: the kernel's register words (dross/i586/README.md), each a 32-bit value. A forwarded call's `error`
/// is the number it was made with.
#[cfg(target_arch = "x86")]
#[derive(Clone, Copy, Default, Debug)]
#[repr(C)]
pub struct Frame {
    pub gs: u64,
    pub fs: u64,
    pub es: u64,
    pub ds: u64,
    pub edi: u64,
    pub esi: u64,
    pub ebp: u64,
    pub ebx: u64,
    pub edx: u64,
    pub ecx: u64,
    pub eax: u64,
    pub vector: u64,
    pub error: u64,
    pub eip: u64,
    pub cs: u64,
    pub eflags: u64,
    pub esp: u64,
    pub ss: u64,
}
#[cfg(target_arch = "riscv64")]
#[derive(Clone, Copy, Default, Debug)]
#[repr(C)]
pub struct Frame {
    pub x: [u64; 32],
    pub pc: u64,
    pub status: u64,
    pub cause: u64,
}
#[cfg(target_arch = "aarch64")]
#[derive(Clone, Copy, Default, Debug)]
#[repr(C)]
pub struct Frame {
    pub x: [u64; 31],
    pub sp: u64,
    pub pc: u64,
    pub pstate: u64,
    pub tls: u64,
}
const _: () = assert!(core::mem::size_of::<Frame>() == REGISTER_WORDS * 8);

impl Frame {
    pub fn words(&self) -> [u64; REGISTER_WORDS] {
        let mut words = [0; REGISTER_WORDS];
        // SAFETY: both repr(C) integer frames contain exactly REGISTER_WORDS u64s.
        unsafe {
            core::ptr::copy_nonoverlapping(
                self as *const Self as *const u64,
                words.as_mut_ptr(),
                REGISTER_WORDS,
            )
        };
        words
    }
    pub fn from_words(words: [u64; REGISTER_WORDS]) -> Self {
        let mut frame = Self::default();
        // SAFETY: the size assertion above excludes padding; all bit patterns are valid.
        unsafe {
            core::ptr::copy_nonoverlapping(
                words.as_ptr(),
                &mut frame as *mut Self as *mut u64,
                REGISTER_WORDS,
            )
        };
        frame
    }
    pub fn for_exec(entry: u64, stack: u64, tls: u64) -> Self {
        let mut frame = Self::default();
        frame.set_pc(entry);
        frame.set_sp(stack);
        frame.set_tls(tls);
        #[cfg(target_arch = "x86_64")]
        {
            frame.rflags = 0x202;
        }
        #[cfg(target_arch = "x86")]
        {
            frame.eflags = 0x202;
        }
        #[cfg(target_arch = "riscv64")]
        {
            frame.status = (1 << 5) | (3 << 13);
        }
        frame
    }
    pub fn pc(&self) -> u64 {
        #[cfg(target_arch = "x86_64")]
        {
            self.rip
        }
        #[cfg(target_arch = "x86")]
        {
            self.eip
        }
        #[cfg(target_arch = "riscv64")]
        {
            self.pc
        }
        #[cfg(target_arch = "aarch64")]
        {
            self.pc
        }
    }
    pub fn set_pc(&mut self, value: u64) {
        #[cfg(target_arch = "x86_64")]
        {
            self.rip = value;
        }
        #[cfg(target_arch = "x86")]
        {
            self.eip = value & 0xffff_ffff;
        }
        #[cfg(target_arch = "riscv64")]
        {
            self.pc = value;
        }
        #[cfg(target_arch = "aarch64")]
        {
            self.pc = value;
        }
    }
    pub fn sp(&self) -> u64 {
        #[cfg(target_arch = "x86_64")]
        {
            self.rsp
        }
        #[cfg(target_arch = "x86")]
        {
            self.esp
        }
        #[cfg(target_arch = "riscv64")]
        {
            self.x[2]
        }
        #[cfg(target_arch = "aarch64")]
        {
            self.sp
        }
    }
    pub fn set_sp(&mut self, value: u64) {
        #[cfg(target_arch = "x86_64")]
        {
            self.rsp = value;
        }
        #[cfg(target_arch = "x86")]
        {
            self.esp = value & 0xffff_ffff;
        }
        #[cfg(target_arch = "riscv64")]
        {
            self.x[2] = value;
        }
        #[cfg(target_arch = "aarch64")]
        {
            self.sp = value;
        }
    }
    pub fn set_tls(&mut self, value: u64) {
        #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
        {
            let _ = value;
        }
        #[cfg(target_arch = "riscv64")]
        {
            self.x[4] = value;
        }
        #[cfg(target_arch = "aarch64")]
        {
            self.tls = value;
        }
    }
    pub fn return_value(&self) -> u64 {
        #[cfg(target_arch = "x86_64")]
        {
            self.rax
        }
        #[cfg(target_arch = "x86")]
        {
            // A result is a signed 32-bit value: an error reads as one here.
            self.eax as u32 as i32 as u64
        }
        #[cfg(target_arch = "riscv64")]
        {
            self.x[10]
        }
        #[cfg(target_arch = "aarch64")]
        {
            self.x[0]
        }
    }
    pub fn set_return_value(&mut self, value: u64) {
        #[cfg(target_arch = "x86_64")]
        {
            self.rax = value;
        }
        #[cfg(target_arch = "x86")]
        {
            self.eax = value & 0xffff_ffff;
        }
        #[cfg(target_arch = "riscv64")]
        {
            self.x[10] = value;
        }
        #[cfg(target_arch = "aarch64")]
        {
            self.x[0] = value;
        }
    }
    pub fn syscall_number(&self) -> u64 {
        #[cfg(target_arch = "x86_64")]
        {
            self.rax
        }
        #[cfg(target_arch = "x86")]
        {
            self.eax
        }
        #[cfg(target_arch = "riscv64")]
        {
            self.x[17]
        }
        #[cfg(target_arch = "aarch64")]
        {
            self.x[8]
        }
    }
    pub fn set_syscall_number(&mut self, value: u64) {
        #[cfg(target_arch = "x86_64")]
        {
            self.rax = value;
        }
        #[cfg(target_arch = "x86")]
        {
            self.eax = value & 0xffff_ffff;
        }
        #[cfg(target_arch = "riscv64")]
        {
            self.x[17] = value;
        }
        #[cfg(target_arch = "aarch64")]
        {
            self.x[8] = value;
        }
    }
    pub fn syscall_args(&self) -> [u64; 6] {
        #[cfg(target_arch = "x86_64")]
        {
            [self.rdi, self.rsi, self.rdx, self.r10, self.r8, self.r9]
        }
        #[cfg(target_arch = "x86")]
        {
            [self.ebx, self.ecx, self.edx, self.esi, self.edi, self.ebp]
        }
        #[cfg(target_arch = "riscv64")]
        {
            self.x[10..16].try_into().unwrap()
        }
        #[cfg(target_arch = "aarch64")]
        {
            self.x[..6].try_into().unwrap()
        }
    }
    pub fn set_syscall_args(&mut self, a: [u64; 6]) {
        #[cfg(target_arch = "x86_64")]
        {
            [self.rdi, self.rsi, self.rdx, self.r10, self.r8, self.r9] = a;
        }
        #[cfg(target_arch = "x86")]
        {
            [self.ebx, self.ecx, self.edx, self.esi, self.edi, self.ebp] = a.map(|word| word & 0xffff_ffff);
        }
        #[cfg(target_arch = "riscv64")]
        {
            self.x[10..16].copy_from_slice(&a);
        }
        #[cfg(target_arch = "aarch64")]
        {
            self.x[..6].copy_from_slice(&a);
        }
    }
    /// The captured native PC already points past the syscall instruction.
    pub fn child(&self, stack: u64, tls: u64) -> Self {
        let mut child = *self;
        child.set_return_value(0);
        if stack != 0 {
            child.set_sp(stack);
        }
        child.set_tls(tls);
        child
    }
    pub fn restart(&mut self, number: u64, arguments: [u64; 6]) {
        self.set_syscall_number(number);
        self.set_syscall_args(arguments);
        #[cfg(target_arch = "x86_64")]
        {
            self.rip = self.rip.saturating_sub(2);
        }
        #[cfg(target_arch = "x86")]
        {
            // Back over `int $0x80`.
            self.eip = self.eip.saturating_sub(2);
        }
        #[cfg(target_arch = "riscv64")]
        {
            self.pc = self.pc.saturating_sub(4);
        }
        #[cfg(target_arch = "aarch64")]
        {
            self.pc = self.pc.saturating_sub(4);
        }
    }
    pub fn signal_entry(
        &mut self,
        handler: u64,
        stack: u64,
        restorer: u64,
        sig: u32,
        info: u64,
        context: u64,
    ) {
        self.set_pc(handler);
        self.set_sp(stack);
        #[cfg(target_arch = "x86_64")]
        {
            self.rdi = sig as u64;
            self.rsi = info;
            self.rdx = context;
            let _ = restorer;
        }
        #[cfg(target_arch = "x86")]
        {
            // The handler's arguments are in the frame on its stack, with the restorer as its return address
            // (linux::i386::signal). Linux also gives them in registers, and clears the direction and trap flags.
            self.eax = sig as u64;
            self.edx = info;
            self.ecx = context;
            self.eflags &= !0x500;
            let _ = restorer;
        }
        #[cfg(target_arch = "riscv64")]
        {
            self.x[1] = restorer;
            self.x[10] = sig as u64;
            self.x[11] = info;
            self.x[12] = context;
        }
        #[cfg(target_arch = "aarch64")]
        {
            self.x[30] = restorer;
            self.x[0] = sig as u64;
            self.x[1] = info;
            self.x[2] = context;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn syscall_restart_and_child_keep_architectural_registers() {
        let mut frame = Frame::for_exec(0x1234, 0x5000, 0x9000);
        let args = [11, 22, 33, 44, 55, 66];
        frame.set_syscall_number(0x77);
        frame.set_syscall_args(args);
        assert_eq!(Frame::from_words(frame.words()).syscall_args(), args);
        let child = frame.child(0x6000, 0xa000);
        assert_eq!(child.return_value(), 0);
        assert_eq!(child.sp(), 0x6000);
        assert_eq!(child.pc(), 0x1234);
        frame.set_return_value((-4i64) as u64);
        frame.restart(0x77, args);
        assert_eq!(frame.syscall_number(), 0x77);
        assert_eq!(frame.syscall_args(), args);
        assert_eq!(
            frame.pc(),
            0x1234 - if cfg!(any(target_arch = "x86_64", target_arch = "x86")) { 2 } else { 4 }
        );
    }
}
