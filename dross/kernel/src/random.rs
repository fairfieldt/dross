//! Fail-closed CSPRNG. Test boots supply fresh host entropy; hardware may add its own (see `hardware`).
//!
//! The generator is ChaCha20 keyed from the boot seed, XORed with hardware entropy where there is some. After
//! every request it replaces its key with 32 bytes of its own output (fast key erasure), so the state the kernel
//! keeps can't reproduce anything it already returned. Where the CPU has an entropy instruction, the new key is
//! also XORed with fresh hardware bytes once `RESEED_BYTES` have been returned or `RESEED_NS` have passed since
//! the last time; without one, the generator runs on the boot seed alone.
use core::sync::atomic::{AtomicU8, Ordering};
use rand_chacha::ChaCha20Rng;
use rand_core::{RngCore, SeedableRng};
use spin::Mutex;

const RESEED_BYTES: u64 = 1 << 20;
const RESEED_NS: u64 = 60_000_000_000;

struct State {
    rng: ChaCha20Rng,
    /// Bytes returned and the time, at the last hardware reseed (or boot).
    since_bytes: u64,
    since_ns: u64,
}
static RNG: Mutex<Option<State>> = Mutex::new(None);
/// What a platform's clocks said at boot, for a machine with no entropy source whose stored seed may be the same
/// two boots running: hashed into a module's seed so that the two differ. It is not entropy and never counts as
/// any: without a seed the generator still refuses to start.
static SALT: Mutex<Option<[u8; 32]>> = Mutex::new(None);
pub fn salt(bytes: &[u8]) {
    use sha2::Digest;
    *SALT.lock() = Some(sha2::Sha256::digest(bytes).into());
}

pub fn initialize(seed: Option<crate::memory::Memory>) {
    let mut bytes = [0; 32];
    if let Some(seed) = seed {
        seed.read(0, &mut bytes).expect("entropy seed");
        // Nothing else reads the module; its bytes shouldn't outlive this.
        seed.erase_module();
    }
    // A fresh firmware seed takes precedence over an archived legacy module.
    let firmware = RNG.lock().is_some();
    let mut hardware = [0; 32];
    let present = hardware::fill(&mut hardware);
    let seeded = bytes.iter().any(|&b| b != 0);
    crate::println!(
        "random: {} seed, {}",
        if firmware { "firmware" } else if seeded { "module" } else { "no" },
        hardware::name()
    );
    if firmware {
        erase(&mut hardware);
        erase(&mut bytes);
        return;
    }
    assert!(present || seeded, "secure entropy seed unavailable");
    if let Some(mut salt) = SALT.lock().take().filter(|_| seeded) {
        use sha2::Digest;
        let mut hash = sha2::Sha256::new();
        hash.update(bytes);
        hash.update(salt);
        bytes = hash.finalize().into();
        erase(&mut salt);
    }
    if present {
        for (dst, src) in bytes.iter_mut().zip(hardware) {
            *dst ^= src;
        }
    }
    erase(&mut hardware);
    initialize_bytes(bytes).expect("secure entropy initialization");
    erase(&mut bytes);
}
/// Boot-only initialization from fresh trusted firmware entropy. This never
/// substitutes a clock/counter seed and never resets an already-running stream.
pub fn initialize_bytes(mut bytes: [u8; 32]) -> Result<(), dross_abi::Error> {
    let result = if !bytes.iter().any(|&b| b != 0) {
        Err(dross_abi::Error::ShouldWait)
    } else {
        let mut rng = RNG.lock();
        if rng.is_some() {
            Err(dross_abi::Error::Busy)
        } else {
            *rng = Some(State {
                rng: ChaCha20Rng::from_seed(bytes),
                since_bytes: 0,
                since_ns: 0,
            });
            Ok(())
        }
    };
    erase(&mut bytes);
    result
}
/// Zeroes `bytes` in a way the compiler keeps, for secrets about to be dropped.
pub fn erase(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: a live byte; volatile so the compiler keeps the store.
        unsafe { core::ptr::write_volatile(byte, 0) }
    }
}
/// Tells the generator whether every hart has the Zkr `seed` CSR, which only the device tree says.
#[cfg(target_arch = "riscv64")]
pub fn set_seed_csr(present: bool) {
    hardware::PRESENT.store(hardware::KNOWN | u8::from(present), Ordering::Relaxed);
}
/// ChaCha's block function takes 40 KiB of stack in a debug build, which a kernel stack with the system call path on it
/// can't spare (results/dross/rwfs2-20261104/debug-overflow), so it runs on this. The RNG's lock is held throughout, and
/// the kernel runs with interrupts off, so only one thread is ever on it.
#[repr(align(16))]
struct Stack(core::cell::UnsafeCell<[u8; 64 << 10]>);
// SAFETY: only used with RNG locked.
unsafe impl Sync for Stack {}
static STACK: Stack = Stack(core::cell::UnsafeCell::new([0; 64 << 10]));

