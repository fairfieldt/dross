//! The frames a 32-bit program's signal handlers run on, laid out as Linux lays them out (`rt_sigframe` and
//! `sigframe` in arch/x86/kernel/signal_32.c, and the uapi sigcontext and ucontext), so that a handler finds its
//! arguments, the interrupted registers and the x87 state where it looks. What a handler changes in them isn't
//! resumed: sigreturn and rt_sigreturn resume what the supervisor kept (`unix::signals`).
use alloc::vec::Vec;

/// An FNSAVE image: the x87 state as the kernel keeps it, a Crusoe having no FXSAVE.
pub const FNSAVE_BYTES: usize = 108;
/// The x87 state in a frame: the FNSAVE image, its status word again, and a marker (0xffff) saying no FXSAVE state
/// follows. It starts on a 64-byte boundary.
const FPSTATE: u64 = 112;
/// `rt_sigframe`: the return address, the handler's three arguments, the siginfo, the ucontext and a return code.
const RT_FRAME: u64 = 268;
/// `sigframe`: the return address, the signal, the sigcontext, room for an FXSAVE-format state, the second word of
/// the mask and a return code.
const FRAME: u64 = 732;
/// Where an `rt_sigframe` holds the siginfo and the ucontext.
pub const RT_INFO: u64 = 16;
const RT_CONTEXT: usize = 144;
/// Where the sigcontext is: in the ucontext of an `rt_sigframe`, or straight after a `sigframe`'s signal.
const RT_SIGCONTEXT: usize = RT_CONTEXT + 20;
const SIGCONTEXT: usize = 8;
/// The return codes, which nothing runs, as Linux leaves them for debuggers: rt_sigreturn, and pop the signal then
/// sigreturn.
const RT_RETURN: [u8; 8] = [0xb8, 173, 0, 0, 0, 0xcd, 0x80, 0];
const RETURN: [u8; 8] = [0x58, 0xb8, 119, 0, 0, 0, 0xcd, 0x80];

/// The registers of a 32-bit frame (`interrupts::Frame`), by word.
const GS: usize = 0;
const FS: usize = 1;
const ES: usize = 2;
const DS: usize = 3;
const EDI: usize = 4;
const ESI: usize = 5;
const EBP: usize = 6;
const EBX: usize = 7;
const EDX: usize = 8;
const ECX: usize = 9;
const EAX: usize = 10;
const VECTOR: usize = 11;
const ERROR: usize = 12;
const EIP: usize = 13;
const CS: usize = 14;
const EFLAGS: usize = 15;
const ESP: usize = 16;
const SS: usize = 17;

/// Where a handler's frame goes below `top`, and its x87 state above that; `None` if they don't fit above the first
/// page. The stack pointer is 4 bytes short of a 16-byte boundary, as a function called with an aligned stack finds
/// it.
pub fn place(top: u64, rt: bool) -> Option<(u64, u64)> {
    let fpstate = top.checked_sub(FPSTATE)? & !63;
    let start = fpstate.checked_sub(if rt { RT_FRAME } else { FRAME })?;
    let sp = ((start + 4) & !15).checked_sub(4)?;
    (sp >= 4096).then_some((sp, fpstate))
}

/// What was interrupted: the registers it resumes with, its mask, its alternate stack (base, flags, size), and its
/// FNSAVE image.
pub struct Interrupted<'a> {
    pub registers: &'a [u64],
    pub mask: u64,
    pub stack: (u64, u32, u64),
    pub fpu: &'a [u8; FNSAVE_BYTES],
}

