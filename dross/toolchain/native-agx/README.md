# Native AGX Mesa adapter

This crate supplies Mesa's private OS boundary for the pinned AArch64
Honeykrisp carrier from `../mesa/ASAHI.md`. It links the real capability
transport and C UAPI projection. It has no GPU executor, fabricated device
parameters, or successful substitutes for missing hardware operations.

The initial CPU/static qualification is recorded under
`results/apple-m2/20261110-preflight/native-agx-adapter/` in the primary checkout.
It does not establish GPU execution or runtime validation of the kernel-backed
transport/mapping paths. The link carrier is not a bootable application.

## Connection and authority

Call `unsafe { dross_native_agx::initialize_channel(raw_channel) }` once per
renderer, with one explicitly delegated, uniquely owned owner channel. The
call consumes that handle on both success and failure. The C equivalent is
`dross_agx_initialize`. Initialization verifies the actual kernel channel type,
then admits only an owner reporting the pinned Asahi UAPI hash and genuine
binary/timeline sync, WAIT_FOR_SUBMIT, WAIT_AVAILABLE and transfer support.

Strong libdrm platform discovery enumerates that admitted connection. Its
`native-agx:<private descriptor>` render token carries no ambient filesystem
authority. `open` creates a private File ownership scope over that same
connection and owner object namespace. `dup` and supported `fcntl` duplication
alias the same File. The initial descriptor anchors admission and discovery for
process lifetime; it accepts metadata queries rather than device allocations.
Driver identity and platform compatibility strings come from the owner.
Logical-device creation resolves `drmGetDeviceFromDevId` only for the admitted
connection's current private `fstat` identity, with flags zero. Other identities
do not acquire a connection or ambient discovery authority.

The final File alias closes only after all admitted operations finish and its
actual reply-attested queue, timestamp-object, VM, sync and BO names retire
through the existing owner requests. In particular, VM destruction waits for
the real unmap/FWCtl/handoff/TLBI and current-slot proof. No descriptor-table or
File mutex is held while waiting for operations or owner replies. Creates reserve
tracking storage before transmission and record successful replies before C
copy-out, so partial initialization and failed output copies retain ownership.
The Rust ioctl wrapper lends one operation to the synchronous C projector until
its final copy-out returns, including when the numeric descriptor closes earlier.

Close has a one-second total budget, also applied to its RPC deadlines. A lost
reply, failed retirement or admitted operation exceeding that budget poisons the
connection and roots the File before parking; a void Mesa destructor cannot turn
unknown cleanup into ordinary close. The one exception is a lost File whose
owner's end of the connection is closed (PEER_CLOSED, never a timeout or a bad
reply) once an owner answers the reconnect factory again (`Files::reach_owner`,
tried for 30 s): apple-agxd closes a lost realm's endpoint only once the realm
has retired, or by exiting, and a later owner run exists only after every realm
retired (a handoff) or on an ASC that was not running, so nothing of the File
is still in use and its close ends without a reply (an app destroying its
device after an owner restart). BO CPU Memory mappings retain independent
kernel-backed leases until their explicit unmap and survive GPU name/VM teardown.
Ordinary File closure grants no factory access or new renderer connection.

Each RPC has a fresh reply channel and a unique request ID. Requests may arrive
or complete out of order. Neither the send channel nor the descriptor table is
locked across a reply wait. Large control bodies use a transferred READ/MAP
Memory snapshot; the owner still copies it once before decoding because rights
on the received handle do not prove absence of writable aliases elsewhere.

Ordinary requests have a one-second transport deadline. Sync waits preserve the
caller's absolute monotonic deadline and add one second for reply delivery.
Owner expiry returns `-ETIME` (62). Any receive failure after a send is accepted
is connection loss, even if the local cause is allocation failure. Loss or a
malformed reply rejects further work and never proves cancellation/completion
or frees storage a running or unknown job may still access.

## Memory and UAPI

`uapi.c` compiles against the qualified Mesa 26.1.6 `asahi_drm.h`, SHA256
`69fe416b7294dfec4794217bd11379effd53caff4e86010bb803f1b34bdf5e89`.
It copies ioctl arguments and pointed-to arrays through kernel-checked Memory
aliases, strips C padding and CPU pointers, then decodes the resulting body
using `apple-agx-service::wire` before transmission. The flat command buffer
contains GPU addresses, typed command payloads and client-scoped timestamp
object names, with no nested CPU pointers. Structural codec validation does
not replace the trusted owner's VM, command-field and shader-reachability
validation.