struct Fill<'a> {
    rng: &'a mut ChaCha20Rng,
    bytes: &'a mut [u8],
    /// XORed into the next key: hardware entropy, or zeros.
    mix: [u8; 32],
}
extern "C" fn fill_on_stack(request: u64) {
    // SAFETY: `fill` passes a live request and waits for this to return.
    let request = unsafe { &mut *(request as *mut Fill) };
    request.rng.fill_bytes(request.bytes);
    let mut key = [0; 32];
    request.rng.fill_bytes(&mut key);
    for (k, m) in key.iter_mut().zip(request.mix) {
        *k ^= m;
    }
    *request.rng = ChaCha20Rng::from_seed(key);
    erase(&mut key);
}
pub fn fill(bytes: &mut [u8]) -> Result<(), dross_abi::Error> {
    match RNG.lock().as_mut() {
        Some(state) => {
            state.since_bytes = state.since_bytes.saturating_add(bytes.len() as u64);
            let now = crate::time::now_ns();
            let mut mix = [0; 32];
            if (state.since_bytes >= RESEED_BYTES || now.saturating_sub(state.since_ns) >= RESEED_NS)
                && hardware::fill(&mut mix)
            {
                state.since_bytes = 0;
                state.since_ns = now;
            }
            let mut request = Fill { rng: &mut state.rng, bytes, mix };
            let base = STACK.0.get() as u64;
            // The CPU's recorded stack follows: a fault here is then reported against this stack.
            let (slot, stack) = crate::cpu::this().next_stack(crate::arch::StackBounds { limit: base, top: base + (64 << 10) });
            // SAFETY: a stack of its own, aligned, used only with RNG locked and interrupts off.
            unsafe { crate::arch::call_on_stack(slot, stack, fill_on_stack, &mut request as *mut Fill as u64) };
            erase(&mut request.mix);
            Ok(())
        }
        None => Err(dross_abi::Error::ShouldWait),
    }
}

/// The CPU's entropy instruction, where it has one: RDSEED, else RDRAND, on x86; RNDR (FEAT_RNG) on AArch64; the
/// Zkr `seed` CSR on RISC-V. Each retries a bounded number of times and never substitutes anything else.
mod hardware {
    use super::*;
    /// `KNOWN` once detected, with the architecture's source in the low bits (0: none).
    pub(super) static PRESENT: AtomicU8 = AtomicU8::new(0);
    pub(super) const KNOWN: u8 = 0x80;

    /// Fills `out` and returns true, or returns false (leaving `out` unspecified) without a source or if it fails.
    pub(super) fn fill(out: &mut [u8; 32]) -> bool {
        let mut present = PRESENT.load(Ordering::Relaxed);
        if present & KNOWN == 0 {
            present = KNOWN | detect();
            PRESENT.store(present, Ordering::Relaxed);
        }
        let source = present & !KNOWN;
        source != 0 && out.chunks_mut(8).all(|chunk| {
            word(source).map(|value| chunk.copy_from_slice(&value.to_le_bytes())).is_some()
        })
    }

