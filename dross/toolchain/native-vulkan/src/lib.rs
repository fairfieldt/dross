//! One build-selected native AArch64 Vulkan provider. Admission and device
//! properties remain with the actual GPU owner; this adapter supplies no GPU.
#[cfg(all(feature = "honeykrisp", feature = "turnip"))]
compile_error!("select exactly one native Vulkan provider; disable default features for Turnip");
#[cfg(not(any(feature = "honeykrisp", feature = "turnip")))]
compile_error!("select a native Vulkan provider");

#[cfg(all(
    target_os = "dross",
    target_arch = "aarch64",
    feature = "honeykrisp",
    not(feature = "turnip")
))]
use dross_native_honeykrisp as provider;
#[cfg(all(
    target_os = "dross",
    target_arch = "aarch64",
    feature = "turnip",
    not(feature = "honeykrisp")
))]
use dross_native_turnip as provider;

#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
pub fn take_bootstrap() -> Option<dross_rt::bootstrap::Bootstrap> {
    dross_host::take_bootstrap()
}

pub fn initialize(boot: &dross_rt::bootstrap::Bootstrap) -> Result<(), String> {
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    {
        #[cfg(feature = "turnip")]
        dross_c_runtime::link();
        provider::initialize(boot)
    }
    #[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
    {
        let _ = boot;
        Err("native Vulkan requires AArch64 Dross".into())
    }
}
pub fn entry() -> Result<ash::Entry, String> {
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    {
        provider::entry()
    }
    #[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
    {
        Err("native Vulkan requires AArch64 Dross".into())
    }
}
pub fn require_initialized() -> Result<(), String> {
    entry().map(|_| ())
}

/// HAL admission guard: selected provider must prove an actual initialized
/// owner. A feature or firmware flag alone cannot make this return1.
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
#[unsafe(no_mangle)]
pub extern "C" fn dross_native_vulkan_initialized() -> i32 {
    i32::from(require_initialized().is_ok())
}
/// Static entry guarded by the same actual provider admission used by callers.
///
/// # Safety
/// Vulkan's `vkGetInstanceProcAddr` pointer and instance validity rules apply.
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn dross_native_vkGetInstanceProcAddr(
    instance: ash::vk::Instance,
    name: *const core::ffi::c_char,
) -> ash::vk::PFN_vkVoidFunction {
    let Ok(entry) = entry() else {
        return None;
    };
    unsafe { (entry.static_fn().get_instance_proc_addr)(instance, name) }
}

/// Finish this trusted finite Turnip fixture after every Vulkan object/job has
/// retired. This is not a general suspend or long-lived runtime handoff.
#[cfg(all(
    target_os = "dross",
    target_arch = "aarch64",
    feature = "turnip",
    not(feature = "honeykrisp")
))]
pub fn shutdown_finite() {
    provider::shutdown();
}
