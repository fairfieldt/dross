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
/// VM_CONTROL only: discard native anonymous reservation backing, retain VA and its permission ceiling.
pub const DECOMMIT: u64 = 3;
/// VM_CONTROL only: publish a nonempty byte range of current executable mappings.
/// Arguments are start, length and zero flags. Does not alter permissions.
pub const SYNC_ICACHE: u64 = 4;
/// VM_CONTROL only: bounded execution-context synchronization on all online CPUs.
/// Address, length and flags must be zero. No other process is delegated.
pub const SYNC_EXECUTION: u64 = 5;

/// Sixth argument to PROCESS_CREATE. Zero uses the generic supervisor protocol.
/// Linux enrollment requires a supervisor endpoint and enables Linux clock acceleration.
pub const SUPERVISOR_LINUX: u64 = 1;

/// Native ELF constructor request. All handle fields must fit u32; zero is
/// allowed for bootstrap, account and toolkit, and for supervisor through
/// sys::SPAWN_NATIVE alone (an unsupervised launch, as SPAWN). Unknown versions and sizes are rejected before
/// ownership changes. Endpoint stays kernel-only unless the trusted caller
/// separately delegates it to the child. `toolkit` lends the shared toolkit
/// (layout::TOOLKIT_NOTE) a program may need, a Memory with READ; a program
/// that names none ignores it. A nonzero bootstrap handle must differ from
/// image/account/endpoint/toolkit.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct NativeSpawn {
    pub version: u64,
    pub bytes: u64,
    pub image: u64,
    pub name: u64,
    pub name_length: u64,
    pub bootstrap: u64,
    pub cpu: u64,
    pub account: u64,
    pub supervisor: u64,
    pub toolkit: u64,
}
impl NativeSpawn {
    pub const VERSION: u64 = 1;
    pub const BYTES: u64 = 80;
}
const _: () = assert!(core::mem::size_of::<NativeSpawn>() == NativeSpawn::BYTES as usize);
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
/// Register words in the target architecture's native interrupt frame.
#[cfg(any(target_arch = "riscv64", target_arch = "riscv32", target_arch = "aarch64"))]
pub const REGISTER_WORDS: usize = 35;
/// 32-bit x86: the four data segment registers, the seven general registers, the vector and error words, and what
/// the CPU pushes (kernel/src/arch/i586/interrupts.rs), each in a word of its own.
#[cfg(target_arch = "x86")]
pub const REGISTER_WORDS: usize = 18;
#[cfg(not(any(target_arch = "riscv64", target_arch = "riscv32", target_arch = "aarch64", target_arch = "x86")))]
pub const REGISTER_WORDS: usize = 22;
pub const CONTEXT_WORDS: usize = REGISTER_WORDS + 1;
pub const CONTEXT_BYTES: usize = CONTEXT_WORDS * 8;
/// Target-native registers followed by TLS. The kernel sanitizes privileged state.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Context {
    pub registers: [u64; REGISTER_WORDS],
    pub tls: u64,
}
impl Default for Context {
    fn default() -> Self {
        Self {
            registers: [0; REGISTER_WORDS],
            tls: 0,
        }
    }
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
