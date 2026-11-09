# RV64 gpud startup stall investigation

The 10 ms idle timer remains a workaround. No cause or replacement is established.
This investigation is separate from copy preemption and desktop responsiveness work.

Evidence: `results/five-idle-stall-audit-20261109/` in the main repository results archive.
The experiment changed no kernel code, initrd, persistent boot environment or storage.

## Historical hash audit

`audit.py` parses all 77 `stall2/*.events` outcomes and the actual U-Boot RAM SHA256
lines in their corresponding `*-run.log` files. Every outcome is present. Every
available saved Image/initrd matches those RAM hashes. All five groups use initrd
`3ae0d8759f8ff855139ca12980a3ae8837ceabf3f4a4cac5148be6166f228540`.

| Kernel RAM SHA256 | Watcher stalls / boots |
| --- | ---: |
| `511300b474137611bebec982aa6e32e119c666f0442ecae629ba98782bbdab47` | 5/17 |
| `2a641378215039f9032a5193a9104c83c077f90bca8b9f28a8d93fa5142a5a65` | 0/19 |
| `535f7799866e71eac0046677d6fda3b258f22bd88bbd543c1b95ccfa74df3496` | 0/15 |
| `a194bccf4208af57b285ac880f41b10e060302f5ef59f6cea07973a1c7272b49` | 0/15 |
| `800c00701c81094a5f2e2da5809a8d341ae0f3827fb2037dc6414fd14e6d4d5c` | 4/11 |

Keep these denominators separate. The original build record and dirty diff remain
unknown. The archived rebuilt Image differs in 31,827 bytes, all within its
embedded init ELF. A clean exact kernel reproduction is now established below;
the embedded init remains a retained binary input. Raw original Image disassembly
independently confirms the saved h6 PC `0x8025218e` is `sd a5, 0(a4)`.

The m/n archive is not 15 versus 11 strictly alternating pairs. Event mtimes show
n1,n2; then m1/n3 through m9/n11; then m10 through m15. The alternating overlap
is 0/9 versus 3/9. File mtimes are evidence of ordering, not an embedded clock.

`stalled False` also does not mean immediate startup. Eleven of the original
kernel's twelve such trials have a 4.948–5.203 s CP-ready-to-serving gap; f5 has
no gap at the watcher's resolution. Preserve latency as well as watcher outcomes.

Reproduce the audit on the controller:

```sh
python3 results/five-idle-stall-audit-20261109/audit.py \
  results/rv64-gpu-20261106/stall2 results/five-idle-stall-audit-20261109
```

## Clean exact kernel rebuild

Clean source `8c0c9bec515e73387645de8dd13d2145f5b72734` now reproduces the entire
original Image, SHA256 `511300b474137611bebec982aa6e32e119c666f0442ecae629ba98782bbdab47`.
The input init ELF is extracted from the original initrd: 869,936 bytes, SHA256
`67c407b3626e6ba768597d89945a6c171f4e4de0b7e0ec67085788a25737ecc2`.
It also matches the original Image's embedded ELF at flat offset `0x5ad48`.
Replacing that range in the old archived rebuild explains all 31,827 differences.

The fresh build used rustc 1.99.1 (`58cf8f9c3`, 2026-10-13), `--release`, target
`riscv64gc-unknown-none-elf`, package `dross`, feature `audit-test`, and
`DROSS_RV_INIT` pointing to that retained ELF. Compiler path remapping reproduces
the original Cargo/Rustup/source paths embedded in panic metadata. An initial
unmapped Linux build did not match and is retained as a failed attempt; no output
bytes were patched in the successful build.

Both builds ran on Voyage under `nice -n 19 ionice -c3`, with four Cargo jobs,
the required tools environment, and separate source/target trees. Comparing
source contents against the archive after building found no differences; tar
reported only the expected extracted-owner/group metadata differences. The successful
ELF SHA256 is `f8a0e130182d4a78e68485d6bdabbe8e625a8c550e66a46af001df8e2bf7f307`.
Local byte comparison confirms the entire rebuilt Image equals the hardware-tested
binary. This establishes an exact kernel-source reproduction, with the retained
init and complete initrd explicitly outside the source-rebuild claim.

Commands, path maps, source archive, compiler output, artifacts and comparisons:
`results/five-idle-stall-controls-20261109/{build-exact-remap.sh,exact-rebuild.json,artifacts/}`.
The completed Voyage scratch tree was retired through `scripts/retire-scratch.py`,
preserving its logs and results in `results/five-idle-exact-build-retired-20261109/`.

