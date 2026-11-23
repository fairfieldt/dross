//! Private platform entry ABI used by SYSTEM_SUSPEND.
//! Userspace suspend policy and participant deadlines are separate contracts.

/// Byte count of the v1 SYSTEM_SUSPEND payload.
pub const REQUEST_BYTES: usize = 64;

pub mod x86;

// Keep the v1 names available to existing callers.
pub use x86::*;
