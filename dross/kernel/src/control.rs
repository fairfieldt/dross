//! Generic saved user execution. FPU images never become writable user memory.
use crate::{arch, interrupts::Frame};
use alloc::boxed::Box;
use dross_abi::{
    Error,
    task::{CONTEXT_BYTES, CONTEXT_WORDS, Context, REGISTER_WORDS},
};
#[repr(align(64))]
struct Fpu([u8; 4096]);
pub struct Execution {
    pub affinity: u64,
    fpu: Box<Fpu>,
    _charge: crate::account::Charge,
}
impl Execution {
    pub fn capture_in(account: alloc::sync::Arc<crate::account::Account>) -> Result<Self, Error> {
        let charge = account.reserve(8192)?;
        let mut fpu = Box::new(Fpu([0; 4096]));
        // SAFETY: the immutable snapshot buffer is aligned and large enough for native extended state.
        unsafe {
            arch::capture_extended(fpu.0.as_mut_ptr() as u64);
        }
        Ok(Self {
            affinity: crate::sched::thread_affinity(&crate::sched::current()),
            fpu,
            _charge: charge,
        })
    }
    pub fn restore(&self) {
        unsafe {
            arch::restore_extended(self.fpu.0.as_ptr() as u64);
        }
    }
    pub fn capture_frame_in(
        account: alloc::sync::Arc<crate::account::Account>,
        frame: &Frame,
    ) -> Result<Self, Error> {
        // Where the kernel keeps off the FP registers, they still hold the stopped thread's state.
        #[cfg(not(target_arch = "riscv64"))]
        {
            let _ = frame;
            Self::capture_in(account)
        }
        #[cfg(target_arch = "riscv64")]
        {
            let charge = account.reserve(8192)?;
            let mut fpu = Box::new(Fpu([0; 4096]));
            // The RV trap entry stores native FP/FCSR in the explicit private frame image.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    frame.fp.as_ptr() as *const u8,
                    fpu.0.as_mut_ptr(),
                    264,
                );
            }
            Ok(Self {
            affinity: crate::sched::thread_affinity(&crate::sched::current()),
                fpu,
                _charge: charge,
            })
        }
    }
    pub fn restore_frame(&self, frame: &mut Frame) {
        #[cfg(not(target_arch = "riscv64"))]
        {
            let _ = frame;
            self.restore();
        }
        #[cfg(target_arch = "riscv64")]
        unsafe {
            core::ptr::copy_nonoverlapping(
                self.fpu.0.as_ptr(),
                frame.fp.as_mut_ptr() as *mut u8,
                264,
            );
        }
    }
    pub fn bytes(&self) -> &[u8; 4096] {
        &self.fpu.0
    }
}
pub fn decode(bytes: &[u8]) -> Result<Context, Error> {
    if bytes.len() != CONTEXT_BYTES {
        return Err(Error::InvalidArgs);
    }
    let mut words = [0; CONTEXT_WORDS];
    for (word, raw) in words.iter_mut().zip(bytes.chunks_exact(8)) {
        *word = u64::from_le_bytes(raw.try_into().unwrap());
    }
    let context = Context {
        registers: words[..REGISTER_WORDS].try_into().unwrap(),
        tls: words[REGISTER_WORDS],
    };
    validate(&context)?;
    Ok(context)
}
pub fn validate(context: &Context) -> Result<(), Error> {
    arch::validate_registers(&context.registers, context.tls)
}
pub fn encode(frame: &Frame, bytes: &mut alloc::vec::Vec<u8>) {
    // 32-bit x86 keeps 32-bit registers in its frame: it widens them itself.
    #[cfg(target_arch = "x86")]
    let registers = frame.registers();
    #[cfg(target_arch = "x86")]
    let words = &registers[..];
    // SAFETY: the native frame begins with REGISTER_WORDS initialized integer words.
    // Private trap fields and FP state follow that prefix and are never serialized.
    #[cfg(not(target_arch = "x86"))]
    let words = unsafe {
        core::slice::from_raw_parts(frame as *const Frame as *const u64, REGISTER_WORDS)
    };
    for word in words {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    bytes.extend_from_slice(&crate::trap::UserFrame::user_tls(frame).to_le_bytes());
}
pub fn apply(frame: &mut Frame, context: &Context) {
    let mut registers = context.registers;
    arch::sanitize_registers(&mut registers, context.tls);
    #[cfg(target_arch = "x86")]
    frame.set_registers(&registers);
    #[cfg(not(target_arch = "x86"))]
    unsafe {
        core::ptr::copy_nonoverlapping(
            registers.as_ptr(),
            frame as *mut Frame as *mut u64,
            REGISTER_WORDS,
        );
    }
    crate::sched::set_tls(context.tls);
}
