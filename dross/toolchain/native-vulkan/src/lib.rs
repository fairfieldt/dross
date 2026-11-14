//! The Vulkan driver the platform grants this program: a module for its GPU family, granted as the bootstrap
//! handle `vulkan-driver` and loaded into this process (`../driver-module/DESIGN.md`). One program binary per
//! CPU architecture runs on any GPU its platform has.
//!
//! Call `initialize` once with the program's bootstrap; afterwards `entry()` and the C symbol
//! `dross_native_vkGetInstanceProcAddr` reach the driver. Before a successful `initialize` they reach nothing.
use dross_rt::bootstrap::Bootstrap;

#[cfg(all(target_os = "dross", not(feature = "turnip")))]
mod module;
#[cfg(all(target_os = "dross", not(feature = "turnip")))]
use module as provider;
#[cfg(all(target_os = "dross", target_arch = "aarch64", feature = "turnip"))]
use dross_native_turnip as provider;

#[cfg(target_os = "dross")]
pub fn take_bootstrap() -> Option<Bootstrap> {
    dross_host::take_bootstrap()
}

/// Loads the granted driver and admits the program's `gpu` connections through it. The result is kept: a
/// second call returns the first one's.
pub fn initialize(boot: &Bootstrap) -> Result<(), String> {
    #[cfg(target_os = "dross")]
    {
        #[cfg(feature = "turnip")]
        dross_c_runtime::link();
        provider::initialize(boot)
    }
    #[cfg(not(target_os = "dross"))]
    {
        let _ = boot;
        Err("native Vulkan requires dross".into())
    }
}

/// The driver's entry points, once `initialize` succeeded.
pub fn entry() -> Result<ash::Entry, String> {
    #[cfg(target_os = "dross")]
    {
        provider::entry()
    }
    #[cfg(not(target_os = "dross"))]
    {
        Err("native Vulkan requires dross".into())
    }
}

pub fn require_initialized() -> Result<(), String> {
    entry().map(|_| ())
}

/// The GPU family of the loaded driver (`honeykrisp`, `radv`), once `initialize` succeeded.
pub fn family() -> Option<&'static str> {
    #[cfg(all(target_os = "dross", not(feature = "turnip")))]
    {
        provider::family()
    }
    #[cfg(not(all(target_os = "dross", not(feature = "turnip"))))]
    {
        cfg!(feature = "turnip").then_some("turnip")
    }
}

/// For wgpu-hal and C callers: 1 once a driver is admitted.
#[cfg(target_os = "dross")]
#[unsafe(no_mangle)]
pub extern "C" fn dross_native_vulkan_initialized() -> i32 {
    i32::from(require_initialized().is_ok())
}

/// `vkGetInstanceProcAddr` of the admitted driver; null for everything before that.
///
/// # Safety
/// Vulkan's `vkGetInstanceProcAddr` pointer and instance validity rules apply.
#[cfg(target_os = "dross")]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn dross_native_vkGetInstanceProcAddr(
    instance: ash::vk::Instance,
    name: *const core::ffi::c_char,
) -> ash::vk::PFN_vkVoidFunction {
    #[cfg(not(feature = "turnip"))]
    {
        unsafe { provider::get_instance_proc_addr(instance, name) }
    }
    #[cfg(feature = "turnip")]
    {
        let Ok(entry) = entry() else { return None };
        unsafe { (entry.static_fn().get_instance_proc_addr)(instance, name) }
    }
}

/// `vkGetDeviceProcAddr` of the admitted driver, which callers such as Zink take before they have an instance;
/// null for everything before that.
///
/// # Safety
/// Vulkan's `vkGetDeviceProcAddr` pointer and device validity rules apply.
#[cfg(target_os = "dross")]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn dross_native_vkGetDeviceProcAddr(
    device: ash::vk::Device,
    name: *const core::ffi::c_char,
) -> ash::vk::PFN_vkVoidFunction {
    #[cfg(not(feature = "turnip"))]
    {
        unsafe { provider::get_device_proc_addr(device, name) }
    }
    #[cfg(feature = "turnip")]
    {
        unsafe extern "system" {
            fn vk_common_GetDeviceProcAddr(device: ash::vk::Device, name: *const core::ffi::c_char)
                -> ash::vk::PFN_vkVoidFunction;
        }
        if entry().is_err() { return None }
        unsafe { vk_common_GetDeviceProcAddr(device, name) }
    }
}

/// The driver's timing of its calls to its GPU service: `(operation, count, total_ns, max_ns)` (Honeykrisp's to
/// agxd); empty if it keeps none.
#[cfg(all(target_os = "dross", not(feature = "turnip")))]
pub fn driver_call_timings() -> Vec<(String, u64, u64, u64)> {
    provider::call_timings()
}

/// For a program that ends its use of the GPU before exiting, after every Vulkan object is destroyed.
#[cfg(target_os = "dross")]
pub fn shutdown_finite() {
    provider::shutdown();
}
