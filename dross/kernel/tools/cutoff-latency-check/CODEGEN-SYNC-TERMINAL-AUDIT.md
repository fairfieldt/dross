# Synchronous terminal successor for guarded cutoff

This successor starts from held `145fc247` and closes its specific synchronous
fatal-reporting gap with a private CPU-local marker and early assembly gate.
It is a LOW-only source/CPU prototype for parent review and later physical
latency measurement. It adds no high factory, timer authority, ABI, device
ownership, recovery or physical fault-tolerance guarantee. Root remains frozen;
this branch has not been applied to the deny-only cohort.

## Marker and exception-entry contract

AArch64 PerCpu has a private AtomicBool at offset0x48, initialized false. Its
preceding stack and CPU-index offsets stay unchanged; the compiler and matching
assembly constants account for the internal scheduler-field shift. PerCpu
blocks and allocation are4096-aligned and the published CPU block is retained.

With I/F masked, a guarded scope saves the old marker and stores true before
clearing F. Drop sets F before restoring that marker. The urgent dispatcher
also saves/sets/restores the marker, preserving an enclosing window. The
existing seven admitted windows therefore cover the complete nested exception
entry/return as well as their byte operation or Gate checkpoint. A nested
urgent body cannot clear its caller's active lifetime. The marker uses local
RAM load/store, without a lock, allocation, callback or cross-CPU rendezvous.

`a64_kernel_sync` now tests that marker before switching stacks or formatting
anything. It first saves x0 in SP_EL0 and reads the CPU pointer. A transient
low-bit tag in TPIDR_EL1 marks the irreversible early fatal-entry probe; ISB
orders that sysreg update before a faultable load. The active path performs
one marker-byte load and branches to `a64_cutoff_fault_stop`. The tagged nested
path branches there after only three instructions and no memory access. Both
paths add zero stack bytes. The stop loop sets I/F, executes ISB, and repeats
WFI without calls, further memory accesses, stack changes or a return.

For an inactive ordinary fatal exception, the original panic-stack switch and
reporting remain. Once the panic stack is established, entry restores the
untagged CPU pointer and executes ISB before any Rust handler can read it.
A second exception during the early marker/panic-stack probe sees the tag and
stops. A later exception on the panic stack retains the existing recursion
stop. SP_EL0 scratch and tagged TPIDR are deliberately not restored on a terminal
branch: there is no resume or ordinary callback afterward. No other CPU sees
the tagged register, and I/F prevent ordinary local interrupt work while it is
tagged. The stored PerCpu self pointer and published CPUS array are unchanged.

This covers synchronous exceptions while an admitted guarded lifetime/urgent
body is active. The fixed exception vector, terminal code and CPU must still
be executable. An MMIO operation can hang without delivering an exception, or
abort before Low completes. This path attempts no compensating GPIO access,
Low write, acknowledgement, resource release or reset. It cannot make a
failed MMIO operation speaker-safe. Asynchronous SError/debug and corrupted
vector/CPU behavior remain separate; no physical fault tolerance is claimed.

## Actual CPU fixtures and discrimination

`check-sync-faults.py` uses the CPU-only audit-test GIC image, no device grants,
with the destructive boot hook restricted to exact `linux,dummy-virt` metadata,
and the actual heap allocator lock. It triggers:

- A BRK with the marker set and F open/I masked, matching the guarded interval.
- A BRK with the urgent-body marker and I/F masked.
- An actual nested data abort: fixture code sets TPIDR_EL1 to unmapped0x1000
  before BRK; the first entry tags it, and its early marker read faults. Nested
  entry sees0x1001 and stops before another load.

All three final runs stop at the named assembly WFI loop. QMP register snapshots
show SP exactly equals the pre-fault x9 snapshot (`0xfffffff00000f450`), I/F are
masked, and saved pre-fault DAIF in x10 is0x380 for the window and0x3c0 for the
other two. Nested x0 is0x1001. No panic formatting, Rust callback, shutdown or
return occurs during the finite observation. These are actual CPU exception
and register observations; they are not actual Apple FIQ routing or GPIO/MMIO
fault injection. Host adapters separately exercise the exact urgent dispatcher
and its nested marker restoration.

