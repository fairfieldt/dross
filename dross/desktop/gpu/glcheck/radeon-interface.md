# What Mesa's r600 path needs from the system

Sources read: Mesa 25.1.9 (`src/gallium/winsys/radeon/drm`, `src/gallium/auxiliary/pipe-loader`,
`src/loader/loader.c`, `src/egl`, `src/util`), libdrm 2.4.125 (`xf86drm.c`), Linux v6.12
(`radeon_kms.c`, `radeon_gem.c`, `radeon_cs.c`, `radeon_drm.h`). This comes from reading those
sources; none of it has run against gpud. Values are for Cedar 1002:68f9.

`libdrm_radeon` is not used: the winsys links only `libdrm.so.2` and `libgallium` has no
`libdrm_radeon` NEEDED. It stays out of the bundle.

## Finding the device

`driver/client/gpud_drm.c`'s approach fits. It already interposes `drmGetDevices2`, `drmGetDevices`,
`drmGetDevice2`, `drmGetDevice`, `drmFreeDevice`, `drmFreeDevices` and `drmGetNodeTypeFromFd`, and hands
out `/proc/self/fd/N` of a memfd as the render node. libdrm stays shared, so these reach Mesa through the PLT.

Calls for `eglGetPlatformDisplayEXT(EGL_PLATFORM_SURFACELESS_MESA)` then `eglInitialize`:

1. `drmGetDevices2(0, devices, 64)` (`egl/main/egldevice.c:318`). Must list one `DRM_BUS_PCI` device with
   `available_nodes & (1 << DRM_NODE_RENDER)`, `businfo.pci`, and `deviceinfo.pci` vendor 0x1002, device 0x68f9.
   With no such device, surfaceless falls back to software rendering, silently.
2. `surfaceless_probe_device`: `open(nodes[DRM_NODE_RENDER], O_RDWR | O_CLOEXEC)`.
3. `loader_get_driver_for_fd`: `MESA_LOADER_DRIVER_OVERRIDE` first, then `loader_get_pci_id_for_fd`:
   `fstat(fd)`, then `/sys/dev/char/M:m/device/{vendor,device}`; if those fail, `drmGetDevice2(fd, 0, &dev)`.
   The memfd's `st_rdev` is 0, so `/sys/dev/char/0:0/...` must fail cleanly and the interposed call answers.
   PCI ID 0x68f9 maps to `r600` from Mesa's built-in table.
4. `pipe_loader_drm_probe_fd`: `fcntl(F_DUPFD_CLOEXEC)`. The driver is static in `libgallium`, so no `dlopen`.
5. `radeon_drm_winsys_create`: another `F_DUPFD_CLOEXEC`. Its fd table hashes `fstat` `st_ino` and compares
   `st_dev`, `st_ino`, `st_rdev` (`u_hash_table.c`), so a memfd works, and `dev_of(fd)`'s inode match in
   gpud_drm.c covers every dup. All later ioctls and `mmap`s use the dup.
6. `drmGetRenderDeviceNameFromFd` (`egl_dri2.c:2857`) only for `EGL_DRM_RENDER_NODE_FILE`. libdrm's version
   rejects a non-char fd and returns NULL, which Mesa handles.

Not covered by gpud_drm.c today: it reports AMD devices from gpud's hello and RADV's ioctl set. Cedar needs the
PCI ID and `radeon` version strings below, and the whole `DRM_RADEON` table.

## System calls and files

Not DRM-specific:

| Call or path | Where | If it fails |
| --- | --- | --- |
| `readlink`/`realpath /proc/self/exe` | `u_process.c` | Uses `argv[0]` |
| `sysconf(_SC_PHYS_PAGES)` (musl: `sysinfo`) | `os_misc.c`, `u_helpers.c` | Conservative GL limits |
| `/proc/meminfo` | `os_misc.c`, `os_get_available_system_memory` | Returns false; r600 doesn't call it |
| `sysconf(_SC_NPROCESSORS_ONLN)` (musl: `sched_getaffinity`) | winsys | Assumes one CPU, then no CS thread |
| `getrandom`, then `/dev/urandom` | `rand_xor.c` | Fixed seed |
| `clone`, `futex` | musl threads, `u_queue.c` | Required when `num_cpus > 1`, or set `RADEON_THREAD=false` |
| `setpriority`, `sched_setscheduler(SCHED_BATCH)` | `u_queue.c` | Ignored |
| `sched_setaffinity` | `radeon_pin_threads_to_L3_cache`, `u_thread` | Ignored |
| `mmap(fd, addr_ptr)`, `munmap` | `radeon_drm_bo.c` | Required, see `GEM_MMAP` |
| `fcntl(F_DUPFD_CLOEXEC, F_GETFD, F_SETFD)`, `fstat`, `close` | above | Required |
| `/proc/self/auxv` | `u_cpu_detect.c`, other architectures only | Not opened on RISC-V |

