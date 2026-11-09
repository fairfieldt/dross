//! Static RADV and native Memory descriptors shared by desktop renderers.
mod descriptors;
use dross_rt::{Handle, bootstrap::Bootstrap};
use std::sync::OnceLock;
unsafe extern "C" { fn dross_mesa_gpud_initialize(channel: u32) -> i32; }
unsafe extern "system" {
    fn radv_GetInstanceProcAddr(instance: ash::vk::Instance, name: *const core::ffi::c_char) -> ash::vk::PFN_vkVoidFunction;
}
/// Transfer the one fresh gpud connection delegated to this renderer. A renderer
/// never shares its stateful DRM connection with its supervisor or another app.
pub fn initialize(boot: &Bootstrap) -> Result<(), String> {
    static INIT: OnceLock<Result<(), String>> = OnceLock::new();
    INIT.get_or_init(|| {
        // Mesa/ACO's C++ tables require .init_array constructors before any
        // driver call, just as the native mesa-frame entrypoint does.
        dross_c_runtime::link();
        let connections: Vec<Handle> = boot.handles.iter().filter_map(|(name, handle)| (name == "gpu").then_some(*handle)).collect();
        if connections.len() != 1 { return Err("native RADV requires one explicit GPU connection".into()); }
        let status = unsafe { dross_mesa_gpud_initialize(connections[0].0) };
        if status != 0 { return Err(format!("native RADV connection failed: {status}")); }
        Ok(())
    }).clone()
}
/// The entrypoints remain valid for the entire process; there is no loader.
pub fn entry() -> ash::Entry {
    unsafe { ash::Entry::from_static_fn(ash::StaticFn { get_instance_proc_addr: radv_GetInstanceProcAddr }) }
}

/// Application bootstrap retained by the native standard runtime.
pub fn take_bootstrap() -> Option<Bootstrap> { dross_host::take_bootstrap() }
