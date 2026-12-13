# Native program interfaces

dross programs use handles to reach kernel objects and channels to reach system
services. The shared ABI is in `abi/src/lib.rs`; `user/rt/src/sys.rs` provides
Rust wrappers. Linux programs can use the same wrappers through the native syscall
namespace. The native `unixd` service supplies Linux file descriptors, executable
loading, process and signal policy over these mechanisms. The kernel forwards
enrolled processes' Linux calls to the service and validates context changes.

`unix_admin::mount` and `unix_admin::register_net` use the administrative
channel delegated for one Unix instance. Mounting at `/` switches that
instance to a filesystem server. Unixd keeps its service trees in `/dev`,
`/proc`, `/sys` and `/run`, and keeps `/tmp` in memory for a read-only root.
`spawn_linux_served` uses the instance's separate launch endpoint.

Init delegates a read-only System handle for logs, memory and task statistics,
and a channel for orderly power requests. Init or powerd owns the actual
machine transition. An explicitly delegated initctl route still supports
the root shell's forced-session policy.

The controller gives unixd the `service` and `admin` channel endpoints at
bootstrap and holds the admin peer privately. It can use `unix_admin::image`
to read an executable and its exact file length from this namespace. An
instance started with explicit endpoints can run without registering a
machine default. Closing its admin peer leaves launch and traps available.

Boot controllers can register a default for remaining compatibility clients
with `PERSONALITY_REGISTER(system, launch, admin)`. The kernel retains the
two endpoints. An older controller can omit the admin argument to select the
old System-proof wire format on the launch channel. Only that registration
mode retains the writable proof and the kernel's x86 ACPI publishing adapter.
Boot matching init and unixd binaries when updating a cohort.

The standard desktop graph starts with `unix-instance-only`. Init delegates
`unix-launch` to the desktop session and launcher, and the launcher delegates
it to Six when it supplies the hosted helper image. The explicit spawn ABI
requires READ, MAP and TRANSFER on the image and accepts a separate account
grant. A failed launch leaves the image and bootstrap with the caller.
Init gives the bundled selftest its explicit launch grant when Unix is
present. An older graph can keep default routing for its packaged binaries.
Current direct users include the developer graphics supervisor, scanout and
WGPU acceptance programs, older selftests and the legacy desktop test supervisor.
The separate RV desktop bundles declare `unix-instance-only` in
`launcher-grants`. Older RV desktop bundles with a launcher and without that
declaration retain their default route. Those packages need a matching explicit
launch grant before the default-launch ABI can retire.

`SUPERVISOR_BORROW` lends a Memory, Notification or Channel to the caller's
enrolled supervisor. The kernel stamps the sender and endpoint selection,
keeps the source handle, and passes its exact rights. Unixd selects the
descriptor type and publishes it when it delivers the result. Hosted DRM,
Six, Ethernet and the PTY adapter use this route. The runtime uses
`HANDLE_FD` when the kernel has no borrow syscall. Keep the legacy syscall
while matching older binaries are supported.

`UNIX_IMAGE` remains available to older root-image consumers and the observed
power qualification fixture. Older boot binaries use `UNIX_MOUNT` and
`UNIX_NET_REGISTER`. Boot matching kernel, init and unixd builds when
enabling explicit administration. New kernels also support older boot pairs.

`MEM_CREATE_PAGED` (`sys::mem_create_paged`) makes memory with no frames for its creator to fill
as it is touched. A fault on it, or a system call needing it, writes `u64 id, u64 cluster` to the given channel and
waits; the holder of the other end answers with `MEM_SUPPLY`: whole clusters (`PAGER_CLUSTER` bytes, or to the end) of
page-sized data, or a failure, which ends a faulting program with SIGBUS. A page has one frame from then on. DMA mapping
waits for every page it covers.

New Rust clients can use the [owned SDK](user/rt/README.md) for handle ownership,
fallible messages, mappings, typed deadlines and direct native process launch.
The low-level `sys` interface remains available for existing programs.

