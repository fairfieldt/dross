# First native firmware proof

QMP/ARC profile3 has passed on the phone. Root reviewed and approved the exact
status-only activation patch9b2adedcbe0c78cbadc2fd1c6ac6c0ef984a8ccb47e95bbee38a1f6150c506e2.
ABI122, `MssStart` authority and the checker are now integrated. The actual
production native kernel/checker build and x86/RV compile checks pass. The second
physical startup passed authentication4, fresh ready and definitive MBA reclaim;
the checker exited0 and Android/authorized ADB returned after40.60s without manual
actions. Evidence is `results/oneplus-6/port-20261111/mss-start-2/`. Accepted source, input provenance
and build hashes are archived in
`results/oneplus-6/port-20261111/wifi/mss-start-accepted-manifest.json`.

The first startup returns status0 only after authentication4, fresh same-epoch
SMP2P ready and MBA reclaim. It retains the authenticated session privately.
It does not attach GLINK478/479, return an epoch or create a transport handle.
No Wi-Fi endpoint, association or packet transfer has been observed.

The first physical start attempt held profile3 but returned AccessDenied after
120152916ns, before backend progress logs; Android/authorized ADB returned
automatically after41.51s. Source review found a guaranteed mapping blocker:
the old helper queried the ACPI firmware registry, while FDT reservations are
recorded as Kernel memory. The fixed helper requires an opaque proof of exact
live `/reserved-memory` no-map children, actual allocator Kernel coverage with
no initially/later releasable overlap, and the existing AT no-WB/PTE checks.
It creates no payload access authority. Source/tests are recorded in
`results/oneplus-6/port-20261111/wifi/mss-map-fix-manifest.json`. The captured22
kernel contains the reviewed fix. The next physical attempt passed all startup
phases. Earlier unlogged gates could also have refused the first attempt; its
exact first failing gate was not separately observed.

## Boundary and input custody

`MSS_START(authority,mba,modem_bundle,0,0,0)` uses fixed number 153.
The dispatcher first rejects nonzero reserved operands and handles wider than
u32, then requires exact `MssStart` base1/size1 with WRITE. Both inputs require
Memory READ, no WRITE, `is_immutable()` and `!writable()`. Clones are retained
before unlocking the handle table. No output-handle reservation is needed.
The backend repeats kind/base/size validation before querying the process's
actual acknowledged profile3 lease. Resource objects carry no per-handle rights;
those remain the dispatcher's responsibility.

Immutable boot modules expose page-rounded lengths. The decoder accepts only
the exact logical image or its one zero-padded final page. MBA must be a
monolithic ELF32 Hexagon executable without section headers; its last file
program extent gives242400 bytes for the matched image. The modem bundle's
declared total60311596 bytes contains28 canonical MDT/split records. Nonzero
padding, extra pages, truncation, hidden records and widened ranges fail.
The parser retains the original8412 metadata bytes and validates every LOAD
against MPSS8e000000+7800000 before a mutation. This checks bounded staging;
PBL/MBA still performs signature authentication.

Before copying input bytes, the backend checks input PFN metadata against MBA,
MPSS, SMEM and WCN MSA reservations. This does not dereference target memory.
It prevents a falsely placed input from reading an unconfirmed target alias.
Input modules, private NC metadata/descriptors and the real lease are retained
while the modem can reference them, including after task exit or uncertainty.

## Ordered effects

1. Resolve the same process's real profile3 owner and exact admitted MMIO
   resources. Acquire the single nonrenewable MSS guard, at most12s clipped to
   conservative bark remaining minus1s and requiring at least2s. One fixed
   absolute deadline covers every subsequent phase; it cannot be renewed.
2. Bind only watchdog INTID298 to CPU0 and Notification bit1 before configuring
   its trigger. Quiet evidence combines the notification latch, binding's sticky
   masked state and fixed GIC pending/active reads under the source lock. No ACK,
   clear or Drop unbind can turn a delivered event into false freshness.
3. Install private NC/NX mappings only after exact adapted-FDT no-map,
   allocator-exclusion and AT/no-WB-alias checks. Mapping numeric PTEs neither
   accesses payloads nor grants CPU read/write ownership. Staging constructors
   check numeric fixed aliases only. Assignment construction accesses only its
   private NC allocations.
