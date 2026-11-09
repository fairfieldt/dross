wgpu-core-deps-windows-linux-android 30.0.1 from crates.io, licensed MIT OR Apache-2.0.

Native dross is included in the Vulkan backend target list. Other targets retain
upstream behavior. The Vulkan HAL uses static RADV on dross; no software fallback.
