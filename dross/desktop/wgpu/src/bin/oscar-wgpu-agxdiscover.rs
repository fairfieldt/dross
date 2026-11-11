//! Native admission/discovery and logical-device creation; no GPU submission.
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
mod discovery {
    use anyhow::{Context, Result, ensure};
    use ash::vk;
    use std::ffi::{CStr, c_char, c_int, c_void};
    use wgpu::hal::Instance as _;

    // Exact libdrm2.4.131 public ABI; check-agx-discovery-abi.c qualifies these
    // layouts against the actual retained header. No device field is invented.
    #[repr(C)]
    struct DrmDevice {
        nodes: *mut *mut c_char,
        available_nodes: c_int,
        bustype: c_int,
        businfo: *mut c_void,
        deviceinfo: *mut c_void,
    }
    #[repr(C)]
    struct DrmVersion {
        major: c_int,
        minor: c_int,
        patch: c_int,
        name_len: c_int,
        name: *mut c_char,
        date_len: c_int,
        date: *mut c_char,
        desc_len: c_int,
        desc: *mut c_char,
    }
    // Opaque native-musl stat storage with only st_rdev interpreted. The C
    // fixture checks size, alignment and offset against the qualified header.
    #[repr(C)]
    struct DrmStat {
        prefix: [u64; 4],
        rdev: u64,
        suffix: [u64; 11],
    }
    const _: () = {
        assert!(size_of::<DrmDevice>() == 32);
        assert!(std::mem::offset_of!(DrmDevice, available_nodes) == 8);
        assert!(std::mem::offset_of!(DrmDevice, bustype) == 12);
        assert!(std::mem::offset_of!(DrmDevice, businfo) == 16);
        assert!(std::mem::offset_of!(DrmDevice, deviceinfo) == 24);
        assert!(size_of::<DrmVersion>() == 56);
        assert!(std::mem::offset_of!(DrmVersion, name) == 16);
        assert!(std::mem::offset_of!(DrmVersion, date) == 32);
        assert!(std::mem::offset_of!(DrmVersion, desc) == 48);
        assert!(size_of::<DrmStat>() == 128);
        assert!(std::mem::align_of::<DrmStat>() == 8);
        assert!(std::mem::offset_of!(DrmStat, rdev) == 32);
    };
    unsafe extern "C" {
        fn dross_agx_default_fd() -> c_int;
        fn dross_agx_fd_valid(fd: c_int) -> c_int;
        fn drmGetDevices2(flags: u32, devices: *mut *mut DrmDevice, count: c_int) -> c_int;
        fn drmGetDeviceFromDevId(identity: u64, flags: u32, device: *mut *mut DrmDevice) -> c_int;
        #[link_name = "dross_gpu_fstat"]
        fn render_fstat(fd: c_int, record: *mut DrmStat) -> c_int;
        fn drmFreeDevices(devices: *mut *mut DrmDevice, count: c_int);
        fn drmGetVersion(fd: c_int) -> *mut DrmVersion;
        fn drmFreeVersion(version: *mut DrmVersion);
        fn __errno_location() -> *mut c_int;
    }
    unsafe fn string(pointer: *const c_char) -> String {
        if pointer.is_null() {
            "<null>".into()
        } else {
            unsafe { CStr::from_ptr(pointer) }
                .to_string_lossy()
                .into_owned()
        }
    }
    fn drm() -> Result<()> {
        let fd = unsafe { dross_agx_default_fd() };
        println!("AGX discovery: private fd={fd} valid={}", unsafe {
            dross_agx_fd_valid(fd)
        });
        let mut stat = DrmStat {
            prefix: [0; 4],
            rdev: 0,
            suffix: [0; 11],
        };
        let status = unsafe { render_fstat(fd, &mut stat) };
        ensure!(status == 0, "actual private fstat failed: {status}");
        for (label, identity, flags, expected) in [
            ("current", stat.rdev, 0, 0),
            ("foreign", stat.rdev ^ 1, 0, -19),
            ("flags", stat.rdev, 1, -22),
        ] {
            // A foreign lookup must clear caller output without dereferencing
            // this sentinel or acquiring another device connection.
            let mut device = if label == "foreign" {
                std::ptr::dangling_mut()
            } else {
                std::ptr::null_mut()
            };
            let status = unsafe { drmGetDeviceFromDevId(identity, flags, &mut device) };
            println!(
                "AGX discovery: dev-id lookup {label}={status} null={}",
                device.is_null()
            );
            ensure!(
                status == expected,
                "private dev-id {label}: {status}, expected {expected}"
            );
            ensure!(
                device.is_null() == (status != 0),
                "private dev-id output custody {label}"
            );
            if !device.is_null() {
                unsafe { drmFreeDevices(&mut device, 1) };
                ensure!(device.is_null(), "private dev-id device not freed");
            }
        }
        let version = unsafe { drmGetVersion(fd) };
        let version_errno = unsafe { *__errno_location() };
        if version.is_null() {
            println!("AGX discovery: drmGetVersion=null errno={version_errno}");
        } else {
            let value = unsafe { &*version };
            println!(
                "AGX discovery: driver={}.{}.{} name={} name_len={}",
                value.major,
                value.minor,
                value.patch,
                unsafe { string(value.name) },
                value.name_len
            );
            unsafe { drmFreeVersion(version) };
        }
        let mut devices = [std::ptr::null_mut(); 8];
        let count = unsafe { drmGetDevices2(0, devices.as_mut_ptr(), devices.len() as c_int) };
        println!("AGX discovery: drmGetDevices2={count}");
        if count < 0 {
            return Ok(());
        }
        ensure!(count as usize <= devices.len(), "invalid DRM result count");
        for device in devices.iter().take(count as usize) {
            ensure!(!device.is_null(), "null DRM device");
            let value = unsafe { &**device };
            let render = if value.nodes.is_null() {
                std::ptr::null()
            } else {
                unsafe { *value.nodes.add(2) }
            };
            println!(
                "AGX discovery: DRM bus={} nodes={:#x} render={}",
                value.bustype,
                value.available_nodes,
                unsafe { string(render) }
            );
        }
        unsafe { drmFreeDevices(devices.as_mut_ptr(), count) };
        Ok(())
    }
    unsafe extern "system" fn debug(
        severity: vk::DebugUtilsMessageSeverityFlagsEXT,
        kind: vk::DebugUtilsMessageTypeFlagsEXT,
        data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>,
        _: *mut c_void,
    ) -> vk::Bool32 {
        if !data.is_null() {
            eprintln!("AGX Vulkan {severity:?} {kind:?}: {}", unsafe {
                string((*data).p_message)
            });
        }
        vk::FALSE
    }
    fn raw() -> Result<()> {
        let entry = dross_native_honeykrisp::entry().map_err(anyhow::Error::msg)?;
        let version = unsafe { entry.try_enumerate_instance_version() };
        println!("AGX discovery: vkEnumerateInstanceVersion={version:?}");
        let extensions = unsafe { entry.enumerate_instance_extension_properties(None) };
        println!(
            "AGX discovery: vkEnumerateInstanceExtensionProperties={:?}",
            extensions.as_ref().map(|properties| properties
                .iter()
                .map(|p| unsafe { string(p.extension_name.as_ptr()) })
                .collect::<Vec<_>>())
        );
        let layers = unsafe { entry.enumerate_instance_layer_properties() };
        println!(
            "AGX discovery: vkEnumerateInstanceLayerProperties={:?}",
            layers.as_ref().map(Vec::len)
        );
        let extensions = extensions.context("raw Vulkan extensions")?;
        let has_debug = extensions.iter().any(
            |p| unsafe { CStr::from_ptr(p.extension_name.as_ptr()) } == ash::ext::debug_utils::NAME,
        );
        let names = if has_debug {
            vec![ash::ext::debug_utils::NAME.as_ptr()]
        } else {
            Vec::new()
        };
        let info = vk::ApplicationInfo::default()
            .application_name(c"Dross AGX discovery")
            .api_version(vk::API_VERSION_1_3);
        let mut callback = vk::DebugUtilsMessengerCreateInfoEXT::default()
            .message_severity(
                vk::DebugUtilsMessageSeverityFlagsEXT::VERBOSE
                    | vk::DebugUtilsMessageSeverityFlagsEXT::INFO
                    | vk::DebugUtilsMessageSeverityFlagsEXT::WARNING
                    | vk::DebugUtilsMessageSeverityFlagsEXT::ERROR,
            )
            .message_type(
                vk::DebugUtilsMessageTypeFlagsEXT::GENERAL
                    | vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION
                    | vk::DebugUtilsMessageTypeFlagsEXT::PERFORMANCE,
            )
            .pfn_user_callback(Some(debug));
        let mut create = vk::InstanceCreateInfo::default()
            .application_info(&info)
            .enabled_extension_names(&names);
        if has_debug {
            create = create.push_next(&mut callback);
        }
        println!("AGX discovery: raw vkCreateInstance begin");
        let instance = unsafe { entry.create_instance(&create, None) };
        println!(
            "AGX discovery: raw vkCreateInstance={:?}",
            instance.as_ref().map(|i| i.handle())
        );
        let instance = instance.context("raw vkCreateInstance")?;
        let messenger = ash::ext::debug_utils::Instance::new(&entry, &instance);
        let observer = if has_debug {
            Some(
                unsafe { messenger.create_debug_utils_messenger(&callback, None) }
                    .context("debug observer")?,
            )
        } else {
            None
        };
        println!("AGX discovery: raw vkEnumeratePhysicalDevices begin");
        let devices = unsafe { instance.enumerate_physical_devices() };
        println!("AGX discovery: raw vkEnumeratePhysicalDevices={devices:?}");
        if let Ok(devices) = devices.as_ref() {
            for device in devices {
                let properties = unsafe { instance.get_physical_device_properties(*device) };
                println!(
                    "AGX discovery: raw adapter={} type={:?} api={:#x} vendor={:#x} device={:#x}",
                    unsafe { string(properties.device_name.as_ptr()) },
                    properties.device_type,
                    properties.api_version,
                    properties.vendor_id,
                    properties.device_id
                );
                let queues =
                    unsafe { instance.get_physical_device_queue_family_properties(*device) };
                println!("AGX discovery: raw queue families={queues:?}");
                let Some((family, _)) = queues.iter().enumerate().find(|(_, family)| {
                    family.queue_count != 0 && family.queue_flags.contains(vk::QueueFlags::GRAPHICS)
                }) else {
                    println!("AGX discovery: no advertised graphics queue family");
                    continue;
                };
                let priorities = [1.0];
                let queue = [vk::DeviceQueueCreateInfo::default()
                    .queue_family_index(family as u32)
                    .queue_priorities(&priorities)];
                let create = vk::DeviceCreateInfo::default().queue_create_infos(&queue);
                // The observer remains live through this real call. Mesa may
                // allocate private VM/BO/queue state even with no submissions.
                println!(
                    "AGX discovery: raw vkCreateDevice family={family} begin (no optional features/extensions)"
                );
                let logical = unsafe { instance.create_device(*device, &create, None) };
                println!(
                    "AGX discovery: raw vkCreateDevice={:?}",
                    logical.as_ref().map(|device| device.handle())
                );
                if let Ok(logical) = logical {
                    println!("AGX discovery: raw vkDestroyDevice begin (no submissions)");
                    unsafe { logical.destroy_device(None) };
                    println!("AGX discovery: raw vkDestroyDevice returned");
                }
            }
        }
        if let Some(observer) = observer {
            unsafe { messenger.destroy_debug_utils_messenger(observer, None) };
        }
        unsafe { instance.destroy_instance(None) };
        devices.context("raw vkEnumeratePhysicalDevices")?;
        Ok(())
    }
    pub fn run() -> Result<()> {
        let boot = dross_native_honeykrisp::take_bootstrap().context("native bootstrap")?;
        oscar_wgpu::native::initialize(&boot)?;
        println!("AGX discovery: actual owner admission passed");
        drm()?;
        if let Err(error) = raw() {
            eprintln!("AGX discovery: raw failure {error:#}");
        }
        println!("AGX discovery: HAL init begin");
        let descriptor = wgpu::hal::InstanceDescriptor {
            name: "Dross AGX discovery",
            flags: wgpu::InstanceFlags::VALIDATION,
            memory_budget_thresholds: Default::default(),
            backend_options: Default::default(),
            telemetry: None,
            display: None,
        };
        let hal = unsafe { wgpu::hal::vulkan::Instance::init_with_callback(&descriptor, None) };
        match hal {
            Err(error) => anyhow::bail!("actual Vulkan HAL initialization error: {error:?}"),
            Ok(instance) => {
                println!("AGX discovery: HAL init passed");
                let adapters = unsafe { instance.enumerate_adapters(None) };
                println!("AGX discovery: HAL adapters={}", adapters.len());
                for adapter in adapters {
                    println!("AGX discovery: HAL adapter={:?}", adapter.info);
                }
            }
        }
        println!(
            "AGX discovery: finished; logical-device creation tested, no GPU submission requested"
        );
        Ok(())
    }
}
fn main() -> anyhow::Result<()> {
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    return discovery::run();
    #[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
    anyhow::bail!("native AArch64 dross diagnostic required")
}