An inactive ordinary BRK still reports a fatal exception and shuts QEMU down.
A private CPU-only ELF control replaces just the marker-active CBNZ with NOP;
that formerly guarded case reports panic/shutdown instead. Thus the checker
rejects removal of the gate. All four existing overflow variants—fresh, boot,
far and IRQ—still report the expected ordinary stack failure. Strict one/four
CPU UART, process IPC/accounting, timer, migration and FP/TLS smoke also pass.
No test image or mutated control is eligible for a physical packet.

## Exact normal code-generation audit

Final normal real-init ELF SHA-256:
`70d445002b078b07431a51dfcee8c61c1b691bb3d09026fa4b62f0a02234219d`.
No audit-test or cutoff-fixture feature is enabled in this ELF. Every actual
PT_LOAD byte hash, address, flags and file/memory size equals the metadata
build. The final source/CPU compiler commands and environment are bound in
primary `results/apple-m2/20261110-preflight/cutoff-sync-terminal/final-virt-only/`.

| Deepest admitted Low stack layer | Bytes |
| --- | ---: |
| Exception Frame |288 |
| Dispatcher |96 |
| Gate try_timer |160 |
| Low timer, with clock arithmetic inlined |112 |
| Native force_low, with clock arithmetic inlined |80 |
| u128 division |48 |
| Division leaf |0 |
| Peak below interrupted SP |784 |

The trap's208-byte transient frame is removed before its urgent tail branch.
The graph independently derives784, so that source reserve remains supported.
Clock inlining and the Low frame changed; the old layer table was not assumed.
A synchronous terminal exception adds0 bytes at any point on that chain.
Early sync gate is at0xffffffff8023e200; its active marker branch is at
0xffffffff8023e220; its terminal loop starts0xffffffff8023e850. The full emitted
prefix and terminal body are machine-checked in `audit.json`.

All seven F-only openings have a marker-byte store before clearing F, preserve
the previous marker, and permit no marker change or positive SP descent before
remasking. Every open path closes; only verified zero-stack byte primitives
are called. The CFG aid tracks CSET's0/1 range so an opened Option<bool> cannot
be mistaken for its None discriminant2. Page lookup and arbitrary AddressSpace
callbacks remain masked. The16-body conservative urgent union has2168
instructions, no FP/SIMD/SVE/state access, no undecoded or indirect call.
All returning direct helper edges and the bounded terminal edges close.

Ordinary scheduler/formatter branches remain excluded by actual urgent=true
control flow. CPU-index bounds cannot fail after CPU0 admission/no context
switch; CPUS[0] publication precedes IRQ/resource grants and is never cleared.
The native controller still constructs only Mode::Low. The prior source
invariant review remains required; these are precise source contracts, not a
blanket exclusion of cold panic code. Rust panic is not converted to an
exception by this marker: only the previously identified unreachable panic
edges may remain excluded under those contracts.

## Qualification and limits

53 host tests, nine deliberately failing source controls,42retained cutoff
model tests, strict1/4CPU UART smoke, normal real-init build and x86/RV checks
pass. Final assembly then passes the targeted native, overflow and exact ELF
metadata/closure rechecks. Early failed host-adapter and stable-never-type
attempts, plus extractor failures from changed inlining/Option representation,
remain in primary evidence. No failed log was discarded.

The source closes the identified synchronous ordinary-panic-under-lock path
for this prototype; physical routing/comparator delivery, MMIO/DSB completion,
remote Gate hold, GPIO/PMGR custody, SDZ-to-silence, native stack behavior and
uncovered paging/GC paths remain unqualified. No250ms protection bound, native
high, physical stack-protection guarantee, successful Low after fault, hardware
quiescence or physical fault tolerance follows. Consumed ELF/images/control
copies and caches are removed; Git source, commands, disassembly, register
receipts and all logs remain for parent review.
