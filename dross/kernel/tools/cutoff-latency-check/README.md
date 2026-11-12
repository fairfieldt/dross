# Scoped cutoff delivery proposal

This unapplied guarded successor opens CPU0 Apple FIQ delivery only inside individual RAM byte-copy leaf scopes and ordinary cutoff Gate checkpoints. Native bootstrap still issues only the already-low capability. There is no native high profile, new ABI, runtime option, codec/clock/power action or claim of a physical protection bound.

AArch64 exception entry saves PSTATE and masks I/F. Previously every FIQ entered ordinary scheduler expiry and then kernel preemption. Opening F during a copy that holds an address-space, page-array or other kernel lock would permit recursive scheduler locking. The urgent path applies only to saved EL1h with I masked. Urgent wrong-CPU or unsupported-source delivery enters the existing I/F-masked CPU halt loop; it never formats a panic, runs ordinary scheduler callbacks, or resumes the interrupted scope. Ordinary FIQ diagnostics are unchanged. It acknowledges the existing virtual-timer/IPI sources, attempts the cutoff Gate without spinning, and records deferred ordinary timer work. It returns before kernel preemption. Existing scheduler safe points and normal FIQs drain that work; IRQ delivery stays masked in each copy scope. RESCHED/barrier acknowledgement is atomic-only. No GIC or architectural NMI routing policy is imported.

The per-CPU comparator cache and CVAL/CTL programming are locally I/F-masked transactions. This prevents an urgent FIQ from disarming/rearming the comparator between an outer cache update and its later CVAL store. Cutoff rearming continues to preserve an earlier comparator.

A timer publishes its first pending IRQ timestamp before trying the Gate. An owner unlocks before checking that timestamp and notifying CPU0 through the existing reschedule IPI. Full fences make the two-atomic store/load handshake explicit: either the owner observes pending work or the timer observes the released Gate. A busy IRQ does not spin. An ordinary CPU0 Gate operation consumes pending expiry before its own action; remote close/death leaves it pending and retains its existing same-epoch synchronous low operation. No GPIO write occurs outside the Gate. An indefinitely stalled remote owner or MMIO access still prevents actuation; this proposal does not establish a bound for either.

`Memory::{read,write,copy_from}` keep fault/private-page preflight and every page lookup masked. Each page opens F only around its actual byte copy/fill, whose emitted memcpy/memmove/memset callees are audited leaves with zero stack descent. The RAII scope remasks F before the next page lookup. `AddressSpace::with_user` keeps every callback masked, including pager supply and its indirect Waiter wake: its descendant stack is not a closed leaf. Device/display mappings never open a window. I/D/A remain unchanged. Mapping/paging/COW/allocation, GC, handle, global-map and reclamation paths remain masked and need separate work.

Before every opening, the guard reads current SP and this CPU's active kernel stack bounds without locks while I/F are masked. It rejects invalid bounds, overflow and less than 784 bytes remaining. This is the exact audited returning urgent requirement (entry288 + dispatcher96 + Gate160 + Low96 + native-low80 + clock16 + integer-division48), not the 288-byte exception-frame check alone. The 208-byte trap dispatcher frame is released before its urgent tail branch. Gate checkpoints and byte leaf scopes permit no further positive SP descent after the check. These constants and that zero-descent claim require fresh emitted-code/stack metadata verification for any source/compiler change; they do not bound a synchronous fault/panic or physical latency. An insufficient-stack scope keeps F masked and continues its ordinary work. It does not claim a protection deadline.

## CPU qualification

Run this tool on an AArch64 host, with installed Rust targets and QEMU/HVF:

```sh
python3 -B dross/kernel/tools/cutoff-latency-check/check.py \
  --work target/cutoff-latency/qualified \
  --evidence /absolute/primary/results/audio/cutoff-latency/qualified \
  --baseline /absolute/primary/results/audio/cutoff-latency/baseline.json \
  --repo /absolute/task/worktree
```

The work directory belongs to this source tree. `--repo` supplies only repo-owned image/run/module tool source; it does not read another tree's build output. `baseline.json` binds the preceding 43 frozen deny-wrapper/probe payloads and the proposal base commit. The source extractor imports actual cutoff Core/Low/Admission/Gate/Controller modules and exact Rust dispatcher, guard/window, comparator, RAM-loop and masked user-copy bodies. Process/handle, mapping/preflight, SP/bounds reads, DAIF, timer sysregs, IRQ delivery and fixed actuator effects are RAM adapters. Serial tests exercise due/early expiry, pending/remote-unlock order, nonblocking IRQ contention, preserved byte copies and mapping lock, RAM/device admission, stack-reserve boundaries/overflow/low-stack copies, masked arbitrary callbacks and comparator interruption. Rejected source controls must fail those assertions. The existing 42 cutoff model tests also run.

The A64-softfloat kernel embeds a freshly built `rv-smoke` as init in a CPU-only image. The existing runner supplies its UART exchange and checks one/four-CPU ordinary GIC timer/deadline, migration, FP/TLS, IRQ, process and reclamation behavior. x86/RV kernel checks detect shared-source breakage. A separate normal A64-softfloat build embeds the freshly built production init,
with no audit-test feature. Both ELF/image identities are recorded. These
artifacts are CPU/build qualification only and never physical packets; neither
smoke guest runs Apple FIQ or GPIO.

