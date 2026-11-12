# Native cold deny-only admission

The distinct exact `PcieColdDeny` Resource and syscall122 admit a trusted
native owner through the same one-use Group as legacy CREATE/MAP. This API
returns no Domain, MAP, MMIO, IRQ, endpoint or vendor-core control. Broadcom
CR4/D11/reset, RAM discovery and firmware remain trusted userspace work for a
later patch. Applications receive no factory or hardware grant.

The prerequisite boundary and clock-return work is recorded in
`results/apple-m2/20261110-preflight/wifi-cold-native-bridge/`; this admission
patch's evidence is `results/apple-m2/20261110-preflight/wifi-cold-native-admission/`.
The legacy CREATE/MAP and retained-topology caller remains unchanged.

## Existing interfaces

The profile6 link capsule supplies six fixed pages, including read-only BAR0.
It is trusted native-driver authority. Applications receive no such capsule.
The separate SocDma capsule enters `DMA_DOMAIN_CREATE`, producing a Domain
with MAP rights and an intrinsic kernel budget. It cannot represent DenyOnly.
`Caller::Mapped` and public topology captures are software history; neither is
current DART/fault authority. The same `owner::Group` arbitrates cold versus
legacy ownership once per boot, using exact Process allocation and epoch1.

The legacy native fault controller has SID0 containment stores. Reusing it
would disable only SID0 and discard the all-stream deny policy. The native
backend formerly also lacked the cold store surface, serialized all-stream
closure, and masked source-level observation. Those are implemented here as
separate cold hooks; the old store and fault paths remain separate.

## Bound context and deadline

Only the kernel cold policy constructs `ColdContext`, after its original full
config, capabilities, geometry, protection/error-mask, RID/MSI and inactive
all-stream snapshots. The context carries exact owner, epoch, original
absolute deadline and the complete retained RID array. The native wrapper
checks the actual current Process Arc, epoch1, and Process.dying. It also
checks the permanent PCIe registry reservation before binding the controller.
The witness is published under the existing registry lock after exclusion;
all later conflicting registration/lookup stays refused. Cold admission reads
that permanent witness without taking the legacy ISR's registry lock.
No Process lookup, registry lock, usercopy or allocation occurs
under the cold commit gate; it checks the retained Process's dying flag.

Deadline origin is an explicit trusted-owner assumption: the private native
Engine must pass its unchanged original deadline. Kernel code does not attest
which Rust constructor produced the timestamp. Admission refuses expired or
more-than-2s remaining budgets. Every cold action uses that same deadline;
there is no implicit OPEN, renewal or new firmware-handshake budget.

The policy's latest observed clock value also crosses each native hook as a
monotonic lower bound. The native controller retains the maximum of its own
history and that bound, so it cannot miss a regression merely because its
previous short-gate operation finished before the policy's later reads.
Deadline and owner/epoch mismatches cannot renew or replace the bound attempt.
Every successful prepare, commit and finish hook returns its latest checked
clock watermark. The policy merges that value before any following access or
success publication, so a return-side regression above the older input floor
cannot escape detection. Cold validity checks also consult the cold controller,
independently of the legacy SID0 controller's closure state.

## Serialized deny-only writes

`cold_boundary::Controller` owns an IRQ/FIQ-save gate distinct from the legacy
SID0 controller. Its only write sequence is exactly the existing 49 cold
operations: sixteen TCR0/flush pairs, enable all sixteen blocked streams,
then sixteen flushes. It accepts no root, PTE, bypass/remap TCR, stream-disable,
error clear, endpoint, BME, MSI, RID, reset or vendor-core operation.

Each commit checks current power, link/reset/clock status, fixed function IDs
and commands, BAR/windows/bus numbers, port MSI fields, the bound RID array,
exact J413 parameters, protection/error mask, valid error status, TLB readiness,
all sixteen TCR/TTBR words and the enable mask. The original policy's full
snapshots and checks remain in place. Before enable, every stream must already
be blocked and flushed; after the full sequence, a final native guard must
observe all streams enabled with TCR0 and TTBR0. Only then can the policy
finish in DenyOnly. No conversion to a MAP-capable View exists.

The gate has 134 fixed register reads per guard, plus bounded AIC-level and
clock checks before/after each read. It does not allocate, scan capability
lists, poll BUSY, log, look up Process/handles, or take the Engine lock.
The existing outer policy owns finite flush polling. These are source
operation bounds, not measured native latency or a bound on an MMIO stall.

## Fault observation and closure

`aic_pcie::PcieFaultSources` checks the geometry and complete two-word extent
of the existing single-die AICv2 mapping. It reads HW_STATE for reserved
781/782/793..824 without reading the event-pop register, ACK, unmask or arm.
Aurora `fc0a069587a6588426d9d9a87b6ad45389ef629d`
`drivers/irqchip/irq-apple-aic.c` documents that layout; fetched SHA256 is
`2895676d6f5407a72fef8f98d2673e2c124785fa6f9fe565ef334b671494aede`.
The view observes levels, not a history of arbitrarily short pulses. Physical
requester/reset coverage, error-latch behavior and AIC timing remain unproved.

Cold polling can latch an early event before any DART/config read. Once bound,
every short-gate read/store checks masked levels and the original clock. The
normal guards also inspect the valid DART error and mask. Process death,
external AIC scope poison, observed fault, returned I/O error, clock failure or
guard drift closes the controller permanently. The native Group cold callbacks
poison the reserved scope and close this controller; they never use legacy
SID0 stream-disable containment. Close/event paths issue no DART cleanup store.