`libgallium-25.1.9.so` needs `libz.so.1`, `libdrm.so.2` and musl only; zig links libc++ statically.
`ioctl` goes through `drmIoctl`, which retries `EINTR` and `EAGAIN` forever.

## DRM core ioctls

| Ioctl | Use | Reply |
| --- | --- | --- |
| `DRM_IOCTL_VERSION` | Twice per `drmGetVersion` (lengths, then strings), from the loader, winsys and surface manager | `version_major` 2, `version_minor` 50, patchlevel 0, name `radeon`. Below 2.50 the winsys refuses |
| `DRM_IOCTL_GEM_CLOSE` | BO destroy | 0 |
| `DRM_IOCTL_GEM_FLINK`, `GEM_OPEN`, `PRIME_HANDLE_TO_FD`, `PRIME_FD_TO_HANDLE` | Shared buffers only. An FBO test never issues them; a window path that imports or exports a buffer will | Fail until needed |

## DRM_RADEON ioctls

Request is `DRM_COMMAND_BASE (0x40) + N`, type `d`, with the struct's size encoded. Structures are in Linux's
`include/uapi/drm/radeon_drm.h`, which `driver/linux` does not have yet.

| N | Name | In | Out | Notes |
| --- | --- | --- | --- | --- |
| 0x27 | `INFO` | `request`, `value` (user pointer) | 4 or 8 bytes through `value`, or -EINVAL | Table below |
| 0x1c | `GEM_INFO` | none | `gart_size`, `vram_size`, `vram_visible` | Required at init. Sizes the heaps and BO cache, so report what gpud can allocate |
| 0x1d | `GEM_CREATE` | `size`, `alignment`, `initial_domain`, `flags` | `handle` | Domains: 2 GTT, 4 VRAM. Flags seen: `GTT_WC` 4, `NO_CPU_ACCESS` 0x10. Size rounds up to a page. Linux retries VRAM as VRAM or GTT on failure |
| 0x1e | `GEM_MMAP` | `handle`, `offset` 0, `size` | `addr_ptr` | Then `mmap(0, size, RW, MAP_SHARED, fd, addr_ptr)`. On `MAP_FAILED` Mesa frees its BO cache and retries once |
| 0x24 | `GEM_WAIT_IDLE` | `handle` | 0, -EBUSY, -ENOENT | Mesa loops on -EBUSY with no bound. Linux bounds one call at 30 s; here it must fail the client on a hung ring instead of returning -EBUSY forever |
| 0x2a | `GEM_BUSY` | `handle` | 0 idle or -EBUSY, plus `domain` | Mesa treats any nonzero as busy |
| 0x28 | `GEM_SET_TILING` | `handle`, `tiling_flags`, `pitch` | none | Return value ignored |
| 0x29 | `GEM_GET_TILING` | `handle` | `tiling_flags`, `pitch` | Imported buffers only |
| 0x2c | `GEM_OP` | `handle`, `op`, `value` | `value` | `GET_INITIAL_DOMAIN` 0, `SET_INITIAL_DOMAIN` 1. On failure Mesa warns and assumes VRAM or GTT |
| 0x2d | `GEM_USERPTR` | all zero at init | -EACCES means supported, anything else not | Return -EINVAL: Mesa then sets `has_userptr` false. Pinning client pages without an IOMMU is a separate decision |
| 0x2b | `GEM_VA` | | | Not issued on r600 unless `RADEON_VA=1`; `INFO_VA_START` failing also rules it out |
| 0x26 | `CS` | below | | 0, or negative errno, printed as "kernel rejected CS" |

`GEM_SET_DOMAIN`, `GEM_PREAD` and `GEM_PWRITE` are not issued.

### RADEON_INFO

`value` points at 4 bytes unless marked 64. "Fail" means -EINVAL, which Linux returns on Cedar and Mesa tolerates.
`config.evergreen` values come from `evergreen_gpu_init`, which `driver/cedar` selects verbatim.

