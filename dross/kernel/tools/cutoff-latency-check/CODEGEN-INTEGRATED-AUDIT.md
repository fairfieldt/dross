# Integrated guarded cutoff: normal real-init ELF

Candidate base is `c6c00e2b42dc86cc4854e7b9baee7de5f5f115ed`.
Runtime addition `fe02ba7c` follows the exact guarded successor `e6f6200e`:
urgent wrong-CPU and unsupported-source failures call the existing
`cpu::halt_forever()` primitive before an array access or panic formatting.
The emitted primitive is an I/F-masked terminal WFI loop. It does not return,
resume admission, reset hardware, release custody, or prove a low operation.
Ordinary FIQ diagnostics retain their previous behavior.

Disposition: **held for parent source-invariant and synchronous-fatal-policy
review; no physical packet or high admission.** Source/CPU checks and the
scoped normal-return/terminal-failure audit below pass. A synchronous external
abort while accessing Device memory still takes the existing independent
panic-stack/reporting policy. That policy is not established here as a bounded,
lock-free urgent fault path under interrupted VM/heap locks. Neither extra
stack reserve nor a source-level `try_lock` supplies that missing guarantee.

## Exact build and qualification

The normal A64-softfloat kernel embeds the unchanged integrated production
init and enables no audit-test or cutoff-fixture feature. ELF SHA-256:
`24d3cb3c479a9ca7ef42172a9170a241c24e2c41888c6dd476ecb9cf9af0075e`.
Every actual PT_LOAD byte hash, address, flags and file/memory size equals the
separate `-Z emit-stack-sizes` build. Metadata is not trusted merely because
compiler flags match. Compiler, commands, environment, artifacts, complete
normal disassembly, stack metadata and source hashes are retained under primary
`results/apple-m2/20261110-preflight/cutoff-guarded-integration/`.

`qualified-safe-1` passes 52 host tests, nine deliberately failing controls,
42 retained cutoff model tests, strict one/four-CPU HVF smoke through the
repository UART protocol, and x86/RV checks. Its normal build separately uses
real production init. Host DAIF, CPU/SP, source delivery, memory and fixed
actuation are RAM adapters; QEMU executes GIC timer/IPC/accounting and never
Apple FIQ routing or native GPIO. `qualified-1` preserves the preceding merged
source's passing checks. `codegen-normal-1` preserves the failed standalone
extractor: normal builds inline/out-of-line different helpers. Failed audit
development attempts remain logged, followed by a complete final extraction.

## Derived stack and closed scopes

| Deepest admitted native Low layer | Bytes |
| --- | ---: |
| Exception integer Frame | 288 |
| AIC dispatcher | 96 |
| Gate try_timer | 160 |
| Low timer | 96 |
| Native force_low | 80 |
| now_ns | 16 |
| compiler-builtins u128 division | 48 |
| u128 division leaf | 0 |
| Peak below the interrupted SP | 784 |

The trap's transient 208-byte frame is restored before its urgent tail branch.
`Mode::timer` has a 64-byte frame and restores it before tail-calling Low; it is
not live on the deepest Low chain. Stack metadata and actual SP instructions
agree. The graph derives 784 rather than assuming the standalone value; the
source reserve of 784 is therefore retained. The early complete terminal-entry
peak is 288+208=496 bytes. At each terminal WFI loop only 288+96=384 bytes remain
live, with no further call, SP change, remask reversal or ordinary callback.
The two loops start at `0xffffffff8023c43c` and `0xffffffff8023c4d0`.

All seven DAIFClr #1 sites are inventoried. A source-specific CFG walk follows
every branch until DAIFSet #1, rejects SP changes/escapes/indirect or unknown
calls, and checks each guard's SP/bounds read, limit+784 addition and overflow
check. The only callees are the four-body memcpy/memset/memmove/builtin-memmove
closure, with zero SP descent. Four Gate checkpoints make no open-F calls.
Page lookup and every AddressSpace callback remain F-masked; Memory::supply's
indirect Waiter call is outside all open windows. D/A/I remain unchanged by
scope opening/remasking. Terminal failure deliberately leaves I/F masked.

