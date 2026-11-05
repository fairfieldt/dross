# Userspace Unix personality

This is the first executable slice of the Unix-personality extraction. `unixd`
handles `uname`, `getpid`, and `gettid`; all other calls explicitly delegate to
existing kernel handlers. Descriptor tables, VFS policy, credentials, process
relationships, ELF loading, fork/exec machinery, and signals remain in the kernel.
Kernel termination remains available even if the service fails.

Add `personality unixd` to init.conf to serve configured Linux programs through
one native server. Native programs keep their existing syscall interface.
Supervisors can instead use `sys::spawn_linux_served` to choose an endpoint and
an optional backing account. The endpoint is installed before the child runs,
is not placed in its native handle table, and survives fork and exec. `unixd`
accepts a bootstrap `hostname` value, defaulting to `dross`, so supervisors can
supply an independent UTS name for an environment. PID/TID values are still
kernel identities, not an independent Unix PID namespace.

## Boundary

`abi/src/personality.rs` defines the private wire format. Each request carries
version, syscall number, kernel-authenticated PID/TID, six register arguments,
and a fresh reply channel. No client-provided handle is forwarded. The server
can issue bounded READ/WRITE commands over that channel; the caller's kernel
thread performs the copy with its own address space loaded and the normal
mapping validation. Thus the server needs neither raw process pointers nor a
persistent process-memory capability. Copy results contain an i64 status and,
for a successful READ, the requested bytes. Invalid user memory returns -EFAULT.
A COMPLETE response supplies the raw Linux return value. Closing the per-call
channel revokes further access when the call ends.

LEGACY is allowed only before any copy command. It resumes the existing handler
on the original caller and frame; it is not a recursive RPC. Transport failures,
malformed messages, attached response handles, oversized copies, and forbidden
fallback return -EIO without running the syscall again. The transport has a
five-second whole-call deadline. Full request queues also fail with -EIO. This
transport is suitable for the currently migrated bounded calls; longer-running
calls need explicit cancellation/commit semantics before they migrate. A late
reply cannot complete a subsequent call. Server waits for individual copy
responses are bounded too.

The single server serializes its short metadata operations. It never executes
a blocking legacy call itself, so one application's legacy socket read does not
block other callers. A production server for filesystem or process operations
will need concurrent dispatch and lifecycle notifications. Ordinary signal
delivery still happens through the kernel's return path; this change does not
provide userspace asynchronous thread interruption or register control.

## Validation

From `dross/`:

```
cargo test -p dross-abi -p dross-unixd --no-default-features
cargo check -p dross --target x86_64-unknown-none
python3 user/personality-test/qemu.py --host voyage.tdf.sh --smp 1
python3 user/personality-test/qemu.py --host voyage.tdf.sh --smp 8 --legacy-init
```

Both commands passed on Voyage. Earlier served runs also passed with 4 and 8
vCPUs. `--legacy-init` leaves the configured fixture and posixtest on the original
kernel path while the native supervisor still tests the explicit server API.

The QEMU harness builds an isolated ESP locally and stages only its own directory
at `~/claude-work/userspace-unix-qemu` on the host. It uses KVM and OVMF, requires
no GPU, and saves the log under `target/personality/qemu.log`. Do not run two
instances of this harness on the same host simultaneously.

Tests cover simultaneous processes, a distinct server-owned hostname, bad and
read-only output mappings, native syscall bypass, fork/exec inheritance,
missing endpoint rights, service death, malformed replies, excessive copy size,
response handles, forbidden delegation after a copy, a stalled service, memory
READ/WRITE, and completion after the call channel has expired. The existing
29-check `posixtest` also runs through this boundary, including multithreading,
futex synchronization, descriptor passing, socket timeouts, and randomness.

## Remaining extraction

The next migration needs one coherent owner for descriptor tables, shared open
file descriptions, paths, credentials, and readiness. Moving just pathname
resolution would leave permission and inheritance decisions split across the
boundary. The existing fsd/netd protocols can remain the backing interfaces.

Fork/exec and signals additionally require capability-controlled creation of
suspended processes/threads, address-space clone/map/replace operations, stopped
register/FPU access, process lifecycle events, and atomic execution replacement.
The present transport deliberately does not pretend those interfaces exist.
