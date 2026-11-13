# Servo native rendering context on M2

This integrates the actual `NativeRenderingContext` from Servo port commit
`7913ded33e0686b366eeb71ececed1bc2415e194`, without importing its AMD carrier,
window composition, shell, or runtime changes. The adapter keeps Servo's
`RenderingContext` methods, explicit software/hardware selection, separate tab
contexts, GLES dispatch, surface resize, readback packing preservation and
error latch. Hardware creation requires the already initialized shared
Honeykrisp owner; there is no new graphics service or fallback.

Before returning an image, the M2 adapter additionally calls the native Surfman
`Device::finish_context`. This checks the existing native queue drain, leaving
pixels private on failure. It does not detach the surface, change GL state, or
release the owner. Existing checked destruction remains responsible for teardown.
No kernel/application ABI changes are included.

The executable is an **adapter contract fixture**, not Servo or a WebView. It
compiles the actual adapter against verbatim upstream `RenderingContext` and
`RefreshDriver` trait excerpts, with real dpi, euclid, WebRender API, image,
gleam, glow and Surfman types. Only the trait declarations are extracted, avoiding
the rest of the engine dependency graph; no method implementations are mocked.
`imports.json` hashes the complete official archive, original source files and
excerpts. Authenticate against the existing public cache:

```sh
python3 dross/toolchain/servo-context/verify-source.py \
  "$HOME/.cache/dross/sources/servo-35e42e149b82ac9e2ebf38742343c87cc4490c0083156ef061e520394cb097f4.tar.gz"
```

Use a task-owned cache containing `sdk/{aarch64-unknown-dross.json,rust/library}`,
`qualified/` (Mesa UAPI headers, libdrm headers/archive and native C++ archive),
`mesa/` (coherent GL/Zink/Honeykrisp archives and every thin member), and
`mesa-record.json` relocated to those roots. Copy only checked inputs; preserve
source/destination hashes and the original/relocated receipt hashes in evidence.
Do not point builds at another checkout's target. No source clone or engine
archive is needed for the build once the excerpts have been verified.

```sh
python3 dross/toolchain/servo-context/build.py \
  --cache "$PWD/target/servo-context" --out /absolute/evidence/context-build
python3 dross/toolchain/servo-context/test-vm.py \
  --kernel /absolute/owned/kernel.Image --init /absolute/owned/init \
  --context "$PWD/target/servo-context/native/aarch64-unknown-dross/release/dross-servo-context-check" \
  --root "$PWD/target/servo-context/vm" --out /absolute/evidence/context-vm
```

The CPU guest checks failed hardware discovery without admission, invalid sizes,
independent contexts, cropped readback, top-down rows, PBO and packing state,
hidden-context resize, error latching, surviving-context reuse and destruction.
It explicitly selects softpipe and supplies no GPU capability. This is neither
hardware qualification nor a performance result. Primary evidence:
`results/apple-m2/20261110-preflight/servo-m2/context-49562232ea/`.

Full engine integration remains open. This M2 branch does not yet contain the
Servo branch's `dross/native_vm.h`, `dross/native_fault.h`, native VM/JIT/Wasm
runtime bridge, supervised fault dispatch, or complete engine dependency patches.
The D700/ARM64 engine/browser results recorded on the Servo branch cannot stand
in for that closure on this source. Root must review/import the runtime changes,
build and run the real engine, and qualify the actual hardware owner/context
before claiming an accelerated M2 browser. Window composition remains a separate
integration owned by the desktop consumer.