The conservative 17-body helper union has 1,833 instructions and no FP, SIMD,
SVE, FP-state access, undecoded instruction or indirect call. It includes
compiled Protected helpers for instruction scanning. Native construction only
creates Mode::Low; no native Protected/high factory is added. Direct returning
helper edges, per-function frames, terminal loops and all leaf bodies are
retained in `codegen-safe-1/audit.json` and its body listings. The extractor is
a source-specific aid with manual reachability review, not a general verifier.

## Remaining panic edges: explicit reachability proof

An unsupported source previously entered panic formatting from an admitted
window; that reachable case is repaired. The emitted branch at dispatcher
`+0xbc` tests urgent before the unsupported-source terminal loop. Only ordinary
FIQ reaches the formatter at `0xffffffff8023c654`. Urgent is kept in `w19`;
`0xffffffff8023c5a0` bypasses ordinary timer drain, and the unsupported-source
`tbz w19` at `0xffffffff8023c4c8` bypasses the ordinary drain/formatter block.

The other panic call sites are not dismissed merely as cold:

- CPU-index bounds in dispatcher (`0xffffffff8023c584`, `0xffffffff8023c5d8`),
  generic timer (`0xffffffff802239b4`, `0xffffffff80223ab4`), and barrier ACK
  (`0xffffffff802261d4`): urgent dispatch first checks this CPU is 0; wrong
  indices, including 64 and u32::MAX, enter the terminal loop before sources
  or arrays. I/F stay masked throughout urgent work, with no scheduler or
  context switch. The same trusted PerCpu index stays 0. The per-CPU fields are
  initialized at CPU creation and not rewritten during this path.
- `Gate::try_timer` expectation (`0xffffffff8025e214`): this is the inlined
  `platform::ipi::reschedule(0)` lookup of CPUS[0]. `boot_cpu()` initializes
  time, enters and publishes CPU0 before IRQ initialization, resource grants
  or user processes. `cpu::publish` is the sole writer to CPUS slots and only
  publishes a nonzero prepared block; there is no unpublish/clear path. The
  boot CPU's block is retained. Missing CPU0 therefore cannot arise from an
  admitted initialized source graph without a separate memory-corruption or
  lifetime-contract failure. If that contract changes, this exclusion fails.
- `drain_deferred_fiq` bounds (`0xffffffff802580f0`) and scheduler tail call:
  urgent=true bypasses this function entirely. Its whole body is scanned for
  FP/indirect calls conservatively, but no ordinary work is admitted.
- `a64_trap` ordinary/fatal calls: saved EL1h/I=1 and FIQ kind take the early
  urgent tail. The APPLE assertion on that tail cannot fail for an admitted
  window: `cutoff_window()` checks APPLE=true before opening; its only writer
  initializes it true and never clears it. The published CPU pointer and active
  stack bounds cannot change between guard and remask because I/F prevent a
  context switch. A zero pointer rejects the window before opening.
- Compiled Protected mode branches: the persistent native controller is built
  only with Mode::Low; no path changes its variant. Fixture-only factories are
  absent from this normal ELF. Their helpers are still conservatively scanned
  for FP/indirect instructions, but are not counted as admitted Low calls.

This proof depends on those precise source lifetime and immutable-state
contracts; it is not a memory-corruption guarantee. Synchronous faults are a
separate reachable failure class and keep the candidate held as stated above.
Ordinary panic formatting is not included in or justified by the 784 reserve.

## Reproduction and limits

Build/metadata commands and exact PT_LOAD comparison are in
`codegen-safe-1/metadata-command.json` and `final-pt-load-comparison.json`.
With those retained text inputs, run:

```sh
python3 -B dross/kernel/tools/cutoff-latency-check/codegen_audit_integrated.py \
  /absolute/primary/results/apple-m2/20261110-preflight/cutoff-guarded-integration/codegen-safe-1 \
  24d3cb3c479a9ca7ef42172a9170a241c24e2c41888c6dd476ecb9cf9af0075e
```

Actual Apple routing/comparator delivery, MMIO/DSB completion, remote Gate hold,
GPIO/PMGR retention, SDZ-to-silence timing, codec/gain readbacks, native stack
behavior and all uncovered masked/paging/GC paths remain unqualified. LL/SC
and integer division have no measured physical worst-case latency here. No
250ms bound, physical stack-protection guarantee, native high, device stop,
reset, power action or hardware quiescence follows. Parent root/deny-cohort
builds remain separate and exclude this candidate.
