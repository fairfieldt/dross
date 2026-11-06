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
pub use context::*;
