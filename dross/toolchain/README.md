# Native Rust standard library

The existing Linux Rust/C tools run through unixd and build native dross
applications. The native std backend and SDK below support ordinary Rust main
functions alongside the existing no_std desktop applications. Six's build-and-run
acceptance passes with this toolchain; native compiler hosting comes afterward.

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
python3 dross/toolchain/test-vm.py --network --out results/native-toolchain/network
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
- Monotonic Instant and duration arithmetic; SystemTime uses the kernel's boot
  Unix timestamp plus monotonic uptime. Native init and the launcher forward
  `boot-epoch`; direct SDK supervisors must supply it (or the existing `epoch`
  alias). Missing/zero boot time produces an explicit panic from SystemTime::now.
  This is a boot-anchored clock with whole-second initial precision; wall-clock
  adjustment is not implemented. SystemTime arithmetic supports dates before 1970.
- File create/open/read/write/seek/truncate/sync/permissions; shared cursors on
  clones; directory create/list/remove; file rename/copy/stat.
- Process-local environment variables and snapshots, plus immutable arguments.
- Native stdin, stdout, stderr, pipes, and captured child output. A delegated
  console receives output when supplied. Diagnostic output can use the native log.
- TCP listeners and streams, hostname lookup through a delegated resolver, and
  UDP sockets through the native network service. UDP supports shared clones,
  peeking, unicast TTL/hop limit, pending errors, nonblocking mode and read/write
  timeouts. Datagram sends respect the service's link MTU and 16 KiB inline limit; there is no fragmentation in this backend. A received packet beyond
  the inline limit returns InvalidInput when the caller's buffer could otherwise
  hold more, rather than silently reporting a complete read.
- Native process exit and panic-abort output.

The runtime consumes `files`, `network` and `console` capabilities from the existing text
bootstrap. Absolute filesystem paths start at the delegated root. Each process
resolves relative paths against its own working directory. Path resolution
rejects parent components, NULs and symlink traversal. Native
file protocols currently support UTF-8 names only. `program` supplies argv[0]
(default `app`); each `arg` value supplies another argument. Remaining bootstrap
entries are available once through `dross_host::take_bootstrap()`.

Directory operations and file clients use bounded RPC deadlines. Transport loss
is an error, not EOF. A failed write can have an uncertain outcome; applications
must not assume that an error proves no bytes were written. Clones share one
serialized open description. The file service supports atomic append, recursive
removal and hard links to regular files within its delegated directory. It can
read and set access and modification timestamps. Independent opens support shared
and exclusive locks. A picked file shares its provider endpoint and cannot
acquire an independent lock. Applications can inspect a symbolic link's metadata
and target without following it.
Directory removal's type check and removal are separate operations in the current
filesystem protocol; do not depend on POSIX behavior during concurrent type
replacement.

This is not yet a complete compiler-hosting std port. Dynamic loading, procedural macro hosting and compiler/linker integration remain work. No successful native
rustc/Cargo build is claimed. The console window fixture is not the Six acceptance
target.

## Building from Six

On an x86_64 Linux KVM host, prepare the shipped tools, vendor the kernel,
desktop and window workspaces, and export the matching native target libraries:

```sh
python3 dross/toolchain/guest-tools.py
cargo vendor --locked --versioned-dirs --manifest-path dross/Cargo.toml \
  --sync dross/desktop/Cargo.toml --sync dross/toolchain/window/Cargo.toml \
  dross/target/native-guest-vendor
python3 dross/toolchain/build.py
python3 dross/toolchain/export-sdk.py
python3 dross/toolchain/test-unix-build.py --out results/native-apps/six-build
```

The acceptance VM receives target libraries as an SDK, like Rust's existing
freestanding target packages. It receives application source and vendored crates,
not a precompiled counter executable. Inside the guest, Six edits the initial
counter from 0 to 40 and saves it, then `:make` runs the existing unixd-hosted
Cargo/rustc. The launcher reads the newly built native ELF from disk. Enter
increments it to 41. The same build produces native Notepad, Scrawl, Six, Trash
and terminal executables; the harness checks every output's ELF contract and
retains hashes, the edited source, guest compiler log and screenshots.

`results/native-apps/six-build-4` records the passing cohort on Voyage. The first
cold build in the same fixture also passed; later runs reused its disposable
disk to verify editing, rebuilding and launch without repeating the full build.
`--reuse-disk PATH` recovers a stopped fixture, resets the counter source and
repeats that edit/build/run check. A receipt hashes the complete source/vendor
cohort; changed or older fixtures require a fresh disk. Reuse only this harness's
stopped fixture, with no manual changes beyond its counter exercise. Do not use
it on a running or shared volume.
The fixture's generated root grants the launcher fresh `source`, `files` and
`programs` connections through the existing service broker.

Quake now passes the larger build/run acceptance below. The native game uses
the new std backend and a delegated graphics channel; Mesa remains hosted
through unixd. Native Mesa is explicitly deferred. Native build-tool hosting
comes after the native application work.

The dedicated C server still needs a native C runtime/toolchain. Fixed demo
frames are validated separately from multiplayer gameplay and physical GPU
execution. The x86 desktop catalog starts a native session and native client.
Mesa and the local C server stay hosted through unixd. RV64 retains its
compatibility session while native asset provisioning is integrated; ARM has
no packaged wgpu entry yet.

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

