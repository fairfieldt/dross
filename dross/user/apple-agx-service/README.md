# Restricted native AGX clients

This standalone `no_std` + `alloc` crate contains a pointer-free codec and
per-connection lifetime bookkeeping. It has no transport server, GPU executor,
parameter provider, DRM sync engine, firmware structures or hardware access.
No method in this crate establishes rendering, hardware isolation or completion.
Do not admit a Mesa device until the real owner implements the required calls.

The private compatibility boundary is Mesa 26.1.6's `asahi_drm.h`, SHA256
`69fe416b7294dfec4794217bd11379effd53caff4e86010bb803f1b34bdf5e89`.
Its modern VM/BO/queue/typed-command and binary/timeline sync semantics are the
contract. The old m1n1 monolithic command-buffer ioctl is not this protocol.

## Native wrapper

Each renderer receives one explicit restricted channel. Native render-descriptor
open/dup aliases share its open-file/client realm, following the Servo private
GPU descriptor model. They do not create new service clients. Last-channel loss
quarantines the realm. Closing one alias or a CPU mapping does not close another.
Public object names are client-scoped `u32`, monotonically allocated and never
reused within that connection. Owner tickets/jobs additionally carry an internal
unique connection epoch, so they cannot cross clients or survive stale reuse.

The namespaced `dross_gpu_ioctl` adapter checks the pinned UAPI flags/padding,
copies outer user-pointer arrays and serializes the following calls. It never
forwards CPU pointers to the owner. Modern command-buffer contents are already
flat and CPU-pointer-free; GPU virtual addresses remain subject to owner checks.

| Mesa/libdrm caller | Request |
| --- | --- |
| `drmGetVersion`, platform discovery | `Hello`, with actual owner-supplied version/name/date/description/compatible |
| `drmGetCap` | `GetCap`, owner answer or real unsupported error |
| `agx_get_params`, `agx_get_time` | `GetParams`, `GetTime` |
| `agx_open_device`, close | `VmCreate`, `VmDestroy` |
| `agx_drm_bo_bind` | atomic `VmBind` batch, including unbind/single-page flags |
| `agx_bo_alloc`, `agx_bo_mmap`, `agx_bo_free` | `BoCreate`, `BoMap`, `BoClose` |
| `agx_bind_timestamps`, `agx_bo_unbind_object` | timestamp-only `ObjectBind`, `ObjectUnbind` |
| `agx_create_command_queue`, destroy | `QueueCreate`, `QueueDestroy` |
| `hk_queue.c` typed render/compute submits | `Submit` with flat command bytes and partitioned sync array |
| `hk_queue.c`, `vk_drm_syncobj.c` | sync create/destroy/reset/signal/transfer/wait/query |

`ObjectBind` is the timestamp usage with UAPI `vm_id=0`; all other usages are
unsupported in this cohort. Queue priority is low or medium. The adapter rejects
MBZ and unsupported flags before projection; absent wire fields do not authorize
discarding unknown UAPI fields. Command inspection here is structural only:
the owner must decode/validate every render/compute field, timestamp handle and
GPU address before translating it into firmware data. Attachment lists are hints,
never an exhaustive reachability or authorization list.

`GEM_MMAP_OFFSET` becomes an adapter-private opaque cookie to that client's BO
Memory. Only `BoMap` success grants ordinary Memory; mmap/munmap retain independent
mapping leases. No application receives physical addresses, private DMA or
maintenance resources, UAT table Memory, or firmware Memory. External fd/dma-buf,
host-pointer imports and placed maps are unavailable. Strong capability-only
`drmGetDevices2`/`drmGetDevice2` and their frees replace libdrm filesystem discovery.
Optional capture/debug filesystem operations fail explicitly.

Actual owner support for binary and timeline syncobjs, transfer, WAIT_FOR_SUBMIT
and WAIT_AVAILABLE is mandatory for admission. Without timelines, Mesa's internal
sync fallback uses sync-file import/export even when public fd extensions are off.
`Hello::require_mesa_contract` checks the declared feature set and pinned header;
it does not prove the owner implemented them or started the GPU.

## Transport shape

The little-endian header is 32 bytes (`AGXC`, version 1, opcode, request ID, body
length, signed status, transport flags and zero reserved word). Request IDs are
nonzero and unique per connection; concurrent RPCs may arrive out of numeric
order. There is no client-ID selector or privileged maintenance operation.

Every request transfers a fresh reply Channel with WRITE authority. This keeps
one waiting ioctl from holding a global connection mutex that would block a
different thread's signal. Inline messages contain header and body. Bodies larger
than the native 64 KiB message limit use a second READ/MAP Memory attachment and
send only the header on the channel. The owner validates actual kernel object
types/rights/counts and copies the exact bounded body once before decoding.
A read-only handle does not imply immutable backing: the sender may retain a
writable alias. No later validation/execution rereads the request Memory.

