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

Keep these denominators separate. The original kernel's exact source and dirty
diff remain unknown; `8c0c9bec` is a best baseline, not a source match. The archived
rebuilt ELF differs in 31,827 bytes. Raw original Image disassembly independently
confirms the saved h6 PC `0x8025218e` is `sd a5, 0(a4)`.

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

## Original-binary software-interrupt probe, 2026-11-09

The retained original kernel `511300b4…` and initrd `3ae0d875…` ran twelve times.
Every boot independently verifies both hashes in U-Boot RAM. Controller source
is clean `489fa4252b860d396573b0922fee8df922b65098`; it does not identify the
retained kernel's source. `provenance.json` pins the host runner and probe scripts.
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

## Next discriminating measurement

Before another interrupt-wake batch, add a same-address MSIP write of zero with
readback and a bounded observation interval, then the write of one. Compare an
idle-hart wake with a running or non-application-hart interrupt. Keep the same
retained binaries, passive hart-0-only initialization and explicit thresholds.
Use a new normal queue lease between batches; do not keep hardware while
preparing controls. Source-matched reproduction remains necessary for a source
fix, and a replacement needs repeated end-to-end benefit before retention.
