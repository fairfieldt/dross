//! Generic process construction; no executable format or Unix state on this interface.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Map {
    pub offset: u64,
    pub length: u64,
    pub address: u64,
    pub flags: u64,
}

pub const UNMAP: u64 = 0;
pub const PROTECT: u64 = 1;
pub const RESERVE: u64 = 2;
#[derive(Clone, Copy, Default, Debug)]
#[repr(C)]
pub struct Info {
    pub pid: u64,
    pub threads: u64,
    pub cpu_ns: u64,
    pub started_ns: u64,
    pub virtual_bytes: u64,
    pub mapped_bytes: u64,
}
/// Saved x86-64 user registers in interrupt-frame order. Privileged selectors,
/// flags, and exception metadata are supplied by the kernel, not the supervisor.
#[derive(Clone, Copy, Default, Debug)]
#[repr(C)]
pub struct Context {
    pub registers: [u64; 22],
    pub tls: u64,
}

/// User-word stores in the target address space, applied before a new thread
/// is published or made runnable. Flag bits 0 and 1 enable the respective TID stores.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct StartupActions {
    pub exit_word: u64,
    pub parent_tid: u64,
    pub child_tid: u64,
    pub flags: u64,
}

/// Read-only native task metadata. Enumeration grants no task capabilities.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Snapshot {
    pub pid: u64,
    pub threads: u64,
    pub cpu_ns: u64,
    pub started_ns: u64,
    pub virtual_bytes: u64,
    pub mapped_bytes: u64,
    pub runnable: u64,
    pub name: [u8; 32],
}
