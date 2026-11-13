# Native Vulkan

A native program's Vulkan interface. The program links no driver: the platform grants it the Vulkan driver
module for its GPU as the bootstrap handle `vulkan-driver` (`../driver-module/DESIGN.md`), so one binary per CPU
architecture runs on any GPU the platform has.

```rust
let boot = dross_native_vulkan::take_bootstrap().expect("bootstrap");
dross_native_vulkan::initialize(&boot)?; // loads the module, admits the `gpu` connections through it
let entry = dross_native_vulkan::entry()?;
```

C code calls `dross_native_vkGetInstanceProcAddr`; wgpu-hal does too. Both return null until `initialize`
succeeded, and `initialize` keeps its first result. A program that starts GPU programs gives each one its own
`gpu` connections and its `vulkan-driver` with `dross_rt::protocol::gpu::connections`.

Modules: `vulkan-honeykrisp` (Apple M2, `desktop/gpu/build-m2.py`), `vulkan-radv` (AMD GCN on the Mac Pro and
the Deck, `desktop/gpu/build-native.py`), both built by `../vulkan-module/build.py`. The phone's Turnip is still
linked into the program with the `turnip` feature until it is a module.
