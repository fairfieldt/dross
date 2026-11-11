//! One renderer connection: real file/Memory lifetime, >63 device cycles, pixels.
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
mod check {
    use anyhow::{Context, Result, ensure};
    use ash::vk;
    use dross_abi::vm;
    use dross_rt::owned::Memory;
    use std::ffi::{c_int, c_void};

    unsafe extern "C" {
        fn dross_agx_default_fd() -> c_int;
        fn dross_agx_fd_open(fd: c_int) -> c_int;
        fn dross_agx_fd_duplicate(fd: c_int, minimum: c_int) -> c_int;
        fn dross_agx_fd_close(fd: c_int) -> c_int;
        fn dross_agx_uapi_ioctl(fd: c_int, request: u32, argument: *mut c_void) -> c_int;
        fn dross_agx_rpc_body(
            fd: c_int,
            op: u16,
            body: *const u8,
            bytes: usize,
            output: *mut u8,
            capacity: usize,
            output_bytes: *mut usize,
        ) -> c_int;
        fn dross_agx_map_cookie(fd: c_int, bo: u32, cookie: *mut u64) -> c_int;
        fn dross_agx_map(
            fd: c_int,
            offset: i64,
            bytes: usize,
            prot: c_int,
            flags: c_int,
            address: *mut *mut c_void,
        ) -> c_int;
        fn dross_agx_unmap(address: u64, bytes: usize) -> c_int;
    }
    fn rpc(fd: c_int, op: u16, body: &[u8]) -> Result<Vec<u8>> {
        let mut reply = vec![0; 600];
        let mut bytes = 0;
        let status = unsafe {
            dross_agx_rpc_body(
                fd,
                op,
                body.as_ptr(),
                body.len(),
                reply.as_mut_ptr(),
                reply.len(),
                &mut bytes,
            )
        };
        ensure!(
            status == 0 && bytes <= reply.len(),
            "private RPC op={op} status={status} bytes={bytes}"
        );
        reply.truncate(bytes);
        Ok(reply)
    }
    fn word(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }
    fn wide(bytes: &[u8], at: usize) -> u64 {
        u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
    }
    fn memory_alias() -> Result<(u64, u64)> {
        let fd = unsafe { dross_agx_fd_open(dross_agx_default_fd()) };
        ensure!(fd >= 0, "private file open {fd}");
        let duplicate = unsafe { dross_agx_fd_duplicate(fd, 0) };
        ensure!(duplicate >= 0 && duplicate != fd, "private dup {duplicate}");
        // These canonical wire constants/parameter offsets are compile-checked
        // by check-agx-files-abi.c against the pinned Mesa and adapter headers.
        let params = rpc(fd, 3, &592u32.to_le_bytes())?;
        ensure!(
            params.len() == 600 && word(&params, 0) >= 592 && word(&params, 4) == 592,
            "actual owner parameter extent"
        );
        let raw = &params[8..];
        let start = wide(raw, 552);
        let end = wide(raw, 560);
        let reserved = wide(raw, 568).max(32 << 30);
        let kernel_start = end.checked_sub(reserved).context("actual kernel range")?;
        ensure!(
            kernel_start >= start && end % 16384 == 0 && kernel_start % 16384 == 0,
            "actual owner VM geometry"
        );
        let mut create = kernel_start.to_le_bytes().to_vec();
        create.extend(end.to_le_bytes());
        let vm = rpc(fd, 5, &create)?;
        ensure!(vm.len() == 4 && word(&vm, 0) != 0, "actual VM reply");
        let mut create = 16384u64.to_le_bytes().to_vec();
        create.extend([0; 8]);
        let bo = rpc(fd, 8, &create)?;
        ensure!(
            bo.len() == 12 && word(&bo, 0) != 0 && wide(&bo, 4) == 16384,
            "actual BO reply"
        );
        let mut cookie = 0;
        ensure!(
            unsafe { dross_agx_map_cookie(fd, word(&bo, 0), &mut cookie) } == 0,
            "actual authorized BO Memory grant"
        );
        let mut pointer = std::ptr::null_mut();
        ensure!(
            cookie <= i64::MAX as u64
                && unsafe { dross_agx_map(fd, cookie as i64, 16384, 3, 1, &mut pointer) } == 0
                && !pointer.is_null(),
            "actual ordinary CPU map"
        );
        unsafe { std::ptr::write_bytes(pointer as *mut u8, 0x53, 16384) };
        ensure!(unsafe { dross_agx_fd_close(fd) } == 0, "first alias close");
        ensure!(
            rpc(duplicate, 4, &[])?.len() == 8,
            "dup stays usable after first alias close"
        );
        ensure!(
            unsafe { dross_agx_fd_close(duplicate) } == 0,
            "actual final file retirement"
        );
        // Ordinary Memory is independent of retired GPU names/VMs. The native
        // mapping lease must remain valid until this explicit CPU unmap.
        let memory = unsafe { std::slice::from_raw_parts_mut(pointer as *mut u8, 16384) };
        ensure!(
            memory.iter().all(|&byte| byte == 0x53),
            "CPU alias after VM/BO retirement"
        );
        memory[0] = 0xa7;
        memory[16383] = 0x19;
        ensure!(
            memory[0] == 0xa7
                && memory[16383] == 0x19
                && memory[1..16383].iter().all(|&byte| byte == 0x53),
            "CPU alias guards/write after close"
        );
        ensure!(
            unsafe { dross_agx_unmap(pointer as u64, 16384) } == 0,
            "ordinary CPU unmap"
        );
        println!("AGX file: open/dup/final-close and ordinary CPU Memory alias PASS");
        Ok((kernel_start, end))
    }
    fn failed_copyout((start, end): (u64, u64)) -> Result<()> {
        #[repr(C)]
        struct CreateVm {
            start: u64,
            end: u64,
            id: u32,
            pad: u32,
        }
        const _: () = {
            assert!(size_of::<CreateVm>() == 24);
            assert!(std::mem::offset_of!(CreateVm, id) == 16);
        };
        let fd = unsafe { dross_agx_fd_open(dross_agx_default_fd()) };
        ensure!(fd >= 0, "partial-initialization file open {fd}");
        let memory =
            Memory::create(4096, 0).map_err(|e| anyhow::anyhow!("argument memory {e:?}"))?;
        let writable = memory
            .map(0, 4096, vm::READ | vm::WRITE)
            .map_err(|e| anyhow::anyhow!("argument write map {e:?}"))?;
        unsafe {
            (writable.address() as *mut CreateVm).write(CreateVm {
                start,
                end,
                id: 0,
                pad: 0,
            })
        };
        drop(writable);
        let readonly = memory
            .map(0, 4096, vm::READ)
            .map_err(|e| anyhow::anyhow!("argument readonly map {e:?}"))?;
        // LOAD and the owner create succeed. STORE must fail at the original
        // readonly mapping ceiling, even with the writable creator cap held.
        let status =
            unsafe { dross_agx_uapi_ioctl(fd, 0xc0186442, readonly.address() as *mut c_void) };
        ensure!(
            status == -14,
            "actual post-reply readonly copy-out status {status}"
        );
        ensure!(
            unsafe { (*(readonly.address() as *const CreateVm)).id } == 0,
            "readonly VM output changed"
        );
        // The caller never saw the created VM ID. Final close still owns the
        // attested reply and must complete its actual owner retirement.
        ensure!(
            unsafe { dross_agx_fd_close(fd) } == 0,
            "partial-init File retirement"
        );
        drop(readonly);
        drop(memory);
        println!(
            "AGX file: actual failed readonly copy-out +partial-initialization retirement PASS"
        );
        Ok(())
    }
    fn devices() -> Result<()> {
        let entry = dross_native_honeykrisp::entry().map_err(anyhow::Error::msg)?;
        let app = vk::ApplicationInfo::default()
            .application_name(c"Dross AGX file lifetime")
            .api_version(vk::API_VERSION_1_3);
        let instance = unsafe {
            entry.create_instance(
                &vk::InstanceCreateInfo::default().application_info(&app),
                None,
            )
        }
        .context("actual Vulkan instance")?;
        let devices =
            unsafe { instance.enumerate_physical_devices() }.context("actual physical devices")?;
        ensure!(devices.len() == 1, "one admitted physical device required");
        let physical = devices[0];
        let family = unsafe { instance.get_physical_device_queue_family_properties(physical) }
            .iter()
            .position(|q| q.queue_count != 0 && q.queue_flags.contains(vk::QueueFlags::GRAPHICS))
            .context("advertised graphics queue")?;
        let priorities = [1.0];
        let queue = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(family as u32)
            .queue_priorities(&priorities)];
        let create = vk::DeviceCreateInfo::default().queue_create_infos(&queue);
        for cycle in 0..80 {
            let device = unsafe { instance.create_device(physical, &create, None) }
                .with_context(|| format!("actual logical device cycle {cycle}"))?;
            unsafe { device.destroy_device(None) };
            if (cycle + 1) % 8 == 0 {
                println!(
                    "AGX file: actual logical device cycles {}/80 closed",
                    cycle + 1
                );
            }
        }
        unsafe { instance.destroy_instance(None) };
        Ok(())
    }
    pub fn run() -> Result<()> {
        let boot =
            dross_native_honeykrisp::take_bootstrap().context("explicit native GPU bootstrap")?;
        oscar_wgpu::native::initialize(&boot)?;
        println!("AGX file: one actual renderer connection admitted");
        let range = memory_alias()?;
        failed_copyout(range)?;
        devices()?;
        let mut renderer = oscar_wgpu::Renderer::new(None)?;
        renderer.resize(65, 37)?;
        for _ in 0..4 {
            renderer.render(0., None)?;
            renderer.check(&renderer.readback()?)?;
        }
        drop(renderer);
        println!(
            "AGX file: 80 logical device cycles +4 pixel-checked frames +device close PASS; process/connection still live"
        );
        // Keep this SAME process alive across an owner diagnostic interval so
        // zero live VM/BO rows cannot be explained by process-exit recovery.
        std::thread::sleep(std::time::Duration::from_secs(6));
        ensure!(
            rpc(unsafe { dross_agx_default_fd() }, 4, &[])?.len() == 8,
            "same admitted connection remains operational"
        );
        println!("AGX file: PASS (same live connection after observed retirement interval)");
        Ok(())
    }
}
fn main() {
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    {
        std::panic::set_hook(Box::new(|error| retain(error)));
        if let Err(error) = check::run() {
            retain(error);
        }
    }
    #[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
    panic!("native AArch64 dross lifecycle gate required");
}
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
fn retain(error: impl std::fmt::Display) -> ! {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "AGX file: GPU_CUSTODY_RETAINED {error}");
    loop {
        std::thread::park();
    }
}
