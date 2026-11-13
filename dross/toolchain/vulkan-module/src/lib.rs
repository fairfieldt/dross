//! A GPU driver module's own code: the exported table, and the runtime it shares with its program
//! (`toolchain/driver-module/DESIGN.md`). `build.py` links this with the family's Mesa into the module.
#[cfg(not(any(feature = "probe", feature = "honeykrisp", feature = "radv")))]
compile_error!("select the module's family");
#[cfg(any(all(feature = "probe", feature = "honeykrisp"), all(feature = "probe", feature = "radv"),
          all(feature = "honeykrisp", feature = "radv")))]
compile_error!("select one family");

use dross_driver_module::{ABI, HOST_ABI, KIND_VULKAN, ModuleV1};

#[cfg(feature = "probe")]
mod probe;
#[cfg(feature = "probe")]
use probe as family;
#[cfg(feature = "honeykrisp")]
mod honeykrisp;
#[cfg(feature = "honeykrisp")]
use honeykrisp as family;
#[cfg(feature = "radv")]
mod radv;
#[cfg(feature = "radv")]
use radv as family;

#[unsafe(no_mangle)]
pub static dross_driver_module_v1: ModuleV1 = ModuleV1 {
    abi: ABI,
    size: size_of::<ModuleV1>() as u32,
    host_abi: HOST_ABI,
    kind: KIND_VULKAN,
    family: family::NAME.as_ptr(),
    initialize,
    get_instance_proc_addr: family::get_instance_proc_addr,
    get_device_proc_addr: family::get_device_proc_addr,
    shutdown: family::SHUTDOWN,
    diagnostics: family::DIAGNOSTICS,
    hold_factory: family::HOLD_FACTORY,
};

unsafe extern "C" fn initialize(gpus: *const u32, count: usize) -> i32 {
    // The module's C and C++ constructors, its C runtime's state; once.
    dross_c_runtime::link();
    let gpus = if count == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(gpus, count) } };
    family::initialize(gpus)
}