See [Oscar application API design](API-DESIGN.md) for the proposed Rust SDK,
language-neutral service framing, capability ownership, environment subsystems,
process launch and service discovery. This page describes the implemented kernel
interface.

Every call has the same number and arguments on every architecture. Where the
machine lacks the hardware a call needs, it fails with `NotSupported` after its
handles are checked: `IOPORT_ENABLE` off x86, and `IRQ_BIND`, `IRQ_ACK` and
`DMA_BUFFER` on x86. `BadSyscall` means only that no call has that number.

## Handles and authority

A handle names one object in the calling process and carries rights. Its integer
value has no meaning in another process. Handle zero is invalid. Treat handle
values as opaque: a closed slot can be reused for a different object.

Operations check both the object's type and the required rights. Duplicating a
handle requires `DUPLICATE` and can only retain or remove rights. The duplicate is
an independent handle to the same object. Transferring a handle requires
`TRANSFER`. Observation requires `WAIT`; it does not authorize reading messages,
changing memory or controlling a process.

Closing a handle releases that reference. Other handles, mappings and active
operations can keep the object alive. Closing one handle does not revoke every
other reference to its object. The native API has no general revocation operation.

## Memory objects and mappings

A RAM memory object owns physical backing, allocated and zeroed at creation. A
mapping grants access to a range of that object at a virtual address. Handles,
CPU mappings and DMA mappings retain their backing independently. Shared backing
is charged once to its memory account. The account survives while a charge remains.

Native CPU mappings require `MAP` and the requested access rights. On x86,
accessible native mappings include read access: write-only and execute-only
requests are rejected. A mapping records its maximum permissions so Linux
`mprotect` cannot add authority later. Splitting or inheriting a mapping preserves
that ceiling. A memory handle recovered through `VM_MEMORY` covers the mapping from
the page holding the address to the mapping's end, not the rest of the object, and
the returned offset is the address's offset in that range. It receives the mapping's
current access rights, and `TRANSFER` and `DUPLICATE` only if the handle the mapping
was made with had them. DMA permissions are checked independently for device reads
and writes.

Converting a memory handle to a Linux fd preserves its access rights. Shared
mapping and protection changes cannot add permissions. These fds refer to fixed
backing and cannot be resized. A readable source may be copied into separately
owned private writable memory; changes to that copy do not affect the source.

Closing a handle does not undo existing mappings. Unmapping native memory releases
the mapping's reference; an explicit memory object still retains its whole
allocation. Native anonymous reservations and Linux anonymous mappings can release individual unused pages. CPU and
device translations must be invalidated before released pages are reused.

`VM_CONTROL` (119) operates only on the caller's address space, without returning
a Process capability. It takes `(operation, address, length, flags)`. `RESERVE`
(2, flags zero) creates private sparse anonymous VA; a nonzero address is exact
and never replaces a mapping. `PROTECT` (1) changes access while preserving each
mapping's permission ceiling; previously reserved subranges gain demand-zero
backing. This interface rejects simultaneous write and execute. `DECOMMIT` (3,
flags zero) discards backing only from explicit native anonymous reservations,
retaining VA and permission ceilings. Delegated, device and shared-copy mappings
are rejected transactionally. Aliases retain their backing. `UNMAP` (0, flags
zero) releases a subrange. Addresses and nonzero lengths must be page aligned;
pages are 4096 bytes. Data backing is released only after translation retirement.

The new `VM_CONTROL` protection operation rejects a simultaneous WRITE|EXECUTE
request. This is an API-level check, not global physical W^X enforcement:
inherited loader/map paths and writable aliases can still expose the same backing.
A trusted image/JIT broker must control aliases and writes after publication.

`THREAD_STACK_BOUNDS` (120) writes two `u64`s, low and exclusive high, for the
current native ELF main stack or `THREAD_START` allocation. Guards are excluded.
Raw caller-owned stacks without registered bounds return `NotSupported`. These
are allocation metadata, not proof of the current SP or current mappings.

