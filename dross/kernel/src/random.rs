//! Fail-closed CSPRNG. Test boots supply fresh host entropy; hardware may use RDRAND.
use rand_chacha::ChaCha20Rng;
use rand_core::{RngCore, SeedableRng};
use spin::Mutex;
static RNG: Mutex<Option<ChaCha20Rng>> = Mutex::new(None);
pub fn initialize(seed: Option<crate::memory::Memory>) {
    // A fresh firmware seed takes precedence over an archived legacy module.
    if RNG.lock().is_some() {
        return;
    }
    let mut bytes = [0; 32];
    if let Some(seed) = seed {
        seed.read(0, &mut bytes).expect("entropy seed");
    }
    #[cfg(target_arch = "x86_64")]
    let hardware = crate::cpu::cpuid(1, 0).2 & (1 << 30) != 0;
    #[cfg(not(target_arch = "x86_64"))]
    let hardware = false;
    assert!(
        hardware || bytes.iter().any(|&b| b != 0),
        "secure entropy seed unavailable"
    );
    #[cfg(target_arch = "x86_64")]
    if hardware {
        for chunk in bytes.chunks_mut(8) {
            let mut value = 0u64;
            let mut success = 0u8;
            for _ in 0..1024 {
                // SAFETY: CPUID above confirmed RDRAND. Failure is retried, never replaced by time.
                unsafe {
                    core::arch::asm!("rdrand {}","setc {}",out(reg)value,out(reg_byte)success);
                }
                if success != 0 {
                    break;
                }
            }
            assert!(success != 0, "hardware entropy unavailable");
            for (dst, src) in chunk.iter_mut().zip(value.to_le_bytes()) {
                *dst ^= src;
            }
        }
    }
    initialize_bytes(bytes).expect("secure entropy initialization");
    bytes.fill(0);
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
            *rng = Some(ChaCha20Rng::from_seed(bytes));
            Ok(())
        }
    };
    for byte in &mut bytes {
        unsafe { core::ptr::write_volatile(byte, 0) }
    }
    result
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
}
extern "C" fn fill_on_stack(request: *mut Fill) {
    // SAFETY: `fill` passes a live request and waits for this to return.
    let request = unsafe { &mut *request };
    request.rng.fill_bytes(request.bytes);
}
pub fn fill(bytes: &mut [u8]) -> Result<(), dross_abi::Error> {
    match RNG.lock().as_mut() {
        Some(rng) => {
            let mut request = Fill { rng, bytes };
            let top = STACK.0.get() as u64 + (64 << 10);
            // SAFETY: a stack of its own, aligned, and left as it was found. r12 survives the C call and holds the old one.
            #[cfg(target_arch = "x86_64")]
            unsafe {
                core::arch::asm!(
                    "mov r12, rsp",
                    "mov rsp, {top}",
                    "call {function}",
                    "mov rsp, r12",
                    top = in(reg) top,
                    function = in(reg) fill_on_stack as extern "C" fn(*mut Fill) as u64,
                    in("rdi") &mut request as *mut Fill,
                    out("r12") _,
                    clobber_abi("C"),
                );
            }
            #[cfg(target_arch = "aarch64")]
            unsafe {
                core::arch::asm!(
                    "mov x20, sp", "mov sp, {top}", "blr {function}", "mov sp, x20",
                    top = in(reg) top,
                    function = in(reg) fill_on_stack as extern "C" fn(*mut Fill) as u64,
                    in("x0") &mut request as *mut Fill,
                    out("x20") _, clobber_abi("C"),
                );
            }
            #[cfg(target_arch = "riscv64")]
            unsafe {
                core::arch::asm!(
                    "mv s2, sp", "mv sp, {top}", "jalr {function}", "mv sp, s2",
                    top = in(reg) top,
                    function = in(reg) fill_on_stack as extern "C" fn(*mut Fill) as u64,
                    in("a0") &mut request as *mut Fill,
                    out("s2") _, clobber_abi("C"),
                );
            }
            Ok(())
        }
        None => Err(dross_abi::Error::ShouldWait),
    }
}
