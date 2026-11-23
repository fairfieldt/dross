# J413 SIO SID2 deny proposal

This is a one-use, initial-boot deny transaction while AP88 remains output-low
and SIO_ADMA remains powered off. It grants no power transition, wake eligibility,
DMA allocation/map, ADMAC access, codec/clock action, unmute, reset or reclaim.
`DenyRetained` is a sequential source/diagnostic receipt, not DMA drain, a safe
power-on token or physical speaker mute. Native and power qualification remain
pending even after CPU tests pass.

The baseline is production `365f9a444b894e7cd7fcd85b28c5b4c6e1a064ac`.
This proposal is isolated. Root must merge its `dart.rs` branches deliberately
with the separate PCIe782 successor; legacy USB/ASC and PCIe bodies are unchanged.

## Exact source and observations

Pinned Linux `6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434`
[apple-dart.c](https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/drivers/iommu/apple-dart.c)
defines T8110 TCR0 as disabled/blocked, TCR bits0/1/2 as translation/DART bypass/
DAPF bypass, SID flush command0x100|sid at0x80, ENABLE at0xc00, and protection
bit0 for TCR/TTBR. Its blocked-domain path sets TCR0; its controller reset/global
stream initialization is deliberately not reused. Pinned m1n1
`cf37927d6bf47c502136e7d2c9e61f946b0b8745`
[dart8110.py](https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/proxyclient/m1n1/hw/dart8110.py)
uses read/OR/write for ENABLE and distinguishes REG_4xx protection bit1 from the
TCR/TTBR bit0. No W1S assumption is used.

Actual46 (`results/apple-m2/20261110-preflight/audio/transport-ro-1/native-1/`)
observed PARAMS bed01022/31221003/24200101/00040010, ENABLE0, SID2 TCR106,
TTBR2=0, sixteen sampled TTBR VALID bits clear (other address bits retained),
PROTECT/LOCK2, no ERROR FLAG, AP88=76a02 and SIO_ADMA=200. These are sequential
samples. They do not establish coherent inherited roots, drain, idle ADMAC,
working clocks, or a future stable power lease. ADMAC/MCA were skipped, not read.
The exact legacy067c topology is checked through the adopted RO inventory plus
strict global phandle/optional-alias validation; this does not admit a newer
PMGR dependency graph or give any PMGR write right.

A direct J413 boot also returned SID2 TCR 0x006. In the pinned T8110
register map, this and 0x106 select DART/DAPF bypass with REMAP_EN clear.
Only bit 8 of the inactive remap selector differs. Admission accepts those two
exact starting values, verifies an unchanged second scan, and requires TCR zero
after the write. The original raw selector remains in the receipt.
See `results/kernel-boundary-hardware-20261123/hallow/sid2-deny-direct-wifi2/`.

## Fixed action and guards

CLAIM checks CPU0, exact READ/WRITE resource scope and retained Process/resource/
handle-slot identities, removes TRANSFER from that slot and publishes one epoch.
It performs no DART load/store. ADVANCE performs one bounded phase, never a kernel
BUSY-poll loop. Two equal54-word preimages precede the first store. All four exact
PARAMS must match; matching only page size/SID count is insufficient.

Every individual DART read/store and explicit phase barrier has fresh pre/post
reads of the fixed nine PMGR words plus AP88, with monotonic/deadline/fault/closing
checks after each raw guard load. GPIO, SIO_BUSIF, SIO, SPI_P, UART_P, AUDIO_P,
DPA0 and SIO_CPU must be force-active without AUTO/reset/parent-off/disable;
SIO_ADMA target/actual must remain0 with those control bits clear; AP88 must be
unlocked GPIO output-low. The complete guard vectors must be equal around each
operation. Native I/O fences are contained within that guarded operation; fences
alone are not a power lease. An I/O error, guard change, timeout or uncertain
readback permanently retains the transaction; no retry/rollback/restoration occurs.

Only these four reached DART stores are possible:

1. SID2 TCR at0x1008=0; exact readback.
2. Guarded `dsb oshst`;0x80=0x102; individual guarded BUSY reads;
   guarded `dsb sy` only after an on-time exact0x102 completion.
3. Guarded ENABLE read must still equal the admitted0, then0xc00=4.
   No hidden native read, arbitrary bitmap or W1S interpretation exists.
4. A second guarded SID2 flush and completion before the final54-word audit.

All16 TCR and TTBR words and every sampled configuration/status word are compared;
only TCR2→0, ENABLE→4 and TLB command→0x102 may differ. No TTBR/PTE write or map
exists. Both flush deadlines are100ms within an intrinsic1s transaction deadline.
These software limits cannot recover a stalled MMIO access or prove an IRQ bound.

## Capability and lifecycle

Distinct syscall118 (`SIO_ADMAC_DENY`), never AP88 syscall117, accepts only
CLAIM/ADVANCE/QUERY with exact zero/exact-size operands. QUERY copies a536-byte
encoded receipt outside Gate; its tail observes only the reserved AIC fault level. Kind::SioAdmacDeny
has exact scope0x81120200,size1; RESOURCE_SUB refuses it. Its sole initial grant
is READ|WRITE|TRANSFER, without DUPLICATE/MAP/DMA/IRQ. After CLAIM the exact slot
is READ|WRITE. The outer descriptor is READ|WAIT|TRANSFER. No raw DART MMIO or IRQ
is exported. The existing twenty-page transport reporter remains RO and trusted;
its source and grant bytes are unchanged. New MEM_PHYSICAL requests overlapping
the whole SIO DART0x4000 aperture are denied while this owner is reserved.

