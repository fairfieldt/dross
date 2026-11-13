//! Finite native Turnip connection to one actual GMU/CP Ready owner.
//! No static device admission or software GPU completion is supplied.
pub mod present;
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
extern crate alloc;
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
#[path = "../../../../driver/adreno630/src/native_gmu.rs"]
mod native;
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
mod owner;

#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
pub use owner::{initialize, on_park, shutdown};
#[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
pub fn initialize(_: &dross_rt::bootstrap::Bootstrap) -> Result<(), String> {
    Err("native Turnip requires AArch64 Dross".into())
}
#[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
pub fn shutdown() {}

/// Direct static entrypoints require successful native CP initialization.
pub fn entry() -> Result<ash::Entry, String> {
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    {
        if owner::dross_adreno_status() != 0 {
            return Err("initialize the actual GMU/CP owner first".into());
        }
        unsafe extern "system" {
            fn dross_turnip_GetInstanceProcAddr(
                instance: ash::vk::Instance,
                name: *const std::ffi::c_char,
            ) -> ash::vk::PFN_vkVoidFunction;
        }
        Ok(unsafe {
            ash::Entry::from_static_fn(ash::StaticFn {
                get_instance_proc_addr: dross_turnip_GetInstanceProcAddr,
            })
        })
    }
    #[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
    Err("native Turnip requires AArch64 Dross".into())
}
