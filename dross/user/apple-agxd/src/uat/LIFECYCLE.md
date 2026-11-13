# AGX stable ownership and terminal-reset qualification


## Stable live ownership qualification

A connection alone does not bound tables: native-agx `Files::open` retains the
same Connection Arc while each File tracks fresh VM names. Multiple VM creates
within that connection still allocate fresh roots/dummies. `dup` aliases one
File; it does not convert VM destroy/create into a stable VM lifetime. Keeping
an application VkDevice and its VM alive can avoid those creates, but changing
the frontend's VkDevice lifetime requires an application-specific consumer and
end-to-end qualification. No retired physical root is pooled here.

`client-vm-check` now includes 16 idle cycles inside the same published VM,
between the original explicit alias retirement and final `retire_vm`. Each
cycle imports a fresh composed BO, maps/unmaps the already warmed application
range, reclaims only the explicitly retired BO, allocates and retires Cached
firmware metadata through real FWCtl/state2, and requires unchanged table count
and retained allocation bytes. The device-operation vote remains held. Failure
uses the probe's existing retained-epoch path. Root must run this candidate on
native hardware; the CPU checks do not qualify this sequence on hardware.

The RAM-table model holds one actual table tree across 1,024 cached rebinds.
It requires the exact FWCtl consumer/state2 before each removal, verifies a
separate root at the same VA remains unchanged, and checks every physical table
address stays constant. A separate sparse-range control demonstrates that one
live VM still grows by a table for each newly visited 32 MiB leaf-table range;
leaf removal does not free that table. The previous 1,024-row ledger stress
recreated its FakeIo for each iteration and therefore did not prove stable
physical-table count. These tests distinguish a bounded warmed VA envelope
from arbitrary sparse-VA use or device-lifetime churn.

Next native probe: run the existing authenticated T8112/13.5
`%mode=client-vm-check` profile with this source and capture all stable-VM cycle
lines plus final verification. Require identical slot, table count and owned
bytes across the 16 cycles and successful ordinary final retirement. This is
an idle mapping/metadata probe with no GPU jobs, not proof of repeated rendering
or safe retired-table reuse. The next executed-work comparison must keep one
application device/VM alive over the same render/resize workload and compare
its table-count trajectory with the established fresh-device cycle workload.
Do not change production device caching based on the idle result.

## Terminal retained-custody boundary still missing

`init::drain_graphics` refuses a serving AGX owner before stopping any desktop
owner. Its ordinary `stop` bridge may reply Busy and continue, so it must retain
that early refusal. `owner_service` polls live work and retires already lost
realms; it has no private whole-epoch terminal seal endpoint. Calling the
Broker's per-realm release is destructive (`lose` precedes verification), so
it cannot implement a reversible whole-owner preflight.

The source-backed terminal shape is powerd's private one-use `restart` protocol:
its Coordinator retains backend custody after publication and parks after every
terminal outcome; init's supervisor seals Process authority independently of
startup handles. Its current inventory explicitly blocks AGX and permits only
the closed RAM-only graph. Those restrictions remain unchanged here.

A desktop extension must meet all of these contracts before wiring it:

1. Ordinary stop performs no destructive preparation when whole-owner stop is
   unsupported. Only a distinct private, authenticated terminal request can
   cross the irreversible boundary; no application packet or ordinary stop may
   select it.
2. Init records irreversible terminal state and retains the complete process/
   resource inventory before the first admission seal, disconnect or app stop.
   Every error, timeout and control-peer loss after that point parks the terminal
   epoch. It never returns to the desktop loop, retries admission, releases
   custody, or reports ordinary shutdown success.
3. AGX seals all factory/child admission and new device mutations while retaining
   accepted jobs, replies, queues, all VM roots and private allocations, Graph,
   RTKit and the borrowed Preflight/PPL/UAT views. Bounded progress of accepted
   jobs may continue; a deadline or last stamp never manufactures completion.
   A seal receipt means retained custody, not firmware stop or DMA quiescence.
4. Every other DMA/storage/filesystem owner needs an explicit retained terminal
   disposition before reset. The three-process supervisor inventory is not a
   desktop inventory. Init must not drop Process authority on a partial reply.
5. Native qualification must prove that the chosen SMC command actually resets
   the entire relevant SoC/ASC/GPU/PPL/UAT domain and memory epoch. Command
   acknowledgement or CPU reboot is insufficient. Test reset failure without
   watchdog fallback: after an injected missing/failed acknowledgement, the
   old epoch must remain sealed with all pins/graphs/processes retained and no
   normal desktop or public control progress. Root owns this hardware gate.

The practical terminal next probe is to finish Root's watchdog-free minimal
SMC global-reset coverage before broadening inventory. Follow with CPU fault
injection at every seal/send/reply/reset boundary in the actual init/powerd/AGX
integration, asserting that only pre-commit refusal can resume. No terminal
runtime switch or partial AGXSTOP implementation is introduced by this candidate.
Neither successful dynamic retirement nor the allocation ceiling resolves any
of these missing whole-system handoff/reset proofs.


## Physical child-table relocation is not leaf reuse

A potential same-live-VM optimization would detach an empty L3 table from a
previously visited 32 MiB region and attach it to a newly visited region. This
is a parent-descriptor mutation, unlike the existing same-VA leaf replacement.
`Tables::edit_runs` clears verified leaves and `Retirement` completes TLBI, but
neither clears the parent descriptor. `TablePage` records a physical address and
level, not a per-VM detached-table receipt or exact parent-edge lifetime.
There is currently no detached table pool or protocol proof for one.

The kernel's actual maintenance operation is DSB SY / VMALLE1OS / DSB SY / ISB
(`platform/aarch64/gpu.rs::invalidate_translation`). The pinned source documents
this for translation publication, unmapping and ASID rebinding. Applying it to
parent-edge retirement/reparenting requires an exact source/hardware contract:
all leaf leases and Cached FWCtl/state2 references retired; exact same live VM
and exclusive mutation gate; all 2,048 child words proven empty; exact old
parent word broken and cleaned; complete outer-shareable walk-cache invalidation
that also drains outstanding GPU/PPL walks; no ASC/firmware actor may republish
or retain the old path; only then may the table receive a new parent. Every
uncertain store/clean/TLBI result must quarantine both edges and the table.
A successful leaf TLBI while its parent remains linked supplies none of the
missing parent-break receipt. Current ASC-slot retirement refusal is unchanged.

No available native evidence demonstrates this parent-break/reparent contract.
A CPU model alone cannot establish the GPU/PPL walk-cache behavior. Do not pool
physical tables based on the warmed-VA test. The existing safe strategy is to
retain one live VM and reuse a warmed VA envelope through the complete existing
unmap proof; arbitrary sparse VAs and destroyed/recreated VM incarnations are
outside that envelope. No new reuse policy is adopted here.

## Module packet preparation for Root

`tools/prepare-stable-vm.py --work target/NAME --evidence RESULTS/NAME` builds
only this checkout's `apple-agxd`, offline and locked, validates a static AArch64
ELF with file-backed executable entry and no W+X/dynamic segments, compacts it
with the existing module tool, and emits `packet/apple-agxd.elf` plus the exact
one-line `init.conf.fragment`. It records source hashes, command, compiler,
artifact lengths/hashes, unchanged sources and consumed Cargo cleanup. The
packet has no kernel, firmware data, entropy, base configuration or boot bundle.
Root must insert its module and fragment into a separately checked compatible
T8112/13.5 configuration with no other AGX owner. Existing long-session,
shutdown, watchdog and reset gates are not widened by this packet. The final
consumer is Root's native qualification; delete the packet after that consumer.