Replies are inline. Only successful `BoMap` replies transfer one ordinary BO
Memory. Error replies have negative status, no body and no attachments. Submit
success is backend acceptance, not completion. Timeout, closed reply channel or
missing reply cannot establish that a request was unpublished.
An actual service sync-wait expiration returns DRM `-ETIME` (62), which Mesa maps
to `VK_TIMEOUT`. A transport timeout is connection loss with unknown publication,
not that service result and not a cancellation/completion proof.

`wire::encode_request` returns `Encoded { header, body }`;
`Encoded::channel_bytes()` returns header+inline body or header only.
`decode_request(channel, copied_memory)` requires the corresponding exact shape.
`Header::attachment_count()` specifies the expected number. Native wrappers,
not this host codec, verify real capability types and rights.

## Lifetime core

`Client<R>` stores owner-side resource leases. `R::drop` must not reclaim DMA
backing; the kernel's pin and the owner's explicit quiescent-reclaim path remain
separate. Publication errors return the real backend lease for rollback.
The `owner_*` methods are private-owner integration points, not wire operations.

Prepare a binding mutation before touching hardware. Its ticket reserves the VM
and retains proposed BOs. New submissions cannot enter that VM until the owner
commits the real UAT update and invalidation, or cancels before any publication.
Every prepared/running/unknown job blocks bind, unbind and VM destruction.
This freezes the entire reachable mapping set, including shader accesses omitted
from attachment hints. A submission reserves job ownership before publication
and retains its immutable command snapshot, queue, VM, every bound BO and all
client timestamp bindings. Queue and special-object teardown are ticketed too.

`BoClose` removes its public name while retaining backing. The owner must apply
deferred unbind through the ticket path; new work on a VM with a closed BO still
bound is Busy. Only an applied unbind and genuine completion permit closed-BO
reclamation. CPU map/handle references can outlive that hardware retirement.

Sync point resolution belongs to the real binary/timeline backend. The core
captures owner-resolved payload leases, including old versions across reset,
destroy and transfer. It does not compute wait/query results or emulate signaling.
Host signal/transfer/reset cannot call private job retirement. Only checked owner
completion releases a running job. Fault/unknown publication and channel loss
quarantine references; the owner must prove quiescence/reset and remove mappings
before `owner_release_after_quiescence`. No client packet can supply that proof.

The operational owner still needs a real sync engine, full typed-command/VA
validation, cache/coherency handling, UAT/backend transactions, finite hardware
waits and completion/error handling. A real server must bound total clients and
fund its metadata. None is replaced by successful placeholder replies here.

## First-cohort bounds

- A control body is at most 1 MiB, with at most 4096 bind/sync array entries.
- At most 64 hardware commands match Honeykrisp's current batch ceiling;
  synthetic attachment lists contain at most 64 entries. Owner-advertised actual
  limits must be no larger and are checked again by the lifetime core.
- Each client has at most 4096 live/retained object records and 4096 total VM
  mappings, 64 outstanding jobs, and 16 MiB retained command/lease metadata budget.
- BO byte sizes are checked nonzero `u64` with 16 KiB rounding. They are not
  limited by the control-body or individual physical-chunk size. The explicit
  owner/client allocation budget decides admission, including 128/256 MiB wgpu
  blocks. The current early private-pin pool is still 64 MiB until a backed BO
  allocator and larger fixed budget are qualified. Large BOs may compose several
  owned pin chunks; no memory-hint workaround or app API change is required.

These are resource/codec bounds, not claims about firmware throughput or supported
graphics versions. GetParams/Hello must report actual operational capabilities.

## Checks

```sh
cargo test --locked --offline --manifest-path dross/user/apple-agx-service/Cargo.toml \
  --target-dir target/apple-agx-service-check/cargo
python3 dross/user/apple-agx-service/tools/check-mesa.py \
  --mesa /absolute/path/to/mesa-26.1.6 \
  --work target/apple-agx-service-check/mesa-fixture \
  --evidence /absolute/path/to/results/agx-service/mesa-fixture
```

The second check compiles a host C fixture against the actual pinned header and
compares its bind/sync/typed-command bytes with the Rust projection. It does not
run a GPU command. Host tests cover codec bounds, attachment shapes, cross-client
and stale IDs, immutable snapshots, mutation/job exclusion, publication
rollback, sync payload retention and fault/unknown custody. They are not hardware
execution, isolation enforcement or conformance evidence. Native descriptor aliases
and mapping leases are tested by the single integrated `toolchain/native-agx`
adapter implementation; this crate does not duplicate that table.