For an integration baseline, snapshot those same 43 path identities from its
immutable Git commit, set `base_commit` in that receipt, and pass the matching
`--baseline-commit FULL_SHA`. This retains newer deny/probe fixes rather than
requiring their obsolete proposal versions. The receipt must state its origin;
no original baseline receipt is overwritten. `--cpus 1 4` is the default.

## Required native evidence before any high admission

The initial native step remains already-low only: compile/disassemble the exact A64-softfloat urgent call graph, check absence of SIMD/FP use and forbidden lock/allocation/logging calls, and establish kernel/interrupt stack headroom beyond the existing 288-byte entry guard. Prove FIQ routing and preserved state during actual preallocated RAM copies and CPU0 Gate wait; record due, IRQ entry, Gate acquire, action/readback, saved DAIF, CPU and pending-wakeup timing under controlled worst-case concurrent work. Include remote close/death owners, blocked IRQ paths, mapping/COW/pager/reclaim/handle/global-map workloads and nested ordinary timer/IPI activity. Work outside these scopes still needs a source-justified checkpoint or independent mechanism. Record masked interval and remote hold maxima as observations, not a universal bound.

Only a separately reviewed full latency budget, GPIO/PMGR raw-page-owner retention/no-off/no-reset contract, codec mode/gain readbacks and physical SDZ-to-output-silence evidence can admit high. A low GPIO write/readback or QEMU/host success proves none of physical speaker mute, 250ms protection, firmware/MMIO completion or worst-case CPU0 service latency.

## Primary references

- Arm *AArch64 Exception Model*, 102412_0103_02_en v1.3 (2025-02-06), [official document](https://documentation-service.arm.com/static/67ac57fb091bfc3e0a9479cc), SHA256 `147c6be114189e7764ed467a377c28185d36db75fd5ddf474041a9dc682db7f9`: PSTATE masks, exception entry and saved SPSR/ELR. No FEAT_NMI assumption.
- Linux `arch/arm64/include/asm/sysreg.h` at [`909e19853b312840dd6180c6db1af1d6dba26389`](https://kernel.googlesource.com/pub/scm/linux/kernel/git/mark/linux/+/909e19853b312840dd6180c6db1af1d6dba26389/arch/arm64/include/asm/sysreg.h), SHA256 `382ffc367239b8ae5c07b3b844b02ef20f2226d15b53e1de9a4850ddab8c5606`: DAIFSet/Clr immediate F bit0 and I bit1 only.
- m1n1 [`cf37927d6bf47c502136e7d2c9e61f946b0b8745`](https://github.com/AsahiLinux/m1n1/tree/cf37927d6bf47c502136e7d2c9e61f946b0b8745), `src/exception.c`, `exception_asm.S`, `cpu_regs.h`: existing Apple timer/IPI register references. The proposal preserves dross's current source/ACK rules.

Original frozen evidence belongs in `results/apple-m2/20261110-preflight/audio/cutoff-latency-1/`; separate guarded-successor qualification and emitted-code evidence belongs in `results/apple-m2/20261110-preflight/audio/cutoff-latency-guarded-1/` in the primary checkout.

## Integrated normal-build audit

`codegen_audit_guarded.py` is the frozen standalone receipt extractor. The
normal real-init integration uses `codegen_audit_integrated.py` because LLVM
outlines/inlines a different helper graph. That tool derives frames from the
PT_LOAD-identical metadata build and follows direct helper edges; all manually
reviewed exclusions and source invariants are recorded in
[CODEGEN-INTEGRATED-AUDIT.md](CODEGEN-INTEGRATED-AUDIT.md). No standalone frame
constant or cold-fatal exclusion is accepted without review of the merged ELF.
The integrated tests add wrong-CPU/unsupported-source terminal-stop coverage
and a rejected control that restores urgent formatting: 52 host tests and nine
negative controls. Synchronous hardware/RAM faults still use the independent
existing panic stack/reporting policy. That is not a proven lock-free urgent
fault policy; the candidate remains held for parent review of that boundary.

## Synchronous terminal successor

[CODEGEN-SYNC-TERMINAL-AUDIT.md](CODEGEN-SYNC-TERMINAL-AUDIT.md) supersedes the
145fc247 synchronous-fatal hold for the specific LOW-only source/CPU prototype.
A private CPU-local lifetime marker routes synchronous exceptions in guarded
windows/urgent work to a stackless terminal gate before panic reporting. An
early transient CPU-pointer tag handles nested aborts without another load.
`check-sync-faults.py` checks actual CPU BRK/nested-abort paths while holding
the heap lock, exact SP/DAIF state, unchanged ordinary reporting, and a rejected
private ELF gate-removal control. No Low completion or MMIO speaker-safety
property follows; the prototype still requires parent source review and later
physical latency measurement. The historical integrated/standalone reports
remain bound to their earlier ELFs.
