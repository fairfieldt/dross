# Native Rust standard library

This is the first part of the native toolchain project. It cross-builds an
upstream Rust standard library with a dross platform backend and runs ordinary
Rust applications without Linux or unixd. The compiler still runs on the build
host. **Building an application from Six with unixd absent is not implemented.**

The branch started at origin/main `5c36f3ee`, including Six and its existing
Linux toolchain. Rust is pinned to the same 1.99.1 release used by Six's tool
bundle. `prepare.py` checks the compiler commit before applying its overlay.
It copies rust-src into a private build directory; installed toolchains are
never patched. `RUSTC_BOOTSTRAP=1` and Cargo's source override are scoped to the
build subprocess for `-Zbuild-std`; they are not system settings.

From the repository root, with Rust 1.99.1 and its rust-src component:

```sh
python3 dross/toolchain/build.py
python3 dross/toolchain/build.py dross/toolchain/window/Cargo.toml
python3 dross/toolchain/test-vm.py --out results/native-toolchain/smoke
python3 dross/toolchain/test-vm.py --filesystem --out results/native-toolchain/files
python3 dross/toolchain/test-vm.py --window --out results/native-toolchain/window
```

The VM harness also needs Zig, QEMU and OVMF; the filesystem test needs e2fsprogs,
and the screenshot check needs Pillow. The tests build a kernel without the
`unix` feature and assert that the boot manifest contains no unixd. They use a
focused bundle rather than running the separate kernel self-test suite.

The window example uses ordinary `main`, `std::thread` and `std::sync::Mutex`
with the existing native toolkit. Enter activates Add; a worker increments the
counter and the window redraws. The harness records screenshots before/after,
checks the changed pixels and requires `count=1`, exit 0 and the supervisor's
success result. Only the counter, button and window title are product UI copy.

The other architectures share the backend and host runtime:

```sh
python3 dross/toolchain/build.py --arch aarch64
python3 dross/toolchain/test-cross-vm.py --arch aarch64 --out results/native-toolchain/arm
python3 dross/toolchain/build.py --arch riscv64
python3 dross/toolchain/test-cross-vm.py --arch riscv64 --out results/native-toolchain/rv
```

Each harness saves commands, compiler version, executable hash, source hashes,
a source snapshot and serial output. The filesystem test also retains its disk,
checks it with e2fsck, and verifies the file outside the delegated root did not
change. Build output is disposable; evidence belongs in results/. Do not run the
harnesses concurrently: they share staging output within this checkout.

## Runtime and supported operations

`std/` is an overlay on upstream std. A small private C ABI calls `dross-host`,
a no_std library using dross-rt. Applications link `dross-host` and use a normal
Rust main. The standard library owns the allocator and panic runtime; the
`hosted` feature exposes dross-rt's existing heap without its entry/panic handlers.
The internal ABI is compiled together with the SDK, not a versioned OS ABI.

The new target's OS is `dross`, with no Unix target family. Initial images are
static ELF executables with the existing native linker layout. x86 uses the
normal C floating-point ABI and SSE2; the kernel already preserves extended
processor state. This differs from the freestanding kernel target's soft-float
ABI. Do not mix rlibs from the two targets.

Implemented:

- System allocation, including zeroed/over-aligned and large allocations through
  the existing native heap; collections and randomized hashing.
- Threads, join/detach, sleep/yield, CPU count and native thread identity.
- Key-based TLS with destructors; std's futex mutex, condvar, rwlock, once and
  parking implementations use native PARK/UNPARK. Initial limits are 1,023 live
  keys and 128 participating threads per process. Exhaustion terminates the
  process; it never aliases another thread's TLS. Destructor reinitialization
  is bounded to eight rounds.
- Monotonic Instant and duration arithmetic; SystemTime arithmetic and file
  modification timestamps. Reading wall-clock time is not implemented.
- File create/open/read/write/seek/truncate/sync/permissions; shared cursors on
  clones; directory create/list/remove; file rename/copy/stat.
- Process-local environment variables and snapshots, plus immutable arguments.
- Output to an explicitly delegated console, or UTF-8 diagnostic output to the
  native log. stdout/stderr currently share that sink. A full console queue
  returns WouldBlock; blocking stream backpressure, stdin and pipes remain work.
- Native process exit and panic-abort output.

The runtime consumes `files` and `console` capabilities from the existing text
bootstrap. `files` is the entire authority of std::fs: `/name` and `name` refer
to that same delegated root, never the machine's root. It rejects parent
components, NULs and symlink traversal. It has no working directory yet. Native
file protocols currently support UTF-8 names only. `program` supplies argv[0]
(default `app`); each `arg` value supplies another argument. Remaining bootstrap
entries are available once through `dross_host::take_bootstrap()`.

Directory operations and file clients use bounded RPC deadlines. Transport loss
is an error, not EOF. A failed write can have an uncertain outcome; applications
must not assume that an error proves no bytes were written. Clones share one
serialized open description. Append, file locking, hard/symbolic link operations,
recursive removal, timestamp mutation and current-directory changes are not
implemented; operations return Unsupported or the service's confinement error.
Directory removal's type check and removal are separate operations in the current
filesystem protocol; do not depend on POSIX behavior during concurrent type
replacement.

This is not yet a complete compiler-hosting std port. Subprocesses and captured
streams, TCP/UDP/DNS, dynamic loading/procedural macros, wall-clock initialization,
and the C/C++ runtime needed by LLVM/linker remain work. No successful native
rustc/Cargo build is claimed. The console window fixture is not the Six acceptance
target.

## Remaining acceptance target

Six must edit, compile, launch and interact with the window example inside a VM
whose kernel and boot bundle omit Unix/unixd. Source changes must change the
observed application's behavior, with compiler diagnostics returning to Six.
A host-precompiled application does not satisfy that target.

Next work is native child-process/stream support, compiler/linker hosting and
Six's native build runner. Retain the existing Linux helper while bootstrapping;
remove it from the acceptance VM when the native build chain can replace it.

The larger follow-up workload is Quake/wgpu. Its current native window/input
integration can be reused, but the client/server are Linux-ABI executables.
Richter needs filesystem access, UDP, threads, clocks and standard library
support. The dedicated C server needs a native C runtime/toolchain. Mesa's
Vulkan/GLES libraries and loading path also need a native host interface; std
alone does not remove that Linux dependency. Validate fixed demo frames, input,
resize/close and local client/server gameplay separately from compiling the
source on dross. GPU validation ultimately needs supported hardware; the first
compiler/runtime checks can stay in VMs.

## Validation

The x86 native smoke passed with one CPU, and the filesystem and window tests
passed with four CPUs. The same std smoke and mixed C/Rust floating-point call
passed on four-CPU AArch64 and RV64 VMs. These are runtime/SDK checks, not native
compiler acceptance or GPU performance measurements.

Evidence for this first cohort is in `results/native-toolchain/`: `c-abi-x86`,
`c-abi-arm`, `c-abi-rv`, `final-smoke-smp1` and `verify-window`. The filesystem
cohort includes same-file copy rejection, binary I/O beyond one RPC, clone cursor
sharing, explicit sync, truncation, rename/list and confinement. The kernel's
separate self-test suite and physical hardware were not part of this cohort.
`console-arm` and `console-rv` additionally verify binary stdout over a delegated
channel, including non-UTF-8 and NUL bytes.
