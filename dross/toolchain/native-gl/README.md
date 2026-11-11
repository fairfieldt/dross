# Native GL and Surfman on M2

This AArch64 dross carrier keeps Servo's shared `Api`, `Context`, structured
creation/drain errors and thread ownership interface. Hardware construction
takes the existing `dross_native_honeykrisp::Device` proof and selects the real
Honeykrisp driver value 2. The launcher initializes that one process connection
before adapter/context creation. This crate does not open another owner
session, find ambient hardware or fall back to software.

`Context::software` remains an explicit softpipe choice. Other target platforms
fail the build with an unsupported message; the separate Servo AMD carrier has
not been imported into this worktree. `imports.json` records the exact common
source blobs at both Servo `19a49473` and the earlier qualified `2c7d6ac3`.

The existing native Honeykrisp provider supplies all Mesa, GL frontend, libdrm
and C++ archives. Its canonical C runtime is shared with this crate. This
build performs no Mesa configuration, C frontend compilation, SDK preparation
or second runtime import. Set the same `DROSS_HONEYKRISP_ROOT`,
`DROSS_HONEYKRISP_RECORD` and `DROSS_AGX_MESA_ROOT` used for native wgpu.

`Context::drain` requires the actual submission/queue path to prove completion.
An error keeps the native context and its resources owned. A failed destructor
or late void driver failure enters the real noreturn retention hook and parks
the process; it cannot report normal retirement. The device token proves past
admission, rather than current health or completion.

The narrow Surfman adapter is in
`desktop/browser/engine/surfman/dross.rs`. It exposes completed RGBA8 snapshots
through the existing generic surface API. After readback it checks native drain
before detaching a surface. Failure keeps the bound attachment and snapshot
private. GL names stay on their creating thread; only the exclusive completed
pixel snapshot crosses threads. Widget presentation and shared GL object
namespaces remain explicitly unsupported. Oscar/FrameDone presentation stays
with the window consumer.

## Rebuild the CPU gates

Use the prepared SDK and one task-owned target, with the qualified Mesa roots
read-only. Stage only the pinned official Surfman 0.14.0 crate and narrow patch:

```sh
python3 dross/toolchain/native-gl/prepare-surfman.py \
  --root target/apple-m2/native-gl/surfman --out /absolute/results/surfman-prepare
```

The result records the archive SHA, adapter/patch hashes, source ledger and exact
Cargo override. Supply that `cargo_config` as `--config` when building
`acceptance/Cargo.toml`; no whole browser checkout is needed.

```sh
export CARGO_TARGET_DIR="$PWD/target/apple-m2/native-gl/native"
export RUSTC_BOOTSTRAP=1
export __CARGO_TESTS_ONLY_SRC_ROOT="$DROSS_AGX_MESA_ROOT/sdk/rust/library"
export RUSTFLAGS="--check-cfg=cfg(target_os,values(\"dross\")) -C link-arg=-T$PWD/dross/user/user.ld"
cargo build --locked --release \
  --manifest-path dross/toolchain/native-gl/acceptance/Cargo.toml --bins \
  --config 'patch.crates-io.surfman.path="/absolute/owned/target/surfman-0.14.0"' \
  --target "$DROSS_AGX_MESA_ROOT/sdk/aarch64-unknown-dross.json" \
  -Zjson-target-spec -Zbuild-std=std,panic_abort \
  -Zbuild-std-features=compiler-builtins-mem -j 4
```

The acceptance build compiles only the independent small C shader fixture. It
verifies the real driver-2/error-record ABI against the qualified header and
does not rebuild or replace the GL frontend archive.

- `dross-gl-check` uses real softpipe GL/GLES shader, FBO, resize, repeated
  context, error and thread tests, without GPU authority.
- `dross-surfman-check` rejects hardware selection without admission, then
  tests completed software snapshots across sizes/threads and preserves actual
  pixel, PBO and pack state.
- `dross-gl-hardware-check` uses the actual delegated owner and Zink/Honeykrisp,
  retaining custody on failure. It is compiled here and requires a separate
  real-owner hardware gate before acceleration can be claimed.
- `dross-surfman-hardware-check` runs the same snapshot, pack/PBO state and
  thread-transfer fixture with explicitly admitted Zink/Honeykrisp contexts.
  Failure retains the process and its capabilities; it requires its own
  hardware gate before completed hardware snapshots can be claimed.

`test-vm.py` packages the first two checkers with explicit native init/kernel
inputs in its own output directory. It runs a CPU guest, checks both exit codes
and clean shutdown, and records source-image hashes and serial output. Exact
kernel/build/run commands and results are in primary
`results/apple-m2/20261110-preflight/native-gl/`. No M2 hardware, SSH or proxy is
used by these gates. CPU software correctness and static linking do not establish
AGX rendering, real GPU completion or presentation acceptance.

The separate M2 hardware gate now passes both GL/GLES shader/framebuffer/resize/
thread fixtures and hardware Surfman snapshot/pack/PBO/cross-thread checks.
Actual child exit and independent dynamic owner retirement are recorded in
primary `results/apple-m2/20261110-preflight/agx-gl-native-2/`. This is bounded
offscreen acceptance; per-device VM retirement, whole-owner shutdown, long
sessions and Servo workloads remain open.
