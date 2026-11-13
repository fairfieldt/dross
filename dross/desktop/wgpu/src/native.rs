//! Vulkan-only import adapter. No Mesa types enter Oscar's window protocol.
use anyhow::{Context, Result, anyhow, ensure};
use ash::vk;
use dross_rt::{Handle, sys};
use wgpu::hal::api::Vulkan;

pub fn supports_native_import(device: &wgpu::Device) -> bool {
    // SAFETY: inspect enabled extensions of the live device without changing it.
    unsafe { device.as_hal::<Vulkan>() }.is_some_and(|hal| {
        hal.enabled_device_extensions()
            .contains(&ash::ext::external_memory_host::NAME)
    })
}

/// Native applications own one gpud capability and execute static RADV directly.
#[cfg(all(target_os = "dross", target_arch = "x86_64"))]
pub fn initialize(boot: &dross_rt::bootstrap::Bootstrap) -> Result<()> {
    dross_native_mesa::initialize(boot).map_err(|e| anyhow!(e))
}

/// Admit the build-selected provider's explicitly delegated GPU owner.
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
pub fn initialize(boot: &dross_rt::bootstrap::Bootstrap) -> Result<()> {
    dross_native_vulkan::initialize(boot).map_err(|e| anyhow!(e))
}

struct Mapping {
    memory: Handle,
    at: u64,
    bytes: u64,
}
impl Drop for Mapping {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.at, self.bytes);
        let _ = sys::close(self.memory);
    }
}
impl Mapping {
    /// A second mapping of the Memory at `pointer`, at a multiple of `align`, the device's import alignment.
    unsafe fn alias(pointer: *mut u8, bytes: u64, align: u64) -> Result<Self> {
        let (memory, offset, remaining) =
            sys::vm_memory(pointer as u64).map_err(|e| anyhow!("Memory authority: {e:?}"))?;
        let result = (|| {
            ensure!(remaining >= bytes, "short Memory mapping");
            let at = if align <= 4096 {
                sys::vm_map(memory, offset, bytes, 0, dross_abi::vm::READ | dross_abi::vm::WRITE)
            } else {
                oscar_desktop_native::window::map_aligned(memory, offset, bytes, align)
            }
            .map_err(|e| anyhow!("Memory alias: {e:?}"))?;
            Ok(Self { memory, at, bytes })
        })();
        if result.is_err() {
            let _ = sys::close(memory);
        }
        result
    }
}
/// # Safety
/// The native mapping must be writable for `bytes`. The returned GPU buffer
/// retains its own alias. Render only while the window permits presentation;
/// wait for GPU completion before presenting or replacing the output.
pub unsafe fn import(
    device: &wgpu::Device,
    pointer: *mut u8,
    bytes: u64,
    width: u32,
    height: u32,
) -> Result<wgpu::Buffer> {
    ensure!(
        supports_native_import(device),
        "native host-memory import is unavailable on this device"
    );
    ensure!(
        width > 0 && height > 0 && bytes >= width as u64 * height as u64 * 4 && bytes <= 64 << 20,
        "invalid output size"
    );
    // SAFETY: live device, read-only properties and Vulkan resources owned here.
    let hal = unsafe { device.as_hal::<Vulkan>() }.context("Vulkan device")?;
    let instance = hal.shared_instance().raw_instance();
    let raw = hal.raw_device();
    let physical = hal.raw_physical_device();
    let mut props = vk::PhysicalDeviceExternalMemoryHostPropertiesEXT::default();
    unsafe {
        instance.get_physical_device_properties2(
            physical,
            &mut vk::PhysicalDeviceProperties2::default().push_next(&mut props),
        );
    }
    let alignment = props.min_imported_host_pointer_alignment.max(1);
    let mapping = unsafe { Mapping::alias(pointer, bytes, alignment)? };
    ensure!(
        mapping.at.is_multiple_of(alignment) && bytes.is_multiple_of(alignment),
        "import alignment {alignment}"
    );
    let mut external = vk::ExternalMemoryBufferCreateInfo::default()
        .handle_types(vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT);
    let buffer = unsafe {
        raw.create_buffer(
            &vk::BufferCreateInfo::default()
                .size(bytes)
                .usage(vk::BufferUsageFlags::TRANSFER_DST)
                .sharing_mode(vk::SharingMode::EXCLUSIVE)
                .push_next(&mut external),
            None,
        )?
    };
    let allocation = (|| -> Result<vk::DeviceMemory> {
        let requirements = unsafe { raw.get_buffer_memory_requirements(buffer) };
        ensure!(
            requirements.size <= bytes,
            "Memory must cover allocation requirement {}",
            requirements.size
        );
        let loader = ash::ext::external_memory_host::Device::new(instance, raw);
        let mut host = vk::MemoryHostPointerPropertiesEXT::default();
        unsafe {
            (loader.fp().get_memory_host_pointer_properties_ext)(
                raw.handle(),
                vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT,
                mapping.at as *const _,
                &mut host,
            )
            .result()?;
        }
        let types = unsafe { instance.get_physical_device_memory_properties(physical) };
        let flags = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let ty = (0..types.memory_type_count)
            .find(|&i| {
                host.memory_type_bits & requirements.memory_type_bits & (1 << i) != 0
                    && types.memory_types[i as usize]
                        .property_flags
                        .contains(flags)
            })
            .context("coherent imported memory type")?;
        let mut import = vk::ImportMemoryHostPointerInfoEXT::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT)
            .host_pointer(mapping.at as *mut _);
        let memory = unsafe {
            raw.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(bytes)
                    .memory_type_index(ty)
                    .push_next(&mut import),
                None,
            )?
        };
        if let Err(error) = unsafe { raw.bind_buffer_memory(buffer, memory, 0) } {
            unsafe { raw.free_memory(memory, None) };
            return Err(error.into());
        }
        Ok(memory)
    })();
    let memory = match allocation {
        Ok(memory) => memory,
        Err(error) => {
            unsafe { raw.destroy_buffer(buffer, None) };
            return Err(error);
        }
    };
    let raw = raw.clone();
    // The HAL callback runs only after the last GPU use retires, before device
    // destruction. It owns both the Vulkan allocation and native Memory alias.
    let imported = unsafe {
        wgpu::hal::vulkan::Buffer::from_raw_externally_owned(
            buffer,
            Box::new(move || {
                raw.destroy_buffer(buffer, None);
                raw.free_memory(memory, None);
                drop(mapping);
            }),
        )
    };
    drop(hal);
    Ok(unsafe {
        device.create_buffer_from_hal::<Vulkan>(
            imported,
            &wgpu::BufferDescriptor {
                label: Some("Oscar shared window"),
                size: bytes,
                usage: wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        )
    })
}

/// Environment for spawning a Linux-compat graphics process. Loader variables
/// must be present at process creation, before musl loads its shared libraries.
/// Its gpud connections go in its bootstrap (`dross_rt::protocol::gpu::connections`).
pub fn graphics_environment(bootstrap: &dross_rt::bootstrap::Bootstrap) -> Vec<String> {
    let mut environment: Vec<String> = [
        "LD_LIBRARY_PATH",
        "LD_PRELOAD",
        "VK_DRIVER_FILES",
        "EGL_PLATFORM",
        "DRI_PRIME",
    ]
    .into_iter()
    .filter_map(|key| bootstrap.value(key).map(|value| format!("{key}={value}")))
    .collect();
    environment.push("DROSS_BOOTSTRAP=1".into());
    environment
}