A service protocol must define when an operation stops using a shared buffer.
Sending its handle does not remove existing writable mappings. A service requiring
a stable snapshot must enforce its ownership or take a copy. A completed wait or
a timeout alone is not evidence that a device has stopped accessing a buffer.

`SYSTEM_MEMORY_INFO` (53) requires READ on a System resource. Its output is five
little-endian `u64` values: free physical bytes, committed kernel-heap bytes,
occupied kernel-heap bytes, live kernel-stack page-table bytes, and a
heap-or-stack-table reclamation-pending flag (0 or 1). The runtime exposes named fields
through `sys::system_memory_info`. Ordinary application accounts do not grant
this authority. Reading the counters allocates nothing and does not force
collection; the usual syscall-return deferred cleanup still runs.
The fields are sequential observations, not a globally atomic snapshot; collect
repeated readings after workload cleanup before comparing them. Heap occupancy
includes allocator padding and is not application payload size. Stack-table bytes
identify frames allocated for stack mappings, excluding common boot-created
kernel roots. Empty descendants are reclaimed after global translation
invalidation; the shared roots persist. The SDK's `reclaim_pending` field covers
both heap and stack-table cleanup. Table bytes do not measure stack backing.

See [Memory ownership and allocation](MEMORY.md) for accounting and reclamation
details, including ancestor budgets, overhead admission charges and demand-zero
native reservations.

## Native ELF launch

`SPAWN_NATIVE_SUPERVISED` (121) takes a pointer to `task::NativeSpawn` and its
80-byte size. Version 1 has ten `u64` fields: version, size, image handle, name
pointer, name length, optional bootstrap handle, CPU (`MAX` chooses), optional
account handle, supervisor endpoint and optional toolkit handle. Extra syscall
arguments, unknown versions/sizes, oversized handles and invalid CPU/name
arguments fail before ownership changes.
The moved bootstrap handle must differ from every borrowed image/account/endpoint/toolkit
handle; role aliasing is rejected rather than consuming a borrowed input.
`SPAWN_NATIVE` (171) takes the same request and launches the same way, but a zero
supervisor is allowed: the child is unsupervised, as with `SPAWN`.

The toolkit (`READ`) is the shared toolkit a native program may be linked against
(`desktop/tools/toolkit.py`): a program whose `Dross` notes include `TOOLKIT_NOTE`
names the toolkit's 16-byte identity, and the kernel maps the toolkit's segments,
which lie in `[TOOLKIT_BASE, TOOLKIT_END)`, into the new process beside the
program's own, after checking that the toolkit's `TOOLKIT_ID_NOTE` names the same
identity. A program that names a toolkit fails with `NotFound` when none is given
or the one given is another; one that names none ignores a toolkit given. The
toolkit's read-only segments are shared as a program's are (from a boot module's
own pages); its writable segment is each process's own copy.

The image requires `READ`, the optional account requires `WRITE`, and the
endpoint requires `READ|WRITE`. Image/account/endpoint handles remain with the
caller. Bootstrap requires `TRANSFER` and moves only on success; preparation or
thread-start failure restores its original handle. The native ELF loader and
main-stack allocation are the same as `SPAWN`. The kernel installs the retained
supervisor endpoint and the caller's service budget before publishing the first
thread. This does not deliver the endpoint to the child. The returned Process
capability owns the normal lifetime/control authority; a trusted fault broker
must keep that authority and its private sender away from the child.

## Messages

A channel has two endpoints. A write sends one complete message to the other end.
Message boundaries are preserved. Each message contains at most 64 KiB of bytes
and 64 transferred handles; each receiving queue holds at most 256 messages.

A successful write moves every supplied handle into the message. A failed write
keeps the sender's handles and numbers intact. Duplicating first lets the sender
retain a separate reference. A full queue returns `ShouldWait`; writes do not
block. Reads accept an absolute deadline. A destination buffer that is too small
returns `BufferTooSmall` without consuming the message. Callers must provide valid
output buffers; an output-address fault can consume a received message.