/// The frame of a handler of `sig` that returns to `restorer`, at `place`: its bytes, from the stack pointer to the
/// end of the x87 state.
pub fn frame(place: (u64, u64), rt: bool, sig: u32, code: i32, restorer: u64, interrupted: &Interrupted) -> Vec<u8> {
    let (sp, fpstate) = place;
    let mut bytes = alloc::vec![0; (fpstate + FPSTATE - sp) as usize];
    put(&mut bytes, 0, restorer);
    put(&mut bytes, 4, sig.into());
    let context = if rt {
        put(&mut bytes, 8, sp + RT_INFO);
        put(&mut bytes, 12, sp + RT_CONTEXT as u64);
        put(&mut bytes, RT_INFO as usize, sig.into());
        put(&mut bytes, RT_INFO as usize + 8, code as u32 as u64);
        let (base, flags, size) = interrupted.stack;
        for (index, value) in [base, flags.into(), size].into_iter().enumerate() {
            put(&mut bytes, RT_CONTEXT + 8 + index * 4, value);
        }
        bytes[RT_CONTEXT + 108..RT_CONTEXT + 116].copy_from_slice(&interrupted.mask.to_le_bytes());
        bytes[260..268].copy_from_slice(&RT_RETURN);
        RT_SIGCONTEXT
    } else {
        put(&mut bytes, 720, interrupted.mask >> 32);
        bytes[724..732].copy_from_slice(&RETURN);
        SIGCONTEXT
    };
    sigcontext(&mut bytes[context..context + 88], interrupted, fpstate);
    let at = (fpstate - sp) as usize;
    bytes[at..at + FNSAVE_BYTES].copy_from_slice(interrupted.fpu);
    bytes.copy_within(at + 4..at + 6, at + FNSAVE_BYTES);
    bytes[at + FNSAVE_BYTES + 2..at + FNSAVE_BYTES + 4].copy_from_slice(&[0xff; 2]);
    bytes
}

/// A 32-bit word.
fn put(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 4].copy_from_slice(&(value as u32).to_le_bytes());
}

/// `sigcontext`: the segment and general registers, then the trap and its error code for a fault, the instruction
/// pointer, CS, the flags, the stack pointer again, SS, the x87 state's address, the first word of the mask, and CR2,
/// which no fault here reports. A frame is a fault's if its vector is an exception's, below 32.
fn sigcontext(bytes: &mut [u8], interrupted: &Interrupted, fpstate: u64) {
    let r = interrupted.registers;
    let (trap, error) = if r[VECTOR] < 32 { (r[VECTOR], r[ERROR]) } else { (0, 0) };
    let words = [
        r[GS], r[FS], r[ES], r[DS], r[EDI], r[ESI], r[EBP], r[ESP], r[EBX], r[EDX], r[ECX], r[EAX], trap, error,
        r[EIP], r[CS], r[EFLAGS], r[ESP], r[SS], fpstate, interrupted.mask, 0,
    ];
    for (index, value) in words.into_iter().enumerate() {
        put(bytes, index * 4, value);
    }
}

#[cfg(test)]
mod tests {
    use super::super::layout::tests::Header;
    use super::*;

    #[test]
    fn frames_sit_below_the_x87_state_as_linux_places_them() {
        // From a stack pointer of 0xbfff_f00c: the x87 state at 0xbfff_ef80, then each frame 4 short of a boundary.
        assert_eq!(place(0xbfff_f00c, true), Some((0xbfff_ee6c, 0xbfff_ef80)));
        assert_eq!(place(0xbfff_f00c, false), Some((0xbfff_ec9c, 0xbfff_ef80)));
        assert_eq!(place(4096 + 700, false), None);
        assert_eq!(place(100, true), None);
    }