    /// What `fill` draws on, for the boot log.
    pub(super) fn name() -> &'static str {
        match PRESENT.load(Ordering::Relaxed) & !KNOWN {
            0 => "no hardware entropy",
            #[cfg(target_arch = "x86_64")]
            RDRAND => "RDRAND",
            #[cfg(target_arch = "x86_64")]
            RDSEED => "RDSEED",
            #[cfg(target_arch = "x86_64")]
            _ => "RDSEED and RDRAND",
            #[cfg(target_arch = "aarch64")]
            _ => "RNDR",
            #[cfg(target_arch = "riscv64")]
            _ => "Zkr seed",
            #[cfg(target_arch = "x86")]
            _ => "RDRAND",
            #[cfg(target_arch = "m68k")]
            _ => "no hardware entropy",
        }
    }

    #[cfg(target_arch = "m68k")]
    fn detect() -> u8 { 0 }
    #[cfg(target_arch = "m68k")]
    fn word(_: u8) -> Option<u64> { None }

    /// The CPUs a 32-bit kernel is for (Pentium to Crusoe) have no entropy instruction; a newer one's RDRAND is
    /// used where a virtual machine shows it.
    #[cfg(target_arch = "x86")]
    fn detect() -> u8 {
        u8::from(crate::cpu::cpuid(0, 0).0 >= 1 && crate::cpu::cpuid(1, 0).2 & (1 << 30) != 0)
    }
    #[cfg(target_arch = "x86")]
    fn word(_: u8) -> Option<u64> {
        let mut value = 0u64;
        for _half in 0..2 {
            let mut half = None;
            for _ in 0..1024 {
                let (bits, success): (u32, u8);
                // SAFETY: CPUID reported the instruction. A failure (CF clear) is retried.
                unsafe { core::arch::asm!("rdrand {}", "setc {}", out(reg) bits, out(reg_byte) success, options(nomem, nostack)) };
                if success != 0 {
                    half = Some(bits);
                    break;
                }
                core::hint::spin_loop();
            }
            value = value << 32 | half? as u64;
        }
        Some(value)
    }

    #[cfg(target_arch = "x86_64")]
    const RDRAND: u8 = 1;
    #[cfg(target_arch = "x86_64")]
    const RDSEED: u8 = 2;
    #[cfg(target_arch = "x86_64")]
    fn detect() -> u8 {
        (if crate::cpu::cpuid(1, 0).2 & (1 << 30) != 0 { RDRAND } else { 0 })
            | if crate::cpu::cpuid(7, 0).1 & (1 << 18) != 0 { RDSEED } else { 0 }
    }
    #[cfg(target_arch = "x86_64")]
    fn word(source: u8) -> Option<u64> {
        for _ in 0..1024 {
            let (value, success): (u64, u8);
            // SAFETY: CPUID reported the instruction. A failure (CF clear) is retried.
            unsafe {
                if source & RDSEED != 0 {
                    core::arch::asm!("rdseed {}", "setc {}", out(reg) value, out(reg_byte) success, options(nomem, nostack));
                } else {
                    core::arch::asm!("rdrand {}", "setc {}", out(reg) value, out(reg_byte) success, options(nomem, nostack));
                }
            }
            if success != 0 {
                return Some(value);
            }
            if source == RDSEED | RDRAND {
                // RDSEED runs dry under load; RDRAND is reseeded from the same source.
                let (value, success): (u64, u8);
                // SAFETY: as above.
                unsafe { core::arch::asm!("rdrand {}", "setc {}", out(reg) value, out(reg_byte) success, options(nomem, nostack)) };
                if success != 0 {
                    return Some(value);
                }
            }
            core::hint::spin_loop();
        }
        None
    }

    #[cfg(target_arch = "aarch64")]
    fn detect() -> u8 {
        let isar0: u64;
        // SAFETY: an ID register, readable at EL1.
        unsafe { core::arch::asm!("mrs {}, id_aa64isar0_el1", out(reg) isar0, options(nomem, nostack)) };
        u8::from((isar0 >> 60) & 0xf != 0)
    }
    #[cfg(target_arch = "aarch64")]
    fn word(_: u8) -> Option<u64> {
        for _ in 0..1024 {
            let (value, ok): (u64, u64);
            // SAFETY: FEAT_RNG (ID_AA64ISAR0_EL1.RNDR) was reported. RNDR sets Z and returns 0 on failure.
            unsafe { core::arch::asm!("mrs {}, s3_3_c2_c4_0", "cset {}, ne", out(reg) value, out(reg) ok, options(nomem, nostack)) };
            if ok != 0 {
                return Some(value);
            }
            core::hint::spin_loop();
        }
        None
    }

    /// Only the device tree knows (`set_seed_csr`); until it is read, assume none.
    #[cfg(target_arch = "riscv64")]
    fn detect() -> u8 {
        0
    }
    /// Four 16-bit samples from `seed`, which is read with a write (CSRRW with x0) as Zkr requires.
    #[cfg(target_arch = "riscv64")]
    fn word(_: u8) -> Option<u64> {
        let mut value = 0u64;
        let mut have = 0;
        for _ in 0..4096 {
            let sample: u64;
            // SAFETY: every hart reported Zkr; firmware grants S-mode access with mseccfg.SSEED.
            unsafe { core::arch::asm!("csrrw {}, 0x015, x0", out(reg) sample, options(nomem, nostack)) };
            match sample >> 30 & 3 {
                // ES16: 16 bits of entropy source output.
                0b10 => {
                    value = value << 16 | (sample & 0xffff);
                    have += 1;
                    if have == 4 {
                        return Some(value);
                    }
                }
                // DEAD: unrecoverable.
                0b11 => return None,
                // BIST or WAIT: try again.
                _ => core::hint::spin_loop(),
            }
        }
        None
    }
}