| Id | Name | Cedar reply |
| --- | --- | --- |
| 0x00 | `DEVICE_ID` | 0x68f9. Required |
| 0x05 | `ACCEL_WORKING2` | 1 |
| 0x06 | `TILING_CONFIG` | `tile_config`. The surface manager needs it |
| 0x09 | `CLOCK_CRYSTAL_FREQ` | `spll.reference_freq * 10`, kHz. Not fatal |
| 0x0a | `NUM_BACKENDS` | `max_backends`: 1. Required |
| 0x0b | `NUM_TILE_PIPES` | `max_tile_pipes`: 2. The surface manager needs it |
| 0x0d | `BACKEND_MAP` | `backend_map` |
| 0x0e, 0x0f | `VA_START`, `IB_VM_MAX_SIZE` | Fail: below Cayman. Turns GPUVM paths off |
| 0x10 | `MAX_PIPES` | `max_pipes`: 2 |
| 0x11 | `TIMESTAMP` (64) | GPU clock counter, for query timestamps |
| 0x12 | `MAX_SE` | `num_ses`: 1 |
| 0x13 | `MAX_SH_PER_SE` | Fail |
| 0x15 | `RING_WORKING` | In and out: `*value` is the ring (0 GFX, 2 DMA, 3 UVD, 4 VCE). Reply 1 for GFX and DMA, 0 otherwise |
| 0x1a | `MAX_SCLK` | Engine clock in kHz. The board's live read was 649,890 |
| 0x1d | `NUM_BYTES_MOVED` (64) | 0 |
| 0x1e, 0x1f | `VRAM_USAGE`, `GTT_USAGE` (64) | Bytes allocated |
| 0x20 | `ACTIVE_CU_COUNT` | `active_simds` |
| 0x21-0x23 | `CURRENT_GPU_TEMP`, `SCLK`, `MCLK` | Only when queried; failing is fine |
| 0x24 | `READ_REG` | Fail |
| 0x25 | `VA_UNMAP_WORKING` | Fail |
| 0x26 | `GPU_RESET_COUNTER` | Count of resets; 0 |

R300-only requests (`NUM_GB_PIPES`, `NUM_Z_PIPES`, `WANT_HYPERZ`, `WANT_CMASK`) and SI/CIK tables are not issued here.

### RADEON_CS

`struct drm_radeon_cs { num_chunks = 3, cs_id, chunks, gart_limit, vram_limit }`. `chunks` is a user pointer to
three `u64` user pointers, each to a `struct drm_radeon_cs_chunk { chunk_id, length_dw, chunk_data }`:

- `RADEON_CHUNK_ID_IB` (2): commands, at most 16 KiB dwords per CS (`radeon_drm_cs.h`).
- `RADEON_CHUNK_ID_RELOCS` (1): `length_dw / 4` of `struct drm_radeon_cs_reloc { handle, read_domains, write_domain, flags }`.
  `flags` carries a priority.
- `RADEON_CHUNK_ID_FLAGS` (3): two dwords.
  - GFX: `flags[0] = RADEON_CS_KEEP_TILING_FLAGS` (1), plus `RADEON_CS_END_OF_FRAME` (4) on swaps; `flags[1] = RADEON_CS_RING_GFX` (0).
  - DMA: `flags[0] = 0`; `flags[1] = RADEON_CS_RING_DMA` (2).
  - `RADEON_CS_USE_VM` is not set on r600.

Commands carry no addresses. A reference is `PACKET3(PACKET3_NOP, 0)` followed by `reloc_index * 4` after the packet
it patches (`r600_cs.h:59,104`): Linux's `radeon_cs_packet_next_reloc` contract, with `evergreen_cs.c` writing the MC
address into the packet. The preload reads the chunks from client memory and sends them. Cedar has no per-process GPU
VM, so this checker is the only thing between a client and the GPU's whole address space. It must run in gpud:
`evergreen_cs.c`, `r600_cs.c`, the needed parts of `radeon_cs.c`, and `reg_srcs/evergreen` from Linux.

Mesa submits from a worker thread (`util_queue`) when `num_cpus > 1` unless `RADEON_THREAD=false`, so ioctls on one fd
arrive from two threads; `rpc_fd` in gpud_drm.c already serializes them with `conn_lock`.

BO idleness is the only fence: a CS's fence is a 1-byte GTT BO named as a reloc (`radeon_cs_create_fence`), waited on by
`GEM_BUSY`/`GEM_WAIT_IDLE`. So a CS must mark every BO in its relocs busy until its ring fence signals. There are no
syncobj, context or sync-file ioctls.

The winsys sets `ip[AMD_IP_SDMA].num_queues = 1` for Evergreen, so r600 uses the DMA ring for some transfers. Either
validate DMA CS (`evergreen_dma_cs_parse`) or start with `R600_DEBUG=nodma`, which keeps all work on GFX.