## Original-binary software-interrupt probe, 2026-11-09

The retained original kernel `511300b4…` and initrd `3ae0d875…` ran twelve times.
Every boot independently verifies both hashes in U-Boot RAM. Controller source
is clean `489fa4252b860d396573b0922fee8df922b65098`.
`provenance.json` pins the host runner and probe scripts.
The current RAM chain loader also differs from the historical run, so these
trials remain a separate group.

The new watcher waits for 15 s of silence, versus the historical 8 s watcher.
Two trials (wake05, wake11) reach that threshold. Five others have spontaneous
4.941–5.161 s gaps and five complete at the watcher's immediate resolution.
This is 2/12 at the new threshold, not a revised historical stall rate.

Both long stalls have the same intervention result:

1. Only hart 0 is declared to OpenOCD. Application harts are not examined or halted.
2. Two passive CLINT samples, separated by about one second, leave the system
   stalled. All five MSIP values are zero; hart 2 has an overdue comparator;
   hart 1 has comparator `u64::MAX`.
3. Hart 0 writes 1 to hart 1's MSIP at `0x02000004`.
4. The same OpenOCD session reads MSIP cleared and hart 2's comparator advanced.
   The gpud serving marker follows. No application-hart halt was used.

| Trial | CP-ready | First passive read | Second passive read | MSIP step | Serving observed |
| --- | ---: | ---: | ---: | ---: | ---: |
| wake05 | 18.825 s | 34.014 s | 35.145 s | 35.279–35.472 s | 36.618 s |
| wake11 | 18.372 s | 33.413 s | 34.554 s | 34.684–34.874 s | 36.004 s |

`wake*.events`, `wake*.{passive1,passive2,msip1,msip1after}.{cfg,tcl,jtag}` and
`new-trials.json` retain the observations. UART is polled after the follow-up
sample, so its serving timestamps bound observation time, not interrupt latency.

This supports dependence on the software-interrupt intervention. It does not
prove the stopped instruction in these two new events, identify a cache/clock/
translation failure, or exclude scheduler and firmware effects. Passive reads
control for read traffic. A zero write to the same MSIP address and an interrupt
to a running or non-application hart remain unmeasured write/wake controls.

The finite probe ran under gpuq Five ticket 157 and the installed normal-class
unmatched-board queue/lock. At completion, powered warm reset, board serial
identity and a fresh stock U-Boot prompt were verified before release. See
`result.json`, `recovery-{uart,jtag}.log` and `legacy-lock.json`. No Linux boot,
firmware write, AC power operation, audio or video was used.

## Existing idle-cost measurements rechecked

The four physical `cost-r{0,1}-tick{0,1}` runs in
`results/rv64-stall-followup-20261106/` identify source
`e100d3ff75ebb8714caf1450d243d8300fdda3e1`, pass their fixture markers and match
the saved Images' U-Boot RAM hashes. The 410,488-byte Images differ only in the
tick-enable byte at `0x642b8`:

- off: `55cbeb6a1866a054dc40debbd95d29bfc52675141280d60f2949f3fd201a4531`
- on: `60bae09f906c0e17a3cfa8cc97e95b175c5c4ae8f0eff1f0eab6c198ce3b433d`

Subtracting each AP's off count from its on count gives 7,148.92, 7,137.12 and
7,111.18 additional retired instructions per timer wake, repeated in reverse
boot order. There are about 100 wakes/s per idle AP. This kernel-only fixture
has three idle APs and a busy observer, plus diagnostic atomics. It measures
instruction overhead, not production utilization, whole-board idle power or
watts. The apparent WFI counter gating prevents a utilization claim from the
cycle/wall-time ratio. Reaudit output: `idle-cost-reaudit.json`.

## Same-address write-zero controls, 2026-11-09

Seven additional native boots produced three >15 s stalls. These are a separate
cohort from the preceding twelve boots and historical archive. The first finite
run stopped conservatively after control02 did not complete; its continuation
kept the same measurement windows and added checked recovery before continuing
after a noncompletion. Both used new normal-class board queue leases (gpuq 159
and 161), checked stock-U-Boot recovery and the exact original RAM hash pair.
They stopped after the third reproduced stall, below the twelve-boot ceiling.

Every reproduced stall received only hart-0 JTAG examination: two passive samples,
a one-second pre-write window, MSIP write-zero/readback at a MAX-comparator target,
three seconds of observation, another passive read and a one-second observation,
then MSIP write-one to the same address. All three survived the write-zero controls.