4. Through the singleton qcom_power coordinator, hold source proxy/reset clocks.
   Capture remote SMP2P435 baseline under actual hwlock3. Assert the exact source
   PDC/ALT/MSS resets and observe the202us settle. While reset remains asserted,
   initialize only scoped host SMP2P428 using the fresh preparation receipt.
   Complete source reset, mark its actual receipt, then hold active clocks.
5. Check CORE_START0, transfer fixed MBA HLOS3 to MSS15 and require transport0 /
   secure0. Recheck live power, guard, quiet IRQ and CORE_START0; transfer MBA back
   to HLOS3 and require both zeros. Only this pair mints the private MBA-copy
   receipt. This extra warm-handoff confirmation is deliberate and exceeds the
   literal Linux order; an expected initial HLOS source mask is never copy proof.
6. Copy MBA only with that private receipt. Assign MPSS then MBA to Q6, program
   the fixed MBA address, SLEEP, BOOT_START and BOOT_CMD. Poll source boot FSM,
   PBL1 and MBA1/2 with the source1/10/1000us intervals. Software wait loops have
   fixed poll ceilings and reject stopped/backward time or the absolute deadline.
7. Stage metadata privately, assign it Q6, publish its fixed PA and authenticate
   to3. Definitively reclaim metadata and MPSS; assign MPSS Shared before its
   first target copy/BSS write. Publish source cumulative segment memory lengths.
   Assign MPSS Q6-only before authentication4 and fresh ready. Stale baseline
   ready is insufficient without publication withdrawal or source SSR evidence.
8. Definitively reclaim MBA before Running. Proxy handover additionally requires
   real same-epoch handover; an early event cannot bypass authentication. Healthy
   completion returns guard custody to the still-armed global watchdog and retains
   the session. No GLINK allocator or FIFO publication occurs in this milestone.

The fixed assignment backend shares `qcom_scm::Serialization` with recovery/PAS.
It rebuilds only MBA/MPSS/private metadata requests, retains NC descriptors across
at most16 A6-preserving returned-call resumptions, and clips its250ms returned-call
deadline to the session. Unknown transport, nonzero secure result, phase failure,
remote restart/fatal, IRQ or timeout quarantines custody. No automatic retry,
reverse assignment, off vote, reset or writable physical capability is returned.
A stuck secure instruction relies on the independently qualified watchdog;
software time checks do not bound one SMC.

## Qualification boundary

Linux v6.12 and matching OnePlus R11 source hashes are pinned in `UPSTREAM.json`
and `QMP-UPSTREAM.json`. Actual upstream/downstream C primitives are compiled in
the source comparisons for reset, assignment descriptors, QMP and SMEM/FIFO.
The boundary has5 actual-source host tests; the candidate kernel modules
have8 tests plus an AArch64 check. Handles, shared owner APIs and physical effects
are explicit model/refusal boundaries there. They are not modem hardware proofs.
The actual production kernel release and typed runtime/checker build for AArch64;
x86 and RV shared-ABI/Kind compile checks also pass. The parent cohort uses a
25s checker timeout, exceeding the independent18s programmed watchdog bite.

`tools/check-reservations.py` executes the actual FDT allocator setup, physical
init/record/query functions and real frame allocator. It reproduces the ACPI
mismatch and tests missing/duplicate/short FDT extents, alias/PTE conflicts,
missing allocator coverage and overlapping free/reclaimable ranges. AT results
and page-table backing are instrumented. Because the retained pre-ABL tree has
zero RAM-bank placeholders, this host test supplies an explicitly modeled bank;
it preserves the real reservation metadata and claims no captured handset bank.

MSS2 physically observed returned secure assignments, source reset/MBA and MPSS
status progression, authentication4 plus fresh ready, retained private ownership
and automatic return to authorized Android ADB. This establishes the fixed MSS
startup path. GLINK publication, QRTR/QMI/WLFW discovery and Wi-Fi traffic remain
unproven; the status-only startup creates no transport authority.
