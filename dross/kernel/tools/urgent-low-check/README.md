# Private urgent LOW qualification

Source/CPU candidate only. No physical packet or hardware run is supplied.
`apple-urgent-low-qualification` is a purpose-specific compile feature, not a
normal-image option or a new syscall. It is incompatible with RAM cutoff and
restart qualification features. Normal builds have none of its hook or stores.
Its boot gate requires J413/T8112, the exact private `/chosen` marker
`dross,urgent-low-qualification=DROSS_APPLE_URGENT_LOW_QUALIFICATION_V1`, guest
watchdog seconds0 and independent recovery watchdog60. A mismatched native
image parks; it cannot silently run the ordinary LOW test. QEMU dummy-virt is
accepted only for CPU/source checks and does not supply Apple evidence. Loader
support and a physical packet are intentionally left for review.

The existing native low capability, resource, process, handle and epoch are
unchanged. Before the first epoch1 LOW_CHECK, the private wrapper consumes its boot
one-shot and allocates, initializes and pre-reads a private nonpaged4KiB Memory
and a heap output buffer. No new descriptor, arbitrary operand, timing duration,
address or MMIO control is exposed. It calls the original controller request
unchanged. Allocation failure consumes the shot before arming. Request failure
parks with the Trial retained. Later epoch1 LOW_CHECK attempts are refused. Invalid epochs follow the existing
controller rejection without consuming the trial, preserving the low client's
pre-arm epoch0 negative check. Epoch1 still receives the original controller's full process/resource/slot/lease validation before any arm.

After the original successful arm, CPU0 keeps I/F masked and repeatedly calls
that same Memory::read. Only its existing copy leaf opens F. The private loop
adds no F window. Every read remasks before the loop checks the copied bytes,
clock or atomics. It is limited to4,000,000 reads and the original deadline+20ms,
with checked arithmetic and monotonic checks. No post-arm allocation, log,
query, synthetic interrupt, direct timer service, changed deadline or rearm is
used by the hook. The unchanged timer backend may retain an earlier comparator
and its ordinary early-expiry path; that is not success until the original due
is reached. These finite software limits do not bound a hung MMIO, CPU, lock or
counter. An insufficient-stack guard simply yields no observation; it is not a
protection deadline.

The actual trap records PC, saved PSTATE and the CPU-local marker BEFORE the
dispatcher sets its own marker. Only CPU0 EL1h/I-masked/F-open, with a preexisting
active marker and this one-shot interval active, is eligible. The AIC's actual
virtual-timer source branch brackets the Low call; neither IPI pending service,
ordinary timer delivery, a query nor close/death can credit completion. Only
Low::timer's successful store/readback and clock-validation branch can publish
success, with the original epoch/deadline, generation1, first Low write, no
High, due IRQ entry and ordered action/readback timestamps. No full Snapshot
is constructed in urgent code. Scalar atomics avoid a mutable report borrow
across FIQ. DONE prevents later interrupts overwriting its frame provenance.

Immediately after the successful read remasks, the hook freezes without a Gate
query or pending service. It verifies freeze>=readback and reports one
`URGENT_LOW_WINDOW_OBSERVED` line containing epoch, original deadline, actual
interrupted PC/PSTATE, IRQ/action/readback/freeze times and copy count. Its PC
must be compared with the exact ELF's admitted read/leaf intervals.
`classify.py --audit-dir DIR --elf ELF --serial LOG` enforces this binding,
the single receipt, timestamp order, first epoch and bounded copy count. It
accepts read-scope PCs or its no-stack memcpy body; other windows are rejected. This is
stronger than the ordinary userspace Sleep/query observation: success cannot be
manufactured by a later query completing pending work. The existing low client
may still perform its ordinary checks afterward, but they are separate receipts.

Any timeout, clock/data inconsistency or post-arm uncertainty parks through the
existing I/F-masked terminal loop without formatting, cleanup, a compensating
Low, acknowledgment or reset. The Trial stays on that terminal stack. The
controller and persistent mappings retain their existing custody. A synchronous
fault inside an admitted window/urgent lifetime retains the early tagged,
stackless terminal path. Asynchronous SError/debug remains separate.

## Reproduction and limits

```sh
python3 -B dross/kernel/tools/urgent-low-check/check.py \
  --work target/urgent-low/discriminator \
  --evidence /absolute/primary/results/audio/urgent-low-next/discriminator
```

The20host tests execute the exact observer/loop with RAM Memory/time/CPU/DAIF
and FIQ/Low event adapters. Twelve deliberate source controls must compile and
fail their intended assertions. Source wiring checks bind pre-dispatch capture,
AIC timer bracketing, successful Low completion and original request order.
These are modeled event tests, not delivered Apple FIQ. The retained cutoff
model/host tests and actual1/4CPU GIC guests, synchronous terminal/control and
overflow checks remain separate. Compile/typecheck the private feature as well
as normal code. Never count GIC IRQ delivery as Apple urgent FIQ delivery.

Audit both actual normal and feature real-init ELFs from the final source:
PT_LOAD-identical stack metadata, urgent direct-call closure with no FP/SIMD or
indirect calls, seven existing F openings, zero positive stack descent after
guard, marker ordering, tagged synchronous entry and the unchanged784reserve.
Instrumentation can change stack frames; no prior ELF assertion applies.
Evidence: results/apple-m2/20261110-preflight/audio/urgent-low-next/.

No native High, electrical mute, worst-case latency, full paging/GC coverage,
remote Gate bound, physical stack protection, MMIO/DSB completion or fault
recovery follows. Apple routing/comparator behavior and raw-page GPIO/PMGR
custody still need native review/measurement. Kernel118 SID2 deny, syscall122
PCIe topology, PMGR guards and restart qualification source are unchanged.

## CPU0 observer isolation

Every observer entry point returns before any store on a secondary CPU, using
exactly the timer path's `crate::cpu::index()` convention. The pre-entry capture,
timer begin/end and completion guards protect the whole in-flight CPU0 witness,
not only its DONE store. Run and prepare also admit only CPU0. Tests interleave
a secondary ordinary timer after CPU0 capture and after CPU0 timer_begin, reject
secondary-only events, and reject a secondary completion attempting to borrow a
live CPU0 witness. Four guard-removal controls must fail those specific cases.
Evidence: results/apple-m2/20261110-preflight/audio/urgent-low-next/cpu0-root0f9/.
