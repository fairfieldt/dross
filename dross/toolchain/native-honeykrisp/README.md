# Native Honeykrisp provider

This crate connects the existing Oscar `Gpu`/`Output` interface to one coherent
native GL/Zink/Honeykrisp archive configuration on AArch64 dross. It depends on
the real capability-backed `native-agx` client. It supplies no fake owner,
device properties, completion or rendering implementation.

`initialize(&Bootstrap)` requires exactly one handle named `gpu`, duplicates
READ|WRITE|WAIT into an owned alias, and performs the actual AGX Hello admission.
The original borrowed bootstrap capability requires DUP. Both aliases refer to
the same per-renderer connection and object namespaces; there is no second
owner session or ambient device search. Missing, malformed or unsupported
admission fails before Vulkan enumeration. Initialization is process-wide and
its result is retained; restart the renderer after failed admission rather
than silently connecting elsewhere.

`device()` returns an opaque proof of successful admission. This is neither
current GPU health nor completion proof. `require_initialized()` and the
private C HAL guard use that same state. `entry()` returns actual static HK
entrypoints only after admission. A direct wgpu HAL caller also checks the
private guard, so bypassing Oscar's `Gpu` wrapper cannot enumerate an
uninitialized native device. App startup still calls the existing
`oscar_wgpu::native::initialize(&boot)` before `Gpu::new/request`.

The public `Gpu`, `Renderer` and `Output` interfaces stay intact. Native x86
uses its existing RADV provider; RISC-V uses its existing remote client. Native
AArch64 selects Vulkan and rejects PCI bus/GLES backend selection. The separate
shared native GL library remains the route to GL/GLES over Zink.

Host-memory import stays optional and extension-driven. Initial Honeykrisp
output uses GPU-owned transfer/readback allocations, checked completion and a
tight-row CPU copy into Oscar Memory. `Window::can_present`/FrameDone ownership
remains with existing consumers. A failed AArch64 completion poll parks the
renderer with its resource graph alive; it does not free unknown GPU backing
or claim cancellation. Readback errors after proved completion can return
normally. Other platform completion policies are unchanged.

## Coherent archive selection

Set explicit absolute build-time inputs:

- `DROSS_HONEYKRISP_ROOT`: completed `mesa/zink/build.py` target prefix.
- `DROSS_HONEYKRISP_RECORD`: its completed persistent archive qualification
  record (current primary `agx-discovery/dev-id-build/coherent-build.json`).
- `DROSS_AGX_MESA_ROOT`: qualified original Mesa prefix supplying the pinned
  Asahi header and native AGX compiler inputs.

`plan.py` verifies archive and thin-member identities, the C ABI headers,
compiler/namespace inputs, libdrm, C++ archive and coherent GL/Zink/HK options.
It emits transitive `static:-bundle` links, preserving only `libhk.a` whole.
Mesa objects remain external rather than being flattened into a Rust archive.
The real frontend archive is available normally for the later shared GL crate;
its noreturn custody callback belongs to that consumer, not a fake provider.

Cargo supplies the canonical C runtime/Rust std through `native-agx` exactly
once. Do not add the older standalone runtime, another Mesa configuration,
the AMD transport, or a second frontend archive. When shared native GL is
integrated, it should depend on this provider and its admitted device proof
instead of importing its own Mesa/common libraries or another connection.

Root owns launcher/broker/owner wiring. The owner must reject Hello while it
cannot satisfy the complete pinned Mesa contract; having a codec, sync model,
BO allocator or first compute job alone is insufficient graphics admission.
All parameters/time and GPU effects remain actual owner responses.

## CPU qualification

Use the already prepared SDK read-only, with a private Cargo target. Do not
invoke the shared SDK preparation script:

```sh
export M2_TASK_ROOT="$PWD"
export DROSS_AGX_MESA_ROOT="$M2_TASK_ROOT/target/apple-m2/mesa-integration"
export DROSS_HONEYKRISP_ROOT="$M2_TASK_ROOT/target/apple-m2/native-zink"
export DROSS_HONEYKRISP_RECORD="/absolute/primary/results/apple-m2/20261110-preflight/agx-discovery/dev-id-build/coherent-build.json"
export CARGO_TARGET_DIR="$M2_TASK_ROOT/target/apple-m2/native-agx-wgpu/native"
export RUSTC_BOOTSTRAP=1
export __CARGO_TESTS_ONLY_SRC_ROOT="$DROSS_AGX_MESA_ROOT/sdk/rust/library"
export RUSTFLAGS="--check-cfg=cfg(target_os,values(\"dross\")) -C link-arg=-T$M2_TASK_ROOT/dross/user/user.ld"
cargo build --release --manifest-path dross/desktop/Cargo.toml -p oscar-wgpu --bins \
  --target "$DROSS_AGX_MESA_ROOT/sdk/aarch64-unknown-dross.json" \
  -Zjson-target-spec -Zbuild-std=std,panic_abort \
  -Zbuild-std-features=compiler-builtins-mem -j 4
```

Host provider tests check exact bootstrap selection and absent admission. Oscar
host tests check actual padded BGRA decoding, byte-count validation and row
overflow; macOS requires the existing `--features wgpu/vulkan-portability`
feature when running those CPU tests. RISC-V cross-check and three-target
dependency selection confirm the remote/RADV/Honeykrisp split.

`oscar-wgpu-agxguard` is a native CPU admission probe: it supplies no GPU
capability and verifies both Oscar and direct HAL enumeration stay unavailable.
It is compiled and ELF-audited here. Root's separate four-core native CPU VM
gate executes it and passes both rejection checks; it has no GPU authority.
`oscar-wgpucheck` and `oscar-wgpudraw` use the native runtime's retained bootstrap
on AArch64, admit its GPU capability, then use the existing scene/readback API.
The older Linux-personality acceptance/launcher and Cedar-specific fixtures
still compile but are not M2 acceptance programs.

Evidence is in primary
`results/apple-m2/20261110-preflight/native-agx-wgpu/`. CPU compilation/linking
does not establish native transport, graphics, GPU completion or FrameDone
hardware acceptance. Root performs those gates against the real owner.

Native `oscar-wgpucheck` now passes 96 actual pixel-checked frames, 12 target-size
cycles and three device lifetimes, followed by independent dynamic owner
retirement. Wgpudraw animates through an Oscar window; hardware GL/GLES and
Surfman gates also pass on this provider. The current coherent record is primary
`agx-discovery/dev-id-build/coherent-build.json`; it replaces the older build-2
record after the scoped libdrm device-ID override qualification.

Evidence is in `agx-wgpu-native-3/`, `agx-desktop-native-2/` and `agx-gl-native-2/`
under the M2 results root. Per-device file retirement and physical table reuse,
whole-owner stop, longer workloads and full conformance remain open. Earlier
adapter/device-creation failures and their native CPU regressions are retained.
