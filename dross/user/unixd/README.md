# Native Unix personality

`unixd` hosts the Linux syscall interface and Unix process model in a native
Dross process. The kernel forwards ordinary calls from supervised tasks; it does
not decode Linux syscall numbers or maintain Unix descriptors, credentials,
paths, process groups, PTYs, sockets, or signals. There is no legacy-handler
fallback for supervised tasks.

The source under `compat/linux/` contains the syscall decoder, ELF loader,
descriptor tables, VFS and filesystem/network adapters, socket ownership and
cycle collection, polling/epoll, locks, process relationships, and signal policy.
The surrounding `compat/` modules implement their mechanisms with native
capabilities. They do not call a Linux libc or another Unix personality.

## Boot and services

The normal init image starts the `unixd` module and registers its endpoint with
a System capability. Ordinary `SPAWN_LINUX` requests then go to that server.
`SPAWN_LINUX_SERVED` selects an explicit endpoint for an independent environment.
The explicit interface requires transferable image, endpoint, and optional
backing-account capabilities; returned process rights are preserved.

The daemon accepts the bootstrap handles `service`, `rootfs`, and
`resource/system`, and values `hostname` and `boot-epoch`. The root archive is
mapped read-only and indexed in userspace; immutable archive file contents are
borrowed rather than copied into the writable filesystem quota. Firmware tables
are published with their exact byte lengths. Mounted filesystem and network
services continue to use fsd/netd's existing channel protocols.

Privileged mount, network-registration, image-lookup, and publication requests
carry a real System WRITE proof capability. A reserved request number alone
never grants administrative authority. A call selects existing Unix state by its
process/thread identities only if the kernel attests the request came from its
forwarding path; any other request, and the first call of a thread not yet known
here, has its identities checked against native capability metadata from CAPTURE.

## Execution boundary

`abi/src/personality.rs` defines the transport. Every stopped caller receives a
fresh reply channel, and a forwarded call carries the caller's register context.
PERSONALITY_READ/WRITE copy bounded chunks through the native kernel with the
authority of that channel, so the daemon never dereferences a guest virtual
address and the caller stays stopped. Device memory and pages that have to be
faulted in are left to READ/WRITE commands, which the stopped caller performs
itself. CAPTURE returns the current user register context, an immutable
kernel-owned FPU snapshot, and native process/thread/account capabilities. A call
that leaves the context alone finishes with COMPLETE and a value; RESUME installs
a validated user context; REPLACE atomically installs a prepared address space and
context. User selectors and privileged flags remain under kernel control.

Initial ELF interpretation, dynamic-interpreter lookup, shebang processing,
argument/environment packing, and auxiliary-vector construction run in the
server. Native process creation, address-space mapping/copying, thread startup,
status, and termination provide the execution mechanisms. Fork inherits Unix
state in userspace; exec closes descriptors, resets signal state, and commits
the prepared image only after validation. The kernel acknowledges replacement
before a vfork parent is released. Pending signal policy then runs through a
generic return upcall against the new image.

Signal masks, dispositions, alternate stacks, pending sets, restart decisions,
alarm policy, and saved return contexts live in the daemon. Generic thread
interrupts request a supervisor upcall even for a task running without syscalls.
FPU restoration uses sealed snapshots; writable guest signal frames cannot
supply privileged execution state.

Workers wait on the service channel directly, and one call at a time wakes one
of them, preferably on the caller's CPU, where it runs as soon as the caller
blocks. Each CPU keeps a worker waiting, so one blocked Unix call coexists with
other callers. Native status watchers retain live proxy state and release it
when tasks exit, while Unix parents retain only the zombies they can reap.
Object/account charges for retained Unix resources remain tied to the guest's
backing budget; transient supervisor transport belongs to the service budget.

A call starts with a bounded acceptance deadline. PERSONALITY_NEXT taking the
request, or an ACCEPT from a server that reads the channel itself, permits a
genuinely blocking transaction to wait while the service remains alive. A private
reply channel prevents a late reply from completing another call. Service death and
malformed replies never cause a syscall to be executed again. Native termination
remains available if the supervisor fails.

## Validation

From `dross/`:

```
cargo test -p dross-abi -p dross-unixd --no-default-features
python3 user/personality-test/qemu.py --host voyage.tdf.sh --smp 4
```

The personality harness builds an isolated ESP locally and stages only
`~/claude-work/userspace-unix-qemu` on its test host. It uses CPU-only KVM/OVMF,
runs QEMU at low CPU/I/O priority, and saves its output under
`target/personality/`. Do not run two copies against the same staging directory.

It covers concurrent callers, fork/exec inheritance, malformed ELF rollback,
static and dynamic loading, TLS and dlopen, mapping/descriptor rights, failed
copies, copies that leave the caller stopped, forged requests, service failure,
expired reply channels, saved registers/FPU state, CPU upcalls, and atomic
execution replacement. It also runs the existing
29-check Rust/musl compatibility program through the userspace server.

The separate `unix/` regression harness exercises the BusyBox/Dropbear Unix and
SSH workflows. Hardware boots use the existing staging/recovery scripts and
require a gpuq lease on the selected Mac.