| Trial | Target hart | Write-zero session | Last no-marker poll before write-one | First serving marker window | Outcome |
| --- | ---: | ---: | ---: | --- | --- |
| control02 | 1 | 35.982–36.234 s | 40.417 s | none through 44.835 s | Overdue comparator changed to MAX; startup not completed within the bounded window |
| control04 | 2 | 36.132–36.373 s | 40.556572 s | 40.556572–40.803606 s | Serving marker observed during write-one session |
| control07 | 1 | 35.875–36.115 s | 40.334451 s | 40.334451–40.579914 s | Serving marker observed during write-one session |

All MSIP zero readbacks were zero. Comparator state remained unchanged through
the control windows. After write-one it advanced in control04/control07 and
became MAX in control02. The unchanged future comparators in the successful
cases had deadlines later than the write-one interval. The arrival windows
include OpenOCD initialization, the write and readbacks; they are not precise
interrupt latencies. A marker during any earlier control window would have
prevented write-one and been classified in that earlier phase. Host-only mocked
checks exercise that natural-recovery path and the bounded noncompletion path.

This separates the observed write-one behavior from same-address write-zero
traffic in these three events. It does not prove WFI state from a MAX comparator,
identify the running/stuck application hart, or distinguish hardware, firmware
and scheduler causes. No application hart was halted, and no interrupt was sent
to a guessed running/stuck hart. control02 prevents a claim that one such wake
always completes startup. The tick workaround remains untouched.

Evidence: `results/five-idle-stall-controls-20261109/` and
`results/five-idle-stall-controls-continued-20261109/`; the first contains
`combined-control-trials.json`. Both `result.json` files have checked recovery
and `safe_to_release: true` before lease release. These are successful experiment
lifecycles, not a claim that every native startup completed.

Further experiments should use the exact-source ELF to add passive scheduler/
memory progress observations before comparing positively identified hart states.
A replacement still needs repeated end-to-end benefit before retention. Use a
new normal queue lease between batches; do not hold hardware while preparing them.

## CIP-1293 vendor lead: bit-zero experiment