Already queued messages can be read after the peer closes. Once those are drained,
reads return `PeerClosed`. Readiness describes current channel state, not a promise
that another thread will leave that state unchanged until the caller acts.

Unreachable queued-capability cycles are traced and reclaimed. Reachable endpoint
transfers remain supported; the supervisor can request `channel_collect(system)`
explicitly. See [memory ownership](MEMORY.md#queued-capability-cycles).

Requests, replies, cancellation of work and shared-buffer release are service
protocols. An event subscription does not supply those protocols automatically.

## Object wait subscriptions

Create an event queue with capacity from 1 through 4096, then register conditions
on handles. The runtime provides:

| Call | Result |
|---|---|
| `event_queue_create(capacity)` | Queue handle |
| `object_subscribe(queue, source, signals, key)` | Subscription ID |
| `subscription_rearm(queue, id)` | Registration armed or an error |
| `subscription_cancel(queue, id)` | Registration removed or an error |
| `event_queue_wait(queue, deadline_ns)` | One `Event { subscription, key, observed }` or an error |
| `event_wait(queue, rearm, out, deadline_ns)` | Arms each ID in `rearm`, then fills `out` with up to 64 events; their count or an error |
| `event_post(queue, key, value)` | An event `{ 0, key, value }`, which holds a free registration's place until taken |
| `channel_signal_peer(channel, mask, bits)` | Sets `event::USER` bits on the other end, which shows them with no message |

The current waitable objects are:

| Object | Conditions |
|---|---|
| Channel | `READABLE`, `WRITABLE`, `PEER_CLOSED`, `USER` bits (a socket from netd: `SOCKET_READABLE`, `SOCKET_WRITABLE`, `SOCKET_ERROR`, `SOCKET_HANGUP`) |
| Notification | `PENDING` |
| Process or thread | `EXITED` |
| Timer | `EXPIRED` |

`dross_rt::events::Events` wraps these for one thread: see `user/rt/README.md`.

Notification observation does not clear its pending bits. Channel observation does
not consume messages. Reading one event removes that queue entry, without changing
the underlying object's condition. Services can report socket and GPU completion
events over channels or notifications.

```rust
let queue = sys::event_queue_create(16)?;
let signals = event::READABLE | event::PEER_CLOSED;
let subscription = sys::object_subscribe(queue, connection, signals, 7)?;
let ready = sys::event_queue_wait(queue, sys::after_ms(200))?;
// ready.subscription identifies this registration; ready.key is 7.
// Drain available messages, including any queued before peer closure.
if ready.observed & event::PEER_CLOSED != 0 {
    sys::subscription_cancel(queue, subscription)?;
} else {
    sys::subscription_rearm(queue, subscription)?;
}
```

Registration checks current state under the same lock used to update it. If a
requested condition is already true, an event is queued immediately. Otherwise
the registration observes subsequent updates without a registration gap.

Each registration has a stable 64-bit subscription ID and a caller-supplied key.
An event contains that ID, key and a snapshot of signal bits at enqueue time.
Another thread may change the source state before the event is read. Readiness is one-shot:
delivery disarms the registration. After dequeuing its event, rearm checks current
state again. Rearming an active registration or one with a queued event returns
`Busy`. The registration occupies its slot until cancelled, including while
disarmed. Each slot reserves room for one event, so delivery cannot overflow the
queue. Capacity exhaustion is reported when registering.
Each object also allows at most 256 active observers, and each logical source
handle allows at most 256 registrations across all queues.

Cancellation removes the registration and its queued event, and prevents future
delivery from that registration. It cannot retract an event another thread has
already dequeued. An invalid output address leaves a queued event available.

Subscriptions follow the logical source handle when it is transferred. A
duplicate has a different identity. Closing the subscribed handle cancels its
active observation but preserves an event already queued; rearm returns
`PeerClosed`. Reusing its integer slot does not attach the old subscription to the
new handle. Cancel closed or unused registrations to release their queue slots.

Queue access can be divided by rights: registration, rearm and cancellation
require `WRITE`; dequeue requires `READ | WAIT`. Observing a source requires its
`WAIT` right. Queue destruction releases registrations without retaining sources.
An operation already waiting on the queue retains it until that operation ends;
closing another reference does not cancel that wait.

## Timers

`timer_create()` returns a timer handle. `timer_arm(timer, deadline_ns)` sets a
one-shot absolute deadline on the monotonic clock. Arming clears `EXPIRED` and
replaces any previous deadline. A past deadline expires immediately. `FOREVER`
leaves the timer disarmed. `timer_cancel(timer)` disarms it and clears `EXPIRED`.
Arming and cancellation require `WRITE`; subscribing to `EXPIRED` requires `WAIT`.

Expiration sets a persistent signal. Read the queued event, then arm the timer and
rearm the subscription to use it again. Timer cancellation does not remove an
event already queued by an earlier expiration. That event is a historical signal
snapshot; use subscription cancellation when the queued event must also go away.
Closing the last timer reference cancels its pending deadline.

Timers currently have a limit of 256 objects per creating CPU. Creation reports
exhaustion; it does not allocate an unbounded timer list. Expiration uses the
tickless scheduler and bounded interrupt work, so a deadline is an earliest wake
time, not a guarantee of immediate execution.

## Parking

`park(word, expected, deadline_ns)` sleeps while a 32-bit word holds `expected`.
`unpark(word, count)` wakes up to `count` threads parked on the word, oldest first,
and returns how many. A word that doesn't hold `expected` returns `ShouldWait`. A
misaligned or unmapped address returns `InvalidArgs`. A wake can arrive with no
matching change, so check the word in a loop.

Words are identified by their physical page and offset, so threads in different
processes sharing a memory object park on the same word. The Linux futex calls use
the same mechanism. `dross_rt::sync` builds `Mutex`, `Condvar` and `channel` on it.

## Deadlines

Native waits use absolute nanoseconds on the monotonic clock returned by `CLOCK`.
`FOREVER` means no deadline. A deadline of zero performs an immediate check: ready
data wins, otherwise the wait returns `TimedOut`. Other past deadlines behave the
same way. Conversion rounds up and saturates so large deadlines cannot wrap into
earlier ones. `after_ms` also saturates instead of wrapping.

Compute a deadline once and pass it through the operation's successive waits.
Recreating a relative timeout at every retry extends the total allowed wait.
Event-queue wait timeout leaves registrations intact. Cancelling a subscription
stops observation; it does not cancel the service operation being observed.
Deadlines bound waiting, not scheduling latency or the completion time of device
work. They are not a hard real-time guarantee.

## Hardware resources

A resource handle names a range of one kind of hardware: physical addresses, I/O
ports, interrupts, the IOMMU, physical DMA or the system. `RESOURCE_SUB` derives a
narrower one with the same rights. Calls that change hardware state require
`WRITE`, including `IOPORT_ENABLE` and `SYSTEM_EXIT`.

`IOPORT_ENABLE` lets the calling process use the ports for the rest of its life.
Closing the resource handle doesn't take them back; they end when the process exits.

On x86 an interrupt resource is also an MSI quota: it allows one live `IRQ_MSI`
interrupt for each number its range covers. `IRQ_MSI` fails with `NoResources` when
they are in use; closing an interrupt handle returns its number.

## Design references

The event model draws on Fuchsia's
[object wait subscriptions](https://fuchsia.dev/reference/syscalls/object_wait_async),
[port cancellation](https://fuchsia.dev/reference/syscalls/port_cancel) and
[absolute-deadline port waits](https://fuchsia.dev/reference/syscalls/port_wait).
dross uses explicit subscription IDs and rearm operations, with event capacity
reserved at registration. These are dross contracts; it does not implement the
Zircon ABI.