A preallocated static fault latch and 769/760 ownership publish before device
maps or owner construction. Both sources remain masked throughout; no arm or
rearm transition can reopen a faulted source. The fixed AICv2 HW_STATE view is
created from the already mapped controller at boot, with range/source checks.
It reads only source 769 before/after every native read/store/barrier, at clock
checks, and before an ADVANCE/QUERY receipt. It records the first source/time,
then refuses further raw actions permanently, without another device read.
No DART ERROR reread/ack, global clear, foreign event dispatch, per-call mapping,
allocation, IRQ routing change, or DAIF modification occurs. Controller device
Gate acquisition is nonblocking; no AIC observation occurs under handle, binding,
or registry locks. The existing event handler still accepts an already-delivered
reserved event without locking or MMIO. Source 760 stays reserved/masked.

The geometry follows Linux `067c5c24cef23d913b67eaaf71ae67e7169a6620`
[irq-apple-aic.c](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/irqchip/irq-apple-aic.c#L132):
HW_STATE starts at `0x2000 + 4*MAX_IRQ + 4*(MAX_IRQ/8)`, with word
`769/32`, bit `769%32`. The pinned J413 DT declares IRQ769 level-high (4).
The pinned `apple-dart.c` T8110 handler tests ERROR_FLAG and explicitly writes
ERROR and ERROR_STREAMS to acknowledge; the deny owner never does either.
Both kernel validation and the independent probe require audit word16
(DART+0x104 ERROR_MASK/ERROR_DISABLE) to be exactly zero. A quiet AIC level
cannot establish fault absence if inherited reporting is disabled. Nonzero
masks are refused before any attempted store; the register is never repaired.
These are source evidence for a retained level, not physical proof of its
persistence or masked visibility on this chip. HW_STATE observes a level, not a
history of pulses. Short pulses between samples, signal propagation, physical
latency and stalled MMIO remain unqualified. Success is a completed sampled
transaction, never an atomic liveness-to-IPC guarantee or DMA/wake/high authority.

Bootstrap checks the actual legacy DART registry, then reserves the complete
`0x235004000..0x235008000` aperture and IRQ769/760 under that same registry lock
before grant publication. Existing conflicts refuse the grant; subsequent USB or
ASC registration conflicts return AccessDenied, including a different SID or
partially overlapping aperture. LegacyDomain lookup uses the same exclusion
before any device construction. Nonconflicting groups retain their behavior.
This is initial boot resource registration, before user IRQ bindings exist;
there is no claim of atomic runtime AIC binding versus reservation. The new registry
operations never perform MMIO or call AIC/native owners under their lock. The
inherited legacy fault handler still holds GROUPS across MMIO/logging; no global
absence is claimed. Fault fast paths reach SIO/PCIe before that legacy lock.

Exact strong Process/resource identities and permanent admission/closing bits
survive handle reuse and owner death. The original Process dying flag has Release
publication/Acquire reads. A borrowed LiveIo adapter rechecks that exact retained
Process before/after every raw action and at Core clock checks, so a preceding
cutoff callback cannot delay cancellation of an in-progress SIO phase. Death while the identity is RESERVING is caught by that
permanent flag even before Binding publication; close during PENDING prevents
claim publication. Wrong/stale public epochs are correlation errors, never loss
signals. Teardown closes admission and atomically cancels Core ticks immediately,
then uses only try_lock for state repair: no remote CPU or reentrant IRQ waits for
a held device Gate. A reached in-flight MMIO operation may complete after loss;
post-action checks and the post-unlock tail suppress any successful receipt and
prevent another action. All mappings, reservations and identity/tombstone objects
remain retained until reboot, including fault/failed publication. There is no stop
or low-write receipt associated with close. No teardown path restores old bypass.

CPU0 admission occurs before handle/Gate access. Gate contains only fixed arrays,
atomics and at most one bounded phase; no allocation/usercopy/IPC/PMGR call is
inside it. Public contention is limited by CPU0 affinity; teardown is nonblocking
and IRQ uses only atomics. Native MMIO latency and CPU0 IRQ-masked kernel paths
remain unbounded by these source tests. This proposal is unrelated to admission
of the separate AP88 high/deadline protection profile.

## Required next native gates

Root must independently review/apply the exact patch, retain the PMGR/pinctrl raw
page owners in the TCB, and qualify the combined kernel before a deny-only test.
The PMGR owner can still power/reset shared SIO/GPIO state through its RW page;
the pinctrl owner can still change AP88 through its RW page. Fresh guards observe
these promises but cannot enforce them against those trusted owners.

A native deny-only gate must use a new boot, exact fresh guards/parameters,
source-identified before/after receipts and serial/WDT recovery, with no ADMAC or
power activation and no camera dependency. Fail/IRQ/owner loss requires retention
and reboot; no retry. Hardware must confirm both SID2 flush completions and all
other-SID preservation. This remains insufficient for wake.

Only a separately reviewed retained-power proposal may later audit all24 ADMAC
channels and shared-SIO SID2 clients while blocked. It first needs demonstrated
shared769 fault/late-event containment and stable retained power, then explicit
clock/DMA/IRQ/codec prerequisites from IV.md. No blind EnsureOn is authorized.
Native high stays unavailable until worst-case CPU0/remote-lock/IRQ timing and
codec shutdown/gain/SDZ/I-V evidence close the independent protection gaps.
