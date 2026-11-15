# adrenod: the OnePlus 6/6T GPU service

adrenod is the only owner of the Adreno 630. Programs never touch the GPU's registers, firmware or DMA domain:
each gets a renderer connection to adrenod, and runs Mesa's Turnip in the `vulkan-turnip` driver module
(`toolchain/driver-module/DESIGN.md`), whose transport is this protocol. It plays the part agxd plays on the M2 and
gpud on the Mac Pro and Deck.

Today Turnip links the owner itself (`toolchain/native-turnip/src/owner.rs`): one program starts the GMU, runs the
signed PAS13 ZAP, loads the SQE, and is then the only program that can use the GPU, under a finite image's
watchdog. adrenod takes that owner code as it is and serves it. It replaces the single-program route on
phone/gpu-shell (d7865a44, which grants the GPU's raw resources to oscar-session and adds per-board
`--gpu`/`--cpu` switches): nothing builds on that branch.

## The seam

Turnip already reaches its owner through eight C functions, and keeps them:

| Function | Message | Reply |
| --- | --- | --- |
| `dross_adreno_status()` | `Status` | 0 or `-ENODEV` |
| `dross_adreno_query(Info*)` | `Query` | `Info` (48 bytes: chip id, GMEM, client aperture) |
| `dross_adreno_bo_alloc(bytes, readonly, Bo*)` | `BoAlloc { bytes, readonly }` | `Bo { id, bytes, iova }` and the buffer's Memory |
| `dross_adreno_bo_retire(id)` | `BoRetire { id }` | status |
| `dross_adreno_submit(Ib*, count, receipt*)` | `Submit { ibs: [Ib; ≤ 32] }` | receipt, after the fence |
| `dross_adreno_wait(receipt, timeout)` | (none) | answered in the client: a receipt is a finished job |
| `dross_adreno_timestamp(u64*)` | `Timestamp` | the CP's always-on counter |
| `dross_adreno_now_ns()` | (none) | the client's own clock |

In the module, these functions are a client of the renderer connection; in adrenod, the owner code that
implements them now runs behind it. Turnip does not change.

## Connections

Init starts adrenod with the GPU's grants (MMIO, the SMMU domain, the ZAP authority, the GMU and SQE firmware,
cmd-db, the chip id, the GPU power lease) and keeps the factory end of its channel. A program granted `@+adreno=gpu`
gets a factory end; `dross_rt::protocol::gpu::connect` (CONNECT, op 11) gives it a renderer connection, exactly as
with agxd, so the launcher, `gpu::connections` and the session work unchanged. A connection is admitted only once
the GPU has passed the owner's start-up write/fence/readback.

## Buffers

A buffer is one `dma_memory_nc_create` Memory (Normal non-cacheable), DMA-mapped into the GPU at an address in the
client aperture. adrenod keeps the Memory and its GPU mapping; the client gets a duplicate without TRANSFER or
DUPLICATE, maps it, and writes commands and data through it as Turnip does now. Each buffer belongs to the
connection that allocated it, and an `Ib` may name only that connection's live buffers.

Submissions are synchronous: adrenod replies after the GPU's fence. So when a connection closes, nothing of it is
in flight, and adrenod retires all its buffers then. A process that ends can't leave the GPU reaching freed memory.

## Scheduling and hangs

One ring, one request at a time across all connections, in arrival order. Each submission's fence wait has a
deadline well under the A630's hang detection (the same rule as amdgpu's 2 s in AGENTS.md). A missed deadline
quarantines the GPU: every connection gets `-ENODEV` (Vulkan device lost), adrenod halts the CP, takes the GMU
through slumber and reset, starts it again, and admits new connections. Programs reconnect through their factory
(`gpu-factory`, as windowd-gpu does with agxd).

## Limits

- **One GPU address space.** The A630 runs every connection's command buffers in one SMMU context, and PM4 can
  address all of it. Connections are for system programs (the window server, the launcher's apps), not untrusted
  code, until each connection gets its own page table (the CP can switch TTBRs between submissions).
- **Memory.** The client aperture is 24 MiB, inside the kernel's 32 MiB non-cacheable pool, sized for one
  full-screen client (the 1080×2280 image and linear copy take 19.9 MB). A window server and an app together need
  more; the pool and aperture grow before a second GPU client runs.

## ZAP once per boot

The kernel lets the signed PAS13 ZAP shader be authenticated once per boot (`qcom_pas.rs`: `Busy` after it).
adrenod needs no second one: as Linux's a6xx driver does, a GPU that comes back after a GMU reset, a recovery or a
restart re-enters secure mode with the SCM call that resumes the already-loaded ZAP (`SCM_GPU_ZAP_SHADER_RESUME`).
The kernel gains that one operation, allowed only once the ZAP is authenticated; the once-per-boot rule stays.

## Restarting

AGENTS.md requires a service to restart on a running phone. The GPU power profile doesn't pass to a new process the
way UFS, USB and Bluetooth leases do, so a restart is a handoff: the old adrenod refuses new work, finishes the
submission in hand (none is ever queued), tells every connection the device is lost, halts the CP and puts the GMU
to slumber, then passes its grants and power lease to the new process through init's restart path
(phone/driver-restart df27a0bb's service mechanism; the kernel deliberately doesn't pass the GPU's lease on by
itself the way it does UFS, USB and Bluetooth). The new one starts the GMU from the beginning and resumes the ZAP.
Clients reconnect through their factory.

The GPU's SMMU domain goes with the grants, through the kernel's one mechanism for that, the kept domain
(phone/driver-restart-2 f95a1921, DRIVER-RESTART.md "Qualcomm SMMU (phones), kept domain"). A clean restart
passes the domain handle to the next run, with the CP halted and the GMU in slumber. For a restart after adrenod
crashed, the Adreno masters join smmu.rs `kept`, and `master_quiescent` gets an Adreno proof read only from
registers the kernel trusts (GX/CX power state and a halted CP are the candidates); the next adrenod, holding the
GPU's power lease, then takes the domain over. That comes after the clean handoff works on a phone.

## The GPU's power in the kernel

`qcom_gpu_power.rs` (syscall 152) keeps the GX rail and the GPU clock controller's start-up in the kernel, as a
fixed profile: no syscall takes an address, rate or voltage. Part of that is mechanism and belongs there: the APSS
RSC has one owner, the kernel, so every RPMh vote goes through it. The rest is the A630's own sequence (GPUCC
writes, holding a fresh GMU) and is device policy; it can move to adrenod with a GPUCC grant once adrenod runs,
leaving the kernel the vote for a leased cmd-db resource. Not a blocker for adrenod.

## One build for every GPU

With `vulkan-turnip`, the Cargo feature `turnip` (`toolchain/native-vulkan`, `desktop/gpu`) goes: phones load the
module they are granted, like the M2 and the Mac Pro, and the GPU route is the running system's, not the build's.

## Steps

1. The protocol (`adrenod-protocol`), a server loop over a backend trait, and a fake backend; VM tests for
   admission, many connections, buffer ownership, `Ib` checks, retirement on close, a missed deadline.
2. `vulkan-turnip`: the Turnip/IR3 archives (`driver/adreno630/tools/build-turnip.py`) and the client transport, in
   `toolchain/vulkan-module`; the module check and a Vulkan instance in the VM against the fake backend.
3. adrenod on the real owner, in #2057's phone image (apps/one-graph-phone), the window server as its first
   client; on the 6T in #2020's slots. Then the aperture and pool.
4. The restart handoff and the ZAP resume.
5. Remove the `turnip` feature and native-turnip's in-process route.
6. A page table per connection; the A630 power sequence out of the kernel.
