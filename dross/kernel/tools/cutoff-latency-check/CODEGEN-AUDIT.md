# Exact-source urgent FIQ code audit

Source is proposal/apple-m2-cutoff-latency-20261111 at 6786a7fc46c73009935a6b6f296f6988c260efb5. All 1,305 qualified source inputs match both the projection and this Git tree. The original qualified-3 ELF was previously cleaned. An audit-only reconstruction reproduces its complete SHA256 fef96b5217a20ba7713d3a3bb25ba6482eb2e7d85b1d8b9196bd807979efaadf, and the image/rv-smoke hashes also match. No host/guest test was rerun.

A separate build adds only RUSTC_BOOTSTRAP=1 and -Z emit-stack-sizes in its own cache. Every actual PT_LOAD byte hash, address, flags, file size and memory size matches the normal ELF, including executable SHA256 3ef029719df89849d2a10af3ef682103ac642f6f00b1216105f9689b4865ce75. No code-equivalence claim rests on compiler flags alone.

## Returning admitted path

The entry at a64_vectors+0x300 checks SP bounds and reserves the 288-byte integer Frame; trap_common saves the remaining GPRs, ELR/SPSR, user TLS and ESR, calls a64_trap, and trap_return restores them. It does not save FP/SIMD state.

a64_trap at 0xffffffff8025a7a0 temporarily reserves 208 bytes. For saved EL1h/I=1, kind=FIQ and APPLE=true, it restores that complete frame and tail-branches at +0x88 to dispatch_fiq_inner(urgent=true) at 0xffffffff802a4bbc. The ordinary scheduler/preemption paths are bypassed. urgent=true remains in w19; the TBNZ at +0x124 skips the ordinary timer drain. The handler acknowledges existing timer/IPI sources, calls cutoff timer/pending processing, publishes CPU-local defer/reschedule flags and returns.

Actual callees are timer_irq and service_pending (both zero-frame tail branches to Gate::try_timer), the Gate timer specialization, Low::timer<Native>, Native::force_low, generic_timer::{fired,arm_by}, barrier::acknowledge, __udivti3 and its integer u128_div_rem leaf. Native checked-word and timer conversion/readback are inlined. Gate notification, IPI publication and atomic metrics are inlined too. The closed returning urgent graph contains no indirect branch/call, allocation, logging, scheduler entry or blocking lock acquisition. This last statement excludes the separately listed cold fatal exits and ordinary-mode blocks; it is not a claim about every branch in the shared dispatch function.

The conservative instruction inventory additionally includes the compiled Protected Core timer/cut specializations, although native construction remains Mode::Low only. All 14 complete Rust/helper bodies (1,643 emitted instructions), plus the entry/save/return assembly, contain zero FP/SIMD/SVE-register instructions or FPCR/FPSR access and zero undecoded instructions. All direct outgoing calls are classified in audit.json. There is no unresolved indirect call in that helper union.

## Stack requirement and integration gap

| Live layer on deepest returning Low path | Bytes |
| --- | ---: |
| Exception Frame | 288 |
| dispatch_fiq_inner | 96 |
| Gate::try_timer | 160 |
| Low::timer | 112 |
| Native::force_low | 80 |
| __udivti3 | 48 |
| u128_div_rem leaf | 0 |
| Total below interrupted SP | 784 |

The 208-byte a64_trap frame is gone before the urgent handler runs. Its transient entry peak is 496 bytes including the exception Frame. The compiled Protected timer/cut path has the same 784-byte conservative total. Metadata frames for generic_timer::fired and barrier::acknowledge include 16 bytes used only by their bounds-check fatal exits; their valid returning paths are leaves. arm_by uses 16 bytes and is below the deepest path.

Release thread stacks, boot/idle stacks and per-CPU fatal-report stacks are each 65,536 bytes. That allocation size is not available headroom. If R=interrupted_SP-stack.limit, this admitted returning urgent path needs R>=784 and leaves R-784 bytes. Existing entry admission requires only R>=288: the missing reserve is 496 bytes, even before accounting for deeper live calls while F is open. A nested syscall already retains its outer exception288 plus outer a64_trap208 plus actual live syscall/copy/callback frames; adding urgent784 gives 1,280 fixed bytes before those live callees. No extra ordinary exception frame is invented. IRQ/FIQ remain masked within the urgent handler itself.

No universal outer-stack margin is established. AddressSpace::with_user executes pager Memory::supply with F open, and that emitted function has an actual BLR x8 at 0xffffffff802385cc for Waiter::notify during answered.update. Its indirect descendant stack and potential nested work are not included in a guessed callback budget. All emitted F-only opener sites and their containing function frame/call inventories are recorded in audit.json. A check only at an opening function's entry would also need the maximum later descent while F stays open.

## Explicit exclusions and unknowns

Unexpected FIQ sources enter panic_fmt; invalid CPU indices enter panic_bounds_check; a missing published CPU0 can enter expect_failed. These fatal paths can call formatting/logging machinery and have no admitted returning urgent stack guarantee. Synchronous MMIO/stack faults likewise take the separate panic-stack path. Their existence must not be reported as a fully closed exception/fault guarantee.

LL/SC retry loops appear in atomics, including the source try-lock and metrics. Integer division also has data-dependent control flow. No fixed cycle/time bound follows from the returning callgraph, and no MMIO/DSB completion, remote Gate hold, Apple FIQ/IPI delivery, codec/gain/readback or physical SDZ-to-silence bound is established. No native execution occurred and native high remains inadmissible. The original F-window proposal must be held out of integration until a separately qualified successor resolves its stack admission gap.

## Reproduction and preservation

commands.json and metadata-command.json record complete source paths, flags and commands; source-binding.json records compiler/tool versions. audit.py is a source-specific receipt extractor whose exclusions were manually reviewed, not a general sound stack analyzer. Reproduce the disassembly with llvm-objdump -d --demangle --no-show-raw-insn and stack metadata with llvm-readobj --stack-sizes --demangle, then run audit.py EVIDENCE_DIRECTORY. The normal kernel and metadata ELF are retained only for the immediate guarded-successor comparison; all logs remain in primary results, and build artifacts will be cleaned after that consumer finishes.
