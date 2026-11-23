# Ladybird native port

Work in progress, based on dross `180478f65` and Ladybird
[`9b0603ab09b99`](https://github.com/LadybirdBrowser/ladybird/tree/9b0603ab09b999895e0b9309391dfa7387e8d62d).
This directory contains native engine foundations and an Oscar frontend bridge.
It does **not** yet build a browser or execute JavaScript.

The target uses native Dross std, the C/C++ runtime and delegated Oscar windows.
There is no Linux loader, libc, Qt, X11, Wayland or unixd in the component tests.
Builds run on the host; acceptance runs in CPU-only VMs. Physical hardware has
not been tested.

## Build and test

Use Rust 1.99.1 with rust-src and Zig 0.14.1, plus the tools documented in
[the native SDK](../../toolchain/README.md). On Voyage source
`~/claude-work/dross-tools/env.sh` and add its sibling `gbin` directory to PATH.
Run from the repository root. Keep `results/ladybird` in the primary checkout;
substitute its absolute path below when building in a worktree.

```sh
python3 dross/desktop/ladybird/prepare.py
python3 dross/desktop/ladybird/build-parser.py --out results/ladybird/parser-build
python3 dross/desktop/ladybird/test-vm.py \
  --build-record results/ladybird/parser-build/build.json \
  --out results/ladybird/parser-vm
# For ARM64, pass --arch aarch64 to both parser commands.

LADYBIRD_SOURCE="$PWD/dross/desktop/ladybird/target/upstream" \
  python3 dross/toolchain/build.py --locked dross/desktop/ladybird/ak/Cargo.toml
python3 dross/toolchain/test-vm.py --source-manifest-only \
  --program dross/toolchain/target/build/x86_64-unknown-dross/release/ladybird-ak-native \
  --marker 'ladybird-ak: JSON, UTF, entropy, native threads, stack bounds and sparse cages passed' \
  --out results/ladybird/ak-vm

python3 dross/desktop/ladybird/shell/test-vm.py --out results/ladybird/shell-vm
python3 -m unittest discover -s dross/desktop/ladybird -p test_prepare.py
```

Do not run VM fixtures concurrently within a checkout: they share staging
directories. Source preparation authenticates the archive and cached tree.
Generated source, dependency copies and build output belong under `target/`.
Retain build commands, hashes and VM logs; delete rebuildable output when done.

## Implemented boundaries

| Component | Native integration and checks | Still absent |
| --- | --- | --- |
| LibJS parser | Original Rust parser, native AK regions and stack bounds; valid/invalid scripts, modules, Unicode, repeated teardown and worker-thread parsing | Bytecode execution, regex validation, JIT and JavaScript runtime |
| AK C++ core | Original strings, JSON and containers; pinned fast_float, simdutf and zmij; native allocation, entropy, threads, stack bounds and diagnostic output | LLVM-libc math, complete upstream AK test suite, process-shared synchronization |
| VM layout | Simultaneous aligned 32 GiB cell heap and 4 TiB primitive cage with guards; sparse commit, decommit, zero-on-recommit and release | Actual LibGC tracing, sweeping, relocation, roots and JIT memory use |
| Oscar bridge | C ABI over existing browser controls and native windows; navigation/input, viewport generations and RGBA presentation | Ladybird engine caller, page rendering and complete browser workflows |

The parser's three identifier/space predicates use ICU4X 2.2.0, pinned in
Ladybird's Rust dependency closure. This does not establish equivalence to its
C++ ICU 78.3 integration. Regex fixtures deliberately fail until the actual
LibRegex validator is linked. AK uses the native allocator instead of mimalloc;
no allocator performance claim is made. The AK archive omits `MathFunctions.cpp`,
and is named `libladybird_ak_core.a` to avoid implying a complete upstream AK.

The bridge's ownership and event contract is in
[`shell/include/oscar_ladybird.h`](shell/include/oscar_ladybird.h). Engine pixels
must match the current viewport generation. The bridge copies submitted RGBA
and waits for actual compositor acknowledgement before reusing shared pixels.
It acquires no filesystem, network or device authority on the engine's behalf.

## Remaining engine work

Compiling the default-JIT Rust runtime with the native AK overlays first stops
at `getrandom`'s unsupported-target gate. Selecting its documented custom entropy
ABI exposes the next native interfaces: shared-memory ownership, shared-buffer
lifelines, JIT mapping/protection/cache operations, and unbuffered output. CLI
test utilities add separate signal/process/terminal dependencies. Compiler logs
are in `results/ladybird/runtime-feasibility-entropy/`; this is a failed build,
not a runtime acceptance result. No failed build switches are retained.

Shared-buffer lifelines need a real native capability design: upstream keeps
buffers alive while transferable pipe endpoints travel through LibIPC,
BroadcastChannel or MessagePort, and retires them when the final endpoint closes.
Removing CLI utilities or adding the JIT memory adapter alone cannot satisfy that
embedding contract or the C++ LibGC entrypoints required for execution.

1. Port and link LibGC/LibThreading/LibCore and the Rust LibJS runtime together.
   The runtime still calls C++ GC, Unicode and SIMD JSON helpers. Preserve the
   pinned interpreter/JIT layout and test execution, collection and teardown.
2. Port LibWeb's dependency closure, including Skia software rendering, text,
   fonts and image codecs. Connect its event loop and renderer to the Oscar
   bridge; prove interactive local HTML before adding a launcher entry.
3. Implement native process/IPC, resource loading, networking/TLS, profile
   storage and containment. Test navigation, input, resize, crash/restart and
   shutdown with the actual engine. Add remaining upstream media/device APIs
   with explicit acceptance rather than treating disabled features as parity.

The current upstream Flap interpreter supports x86_64 and AArch64. RV64 is not
a supported engine target: its 256 GiB user address space also cannot fit the
4 TiB primitive cage. Do not advertise RV64 merely because AK cross-compiles.
