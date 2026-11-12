# Closed native cold bridge

This is a source-tested increment toward a native DenyOnly owner, not an
enabled native begin operation. `Boundary` still inherits the false cold
opt-in; native cold requests reject before the shared owner CAS. No syscall,
bootstrap factory capability, control window or application hardware grant is
added. The trusted Wi-Fi driver remains the place for Broadcom CR4/D11/reset,
RAM discovery and firmware programming; none of those operations is added.

The prerequisite is `c8ad8c4c3ec0adbc6c3147e864b0d3606af1753f`. Evidence for
this bridge is `results/apple-m2/20261110-preflight/wifi-cold-native-bridge/`.
The current CREATE/MAP and retained-topology native caller is unchanged.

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

## Next admission patch

Keep native activation closed until root review of this boundary and its CPU
evidence. A subsequent begin-only API should use a distinct exact deny-control
resource/factory, not the MAP-capable SocDma operation or a public topology
record. Bind the real Process/resource incarnation and claimed handle slot,
strip transfer at claim, and close on the exact slot's removal or Process
death using the existing SIO actuator lifecycle pattern. Init must move this
restricted capability only to the trusted Wi-Fi owner. A guessed epoch or
stale alias must neither enter nor poison another attempt.

That API can pass the trusted native Engine's existing deadline after chip
identification; a constructor-attestation protocol is unnecessary. It must
use this same shared Group, propagate failure without retry, return no Domain
or MAP rights, and never select the CPU fixture opt-in as its admission rule.
The old software/time-only `check` is not a hardware eligibility receipt.

Leave any private RW BAR0 control grant to a separate change. Page rights are
coarse: closing a factory handle does not revoke a previously mapped page.
The trusted control owner must enforce phase/closure ordering. Applications
must receive no factory, physical resource, mapping or control endpoint.
The kernel should continue to own DART/lifecycle, not grow a vendor chip driver.
