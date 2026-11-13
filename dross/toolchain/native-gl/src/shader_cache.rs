//! Compiled shaders and pipelines kept in a directory, so a later process skips
//! the driver's compile. Mesa calls `put` and `get` (possibly from its own
//! threads) with a 20-byte key; each entry is one file named after the key,
//! holding the value's length, the value and a checksum. A missing, short or
//! damaged file is a miss, so an interrupted write costs only a recompile.
use std::ffi::{c_long, c_void};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// Mesa reads at most this much per entry (Android's EGL blob cache limit).
const MAX_VALUE: usize = 64 * 1024;

static DIRECTORY: OnceLock<PathBuf> = OnceLock::new();
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);
static STORES: AtomicU64 = AtomicU64::new(0);
static TOO_LARGE: AtomicU64 = AtomicU64::new(0);
static FAILURES: AtomicU64 = AtomicU64::new(0);

/// Counts since the cache was enabled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub hits: u64,
    pub misses: u64,
    pub stores: u64,
    pub too_large: u64,
    pub failures: u64,
}

pub fn stats() -> Stats {
    Stats {
        hits: HITS.load(Ordering::Relaxed),
        misses: MISSES.load(Ordering::Relaxed),
        stores: STORES.load(Ordering::Relaxed),
        too_large: TOO_LARGE.load(Ordering::Relaxed),
        failures: FAILURES.load(Ordering::Relaxed),
    }
}

/// Keep the cache in `directory` (created if needed). Call before the first
/// hardware context; the first successful call wins.
pub fn enable(directory: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(directory)?;
    if DIRECTORY.set(directory.to_owned()).is_ok() {
        #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
        // SAFETY: both callbacks match dross_gl.h's types and stay valid for the process.
        unsafe {
            crate::dross_gl_set_blob_cache(put, get)
        };
    }
    Ok(())
}