The UDP VM fixture starts the real pinned Netstack3 service behind an inert
Ethernet channel, with no unixd, physical NIC or external-network authority.
It checks absent authority, duplicate binding, empty packets, short peeks and
reads, clone state, timeout/rearm/cancellation, peer filtering, simultaneous
send and blocking receive, and a 1,400-byte payload. The fixture terminates
only its isolated network process after the application exits.

The x86 UDP acceptance and the absent-network-capability run passed with four
and one CPU respectively. Evidence is retained in
`results/native-toolchain/udp-real-netstack-5/` and
`results/native-toolchain/udp-no-authority/`. This is runtime/network validation.

## Native Quake acceptance

A wgpu Quake port was built in the guest and tested here; it has since been retired, and its records stay in
`results/native-apps/` and `results/native-quake/`. The launcher's Quake is vkQuake ([desktop/quake](../desktop/quake/README.md)).

Source-refresh testing exposed a missing directory checksum update when lwext4
moves an unindexed directory between parents. The fix has before/after adapter
tests, independent e2fsck checks and a native Rust filesystem VM check in
`results/native-files/`. Failed refresh/build fixtures are retained; they are not
passing build evidence. Reuse now requires an unchanged source receipt instead
of renaming or overlaying a source tree inside the live guest.

## Native build-tool runtime

`native/build-tools-x86_64` adds the subprocess foundation for native compiler,
linker and Cargo processes. The compiler used to produce these binaries still
runs on the host. This is not a self-hosted compiler acceptance yet.

Native `std::io::pipe` uses bounded native channels with a kernel-owned byte
cursor. Clones and endpoints transferred to children share that cursor. Data
messages retain their queue slot until drained; writes up to 4096 bytes are
atomic, and writers wait on native events when the queue fills. Byte reads reject
handle-bearing messages without consuming them. Existing message reads can take
the remaining bytes after a partial byte read.

`std::process::Command` loads a native ELF from the delegated filesystem and
starts it directly with the native kernel launcher. Args and environment use
bounded, length-prefixed startup memory, preserving arbitrary non-NUL bytes.
Children receive a fresh filesystem RPC connection and explicit stdio channels.
They inherit the parent's filesystem authority; `current_dir` changes relative
path resolution within that capability. Output capture drains stdout and stderr
concurrently. PATH lookup, environment changes, cwd, wait, try_wait and kill use
the native runtime. The new runtime requires a matching kernel with
`CHANNEL_READ_BYTES` (113) and `PROCESS_SELF_ID` (114).

Reproduce the x86 subprocess acceptance with no unixd in the boot manifest:

```sh
python3 dross/toolchain/build.py
python3 dross/toolchain/test-vm.py --filesystem --audit --out results/native-build-tools/x86
```

The test copies the freshly built native executable onto its ext4 fixture and
launches it from inside dross. It checks binary argv/env, stdin, five megabytes of
concurrent output, status and process identity, cwd isolation, repeated kill and
pipeline use, and a partial pipe cursor transferred across processes. It also
checks the filesystem afterward. ARM64 and RV64 cross-build this std backend;
their VM tests cover native pipe, thread/TLS and delegated console operations.
Filesystem-backed subprocess runtime acceptance is x86_64 so far.

The subprocess watchdog reproduced a kernel kill-before-park race at its
kill/wait stage. `results/native-build-tools/watchdog-x86/` fails with that
watchdog; `kill-fixed-x86/`, `kill-fixed-x86-2/` and `kill-fixed-single/` pass.
The failing and first passing records use the same native executable
(`fce7ddd7e003c21fe4f58d8b8493b38f9f36949587a75bb560f0b70ee4df1d7c`);
their source snapshots differ only in `kernel/src/park.rs` and
`kernel/src/sched.rs`. Killable waits now check death under the same run-queue
lock used to register a block and wake it. The original unconditional path
remains available for waits that must complete cleanup.

Remaining work includes the native compiler/linker ports, Cargo, proc-macro and
dynamic-library hosting, and broader filesystem semantics. File-backed Stdio currently returns `Unsupported`. The host keeps the seek
offset and append mode in a process-local `files::Description`. Its native
file endpoint has one RPC reply queue, shared even by duplicated handles.
Concurrent parent and child callers could consume one another's replies.

Supporting `Stdio::from(File)` requires an independently addressable RPC
connection for each client of the same open description. The filesystem service
must serialize sequential reads, writes, append and seek against a common
cursor, preserve access rights and lock ownership, and keep the pinned inode
alive until the last client closes. Positioned I/O must continue to leave the
cursor untouched. The native startup protocol then needs a file stream mode
that delegates this connection across spawn and subsequent inheritance.
Picked files require the same guarantees within their existing grant. Symlinks and parent-directory components retain the filesystem backend's
current restrictions. Network capabilities are not implicitly passed to
children. The first compiler acceptance will use the offline source cache.

Native gpud and Mesa process-hosting experiments are isolated in [the native graphics prototype](mesa/README.md). They reuse this toolchain and std; their VM checks do not yet establish hardware rendering.