The SiFive-authored November 12, 2024 errata notice describes L2TLB-search blocking
after writes and prescribes disabling D-cache clock gating with Feature Disable
CSR `0x7C1` bit 0. This is a specific vendor lead, not an identification of the
startup-stall cause. [SiFive notice, mirrored copy](https://device.report/m/aa8710b3c7b33949478b80f0c35f9f2ae3c338406655f3c960d189d876d21a5f).
OpenSBI's separate FU740 CIP-1200 handling uses global `SFENCE.VMA`; it does not
establish the CIP-1293 workaround as a fix for this case.
[OpenSBI FU740 source](https://github.com/riscv-software-src/opensbi/blob/master/platform/generic/sifive/fu740.c).

Twelve new native boots used the unchanged original Image/initrd, with the idle
tick absent. Bit 0 was clear/set in sequence `0,1,1,0` repeated three times.
Both arms had identical preboot debug exposure: examine and halt all five harts,
read the CSR, change only bit 0 on U74 harts 1–4, read back and resume. S7 hart 0
was read and left unchanged. Hardware execution breakpoints at exact kernel
entries `_start=0x80200000` and `rv_secondary=0x8020009a` verified each U74's full
CSR value after firmware handoff. Each breakpoint was removed and its hart
resumed at entry, before application startup. All 48 entry checks showed S-mode
and the assigned full CSR value (`0` or `1`). There were no Image modifications
or source-layout differences between arms.

The entry debugger exited before gpud startup. During measured stalls only hart 0
was declared to the CLINT reader; no application hart was halted or sampled.
Entry checks prove the setting survived firmware handoff; they are not continuous
CSR observations during a stall.

| CSR bit 0 | Boots | >15 s stalls / supervisor startup failures | Completed CP-ready-to-serving latencies | Completed-only median |
| --- | ---: | ---: | --- | ---: |
| 0 | 6 | 3 | <0.1, 5.020, 5.057 s | 5.020 s |
| 1 | 6 | 2 | 4.972, 5.035, 5.063, 5.079 s | 5.049 s |

All five long stalls reached `gpud did not come up: Err(TimedOut)` at approximately
30 s after CP-ready. They are startup failures, not successful trials omitted
from the latency table. UART was polled every 100 ms, so the 29 ms difference
between completed-only medians is below that observation resolution. Primary
hart identity varied and is retained per trial in the entry logs and analysis.

Bit 0 set did not prevent the startup failure in cip07 or cip10 and did not remove
the familiar five-second gaps. This small cohort demonstrates no reliable
end-to-end startup benefit. It does not identify or exclude the vendor erratum
as an underlying mechanism in other conditions. Keep the idle tick; retain no
production option or firmware change from this experiment.

Evidence: `results/five-idle-cip1293-v2-20261109/`, including `analysis.json`, the
protocol/scripts, all actual U-Boot RAM hashes, entry CSR checks, UART logs and
hart-0-only CLINT samples. The original hashes matched in every trial. gpuq 166
and the normal unmatched-board guard covered the run. Before release, fresh stock
U-Boot serial/prompt recovery and CSR bit-zero restoration to zero on all U74s
were verified; `result.json` records `safe_to_release` and `bit0_restored`.

One earlier setup attempt is excluded separately in
`results/five-idle-cip1293-20261109/SETUP-FAILURE.txt`. Its host hook also matched
the RAM chainloader boot command, so no Dross kernel boot occurred. Its first
automatic recovery overlapped the finishing OpenOCD process; the guard retained
both exclusions until manual stock-U-Boot recovery and CSR restoration passed.
The corrected hook is covered by a host-only two-command regression check and
uses a wall-clock entry deadline. Failed logs remain archived. No firmware
partition, persistent U-Boot environment, Linux boot, audio or video was involved.

## Source-owned store/WFI discriminators

Two diagnostic kernels based on the now byte-proven clean `8c0c9bec` kernel
source used the retained original embedded init ELF and external initrd. They
divert boot before userspace and run controlled comparisons with CPU 0 writing
and the three APs either busy or in WFI. They do not run the desktop workload.
Each passed its control/lifecycle gate in QEMU before two physical boots through
the normal queue, under gpuq tickets 170 and 172 respectively. Every physical
run verified its Image's actual U-Boot RAM hash, all output values and checked
stock-U-Boot recovery before release.

The first fixture (`2f833ae0`, Image `fce0c395…`) compares 64-byte and 1 MiB
stores after writer ownership, remote shared reads or remote dirty last-touch.
The second (`c3915941`, Image `7345b6b5…`) independently varies remote dirty
data and remote page-table cacheline last-touch, and warm versus cold writer
TLB. Cold cases execute global `SFENCE.VMA` on the writer immediately before
measurement. The remote PTE store writes the identical value; every PTE bit is
verified unchanged afterwards. Last-touch protocol does not directly inspect
cache tags.

There is no allocator or scheduler lock held across a comparison. Preparation
finishes while the APs are awake; measurement starts after a 5 ms settling
interval. AP timestamp recording is local until after rescue in the TLB
variant. The writer does not read participant status, print or check output
until the common 250 ms rescue deadline has passed. Each case records first
volatile store, bulk stores and final fence separately, plus each participant's
WFI interval and rescue time. Full per-case distributions remain in the two
`physical*.analysis.json` files per fixture.

Both fixtures completed 192/192 physical cases correctly and settled, with
96 WFI cases each. No store was coupled to the rescue deadline. First-store
duration was at most 1 microsecond, at the board's 1 MHz timer resolution.
Maximum bulk-plus-fence duration was 1.557 ms busy / 0.881 ms WFI in the first
fixture, and 1.577 ms busy / 0.729 ms WFI in the TLB fixture. Warm/cold maxima
were 1.577 / 0.724 ms. These isolated timings are not product improvements.
The historical plain-store stall was not reproduced; these negative synthetic
results do not exclude another ownership or translation condition in it.

Evidence: `results/five-store-wfi-20261109/` and
`results/five-store-tlb-20261109/`, including source snapshots, complete hashes,
ELFs, build logs, physical UART logs, timer traces and checked recovery.

### Confirming the 10 ms workaround was absent

Both fixture sources divert the primary hart to `store_probe::controller`
before `boot::start`, and APs to `participant` before `sched::idle`. These
functions never return. Both explicitly clear SIE and never set it in their
loaded machine code. `sched::init_cpu` constructs the idle state and does not
arm a timer. Each AP uses `timer_arm(deadline)` to replace any earlier deadline
with the single 250 ms rescue, then disarms with `timer_arm(u64::MAX)`.
Rust interrupt and scheduler handlers cannot run during this SIE-off window.

The audit matches the loaded Image SHA in each physical U-Boot transcript to
the retained ELF/source. Across all 576 physical WFI participant intervals,
every recorded return count is exactly one and every first return equals the
programmed rescue deadline at 1 microsecond resolution. For example, TLB
physical1 case32 has AP entry `24467127`, deadline/first return `24717126`
and exit `24717127` for all three APs. This is approximately 250 ms in WFI,
without intervening 10 ms wakes. Each archive's `tick-audit.json` and
`{controller,participant}-tick-audit.asm` retain source lines, assembly and
timer evidence.

The exact original desktop kernel `511300b4…` also predates the idle timer;
ordinary scheduler timers still exist there. Current-main deployments retain
the 10 ms idle workaround. No production timer change follows from these
synthetic experiments.

## Deterministic A-exit/B-wake scheduler path

Source review found a distinct software path after idle's final queue check:
an SSIP can select A; A exits; switching back to idle reaps A and publishes
`A.exited`; its real `WaitCell` wakes blocked B on that same CPU. The local wake
sets `need_resched` and queues B without sending an IPI. The interrupted
`preempt_point` then returns to WFI, past the outer idle loop's queue check.
The outer post-reap queue check does not cover this nested interrupt path.

The diagnostic source `ab37c25c` constructs actual blocked kernel continuation
threads A and B in a real process, registers B on A's exit wait cell and wakes
A through the normal remote wake/IPI path. CPU 1 is gated after idle's last
queue check; no queue guard is held across the gate or WFI. A preparation IPI
keeps it awake during allocations and is cleared before the real wake. The
fixture waits for the real SSIP to be pending with SIE off, then executes the
original `CSRsi SIE; WFI; CSRci SIE` sequence. This deliberately forces a
specific interrupt boundary; it does not measure its natural frequency.

At SSIP trap return, after scheduling, the fixture records whether the actual
B TID is runnable in the run queue, queue length, `need_resched`, SIP and the
saved SEPC. It logs only after a 120 ms observation window. A single 100 ms
timer is the rescue; there is no 10 ms idle tick. After each case, both thread
exit states, process live-thread count, CPU thread count, execution charges and
zero remaining account bytes must be restored.

Four QEMU cases and one physical boot with four cases reproduced this exact
path. The board returned to `SEPC=0x80237676`, the loaded WFI instruction,
with actual B queued, `need_resched=true`, queue length 1 and SIP zero in all
four cases. A was reaped 89–105 microseconds after publication. B ran only
5–10 microseconds after the rescue deadline, 100.003–100.007 ms after
publication. The loaded Image is
`6de29bf202cc6b20a0e3f329820800c5e703739188758739538c7a751919d41f`.

The matched control `eb5ad3ef` swaps the existing 4-byte CSRsi and WFI
instructions: `WFI; CSRsi SIE; CSRci SIE`. The architecture requires WFI to
resume for a locally enabled pending interrupt independently of global SIE,
and interrupt-condition reevaluation immediately after CSR enable writes.
[RISC-V Privileged ISA, WFI and interrupt rules](https://docs.riscv.org/reference/isa/v20260120/priv/machine.html).
Its QEMU gate passed before one physical control boot. Both Images have
451,504 bytes. Only 41 bytes differ: four instruction bytes in the eight-byte
swap, one relocated WFI-label reference byte and 36 bytes of fixed-length
source identity. All other Image bytes are identical; `image-difference.json`
retains every range. This preserves code layout rather than comparing another
independently shifted kernel.

The control records the same actual queued-B/need/SIP state but returns to
`0x8023767a`, CSRci after WFI at `0x80237672`, in every case. B runs before
rescue, 3–6 microseconds after A reap. Per-case publication-to-B latencies:

| Ordering | Case 1 | Case 2 | Case 3 | Case 4 |
| --- | ---: | ---: | ---: | ---: |
| Original, physical | 100,007 us | 100,003 us | 100,004 us | 100,004 us |
| WFI before SIE, physical | 114 us | 91 us | 92 us | 92 us |
| Original, QEMU | 100,734 us | 100,666 us | 100,692 us | 100,641 us |
| WFI before SIE, QEMU | 1,295 us | 556 us | 548 us | 455 us |

All eight physical cases passed thread/process/account restoration. These
establish a controlled software lost wake and a local ordering discriminator.
They do not establish that the historical startup stall traversed this path,
explain the historical IRQ-off plain-SD capture, or measure desktop startup
benefit. The main idle tick stays unchanged; no production ordering option or
fix is retained from this fixture alone.

Evidence: `results/five-idle-reap-20261109/` and
`results/five-idle-reap-control-20261109/`, including complete source archives,
loaded Image/ELF hashes, actual U-Boot RAM hashes, traces and per-case analysis.
The control analyzer calls its predicate `control_expected`, distinct from the
original delay's `reproduced` predicate; initial derived files with the earlier
ambiguous field label remain alongside the corrected output. gpuq tickets 176
and 178 and the normal unmatched-board guard covered the separate boots.
Both verified powered warm-reset recovery, board identity and stock-U-Boot
prompt before release. No application-hart debugger halt occurred in a measured
case. No firmware/environment write was involved.

## Current-main correctness port, with the tick retained

Production-only commit `c9fefd89777cd108a9915de4ce6639bf57f9b398`, based on
published main `86a7c99a`, changes RV64 idle's three-instruction sequence to
`WFI; CSRsi SIE; CSRci SIE` and explains the measured scheduler failure.
The existing 10 ms `arm_timer_by` expression and workaround remain unchanged.
This commit contains no fixture hooks or optional switch. It is a correctness
fix for the independently reproduced software path; it does not identify the
historical plain-store cause or replace its workaround.

Separate diagnostic branches port the real A/B lifecycle to current main's
post-SMP boot summary. They retain the production 10 ms timer, record its
actual armed deadline and first timer IRQ, and keep the original 100 ms timer
as a fallback. Thus the original ordering should delay B until about 10 ms,
not 100 ms. Original and fixed cases retain actual queued-B/need/SIP/SEPC
checks and thread/process/account restoration. Their preparation serves
interrupts while CPU 1 stays awake waiting for `PREPARED`, so CPU 0's process
and guarded-stack allocations can receive remote TLB service. Phase messages
precede the measured window; neither arm logs during measurement.

| Current-main ordering | Physical publication-to-B, four cases | QEMU publication-to-B, four cases |
| --- | --- | --- |
| Original (`f3413d69`) | 10,009; 10,007; 10,007; 10,007 us | 10,339; 10,089; 10,100; 10,102 us |
| WFI before SIE (`1fc9d98f`) | 111; 92; 93; 92 us | 1,204; 400; 365; 396 us |

All original physical cases return to the loaded WFI at `0x8023278a`, with
B queued, `need_resched=true`, queue length 1 and SIP zero, and complete only
after the recorded 10 ms timer IRQ. All fixed cases capture the same queue
state but return beyond WFI to CSRci at `0x8023278e`, and B runs before that
timer. The first-timer timestamp remains zero until the fixed window ends.
All eight cases restore both thread exits, live-thread and CPU-thread counts,
execution charges and account bytes to zero. The two 467,376-byte Images differ
in only 43 bytes: four instruction bytes, one moved WFI-label reference byte
and 38 fixed-length source-identity bytes. Every other loaded byte is identical.

The production commit's separately built normal `rv-smoke` Image passes the
standard four-application-hart suites on QEMU `sifive_u` and `virt`, then on the
board. Native checks include timer/event-queue deadlines, cross-core thread
wakes, FP/FCSR/TP preservation, process IPC/handles/account reclamation, fault
containment and UART interrupt delivery/ACK, followed by the explicit successful
halt marker. Production Image SHA:
`421bb7bfa303f841d5384d60f48eda7a8fe494967aa3ee3bcbd4bbad9fe22072`.
The normal payload was rebuilt from this production source; only the diagnostic
fixtures use the retained embedded init input.

Evidence: `results/five-idle-order-main-v2-20261109/`. Each of the three board
boots matches its saved Image's actual U-Boot RAM hash. The optional single
hart-0-only flag observation, declared for a 15 s unchanged native phase with
a 10 s debugger bound, never fired. gpuq 180 and the normal board guard covered
the finite batch; powered warm reset, board identity and stock-U-Boot prompt
were verified before release (`safe_to_release: true`). No application hart
was halted during a measured case. No firmware/environment write occurred.

An earlier current-main native attempt under ticket 179 is retained separately
in `results/five-idle-order-main-20261109/INCOMPLETE-ATTEMPT.txt`. It actually
loaded the correct Image/initrd and reached the fixture source banner, but
produced no case rows before a host interruption. Its initial classification
as a preboot SSH failure was incorrect; the upload completed in 40.587 s.
That incomplete native boot is excluded from correctness counts. It lacks
phase evidence and does not establish why progress stopped. The revised
preparation protocol's success does not prove that remote TLB service caused
the earlier nonprogress. Both attempts and checked recovery logs remain.
The retry uses task-owned `ssh`/`scp` symlinks to system clients while preserving
Python 3.14 and the rest of PATH; no global wrapper/config changes were made.