fn checksum(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn encode(value: &[u8]) -> Vec<u8> {
    let mut file = Vec::with_capacity(value.len() + 12);
    file.extend_from_slice(&(value.len() as u32).to_le_bytes());
    file.extend_from_slice(value);
    file.extend_from_slice(&checksum(value).to_le_bytes());
    file
}

fn decode(file: &[u8]) -> Option<&[u8]> {
    let length = u32::from_le_bytes(file.get(..4)?.try_into().ok()?) as usize;
    let value = file.get(4..4 + length)?;
    let stored = u64::from_le_bytes(file.get(4 + length..)?.try_into().ok()?);
    (stored == checksum(value)).then_some(value)
}

fn path(directory: &Path, key: &[u8]) -> PathBuf {
    let name: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
    directory.join(name)
}

/// # Safety
/// `key` and `value` point to `key_size` and `value_size` readable bytes.
unsafe extern "C" fn put(key: *const c_void, key_size: c_long, value: *const c_void, value_size: c_long) {
    let (Some(directory), Ok(key_size), Ok(value_size)) =
        (DIRECTORY.get(), usize::try_from(key_size), usize::try_from(value_size))
    else {
        return;
    };
    if key.is_null() || value.is_null() || key_size == 0 {
        return;
    }
    if value_size > MAX_VALUE {
        TOO_LARGE.fetch_add(1, Ordering::Relaxed);
        return;
    }
    // SAFETY: the caller supplies live buffers of the given sizes.
    let (key, value) = unsafe {
        (std::slice::from_raw_parts(key.cast::<u8>(), key_size),
         std::slice::from_raw_parts(value.cast::<u8>(), value_size))
    };
    match std::fs::write(path(directory, key), encode(value)) {
        Ok(()) => STORES.fetch_add(1, Ordering::Relaxed),
        Err(_) => FAILURES.fetch_add(1, Ordering::Relaxed),
    };
}

/// Returns the value's size after copying it into `value`, or 0 when there is
/// no usable entry or it does not fit.
///
/// # Safety
/// `key` points to `key_size` readable bytes and `value` to `value_size` writable bytes.
unsafe extern "C" fn get(key: *const c_void, key_size: c_long, value: *mut c_void, value_size: c_long) -> c_long {
    let (Some(directory), Ok(key_size), Ok(capacity)) =
        (DIRECTORY.get(), usize::try_from(key_size), usize::try_from(value_size))
    else {
        return 0;
    };
    if key.is_null() || value.is_null() || key_size == 0 {
        return 0;
    }
    // SAFETY: the caller supplies a live key buffer of key_size bytes.
    let key = unsafe { std::slice::from_raw_parts(key.cast::<u8>(), key_size) };
    let file = match std::fs::read(path(directory, key)) {
        Ok(file) => file,
        Err(_) => {
            MISSES.fetch_add(1, Ordering::Relaxed);
            return 0;
        }
    };
    match decode(&file) {
        Some(stored) if stored.len() <= capacity => {
            // SAFETY: value has capacity writable bytes and stored fits.
            unsafe { std::ptr::copy_nonoverlapping(stored.as_ptr(), value.cast::<u8>(), stored.len()) };
            HITS.fetch_add(1, Ordering::Relaxed);
            stored.len() as c_long
        }
        _ => {
            MISSES.fetch_add(1, Ordering::Relaxed);
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_round_trip_and_damage_is_a_miss() {
        let value = b"compiled shader".to_vec();
        let file = encode(&value);
        assert_eq!(decode(&file), Some(&value[..]));
        assert_eq!(decode(&file[..file.len() - 1]), None);
        let mut damaged = file.clone();
        damaged[5] ^= 1;
        assert_eq!(decode(&damaged), None);
        assert_eq!(decode(&[]), None);
    }

    #[test]
    fn put_then_get_through_the_callbacks() {
        let directory = std::env::temp_dir().join(format!("dross-shader-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        enable(&directory).unwrap();
        let key = [7u8; 20];
        let value = vec![42u8; 1000];
        let mut out = vec![0u8; MAX_VALUE];
        unsafe {
            assert_eq!(get(key.as_ptr().cast(), 20, out.as_mut_ptr().cast(), out.len() as c_long), 0);
            put(key.as_ptr().cast(), 20, value.as_ptr().cast(), value.len() as c_long);
            assert_eq!(get(key.as_ptr().cast(), 20, out.as_mut_ptr().cast(), out.len() as c_long), 1000);
            assert_eq!(&out[..1000], &value[..]);
            assert_eq!(get(key.as_ptr().cast(), 20, out.as_mut_ptr().cast(), 999), 0);
            let big = vec![1u8; MAX_VALUE + 1];
            put([8u8; 20].as_ptr().cast(), 20, big.as_ptr().cast(), big.len() as c_long);
        }
        let stats = stats();
        assert_eq!((stats.hits, stats.stores, stats.too_large), (1, 1, 1));
        assert_eq!(stats.misses, 2);
        std::fs::remove_dir_all(&directory).unwrap();
    }
}

/// For programs that reach this crate only through another (the browser through
/// surfman): `enable` for a UTF-8 path, 0 on success or -1.
///
/// # Safety
/// `path` points to `length` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_gl_shader_cache_enable(path: *const u8, length: usize) -> std::ffi::c_int {
    if path.is_null() {
        return -1;
    }
    // SAFETY: the caller supplies length readable bytes.
    let bytes = unsafe { std::slice::from_raw_parts(path, length) };
    match std::str::from_utf8(bytes) {
        Ok(path) if enable(Path::new(path)).is_ok() => 0,
        _ => -1,
    }
}

/// `stats` as hits, misses, stores, too_large, failures.
///
/// # Safety
/// `out` points to five writable u64s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_gl_shader_cache_stats(out: *mut u64) {
    if out.is_null() {
        return;
    }
    let s = stats();
    // SAFETY: the caller supplies five writable values.
    unsafe { std::ptr::copy_nonoverlapping([s.hits, s.misses, s.stores, s.too_large, s.failures].as_ptr(), out, 5) };
}