Evidence is preallocated: first source/event timestamp plus a cached valid
prefix of error/FAR/protection/enable/TLB and all sixteen TCR/TTBR observations.
These are the last normal guard's cached samples, not fresh fault-time reads.
No capture completion, persistence across reset or physical DMA-stop claim is
made. A closed controller retains all state and refuses further cold actions.

Controller closure linearizes when its gate is acquired and the closed state
is set; AIC scope-poison time is not that linearization point. A commit already
admitted inside the gate may issue or complete its stronger deny store while
another CPU has poisoned the scope and waits for that gate. A post-store check
can also observe the poison and close before releasing the gate. No later cold
action is issued after controller closure. This does not serialize the physical
instant a fault arises with a store instruction. CPU models
exercise this boundary; they do not prove physical interrupt/requester coverage.
Synchronous native aborts or stalled MMIO may prevent a normal return.

## Native factory and lifetime

Bootstrap emits one direct `hardware/apple-pcie-cold-deny` Resource with exact
scope0x81120002, subtype13, size1 and READ|WRITE|TRANSFER. It has no DUPLICATE or
MAP rights; RESOURCE_SUB refuses it. Static init consumes it with `@!`; its
existing routing function removes every raw alias before transfer and never
restores aliases after a failed spawn. No capsule channel or ambient discovery
is needed. Only the trusted native probe is assigned this factory.

`BEGIN` carries the trusted Engine's latest unchanged checked timestamp in
operand6. The kernel compares its first clock sample against that floor before
any device MMIO; it never starts a fresh history below the user guard. BEGIN
returns the final checked kernel watermark, not epoch1. The fixed epoch is
known from the exact ABI. Both user entry paths merge the returned watermark
into their existing ClockGuard before any clock read, access or publication;
a later healthy CHECK cannot erase a bad return sample.

`BEGIN` strips TRANSFER on the actual slot before publishing the exact
Process Arc, Resource Arc, slot and original deadline. The factory attempts
once; a failed or consumed admission cannot retry or turn into a map-capable
view. The kernel checks the actual current syscall Process. Epoch1, Process,
Resource and slot must all match for subsequent operations. Handle removal
permanently cancels admission, including a removal before Group owner
publication; the Group checks cancellation after publication before any I/O.
Later removal closes the exact cold lease/controller. Process death uses the
existing Group hook and per-action dying checks. No closure releases deny
configuration or retained metadata. An unconsumed factory owns no hardware;
dropping that unique grant does not disturb an independent legacy owner.

`CHECK` enforces the unchanged deadline and cold closure and returns the latest
checked clock watermark. The private user Engine merges it before its return
clock check or success publication. This is a software observation, not a
physical requester, DMA-stop, reset or drain receipt.

`INFO`, indexed `WORD` and `FAULT` return cached diagnostics without hardware
access, including after timeout/closure/failure. WORD enumerates the complete
successful policy before/after config manifests, raw geometry/protection/error/
TLB/MSI samples, all64 RID words and all16 TCR/TTBR plus enable words.
The raw fields reuse already checked reads; masked invalid residues are kept
as observed, with no extra MMIO read or invented zero. FAULT exposes the first observed source/time and
the controller's last sampled valid raw prefix. A completed cached snapshot
is not current hardware authority. Partial failure may have no complete
snapshot, and no fault-time register read is invented.

## Explicit qualification command

Build `pcid --bin apple-pcie-deny` for A64 and include it in the trusted minimal
bundle. Static init selection is explicit:

```
native apple-pcie-deny @!hardware/apple-pcie-cold-deny=deny
```

The hardware-ready prepared-link mode reuses the established link/AP166,
PHY, BAR sizing/placement and chip-identification sequence with an explicit
mode and disjoint factory role:

```
native apple-pcie-link %mode=cold-deny @hardware/apple-pcie-link=hardware @!hardware/apple-pcie-cold-deny=deny @pmgrwifi=pmgr @pinctrlreset=pinctrl @smcradio=radio
```

Do not pass `hardware/apple-pcie-dma`. Supplying both authorities, an unknown
mode, missing cold mode, or a cold mode with only legacy DMA is refused.
Immediately after this same Engine's chip identification, `establish_cold_deny`
requires its original deadline, private chip receipt and untouched mapping
state, repeats the existing full config/RID/MSI/selector/chip/power guards,
and invokes BEGIN instead of CREATE. The cold phase blocks later MAP or
reentry. Native also stores no legacy DMA caller in this mode, so its legacy
prepare/CREATE/MAP methods refuse even an accidental call. No new Broadcom
watchdog, CR4/D11, passive/reset, RAM, firmware or RF operation is added.
Its current source-qualified link setup authority stays in this trusted
Process; no application gets the factory or prepared-link pages/endpoints.
It prints cached evidence and parks, retaining its original owner/resources.

The factory-only `apple-pcie-deny` probe receives only that factory. It constructs the existing pcid link
Engine, establishes one original <=2s deadline, calls native BEGIN and CHECK,
prints cached full snapshots/fault evidence, then parks. It performs no link,
endpoint, reset, power, clock, BAR, selector, firmware or radio operation.
Kernel admission requires the existing exact link-UP, bus/BAR placement,
MSE-only config, power, inactive DART and error-policy preconditions; the probe
safely refuses an unprepared native environment. Cached output may continue
after the deadline; hardware actions and validity do not receive a new budget.
A hardware run requires Root's source review and existing watchdog procedure.
No hardware run is part of this patch's CPU validation.

A later private RW BAR0 grant needs its own phase/closure design. Page rights
are coarse: closing a factory handle does not revoke a mapped page. The
kernel continues to own DART/lifecycle and does not grow a vendor chip driver.