    fn interrupted<'a>(registers: &'a [u64], fpu: &'a [u8; FNSAVE_BYTES]) -> Interrupted<'a> {
        Interrupted { registers, mask: 0x8000_0001_0000_4002, stack: (0x7000, 2, 0x2000), fpu }
    }
    fn word(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn rt_frames_hold_arguments_siginfo_ucontext_and_x87_state() {
        let header = Header::read();
        let field = |name: &str, field: &str| header.guest.offset(name, field);
        // GS, FS, ES, DS, EDI, ESI, EBP, EBX, EDX, ECX, EAX, the vector, the error code, EIP, CS, EFLAGS, ESP, SS.
        let registers: Vec<u64> = (0..18).map(|index| 0x100 + index).collect();
        let mut fpu = [0u8; FNSAVE_BYTES];
        fpu.iter_mut().enumerate().for_each(|(index, byte)| *byte = index as u8);
        let place = place(0xbfff_f00c, true).unwrap();
        let bytes = frame(place, true, 10, -6, 0x0804_9000, &interrupted(&registers, &fpu));
        let (sp, fpstate) = place;
        assert_eq!(bytes.len() as u64, fpstate + FPSTATE - sp);
        assert_eq!([0, 4, 8, 12].map(|at| word(&bytes, at)), [0x0804_9000, 10, (sp + 16) as u32, (sp + 144) as u32]);
        assert_eq!((word(&bytes, 16), word(&bytes, 16 + 8)), (10, -6i32 as u32));
        let uc = RT_CONTEXT;
        assert_eq!(field("struct ucontext", "uc_mcontext"), RT_SIGCONTEXT - uc);
        assert_eq!(field("struct ucontext", "uc_sigmask"), 108);
        assert_eq!([8, 12, 16].map(|at| word(&bytes, uc + at)), [0x7000, 2, 0x2000]);
        assert_eq!(&bytes[uc + 108..uc + 116], 0x8000_0001_0000_4002u64.to_le_bytes());
        let context = &bytes[RT_SIGCONTEXT..RT_SIGCONTEXT + 88];
        let at = |name: &str| field("struct sigcontext", name);
        for (name, register) in [
            ("gs", 0),
            ("fs", 1),
            ("es", 2),
            ("ds", 3),
            ("edi", 4),
            ("esi", 5),
            ("ebp", 6),
            ("ebx", 7),
            ("edx", 8),
            ("ecx", 9),
            ("eax", 10),
            ("eip", 13),
            ("cs", 14),
            ("eflags", 15),
            ("esp", 16),
            ("esp_at_signal", 16),
            ("ss", 17),
        ] {
            assert_eq!(word(context, at(name)), 0x100 + register, "{name}");
        }
        // A vector of 0x10b isn't a fault's.
        assert_eq!((word(context, at("trapno")), word(context, at("err"))), (0, 0));
        assert_eq!(word(context, at("fpstate")), fpstate as u32);
        assert_eq!((word(context, at("oldmask")), word(context, at("cr2"))), (0x4002, 0));
        let state = &bytes[(fpstate - sp) as usize..];
        assert_eq!(&state[..FNSAVE_BYTES], &fpu);
        let x87 = |name: &str| header.guest.offset("struct _fpstate", name);
        assert_eq!(&state[x87("status")..x87("status") + 2], &fpu[x87("sw")..x87("sw") + 2]);
        assert_eq!(&state[x87("magic")..x87("magic") + 2], [0xff, 0xff]);
        assert_eq!(&bytes[260..268], RT_RETURN);
    }

    #[test]
    fn old_frames_hold_the_signal_sigcontext_and_rest_of_the_mask() {
        let mut registers = [0u64; 18];
        registers[VECTOR] = 14;
        registers[ERROR] = 6;
        let fpu = [0x5a; FNSAVE_BYTES];
        let place = place(0x9000_0000, false).unwrap();
        let bytes = frame(place, false, 11, 0, 0x5000, &interrupted(&registers, &fpu));
        assert_eq!((word(&bytes, 0), word(&bytes, 4)), (0x5000, 11));
        let context = &bytes[SIGCONTEXT..SIGCONTEXT + 88];
        assert_eq!((word(context, 48), word(context, 52), word(context, 76)), (14, 6, place.1 as u32));
        assert_eq!((word(context, 80), word(&bytes, 720)), (0x4002, 0x8000_0001));
        assert_eq!(&bytes[724..732], RETURN);
    }
}
