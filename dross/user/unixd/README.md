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

## Cost of a forwarded call

Unixd sets `task::SUPERVISOR_LINUX` in `PROCESS_CREATE` for Linux launch and
fork. The kernel can then answer `clock_gettime` for the six time-only clocks
when it can write the result, and forwards CPU-time clocks and destinations that
need server handling. With the zero mode, every untagged call to a supervised
process reaches its supervisor, including the Linux `clock_gettime` number.
The tagged native ABI, untagged calls from unsupervised native processes and
native fault delivery continue through their respective paths.

A new unixd can boot on a kernel that ignored the sixth argument. An older
unixd on a new kernel uses generic enrollment and answers clocks via forwarding.
Ship the updated kernel and unixd together to retain accelerated clocks.

Keep the clock fast path for explicitly Linux-enrolled processes. On x86 KVM,
Go 1.27.3 resolved a prototype `__vdso_clock_gettime` via `AT_SYSINFO_EHDR`
and ran `time.Now` in about 460 ns using the native clock. Binaries issuing
`clock_gettime` directly still went through unixd, at a median of 3.65 us per
call versus 0.20 us with scoped acceleration. A replacement has to cover both
entry paths and hold up in the tailnet receive workload. Sources, commands and
measurements are in `results/supervisor-enrollment-2268/`.

A forwarded call costs a kernel entry, a switch to a worker, the work, and a switch back. Measured on the LCD Steam Deck
with `results/deck-20261105-power/ub.c`, p50, where each sample also includes the benchmark's own clock reads:

| Call | In-kernel, before this service | First unixd | Now |
|---|---|---|---|
| getpid | 0.9 us | 242 us | 21 us |
| clock_gettime | 1.0 us | 341 us | 23 us |
| pipe write+read | 2.2 us | 461 us | 38 us |
| Unix stream round trip | 10.8 us | 601 us | 70 us |
| mmap+munmap 4 KiB | 10 us | 421 us | 42 us |

`oscar-dpmcheck` frames in 15 s on the same Deck: about 8830, 1018 to 1321, and 4329 to 5427 (`ub-old`, `main-cold`, `dc-p`,
`ub-fix`). It makes about 40 calls per frame, so the remaining gap is the next thing to measure. Three real S3 cycles passed
with this path (`dc-u`). A run with the USB disk mounted failed once in three (`usb-s3-b`); its log stops at USB suspend
and the cause is not established. KVM measurements are in `results/unixd-perf-20261105/`.

A call that needs fsd also wakes it and waits, which took 89 us against 4 us under KVM (`results/selfhost-perf/ub1`). So
what can be answered here is: lseek needs the
file's size only from the end, and small reads share the 32 KiB one of them brought, until the file changes. Past a few
reads outside that, the file's memory answers them, shared by all programs reading it (`OpenFile::read_along`). This
relies on this server seeing all changes: fsd counts those native programs make, in a page it shares, read at each use. A
file ever mapped writable, whose memory can change at any time, always asks.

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
