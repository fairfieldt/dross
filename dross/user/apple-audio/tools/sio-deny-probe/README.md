# Fixed SID2 deny probe

This is a companion proposal to wrapper `c8b4d01d4f2b636544ac7d34fe98f51038420339`.
Its29 wrapper payloads remain unchanged. Only this new tools/sio-deny-probe slice
is added. Production kernel365f9a44 and its ABI/RT stay untouched.

The physical entry point accepts the exact existing
`@hardware/apple-sio-admac-deny` descriptor as `descriptor`, an existing init
ready channel as `ready`, `%cpu=0`, and init's program/boot-epoch values. An unused
pcid connection, if init supplies it, is retained without use. Unknown/duplicate
metadata, zero/aliased attachments and a changed capsule are refused. The literal
capsule must match the frozen kernel bootstrap. No new role or hardware grant is
created. Descriptor rights must be READ|WAIT|TRANSFER. The one deny Resource must
have OBJECT_INFO `[8,READ|WRITE|TRANSFER,1,12,0,0x81120200]`; after one CLAIM its
rights must be READ|WRITE. The kernel is the final CPU0/identity authority.

The client calls the frozen RT's typed118 wrappers. It checks epoch1, exact
metadata, monotonic kernel/client times and one unextended kernel1s deadline,
with an additional conservative deadline from immediately before CLAIM. It
performs at most4096 ADVANCE/QUERY pairs, validates each phase transition and
attempted-store flag, and stops on every error/late reply. Successful waiting
phases may advance again; failed calls are never retried. The first complete
before image must remain identical. The independent54-word audit allows exactly
TCR2→0, ENABLE→4 and TLB command→0x102, with every other word preserved; it also
checks the four exact PARAMS, power/AP88/off-ADMA and root/lock/error preconditions.

Only after an on-time DenyRetained reply and successful full audit does it send
`sid2-denied` once on the existing ready channel. This is completion reporting,
not wake or power authority. Channel delivery/report logging is outside the
completed transaction; the existing CHANNEL_WRITE ABI supplies no atomic deadline
admission or delivery bound. The logged verified timestamp and snapshot deadline
are the timing evidence. A failed ready write leaves the process parked and does
not repeat any118 call or retry notification. A readiness message must never be
interpreted as a lease for later power-on.

Every outcome emits one bounded result line, at most one snapshot header and six
18-word raw lines, then parks forever retaining its entire handle table. There
is no close, duplicate, transfer, map, DMA, codec, clock-control, ADMAC, PMGR, wake
or AP88 action. Ordinary CLOCK/YIELD/PARK/log/metadata/channel operations are the
only other syscalls. Bootstrap/descriptor/ready/unused pcid handles remain open.
No exporter, filesystem, source mode switch or high profile is involved. A
synchronous stalled syscall cannot be cancelled by userspace; the root-owned
watchdog/recovery plan remains necessary. Process death remains covered by the
separate retained kernel wrapper, not a client stop/drain receipt.

After root reviews and integrates the wrapper and builds a source-matched normal
image, composition can use existing init syntax (after retained PMGR/pinctrl
readiness and watchdog startup):

```
channel sio-deny-ready
native apple-sio-admac-deny-probe @hardware/apple-sio-admac-deny=descriptor @sio-deny-ready=ready %cpu=0
require sio-deny-ready 3000 736964322d64656e696564
```

Root must reconcile the independent782/AIC proposal before combined adoption.
No physical packet may use the current normal365/build9 image for this probe:
that image intentionally has no118. A native denied result still permits no
power/clock/codec/DMA/high action and proves no DMA drain or physical mute.

## CPU qualification

check.py requires fresh --work under this projection's target/, persistent
--evidence, the immutable --wrapper-handoff, root's --normal-handoff build9 and
--repo naming the shared worktree. It binds all29 wrapper hashes before/after,
new client/ABI/RT sources, bootstrap literal and the readonly normal image.
It runs ten host tests, four source controls that must fail assertions, builds
and inspects the static A64 physical ELF, then runs a separate CPU-only binary
on4 QEMU/HVF CPUs with the existing normal365/build9 kernel and init.

The CPU-only binary accepts no attached capability, calls actual SVC118 only to
observe exact BadSyscall failures from that old normal kernel, and labels every
successful118 reply explicitly modeled. The same client exercises model success,
late/error/retention paths there. It never receives a SID2 descriptor or raw
hardware. Its separate name `sio-deny-probe-cpu-only` must never appear in a
physical packet. Conversely, the physical entry point has no model/profile flag
and is not included in the CPU packet. CPU success does not qualify an actual118
handler, device writes, timing, retained power or native audio admission.

Preserve primary logs and source in Git. Delete consumed Cargo/CPU bundle/ELF
outputs. Retain at most the physical compact for root's later reviewed
composition; it must be rebuilt if the integrated ABI/RT/source changes.

The independent preimage validator requires word16 (DART ERROR_MASK/ERROR_DISABLE)
to equal zero. It refuses inherited reporting masks without attempting to repair
them. A quiet AIC level cannot substitute for this prerequisite.
