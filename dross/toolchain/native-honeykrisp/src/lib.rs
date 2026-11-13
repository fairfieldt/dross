//! One explicit AGX renderer connection and one coherent static Mesa provider.
#[cfg(any(test, all(target_os = "dross", target_arch = "aarch64")))]
use dross_rt::Handle;
use dross_rt::bootstrap::Bootstrap;
use std::sync::OnceLock;

/// Proof of successful owner admission, not current GPU health or completion.
pub struct Device {
    _private: (),
}
static DEVICE: OnceLock<Result<Device, String>> = OnceLock::new();

#[cfg(any(test, all(target_os = "dross", target_arch = "aarch64")))]
fn one_gpu(boot: &Bootstrap) -> Result<Handle, String> {
    let mut handles = boot
        .handles
        .iter()
        .filter_map(|(name, handle)| (name == "gpu").then_some(*handle));
    let handle = handles
        .next()
        .ok_or_else(|| "one explicit AGX connection is required".to_owned())?;
    if handles.next().is_some() || handle.0 == 0 {
        return Err("one explicit AGX connection is required".into());
    }
    Ok(handle)
}

/// Own an attenuated alias of this renderer's one delegated connection.
/// The original Bootstrap handle remains borrowed and requires DUP; both
/// aliases address the same owner session and object namespaces.
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
pub fn initialize(boot: &Bootstrap) -> Result<(), String> {
    DEVICE
        .get_or_init(|| {
            let channel = one_gpu(boot)?;
            let alias = dross_rt::sys::dup(
                channel,
                dross_abi::rights::READ | dross_abi::rights::WRITE | dross_abi::rights::WAIT,
            )
            .map_err(|e| format!("AGX connection duplication failed: {e:?}"))?;
            // SAFETY: DUP returned a uniquely owned alias. The adapter consumes it
            // on every path and verifies its actual kernel type/owner Hello.
            unsafe { dross_native_agx::initialize_channel(alias.0) }
                .map_err(|e| format!("AGX owner admission failed: errno {}", e.0))?;
            Ok(Device { _private: () })
        })
        .as_ref()
        .map(|_| ())
        .map_err(Clone::clone)
}

#[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
pub fn initialize(_: &Bootstrap) -> Result<(), String> {
    Err("native Honeykrisp requires AArch64 dross".into())
}

/// Cumulative time per AGX owner call: `(operation, count, total_ns, max_ns)`.
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
pub fn owner_call_timings() -> Vec<(String, u64, u64, u64)> {
    dross_native_agx::timing::snapshot()
        .into_iter()
        .map(|(op, count, total, max)| (format!("{op:?}"), count, total, max))
        .collect()
}

pub fn device() -> Option<&'static Device> {
    DEVICE.get().and_then(|result| result.as_ref().ok())
}
pub fn require_initialized() -> Result<&'static Device, String> {
    device().ok_or_else(|| {
        DEVICE
            .get()
            .and_then(|r| r.as_ref().err())
            .cloned()
            .unwrap_or_else(|| {
                "initialize the explicit AGX connection before creating a GPU".into()
            })
    })
}

/// Private HAL admission guard. It supplies no fabricated device properties.
#[unsafe(no_mangle)]
pub extern "C" fn dross_honeykrisp_initialized() -> i32 {
    i32::from(device().is_some())
}

#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
unsafe extern "system" {
    fn hk_GetInstanceProcAddr(
        instance: ash::vk::Instance,
        name: *const std::ffi::c_char,
    ) -> ash::vk::PFN_vkVoidFunction;
}

/// Static entrypoints after genuine admission; no dynamic loader or search.
pub fn entry() -> Result<ash::Entry, String> {
    require_initialized()?;
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    {
        Ok(unsafe {
            ash::Entry::from_static_fn(ash::StaticFn {
                get_instance_proc_addr: hk_GetInstanceProcAddr,
            })
        })
    }
    #[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
    {
        Err("native Honeykrisp requires AArch64 dross".into())
    }
}

#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
pub fn take_bootstrap() -> Option<Bootstrap> {
    dross_host::take_bootstrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn boot(names: &[(&str, u32)]) -> Bootstrap {
        Bootstrap {
            handles: names
                .iter()
                .map(|(s, h)| ((*s).into(), Handle(*h)))
                .collect(),
            values: vec![],
        }
    }
    #[test]
    fn only_one_explicit_gpu_is_an_initialization_candidate() {
        assert!(one_gpu(&boot(&[])).is_err());
        assert!(one_gpu(&boot(&[("graphics", 7)])).is_err());
        assert!(one_gpu(&boot(&[("gpu", 0)])).is_err());
        assert!(one_gpu(&boot(&[("gpu", 7), ("gpu", 8)])).is_err());
        assert_eq!(
            one_gpu(&boot(&[("window", 4), ("gpu", 7)])).unwrap(),
            Handle(7)
        );
    }
    #[test]
    fn no_admission_means_no_entry_or_initialized_proof() {
        assert_eq!(dross_honeykrisp_initialized(), 0);
        assert!(device().is_none());
        assert!(require_initialized().is_err());
        assert!(entry().is_err());
        assert!(initialize(&boot(&[])).is_err());
        assert_eq!(dross_honeykrisp_initialized(), 0);
    }
}
