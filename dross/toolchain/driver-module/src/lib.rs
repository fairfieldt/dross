//! GPU driver modules: one position-independent ELF per GPU family, which a program maps from a read-only
//! Memory grant and runs in its own process (see `DESIGN.md`).
//!
//! A module's only imports are the `dross_host_*` functions of the program's runtime, so the heap, thread-local
//! keys, threads and standard streams stay single per process. Its one export is [`ENTRY`], a [`ModuleV1`].
#![no_std]

extern crate alloc;

pub mod elf;
#[cfg(target_os = "dross")]
mod load;
#[cfg(target_os = "dross")]
pub use load::{Loaded, load};

use core::ffi::{c_char, c_void};

/// The symbol a module exports: a [`ModuleV1`].
pub const ENTRY: &str = "dross_driver_module_v1";
/// [`ModuleV1::abi`].
pub const ABI: u32 = 2;
/// [`ModuleV1::host_abi`]: the version of the `dross_host_*` interface ([`host_import`]) the module was built
/// against. Change it with any incompatible change to those functions.
pub const HOST_ABI: u32 = 1;
/// [`ModuleV1::kind`] of a Vulkan driver.
pub const KIND_VULKAN: u32 = 1;
/// The bootstrap handle naming a program's Vulkan driver module.
pub use dross_rt::protocol::gpu::VULKAN_DRIVER;

/// What a module exports. All function pointers are into the module, which stays mapped for the process's life.
#[repr(C)]
pub struct ModuleV1 {
    /// [`ABI`].
    pub abi: u32,
    /// `size_of::<ModuleV1>()`.
    pub size: u32,
    /// [`HOST_ABI`] when the module was built.
    pub host_abi: u32,
    /// [`KIND_VULKAN`].
    pub kind: u32,
    /// The GPU family, NUL-terminated: `honeykrisp`, `radv`, `turnip`.
    pub family: *const c_char,
    /// Admits the GPUs reached by `count` channels (the program's `gpu` handles, in bootstrap order). The module
    /// owns them from the call on, whatever it returns. 0 on success or a positive errno. Called once.
    pub initialize: unsafe extern "C" fn(gpus: *const u32, count: usize) -> i32,
    /// `vkGetInstanceProcAddr`. Returns null for everything until `initialize` succeeded.
    pub get_instance_proc_addr: unsafe extern "C" fn(instance: *mut c_void, name: *const c_char) -> *const c_void,
    /// `vkGetDeviceProcAddr`, for callers that take it before they have an instance (Zink does), as a Vulkan loader
    /// exports it. Returns null for everything until `initialize` succeeded.
    pub get_device_proc_addr: unsafe extern "C" fn(device: *mut c_void, name: *const c_char) -> *const c_void,
    /// Optional: for programs that end their use of the GPU before exiting, after every Vulkan object is
    /// destroyed. Null when the driver has nothing to do.
    pub shutdown: Option<unsafe extern "C" fn()>,
    /// Optional, and absent from tables smaller than `size_of::<ModuleV1>()`: the driver's own timing of its
    /// calls to its GPU service, as lines of `OPERATION COUNT TOTAL_NS MAX_NS`. Writes at most `capacity` bytes
    /// to `out` and returns the whole length.
    pub diagnostics: Option<unsafe extern "C" fn(out: *mut u8, capacity: usize) -> usize>,
    /// Optional, and absent from tables smaller than `size_of::<ModuleV1>()`: a channel to the GPU service's
    /// factory (the program's `gpu-factory`), through which the driver may connect again if the service restarts.
    /// Called once, after `initialize` succeeded. The module owns the handle from the call on. 0 or a positive errno.
    pub hold_factory: Option<unsafe extern "C" fn(channel: u32) -> i32>,
}

impl ModuleV1 {
    /// Whether this table, `size` bytes long, reaches as far as the field ending at `end`.
    pub fn has(&self, end: usize) -> bool {
        self.size as usize >= end
    }
}

/// Where [`ModuleV1::diagnostics`] ends.
pub const DIAGNOSTICS_END: usize = core::mem::offset_of!(ModuleV1, hold_factory);
/// Where [`ModuleV1::hold_factory`] ends.
pub const HOLD_FACTORY_END: usize = core::mem::size_of::<ModuleV1>();

/// The smallest table a program accepts: one without the optional fields after `shutdown`.
pub const MINIMUM_SIZE: usize = core::mem::offset_of!(ModuleV1, diagnostics);

// SAFETY: the table is immutable; its pointers refer to immutable data and functions.
unsafe impl Sync for ModuleV1 {}

macro_rules! host_imports {
    ($($name:ident)*) => {
        /// Every function a module may import, by name.
        pub const HOST_IMPORTS: &[&str] = &[$(stringify!($name)),*];

        #[cfg(target_os = "dross")]
        #[allow(clashing_extern_declarations)]
        unsafe extern "C" {
            $(fn $name();)*
        }

        /// The address of the host function `name` in this program, for a module's imports.
        #[cfg(target_os = "dross")]
        pub fn host_import(name: &[u8]) -> Option<usize> {
            match name {
                $(n if n == stringify!($name).as_bytes() => Some($name as *const () as usize),)*
                _ => None,
            }
        }
    };
}

// dross-host's C interface (toolchain/host), which the native std's platform layer and the C runtime call.
host_imports! {
    dross_host_alloc dross_host_allocation_size dross_host_arg dross_host_clock dross_host_cpu_count
    dross_host_dealloc dross_host_exit dross_host_file_close dross_host_file_op dross_host_file_open
    dross_host_file_read dross_host_file_read_at dross_host_file_seek dross_host_file_write dross_host_free
    dross_host_lookup dross_host_park dross_host_path_op dross_host_pipe_clone dross_host_pipe_close
    dross_host_pipe_create dross_host_pipe_read dross_host_pipe_write dross_host_process_close
    dross_host_process_id dross_host_process_kill dross_host_process_wait dross_host_random dross_host_readdir dross_host_readlink
    dross_host_realloc dross_host_sleep dross_host_spawn dross_host_spawn_network dross_host_startup dross_host_stdio
    dross_host_tcp_accept dross_host_tcp_addr dross_host_tcp_close dross_host_tcp_connect dross_host_tcp_error
    dross_host_tcp_listen dross_host_tcp_listener_close dross_host_tcp_option dross_host_tcp_receive
    dross_host_tcp_send dross_host_tcp_shutdown dross_host_tcp_subscribe dross_host_tcp_listener_take_error dross_host_tcp_take_error
    dross_host_thread_close dross_host_thread_join dross_host_thread_self dross_host_thread_start dross_host_thread_try_start
    dross_host_tls_cleanup dross_host_tls_create dross_host_tls_destroy dross_host_tls_get dross_host_tls_set
    dross_host_udp_addr dross_host_udp_close dross_host_udp_error dross_host_udp_take_error dross_host_udp_ttl dross_host_udp_option dross_host_udp_open dross_host_udp_receive
    dross_host_udp_send dross_host_udp_subscribe dross_host_unpark dross_host_walltime dross_host_write
    dross_host_yield
}