Implemented projections cover version/caps/params/time, VM create/destroy and
bind, BO creation/mapping/close, timestamp objects, queues, flat submits, and
binary/timeline create/destroy/reset/signal/transfer/wait/query. Parameters,
timestamp frequency, time readings and capabilities come from actual owner
replies. Required sync capability replies must agree with admission. Names
are scoped to this connection; BO names and mapping cookies cannot be reused.
BO sizes remain valid nonzero `u64` values rounded to 16 KiB; 256 MiB requests
are representable and the owner must enforce actual allocation budgets.

Only a successful BO-map reply may attach Memory. Its kernel-reported size
must equal the complete BO size exactly: a larger pool grant is rejected.
The owner/kernel must compose backing chunks into an exact logical BO Memory
object when necessary. Private offsets identify authorized BOs, never physical
addresses. CPU mappings use the actual Memory capability and kernel permission
checks. Mapping leases keep backing alive after descriptor or GEM-name close.
Whole mappings can be unmapped; partial unmap is explicitly unsupported.

The first cohort accepts exact bind strides, nonempty bind/sync arrays, normal
shared BO mapping and anonymous private mappings. Unknown ioctls, Linux fd or
DMA-BUF import/export, GEM sharing, sync-file/eventfd operations, placed/fixed
mapping, deadline hints and display/KMS operations fail explicitly. The pinned
Mesa native build disables fd/placed external features and always uses timeline
transfer; its higher layers bypass empty sync arrays. Ambient file/directory
access is denied. The shared GPU namespace is supplied by one selected backend
per renderer, so this crate must not be linked alongside the AMD transport.

The hardware owner still needs a real dispatcher/executor, accurate capability
and parameter replies, allocation/grants, timestamp and completion sources,
and genuine binary/timeline state. VM mutation must remain blocked while any
running/unknown job can reach it. Normal Mesa BO growth should defer binding
while known jobs drain, with a finite deadline and no RPC lock held; routine
Busy replies cause Mesa allocation failure. Faulted/unknown jobs retain custody.
GPU staging/readback, the completed CPU copy into Oscar Memory, and FrameDone
handling remain in the renderer/presentation integration.

## CPU checks

Use the qualified Mesa source, host tools and SDK retained by the active M2
integration task. These commands prepare no shared SDK state:

```sh
export M2_TASK_ROOT="$PWD"
export DROSS_AGX_MESA_ROOT="$M2_TASK_ROOT/target/apple-m2/mesa-integration"
export CARGO_TARGET_DIR="$M2_TASK_ROOT/target/apple-m2/native-agx-adapter/host"
cargo test --manifest-path dross/toolchain/native-agx/Cargo.toml

export CARGO_TARGET_DIR="$M2_TASK_ROOT/target/apple-m2/native-agx-adapter/native"
export RUSTC_BOOTSTRAP=1
export __CARGO_TESTS_ONLY_SRC_ROOT="$DROSS_AGX_MESA_ROOT/sdk/rust/library"
export RUSTFLAGS="-C link-arg=-T$M2_TASK_ROOT/dross/user/user.ld"
cargo build --release --manifest-path dross/toolchain/native-agx/Cargo.toml \
  --target "$DROSS_AGX_MESA_ROOT/sdk/aarch64-unknown-dross.json" \
  -Zjson-target-spec -Zbuild-std=std,panic_abort \
  -Zbuild-std-features=compiler-builtins-mem
```

The host C fixture executes the real UAPI projection, including pointer arrays,
a 256 MiB BO request and flat typed compute payload; every emitted request is
decoded by the frozen owner codec. Other host tests cover alias/mapping custody,
out-of-range/cross-connection cookies, request correlation, malformed replies,
allocation failure, completed expiry versus connection loss, and concurrent
wait/signal calls. No fixture code is linked into the native archive.

`check.py` verifies qualified Mesa archive/thin-member identities and links the
same reachable Honeykrisp carrier with this real adapter. Pass `--mesa-root`,
`--mesa-record`, `--adapter`, `--generated` under the task's `target/`, and a new
persistent `--out` directory under primary `results/`. It links whole `libhk.a`
with its normal dependencies, C++ runtime and this staticlib. Do not add the
older standalone C-runtime archive: the Rust adapter already supplies the
canonical C runtime and Rust std. Qualification requires zero unresolved
symbols, strong capability discovery and no unprefixed private GPU OS exports.
