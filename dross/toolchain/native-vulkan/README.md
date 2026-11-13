# Native AArch64 Vulkan entry

This adapter selects exactly one real provider at build time. Honeykrisp remains
the default for Apple M2. OnePlus builds use `--no-default-features --features
turnip`; selecting both or neither is a compile error. The selected dependency
alone supplies Mesa objects, avoiding mixed Honeykrisp/Turnip static archives.
The x86 RADV path is unchanged.

`initialize` delegates the explicit Bootstrap to the selected owner. `entry`
and the HAL's `dross_native_vulkan_initialized` guard ask that actual provider
for admission. `dross_native_vkGetInstanceProcAddr` returns no procedure before
admission. Features and firmware flags cannot fabricate a ready device.

The `oscar-wgpu` crate forwards `honeykrisp`/`turnip` features. Its Apple-specific
fixtures require `honeykrisp`; generic native WGPU applications use this adapter.
`oscar-wgpu-adrenocheck` is a finite Turnip fixture: cold entry refusal, real
owner initialization, public WGSL textured/depth render and mixed BGRA pixel
references, Vulkan retirement, then actual CP/GMU shutdown. It uses WGPU's
existing `MemoryUsage` allocation policy (8 MiB device / 4 MiB host minimum
blocks) rather than its 128 MiB / 64 MiB performance defaults, which exceed the
measured 24 MiB OnePlus client aperture. This is not a long-lived runtime guard.

Build with the qualified Turnip archive environment and private Dross SDK used
by `native-turnip`, selecting `-p oscar-wgpu --no-default-features --features
turnip --bin oscar-wgpu-adrenocheck` in `dross/desktop/Cargo.toml`. CPU feature
checks and native QEMU cold-admission tests are separate from physical GPU
rendering evidence. Provider changes do not establish new Apple M2 hardware
acceptance.
