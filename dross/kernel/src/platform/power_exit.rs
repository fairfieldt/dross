//! The shared rule for whether an end of run may be certified clean.
//!
//! `code` is SYSTEM_EXIT's exit code (a[1]), and `drain_ok` is the kernel's storage-drain result when the kernel
//! ran the adapter, or true when a terminal caller skipped it after its own drain. A terminal caller that failed
//! its own drain must report a nonzero code; either failure makes the end unclean.
pub fn clean(code: u64, drain_ok: bool) -> bool {
    code == 0 && drain_ok
}
