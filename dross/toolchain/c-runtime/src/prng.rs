//! C rand/srand with Zig 0.14.1 musl's sequence, serialized across native threads.
//! Cryptographic consumers use the separate native kernel CSPRNG API.
use core::sync::atomic::{AtomicU64, Ordering};

static SEED: AtomicU64 = AtomicU64::new(0);

#[unsafe(no_mangle)]
pub extern "C" fn srand(seed: u32) {
    SEED.store(u64::from(seed.wrapping_sub(1)), Ordering::Relaxed);
}

#[unsafe(no_mangle)]
pub extern "C" fn rand() -> i32 {
    let mut previous = SEED.load(Ordering::Relaxed);
    loop {
        let next = previous
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        match SEED.compare_exchange_weak(previous, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return (next >> 33) as i32,
            Err(actual) => previous = actual,
        }
    }
}
