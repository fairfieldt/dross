//! CPU operations used by the common execution and syscall machinery.
#[cfg(target_arch = "x86_64")]
#[path = "x86_64/context.rs"]
mod context;
#[cfg(target_arch = "riscv64")]
#[path = "riscv64/context.rs"]
mod context;
#[cfg(target_arch = "aarch64")]
#[path = "aarch64/context.rs"]
mod context;
#[cfg(target_arch = "x86")]
#[path = "i586/context.rs"]
mod context;
#[cfg(target_arch = "m68k")]
#[path = "m68k/context.rs"]
mod context;
pub use context::*;

/// A kernel stack: its lowest address, below which is its guard page, and its top.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
#[repr(C)]
pub struct StackBounds {
    pub limit: u64,
    pub top: u64,
}
