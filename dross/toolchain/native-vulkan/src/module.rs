//! The module path: load the granted driver, admit the `gpu` connections through it.
use dross_driver_module::{ABI, HOST_ABI, KIND_VULKAN, ModuleV1, VULKAN_DRIVER, load};
use dross_rt::abi::rights;
use dross_rt::bootstrap::Bootstrap;
use dross_rt::sys;
use std::ffi::CStr;
use std::sync::OnceLock;

struct Driver {
    module: &'static ModuleV1,
    family: &'static str,
}

static DRIVER: OnceLock<Result<Driver, String>> = OnceLock::new();

pub fn initialize(boot: &Bootstrap) -> Result<(), String> {
    DRIVER.get_or_init(|| admit(boot)).as_ref().map(|_| ()).map_err(Clone::clone)
}

fn admit(boot: &Bootstrap) -> Result<Driver, String> {
    let mut grants = boot.handles.iter().filter(|(name, _)| name == VULKAN_DRIVER);
    let (Some((_, grant)), None) = (grants.next(), grants.next()) else {
        return Err(format!("one `{VULKAN_DRIVER}` grant is required for native Vulkan"));
    };
    // The bootstrap's handle stays the caller's; the mapping keeps the object alive.
    let memory = sys::dup(*grant, rights::READ | rights::EXECUTE | rights::MAP)
        .map_err(|e| format!("{VULKAN_DRIVER}: {e:?}"))?;
    let loaded = load(memory);
    let _ = sys::close(memory);
    let module = loaded.map_err(|e| format!("{VULKAN_DRIVER}: {e}"))?.module;
    if module.abi != ABI || (module.size as usize) < dross_driver_module::MINIMUM_SIZE || module.kind != KIND_VULKAN {
        return Err(format!("{VULKAN_DRIVER}: not a Vulkan driver module of this version"));
    }
    if module.host_abi != HOST_ABI {
        return Err(format!("{VULKAN_DRIVER}: built for host interface {}, this program has {HOST_ABI}",
                           module.host_abi));
    }
    let family = unsafe { CStr::from_ptr(module.family) }.to_str().map_err(|_| "unnamed driver family")?;
    // Each connection is the module's from here on; the bootstrap keeps its own handles.
    let mut gpus = Vec::new();
    for (_, handle) in boot.handles.iter().filter(|(name, _)| name == "gpu") {
        match sys::dup(*handle, rights::ALL) {
            Ok(alias) => gpus.push(alias.0),
            Err(e) => {
                for g in gpus { let _ = sys::close(sys::Handle(g)); }
                return Err(format!("gpu connection: {e:?}"));
            }
        }
    }
    if gpus.is_empty() {
        return Err("no `gpu` connection to admit".into());
    }
    let status = unsafe { (module.initialize)(gpus.as_ptr(), gpus.len()) };
    if status != 0 {
        return Err(format!("{family} driver: GPU admission failed: errno {status}"));
    }
    // A factory lets the driver connect again if the GPU service restarts; without one it doesn't.
    let factory = boot.handles.iter().find(|(name, _)| name == dross_rt::protocol::gpu::FACTORY);
    if let (Some((_, factory)), true) = (factory, module.has(dross_driver_module::HOLD_FACTORY_END))
        && let Some(hold) = module.hold_factory
    {
        match sys::dup(*factory, rights::ALL) {
            Ok(alias) => {
                let status = unsafe { hold(alias.0) };
                if status != 0 {
                    eprintln!("{family} driver: kept no GPU factory: errno {status}");
                }
            }
            Err(e) => eprintln!("{family} driver: kept no GPU factory: {e:?}"),
        }
    }
    Ok(Driver { module, family })
}

fn driver() -> Result<&'static Driver, String> {
    match DRIVER.get() {
        Some(Ok(driver)) => Ok(driver),
        Some(Err(e)) => Err(e.clone()),
        None => Err("initialize native Vulkan with the program's bootstrap first".into()),
    }
}

pub fn family() -> Option<&'static str> {
    driver().ok().map(|d| d.family)
}

pub fn entry() -> Result<ash::Entry, String> {
    driver()?;
    Ok(unsafe {
        ash::Entry::from_static_fn(ash::StaticFn {
            get_instance_proc_addr: crate::dross_native_vkGetInstanceProcAddr,
        })
    })
}

pub unsafe fn get_instance_proc_addr(
    instance: ash::vk::Instance,
    name: *const core::ffi::c_char,
) -> ash::vk::PFN_vkVoidFunction {
    let Ok(driver) = driver() else { return None };
    let f = unsafe { (driver.module.get_instance_proc_addr)(ash::vk::Handle::as_raw(instance) as *mut _, name) };
    // SAFETY: a null or a Vulkan procedure address, as the driver's vkGetInstanceProcAddr returns.
    unsafe { std::mem::transmute::<*const core::ffi::c_void, ash::vk::PFN_vkVoidFunction>(f) }
}

pub unsafe fn get_device_proc_addr(
    device: ash::vk::Device,
    name: *const core::ffi::c_char,
) -> ash::vk::PFN_vkVoidFunction {
    let Ok(driver) = driver() else { return None };
    let f = unsafe { (driver.module.get_device_proc_addr)(ash::vk::Handle::as_raw(device) as *mut _, name) };
    // SAFETY: a null or a Vulkan procedure address, as the driver's vkGetDeviceProcAddr returns.
    unsafe { std::mem::transmute::<*const core::ffi::c_void, ash::vk::PFN_vkVoidFunction>(f) }
}

/// The driver's timing of its calls to its GPU service: `(operation, count, total_ns, max_ns)`, empty if the
/// module keeps none.
pub fn call_timings() -> Vec<(String, u64, u64, u64)> {
    let Ok(driver) = driver() else { return Vec::new() };
    if !driver.module.has(dross_driver_module::DIAGNOSTICS_END) {
        return Vec::new();
    }
    let Some(diagnostics) = driver.module.diagnostics else { return Vec::new() };
    let mut buffer = vec![0u8; 4096];
    let length = unsafe { diagnostics(buffer.as_mut_ptr(), buffer.len()) };
    if length > buffer.len() {
        buffer.resize(length, 0);
        let again = unsafe { diagnostics(buffer.as_mut_ptr(), buffer.len()) };
        buffer.truncate(again.min(length));
    } else {
        buffer.truncate(length);
    }
    String::from_utf8_lossy(&buffer).lines().filter_map(|line| {
        let mut words = line.split(' ');
        let op = words.next()?.to_owned();
        let mut number = || words.next()?.parse::<u64>().ok();
        Some((op, number()?, number()?, number()?))
    }).collect()
}

pub fn shutdown() {
    if let Ok(driver) = driver() {
        if let Some(shutdown) = driver.module.shutdown {
            unsafe { shutdown() };
        }
    }
}
