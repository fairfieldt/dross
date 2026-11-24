# Native AK core

This builds Ladybird's AK C++ sources against Dross's native C/C++ runtime.
It is a component acceptance probe, not a browser or JavaScript evaluator.

```sh
python3 dross/desktop/ladybird/prepare.py
LADYBIRD_SOURCE="$PWD/dross/desktop/ladybird/target/upstream" \
  python3 dross/toolchain/build.py --locked dross/desktop/ladybird/ak/Cargo.toml
python3 dross/toolchain/test-vm.py \
  --program dross/toolchain/target/build/x86_64-unknown-dross/release/ladybird-ak-native \
  --marker 'ladybird-ak: JSON, UTF, entropy, native threads, stack bounds and sparse cages passed' \
  --source-manifest-only --out results/ladybird/ak-x86
```

For ARM, pass `--arch aarch64` to the build and use
`dross/toolchain/test-cross-vm.py --arch aarch64` with the ARM executable.
Both harnesses boot native kernels with no unixd. The four-thread probe checks
upstream JSON parsing/serialization, decimal parsing, malformed input rejection,
UTF-8/UTF-16 conversion, CSPRNG, native mutexes and per-thread stack bounds.
It also reserves the pinned LibGC layouts simultaneously: a 32 GiB-aligned cell
heap with internal 4 GiB/2 MiB guards and a 4 TiB primitive cage with a 32 GiB guard.
Only first, middle and last usable pages are committed; decommit/recommit must
zero them. This is an address-space check, not execution of LibGC itself.

`native.patch` adds `AK_OS_DROSS`, routes entropy and stack queries to native
APIs, identifies native pthreads and writes diagnostics through delegated C
streams. AK uses the native allocator rather than mimalloc. Process-shared
pthread mutexes remain unsupported and are not instantiated. LLVM-libc's
`MathFunctions.cpp` is excluded; no replacement math implementation is provided.
The Rust parser probe does not exercise those math functions either.

Dependencies match the pinned upstream versions and are hash-checked before
extracting fresh build copies. Zig 0.14.1 cannot compile simdutf's Ice Lake
AVX-512 attributes; x86 retains upstream Westmere/Haswell/portable dispatch.
There is no performance claim or architecture-specific browser shell.
