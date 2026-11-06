//! Generic saved user execution. FPU images never become writable user memory.
use crate::{cpu, interrupts::Frame, sched};
use alloc::boxed::Box;
use dross_abi::{Error, USER_TOP, task::Context};
#[repr(align(64))]
struct Fpu([u8; 4096]);
pub struct Execution {
    fpu: Box<Fpu>,
    _charge: crate::account::Charge,
}
impl Execution {
    pub fn capture_in(account: alloc::sync::Arc<crate::account::Account>) -> Result<Self, Error> {
        let charge = account.reserve(8192)?;
        let mut fpu = Box::new(Fpu([0; 4096]));
        let mask = cpu::xsave_mask();
        // SAFETY: enabled components fit the kernel's normal XSAVE page. This
        // image stays private to the kernel and was produced by this CPU.
        unsafe {
            core::arch::asm!("xsave64 [{}]", in(reg) fpu.0.as_mut_ptr(), in("eax") mask as u32, in("edx") (mask >> 32) as u32);
        }
        Ok(Self {
            fpu,
            _charge: charge,
        })
    }
    pub fn restore(&self) {
        let mask = cpu::xsave_mask();
        // SAFETY: only kernel-captured, immutable snapshots reach this path.
        unsafe {
            core::arch::asm!("xrstor64 [{}]", in(reg) self.fpu.0.as_ptr(), in("eax") mask as u32, in("edx") (mask >> 32) as u32);
        }
    }
    pub fn bytes(&self) -> &[u8; 4096] {
        &self.fpu.0
    }
}
pub fn decode(bytes: &[u8]) -> Result<Context, Error> {
    if bytes.len() != 23 * 8 {
        return Err(Error::InvalidArgs);
    }
    let mut words = [0; 23];
    for (word, raw) in words.iter_mut().zip(bytes.chunks_exact(8)) {
        *word = u64::from_le_bytes(raw.try_into().unwrap());
    }
    let context = Context {
        registers: words[..22].try_into().unwrap(),
        tls: words[22],
    };
    validate(&context)?;
    Ok(context)
}
pub fn validate(context: &Context) -> Result<(), Error> {
    if context.registers[17] < 4096
        || context.registers[17] >= USER_TOP
        || context.registers[20] >= USER_TOP
        || context.tls >= USER_TOP
    {
        return Err(Error::InvalidArgs);
    }
    Ok(())
}
pub fn encode(frame: &Frame) -> alloc::vec::Vec<u8> {
    // SAFETY: Frame is repr(C) and consists of exactly 22 initialized u64s.
    let words = unsafe { core::slice::from_raw_parts(frame as *const Frame as *const u64, 22) };
    let mut bytes = words
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect::<alloc::vec::Vec<_>>();
    bytes.extend_from_slice(
        &sched::current()
            .fs_base
            .load(core::sync::atomic::Ordering::Relaxed)
            .to_le_bytes(),
    );
    bytes
}
pub fn apply(frame: &mut Frame, context: &Context) {
    // SAFETY: the caller validated addresses, and selectors/privileged flags
    // are overwritten below before any user execution can resume.
    unsafe {
        core::ptr::copy_nonoverlapping(
            context.registers.as_ptr(),
            frame as *mut Frame as *mut u64,
            22,
        );
    }
    frame.cs = cpu::USER_CODE as u64;
    frame.ss = cpu::USER_DATA as u64;
    frame.rflags = (frame.rflags & 0xcd5) | 0x202;
    sched::set_fs_base(context.tls);
}
