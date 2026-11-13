# Sleep (CPU idle, screen off, system suspend): development plan

Written 2026-11-12. Baseline: webb3/f84ee13a41 at 01fea7fa.

## 1. Summary

"Sleep" on this phone is three separate things, planned here as separate stages with separate exits:

1. **CPU idle.** An idle core asks firmware (PSCI `CPU_SUSPEND`) to power it down instead of
   waiting in WFI (wait for interrupt, clock-gated but powered). Today every idle core sits in WFI.
2. **Screen off.** The panel is a Samsung AMOLED driven by the bootloader's display setup, which
   keeps scanning one framebuffer. Dross has no display driver, so it cannot send the panel a
   command. The only path that needs no driver is a black frame, which on AMOLED turns the pixels
   off but leaves the panel logic, DSI link and display controller running.
3. **System suspend.** All cores down, the application processor's power controller (RSC) hands its
   "sleep set" of power votes to the always-on processor (AOP), and the SoC may drop its main rail
   (CX). Wake comes through the PDC (power domain controller, the always-on wake interrupt
   controller) or a timer.

The work is mostly kernel: a save/restore path for a core that loses its state, a way to wake a core
whose own timer stopped, and later a second vote set in the RPMh ledger. Suspend also needs every
driver to stop and restart on request, which only the GPU can do today.

**Hardest part:** system suspend that actually reaches the SoC's low-power state. It needs the
display controller, UFS, USB, GPU, modem, WLAN and ADSP all to release their power, and it needs the
power ledger, which by design never lowers a vote, to learn a sleep set. That is most of an OS, not
one task.

**Biggest unknown:** whether the hardware watchdog still counts and bites while every core is powered
down. If it freezes, a failed wake leaves the phone dark with no automatic recovery.

**Honest expectation:** CPU idle alone will probably save little that can be measured, because the
screen is lit and every rail, clock and bus vote is held at its boot maximum until reset. The plan
measures it anyway and keeps it only if the number is repeatable. A first task should do stages 0 to
4 (reference, host work, read-only inventory, per-core power-down, measurement), optionally stage 5
(black-frame blanking), and stop there with a report.

## 2. Definition of done

For the first task (stages 0 to 4):

- Stage 3: cores 1 to 7 enter PSCI power-down state `0x40000004` from the idle loop and resume, with
  core 0 kept in WFI. 1000 enter/resume cycles per core with no fault, wake latency reported, and the
  existing window/GPU fixture still passing with idle states on. 3 boots in a row.
- Stage 4: one number, in mA at the battery, for "idle with power-down" minus "idle with WFI only",
  from alternating windows in the same boot, with the spread between windows. Idle states stay in
  the tree only if the difference exceeds three times that spread in 2 boots; otherwise the entry
  path is removed and the result recorded (`AGENTS.md`).
- A read-only inventory (stage 2) that answers the open questions in section 4 and a written
  go/no-go for stage 6.

For the whole plan, when its dependencies exist:

- Screen blank and unblank by power key or touch, 10 times in one boot, with the measured saving.
- All cores down with a timer wake, 100 cycles in one boot, watchdog recovery proven first.
- Suspend entered and left 20 times in one boot by timer, then by power key; the SoC sleep counters
  (`aosd`, `cxsd`) read before and after, and the battery current during sleep reported.

Out of scope: CPU frequency and thermal limits (their own plan); a display driver; charger or fuel
gauge code (battery plan); SPMI, PMIC and GPIO interrupt access (buttons plan); USB device mode (USB
plan); core hotplug by `CPU_OFF` (not needed, see 6); hibernation; any policy for when a user-facing
system should sleep; modem operating mode and network registration.

## 3. Baseline

### 3.1 What exists

| Area | State | Evidence |
|---|---|---|
| Idle loop | Tickless. An idle core arms its timer only for a real deadline, then runs `wfi`. | `dross/kernel/src/sched.rs:1033-1073`, `dross/kernel/src/arch/aarch64/context.rs:45` |
| Idle hook | `pm::idle_safe_point()` is called at the top of every idle pass. Empty on device-tree boards; the Deck uses it to park cores for S3. | `dross/kernel/src/sched.rs:1035`, `dross/kernel/src/platform/fdt/pm.rs:2`, `dross/kernel/src/platform/x86/pm/mod.rs:262` |
| PSCI | `smc` only. Used for `CPU_ON` (`0xc4000003`), `SYSTEM_OFF`, `SYSTEM_RESET`. No `CPU_SUSPEND`. | `dross/kernel/src/platform/aarch64/mod.rs:434-449`, `:616` |
| Core start | Cold start of a secondary at `a64_secondary`; no resume entry. 8 cores start on the phone. | `mod.rs:192-200`, `:646`; `results/oneplus-6/port-20261111/adsp-power-1/console026-ocr.txt` line 7 |
| Timer | Per-core virtual timer (`CNTV`). No memory-mapped timer, no shared wake timer. | `dross/kernel/src/platform/aarch64/generic_timer.rs:24-26` |
| Per-core busy time | `SYSTEM_CPU_TIME` (syscall 98) returns nanoseconds a core has run threads. | `dross/abi/src/lib.rs:133`, `dross/kernel/src/syscall/task.rs:110` |
| Suspend syscall | `SYSTEM_SUSPEND` (59) with a fixed 64-byte request exists; returns `NotFound` on device-tree boards. | `dross/abi/src/pm.rs`, `dross/kernel/src/platform/fdt/pm.rs:6` |
| Suspend coordinator | `powerd::coordinator`: up to 16 owners, quiesce and resume orders, checked proofs. `system-pmcheck` is the Deck's working fixture. | `dross/user/powerd/POWER.md:209-229`, `dross/user/system-pmcheck/POWER.md`, `dross/kernel/PM.md` |
| RPMh | Active-only requests through one kernel owner and a ledger that never lowers a vote. Sleep, wake and control TCSes (command slots) "are never touched". | `dross/user/qcom-platform/src/rpmh.rs:2`, `dross/user/qcom-platform/README.md:28-30`, `BROKER.md` |
| RSC and stats pages | Read-only grants exist for the RSC (`0x179e0000`+`0x4000`) and the SRAM page `0x0c3f0000`. | `dross/user/qcom-platform/README.md:37-39` |
| Watchdog | Whole-boot guard, 15 s bark, 18 s bite, armed with ENABLE 1. Pets only by rule, per kind of operation. | `dross/phone/WATCHDOG.md`, `dross/kernel/src/platform/aarch64/qcom_watchdog_runtime.rs:15-16`, `:36-63` |
| GPU | Each fixture ends with GMU slumber, proven on the phone. | `driver/adreno630/README.md:36`, `dross/phone/ENCHILADA.md:16-17` |
| Remote processors | Modem and ADSP boot; SMP2P receive for the modem; GLINK/QRTR polled by the caller. No stop path. | `driver/qcom-mss/README.md:92-95`, `results/oneplus-6/gps-20261112/kernel-half.md` |
| Display | Bootloader framebuffer at `0x9d400000`; CPU copy to the panel. | `dross/phone/ENCHILADA.md:253-255` |

### 3.2 What is missing

Searched `dross/kernel/src`, `dross/user`, `driver/` and `dross/phone` for: `cpu_suspend`,
`0xc4000001`, `cpuidle`, `idle state`, `hotplug`, `CPU_OFF`, `armv7-timer-mem`, `pdc`, `spmi`, `rtc`,
`smp2p`, `sleepstate`, `hibern8`, `START STOP`, `tsens`, `bq27`, `fuel gauge`, `dsi`, `dpu`, `mdss`.

- `CPU_SUSPEND`, idle-state selection, a resume entry for a core that lost state: **not found**.
- Core hotplug (`CPU_OFF`): **not found** (only in the QEMU probes under `dross/phone/qemu`).
- A wake path for a core whose timer stopped (memory-mapped timer frame, or wake by another core
  for a deadline): **not found**.
- PDC interrupt controller: **not found**. The only `pdc` hits are the modem reset block and the
  GPU's own PDC (`dross/kernel/src/platform/aarch64/qcom.rs:92-93`).
- SPMI, PMIC power key, RTC: **not found**. Fuel gauge and temperature sensors: **not found**.
- DSI or display controller code: **not found**. The only mention is a note that register
  `0x0AE71030` (autorefresh) should be read one day (`dross/phone/README.md:161`).
- Sleep set and wake set in the ledger; any lowering of a vote: absent by design.
- Quiesce and resume operations in the phone drivers: only the GPU's slumber. UFS leaves out
  "hibernate, power down with START STOP UNIT" (`dross/user/ufsd/README.md:101`); touch has no
  "GPIO/IRQ binding, power management" (`driver/qcom-geni/README.md:68`); `dwc3d` "has not touched
  real hardware" (`dross/user/dwc3d/README.md:11`).
- A session longer than the watchdog allows, other than the touch-poll and modem-session pet rules.

## 4. How it works on this phone

Trees: "stock" is `results/oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb`, the tree the
phone is booted with after adaptation. "Mainline" is `mainline-input.dtb` (Linux v6.12) beside it.
Decompile both with `dtc -I dtb -O dts`. "R11" is the OnePlus kernel source named in section 12.

### 4.1 CPU idle states

| Fact | Value | Source | Status |
|---|---|---|---|
| PSCI method | `smc`, `arm,psci-1.0` | both trees, `/psci` | verified |
| Per-core states, stock | "wfi" mode 1; "pc" mode 3; "rail-pc" mode 4; both power-down states marked `qcom,is-reset` and `qcom,use-broadcast-timer` | stock `/soc/qcom,lpm-levels` | verified |
| Per-core state, mainline | `0x40000004` for both core types, `local-timer-stop` | mainline `/cpus/idle-states` | verified |
| Cluster state | Stock "llcc-off": mode `0xc24`, shift 4, needs cores in "rail-pc", `qcom,notify-rpm`. Mainline `cluster-sleep-0`: `0x4100c244`. | both trees | verified |
| The two encodings agree | R11 builds `(reset<<30) + (level<<24) + (0xc24<<4) + 4` = `0x4100c244` | R11 `drivers/cpuidle/lpm-levels.c` (`psci_enter_sleep`) | verified |
| Latencies (µs) | See 11.2 | both trees | verified |
| Mode used by Linux v6.12 here | OS-initiated (the OS tells firmware when the last core of the cluster goes down), set with `SET_SUSPEND_MODE` when `PSCI_FEATURES(CPU_SUSPEND)` bit 0 is set | Linux `cpuidle-psci-domain.c`, mainline `/psci` power domains | verified in source; **unconfirmed** on this firmware |
| Mode used by stock Android | Never sets a suspend mode, so firmware stays in its default (platform-coordinated); the kernel still sends the composite value only when all cores are idle | R11 `drivers/firmware/psci.c`, `lpm-levels.c` | verified in source |
| Other SDM845 firmware differs | Cheza boards use `0x40000003`, `0x40000004` and cluster `0x400000F4` | Linux v6.12 `sdm845-cheza.dtsi` | verified; do not use on this phone |

A power-down state returns in one of two ways: the call returns (firmware chose not to power down)
or the core restarts at the entry address given in the call with the MMU off, as `CPU_ON` does.
Linux decides which path to prepare by the type bit, bit 30 (`psci.c`, `psci_power_state_loses_context`).
QEMU's PSCI has no extended states (`dross/phone/qemu/README.md:137-138`), so QEMU only exercises
the first path.

### 4.2 Timers and wake of a powered-down core

- A powered-down core's own timer stops (`local-timer-stop`, `qcom,use-broadcast-timer`). Verified
  in both trees. Dross arms only that timer today.
- The shared timer is the memory-mapped one: `timer@17c90000`, frame 0 at `0x17ca0000` (second view
  `0x17cb0000`), interrupts SPI 7 and SPI 6, 19.2 MHz. Both trees agree. Verified. R11 reads this
  timer's compare value when it programs the wake time (`system_pm.c`, `arch_timer_mem_get_cval`).
- Another core's interrupt (SGI) wakes a powered-down core. Linux and R11 rely on it. **Reported**,
  not yet seen under Dross.

### 4.3 RPMh sets, AOP and the RSC

- The application processor's RSC is `0x179c0000` (three drivers; Dross uses driver 2 at
  `0x179e0000`), TCS offset `0xd00`. `qcom,tcs-config` gives 2 active, 3 sleep, 3 wake, 1 control
  TCS (pairs `<2 2> <0 3> <1 3> <3 1>`; types from `dt-bindings/soc/qcom,rpmh-rsc.h`). Both trees
  agree. Verified. `rpmh.rs:59` checks `total_count != 8` while the sum is 9: check what that field
  means before reading the later TCSes.
- Linux caches a sleep value and a wake value per resource and writes both sets only when the last
  core is about to go down (`rpmh.c` `rpmh_flush`, `rpmh-rsc.c` `rpmh_rsc_pd_callback`). An active
  request also becomes the wake value. Verified.
- What AOP does with a resource that has an active vote and no sleep vote is not stated in the
  Linux source. The working assumption is that the active vote stays. **Unconfirmed.**
- The wake time goes into the control TCS: driver base `+0x38` (bits 23:0 high part, bit 31 valid)
  and `+0x40` (low 32 bits), as an absolute count of the 19.2 MHz counter. Linux v6.12
  `rpmh_rsc_write_next_wakeup`; R11 `system_pm.c` `setup_wakeup` writes the same two words through
  `rpmh_write_control`. Verified in source.
- What the bootloader left in the sleep and wake TCSes is **unknown**. If stale commands are
  enabled there, the first cluster power-down would apply them. Stage 2 reads this.
- SoC sleep counters: `sram@c3f0000` (`qcom,sdm845-rpmh-stats`), records at `+0x48`, two records of
  32 bytes (`aosd`, `cxsd`): type, count, last entered, last exited, accumulated (Linux v6.12
  `qcom_stats.c`). Stock finds them as `0xc300000 + word at 0xc3f0004` (R11 `rpm_stats.c`). Whether
  the two addresses are the same is **unconfirmed**; stage 2 reads the word.

### 4.4 Wake sources

PDC: `interrupt-controller@b220000`. Mainline ranges: pins 0-93 to SPI 480-573, 94-108 to SPI
609-623, 115-121 to SPI 630-636. R11's table for the stock compatible `qcom,pdc-sdm845-v2` agrees
(pin 1 is 513 = SPI 481 + 32, named `ee0_apps_hlos_spmi_periph_irq`). Verified.

| Source | Path | Source of fact | Needs |
|---|---|---|---|
| Timer | Control TCS wake time (4.3); memory-mapped timer for cores | Linux, R11 | this plan |
| Power key | PM8998 `pon@800`, SPMI interrupt, arbiter SPI 481, PDC pin 1 | both trees; R11 PDC table | buttons plan |
| RTC alarm | PM8998 `rtc@6000`, alarm block `0x6100`. Stock sets `qcom,qpnp-rtc-write = <0>`. | both trees | SPMI from buttons plan; RTC driver (nobody owns it) |
| Touch | Attention on TLMM GPIO 125, PDC pin 100 | mainline `rmi4` node; Linux `pinctrl-sdm845.c` `sdm845_pdc_map` | TLMM interrupt path (buttons plan) |
| Hall sensor | TLMM GPIO 124, PDC pin 99 | same | same |
| USB | `dp_hs_phy_irq` PDC pin 9, `dm_hs_phy_irq` pin 8, `ss_phy_irq` pin 6 | mainline `usb@a6f8800` | USB plan |
| Modem, ADSP | GLINK and SMP2P interrupts (modem SPI 449 and 451, ADSP SMP2P SPI 158). These are **not** PDC pins. | both trees | see 4.7 |

### 4.5 Watchdog

- Linux v6.12 `qcom-wdt.c` stops the watchdog in late suspend and restarts it on resume. It is not a
  wake source there. Verified.
- R11 `watchdog_v2.c`: with `qcom,wakeup-enable` (present in the stock tree) it writes ENABLE 3 and
  leaves the watchdog enabled in suspend. The binding says the property lets the watchdog "freeze /
  unfreeze automatically across suspend / resume path". Verified in source.
- Dross arms ENABLE 1 (`WATCHDOG.md:64-67`). Whether the counter runs with all cores powered down
  under ENABLE 1 is **unknown**. Bit 1's meaning is taken from the binding text only.
- The counter is 20 bits at about 32.76 kHz (`WATCHDOG.md:12`, `:39`), so the longest possible bite
  is about 32 s. Any suspend that keeps the watchdog running must wake at least that often.

### 4.6 Display

- Panel: `samsung,sofef00-ams628nw01`, 1080x2280, 4 DSI lanes, command mode with a tearing-effect
  pin. Reset TLMM GPIO 6, TE GPIO 10, supply `vddio` from LDO14A; newer Linux adds `vci` (GPIO 26)
  and `poc` (GPIO 25) fixed regulators. In `results/oneplus-6t/experiments/linux/upstream-master/`:
  `sdm845-oneplus-enchilada.dts:37-41`, `sdm845-oneplus-common.dtsi:206-232`, `:558-602`. Verified.
- Off sequence in Linux v6.12 `panel-samsung-sofef00.c`: display off, 40 ms, enter sleep, 160 ms,
  then the regulator. Brightness is a DCS command, 0 to 1023. Verified.
- So even brightness zero needs a DSI command, and Dross cannot send one. R11's DSI controller code
  has a path that sends a command from a small FIFO with no memory buffer
  (`dsi_ctrl_hw_cmn.c`, `dsi_ctrl_hw_cmn_kickoff_fifo_command`). That would be the smallest real
  panel-off path, but it writes the shared display controller while the bootloader's autorefresh
  runs, and belongs to a display driver. **No plan owns a display driver. This is a gap to assign.**
- Stock panel timings and commands are in the DTBO overlay, not the base stock tree; not decoded.
  A kept copy of the phone's overlay is `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/
  entry-09.dts` (same SHA-256 as the phone's entry 5, per `results/oneplus-6/port-20261111/
  touch/ownership/geni-overlay-lineage-4.json`).

### 4.7 Remote processors

- The stock tree has one "sleepstate" SMP2P entry, and it goes to remote processor 3 (the sensor
  DSP), not the modem (`/soc/qcom,smp2pgpio-sleepstate-gpio-3-out`). In R11
  `smp2p_sleepstate.c` the writes on suspend and resume are commented out; the bit is set once at
  probe. So stock Android does not tell the modem or ADSP about suspend through SMP2P. Verified.
- Linux v6.12: the GLINK interrupt is `IRQF_NO_SUSPEND` (`qcom_glink_smem.c`); the SMP2P interrupt is
  wake-capable but "disabled by default" (`smp2p.c`). Verified.
- So the model is not "tell them or they crash". It is: each remote processor sleeps on its own,
  and when it needs the main processor (a storage request, an incoming packet) its interrupt must
  wake the main processor, which must then answer. Inference: such an interrupt needs no PDC pin
  because the sender is awake and so holds the main rail up. **Unconfirmed.**
- Reported for this phone on mainline (Debian wiki, edited 2026-06-30): suspend is "known to be
  broken in several aspects, e.g. increasing energy consumption, not resuming for a network event
  (call)"; wake on modem events must be enabled per device. A forum post (device not named, seen
  only as a search excerpt) says the ADSP crashes on resume if a FastRPC call is in flight during
  suspend, and that postmarketOS stops that daemon first: **unconfirmed**. No measured drain figure
  was found; the postmarketOS wiki could not be fetched. Whether deep sleep works on mainline for
  this phone, and at what drain, stays an open question for the task.

### 4.8 The Deck model to reuse

`system-pmcheck` pauses each driver over a private endpoint with an exact request and reply (touch
`TIP1`/`TIA1`, Wi-Fi `WIP1`/`WIA1`, GPU operations 3 and 4, USB), in a fixed order, then calls
`SYSTEM_SUSPEND` on core 0. Its stages are separate: prepare-and-abort, preflight, sleep. A failed
or missing reply stops everything and waits for the watchdog. A driver with no proven quiesce
blocks sleep (`dross/user/powerd/POWER.md:275-277`). The kernel parks other cores at
`idle_safe_point`. On the Deck, firmware left the watchdog stopped after S3 and the kernel restarts
it first (`dross/kernel/PM.md:131-132`).

## 5. Constraints

- Every power vote is held until reset. Nothing here may send a lower active vote. Lowering power
  in suspend goes only through a sleep set, with the wake set restoring the held value.
- Each boot is finite. Idle and suspend must not create a state the watchdog cannot end, and must
  not pet the watchdog from a timer or another core without proven progress.
- Never `hvc`; PSCI by `smc` only. Never sweep registers: stage 2 reads named registers only.
- Shared controls (RSC, PDC, timer frame, GIC) stay in the kernel. No new user grant of them.
- The screen is the only output. A stage that blanks it must restore it before printing results.
- Results are the last few lines on the console, short and plain.
- Rail, regulator and PMIC writes (RTC alarm, sleep-set voltages) need bounds, a source per value
  and a safe state on failure. Reading comes first.
- "Don't leave a hung phone overnight with the screen on" (`dross/phone/README.md:232`). A dark
  hung phone is worse: it looks off. Stages that risk it are attended.
- Keep only what a measurement supports; remove failed experiments and their switches.

## 6. Design

| Piece | Where | New or changed | Purpose |
|---|---|---|---|
| `qcom-sleep` crate | `driver/qcom-sleep/` | new, `no_std`, host tests, `PROVENANCE.md` | PSCI state encoding and checks; idle-state table read from the stock `qcom,lpm-levels` node; state choice from next deadline; wake-time words; stats record parser; sleep and wake set planner; fake firmware |
| Core checkpoint | `dross/kernel/src/arch/aarch64/` | new | Save a core's registers, call `CPU_SUSPEND`, resume either by return or at a resume entry with the MMU off |
| Idle entry | `dross/kernel/src/platform/aarch64/qcom_idle.rs`, called from `pm::idle_safe_point` and the idle loop | new; `platform/fdt/pm.rs` changed | Decide WFI or power-down per core; statistics |
| Deadline hand-off | `sched.rs`, `generic_timer.rs` | changed | A core with a deadline that powers down gives it to the timekeeper core; later, the memory-mapped timer frame |
| Read-only inventory | `qcom_idle.rs` plus a small checker under `dross/phone/` | new | Stage 2 |
| Idle statistics | new fixed syscall, read-only | new | Entries, failures, time per state, wake latency per core |
| Idle guard kind | `qcom_watchdog_runtime.rs` | changed | A bounded measurement session (see below) |
| RSC wake time, sleep and wake sets | `dross/user/qcom-platform/src/rpmh.rs`, `ledger.rs`, `qcom_power.rs` | changed, stage 6 on | Two control words; second and third TCS groups |
| Phone suspend entry | `qcom_suspend.rs` behind `SYSTEM_SUSPEND` (59) | new, stage 7 | Park cores, program wake, enter cluster state on core 0 |
| `phone-pmcheck` | `dross/user/` | new, stage 7 | The phone's coordinator fixture, built on `powerd::coordinator` |

**Core power-down before cluster power-down.** Per-core state `0x40000004` is listed by both trees
and involves neither the RSC nor the sleep sets. The cluster state does. They are separate stages.

**Timekeeper first, shared timer later.** In stage 3 core 0 never goes below WFI. A core powers
down only if its next deadline is far enough away, and it hands that deadline to core 0, which
wakes it by the existing reschedule interrupt. This needs no new hardware and means the system is
never fully down, so the watchdog question does not arise yet. The memory-mapped timer frame comes
in stage 6, when core 0 also goes down.

**Suspend mode.** Follow stock Android, which is what this firmware shipped with: do not call
`SET_SUSPEND_MODE`, and send the composite cluster value only from the last core. Use Linux's
OS-initiated mode only if stage 2 shows it is supported and stage 6 shows the stock way fails.

**`CPU_SUSPEND`, not `CPU_OFF`.** Threads are pinned to cores (`sched.rs:1-4`), so taking a core
offline needs migration that does not exist. A suspended core comes back by itself. Hotplug stays
out unless a later measurement shows a need.

**Sleep sets keep the ledger's rule.** The active set is never lowered. A profile may declare a
sleep value for a resource; the wake value is always the ledger's held value. The sets are written
only by core 0 as the last core, as Linux does. No profile declares a sleep value until its driver
has a proven quiesce.

**Watchdog.** Idle (stages 3 to 5): the guard keeps running untouched. Measurement needs minutes,
so add one guard kind with the same three-part rule as the touch and modem kinds: it may pet only
after a completed measurement window whose timer wake arrived on time, only inside a fixed span
(10 minutes), and only once the previous pet was seen. If #2035's long-session rule lands first,
use it instead of adding a kind. Suspend (stage 7): keep ENABLE 1 and wake by timer at most every
12 s to pet, if stage 6 proves the counter runs. A longer sleep with the watchdog frozen or stopped
is a user decision (section 10).

**Per-driver duties for suspend.** A driver that cannot do its row blocks suspend.

| Driver | Quiesce | Resume | State today |
|---|---|---|---|
| UFS (`ufsd`) | Finish commands, flush the device cache, stop issuing. First version keeps link, clocks and rails. Later: sleep power mode, link hibernate, sleep-set rails. | Check lists stopped and empty, restart | No quiesce operation |
| GPU, GMU | Idle the command processor, GMU slumber. Keep the CX power domain so the secure shader state is not lost. | GMU start and HFI again | Slumber proven; resume in the same boot not shown |
| Touch | Stop polling; F01 sleep mode unless touch must wake | F01 normal mode, re-seed | Polled, kernel-private; no interrupt |
| Modem link | No request in flight; drain receive; GLINK interrupt armed as a wake | Drain and answer first (storage requests) | Caller-polled, #2035 |
| WLAN | Blocks suspend until it has a proven stop or suspend command | | Firmware up, no frames |
| ADSP | No APR or other request in flight; GLINK interrupt armed | Drain | One exchange only |
| USB (`dwc3d`) | USB plan: bus suspend or disconnect; PDC pins armed | Re-enumerate; the debug channel must come back | Not run on the phone |
| Display | Black frame; later panel off | Repaint | No driver |

## 7. Work plan

Stage 1 can start at once and runs alongside stages 0 and 2. Stages 3 and later are serial.

**Stage 0. Android reference.** No Dross boot; adb only, one lease.
- Record `/sys/devices/system/cpu/cpu*/cpuidle/state*/{name,latency,usage,time}` twice, 60 s apart.
- Record `dumpsys battery` (level, charge counter, voltage, temperature) and try
  `/sys/class/power_supply/battery/current_now`, `/sys/power/rpmh/stats`,
  `/sys/power/rpmh/master_stats`, `dumpsys suspend_control`. Each may be denied; record which.
- Timed runs, 10 minutes each, USB attached: screen on showing a black image, screen on showing a
  white image, screen off. Charge counter and temperature before and after.
- Optional, attended (user decision): 10 minutes unplugged with the screen off, for the stock
  suspend drain.
- Exit: `results/oneplus-6/sleep-YYYYMMDD/stage0/` holds the logs and one table of mA per case.

**Stage 1. Host and QEMU.** No phone.
- `driver/qcom-sleep` with tests against the values in section 11 and a fake firmware that returns,
  re-enters, or refuses.
- Core checkpoint with a QEMU test that fakes state loss: save, clobber registers, turn the MMU
  off, branch to the resume entry. Run on all 8 cores under HVF, 10,000 cycles, with threads
  running. QEMU's own `CPU_SUSPEND` covers the "call returned" path.
- Deadline hand-off with a test that no sleeper is late by more than the exit latency plus 1 ms.
- Exit: tests pass; `PROVENANCE.md` pins every source in section 12.

**Stage 2. Read-only inventory.** 2 boots (one, and one repeat).
- PSCI queries: version; `PSCI_FEATURES` for `CPU_SUSPEND`, `SYSTEM_SUSPEND`, `SET_SUSPEND_MODE`,
  `STAT_COUNT`. These ask and change nothing.
- Read: word at `0xc3f0004` and the two stats records; command-enable words of the 3 sleep, 3 wake
  and 1 control TCS and the two control data words; PDC enable bank words and the configuration of
  pins 1, 6, 8, 9, 99, 100 (new read-only kernel read of `0xb220000`, first `0x400` bytes, the
  range stock maps); the timer frame's identification and frequency registers.
- Exit: lines `sleep-ro: psci V feat S SS OSI`, `sleep-ro: aosd N cxsd N at ADDR`,
  `sleep-ro: tcs sleep E E E wake E E E ctl E`, `sleep-ro: pdc ...`; checker exit 0; ADB returns.
  Write the go/no-go for stage 6 from these.

**Stage 3. Per-core power-down.** 6 boots.
- 3a (1 boot): core 7, then core 1, each enters `0x40000004` once and is woken by core 0 after
  100 ms. Print which way it came back and the latency. The whole test fits inside the guard.
- 3b (2 boots): 1000 cycles on each of cores 1 to 7; check registers, timer, interrupts and
  floating-point state after each.
- 3c (3 boots in a row): idle loop uses the state on cores 1 to 7; run the existing window and GPU
  fixture and the touch poll with it on.
- Exit: `idle: cpuN pd ok 1000 wake_us P50 P99 MAX` for each core; fixtures exit 0; ADB returns.
- If the call returns `INVALID_PARAMS` or `DENIED`: stop, record, do not try other values.

**Stage 4. Measure.** 2 boots with the fuel gauge; 4 without. Needs the idle guard kind.
- One boot alternates 60 s windows, WFI-only and power-down, six windows, screen black during
  windows, nothing else running. At the end of each window read the gauge's average current
  (battery plan, read stage) and the per-core state times. Print the table, then restore the screen.
- Without the gauge: two boots per mode in alternating order, 8 minutes each, Android's charge
  counter and temperature before and after. Say in the result that this is coarse (1 mAh steps).
- Run with the battery between 30% and 80% so the charger is limited by its input and a change in
  load shows as a change in battery current (see section 8).
- Exit: `idle: wfi MA pd MA diff MA spread MA`. Keep or remove by the rule in section 2. **A first
  task stops here and reports**, with stage 2's answers and a proposal for stage 6.

**Stage 5. Black-frame blanking.** 2 boots. Needs a key or touch event: the buttons plan's power
key, or the existing touch poll.
- The compositor or console stops presenting and fills the frame black; a power key press or a
  touch restores it. With the gauge: black, typical console, white, 30 s each.
- Exit: `blank: on MA black MA`, 10 blank/unblank cycles, screen correct in the recording.
- Real panel off waits for a display driver.

**Stage 6. All cores down.** 6 boots, the first two attended. Only if stage 2 found the sleep and
wake TCSes empty, or found what is in them and a plan exists for it.
- 6a (attended, 2 boots): prove the watchdog. Arm the guard, program a timer wake at 40 s as a
  backstop that resets on wake, put every core into the cluster state, send no pet. Expected:
  Android returns by the bite, about 18 to 24 s. If the phone wakes at 40 s instead, the watchdog
  froze: stop and report. If neither, a person resets it with the keys.
- 6b (2 boots): memory-mapped timer as the shared wake; core 0 enters the cluster state last, with
  the control wake time written; 100 cycles of 2 s. Check the interrupt controller's settings read
  the same before and after.
- 6c (2 boots): cluster state in the idle loop; repeat stage 4's measurement.
- Exit: `idle: cluster ok 100 wake_us ...`, counters before and after, the measured difference.

**Stage 7. Suspend.** At least 10 boots, in the Deck's order. Needs the buttons plan (power key),
the battery plan (current), and a quiesce operation in every running driver.
- `phone-pmcheck` prepare-and-abort with each driver in section 6's table, one at a time.
- Sleep set for one resource with a proven owner; timer wake; 20 cycles of 10 s with a pet per wake.
- Power key wake through PDC pin 1. Then RTC alarm, USB and modem wake as their owners exist.
- Exit: `suspend: ok 20 aosd +N cxsd +N sleep MA`. `cxsd` is expected to stay 0 until the display
  and the other subsystems release their votes; report which counter moved.

## 8. Tests and evidence

| Level | What | Command or tool |
|---|---|---|
| Host | State encoding, table parsing, choice, wake words, set planner, stats parser | `cargo test --manifest-path driver/qcom-sleep/Cargo.toml` |
| Host | Ledger with sleep and wake sets: active never lowered, wake equals held | `cargo test -p qcom-platform --lib`, `tools/check-kernel-power.py` |
| QEMU (HVF) | Checkpoint with faked state loss; deadline hand-off; 8 cores | `dross/aarch64` guest runs; several guests in parallel to find races |
| QEMU | Coordinator order and failure at every stage | `cargo test -p phone-pmcheck --lib` |
| Android | Stage 0 reference | `adb shell` commands listed in stage 0 |
| Phone | Stages 2 to 7 | `dross/phone/build_enchilada.py --probe-watchdog`, `dross/phone/record_boot.py` |

Measures, since there is no power meter:

- **Battery current** from the fuel gauge (TI BQ27411 at I2C address `0x55` on `i2c10`, mainline
  tree): the gauge's signed average current, read at the end of each window. This is the acceptance
  measure and depends on the battery plan's read stage.
- **Android before and after**: `dumpsys battery` level and charge counter, and elapsed time, around
  a Dross run of fixed length. Coarse; use only for differences of tens of mA.
- **Temperature**: `dumpsys battery` temperature before and after; do not start a run above the
  previous run's start temperature by more than 2 °C.
- **Charging hides drain.** With USB attached the battery charges. While the charger is limited by
  its input current, battery current is input minus load, so a load change still shows one for one.
  That fails when the battery is nearly full or the charger tapers, hence 30% to 80% and A/B
  windows inside one boot. A run on battery alone (cable pulled after the image is sent, camera
  still filming, result read from the screen and from Android afterwards) is the cleaner measure
  and is an attended test for the user to choose.
- **SoC counters**: `aosd` and `cxsd` counts and accumulated time before and after.

Each phone run records: source SHA, image hash, builder command, recording, selected console
frames, `observations.json` with the result lines, battery level, charge counter and temperature
before and after, whether USB stayed attached, time to ADB return, and sustained clocks if the CPU
speed plan provides them.

## 9. Working alongside other work

- **Depends on:** buttons plan (SPMI read and PMIC interrupt, TLMM GPIO interrupt) for power key
  and touch wake; smallest slice needed is "power key press as an event" for stage 5 and "SPMI
  interrupt through PDC pin 1" for stage 7. Battery plan, read stage, for the acceptance measure.
  USB plan for a debug channel that survives or returns after wake. #2035's long-session watchdog
  rule. A display driver, which no plan owns.
- **Provides:** CPU idle states; the idle statistics syscall; the PDC wake table; the kernel's
  phone suspend entry. The CPU speed and thermal plan should measure with idle states both off and
  on, and must not assume a core's frequency request survives power-down.
- **Shared files:** `sched.rs`, `generic_timer.rs`, `platform/fdt/pm.rs`, `platform/aarch64/mod.rs`,
  `qcom_watchdog_runtime.rs` (with #2035), `qcom-platform` `rpmh.rs` and `ledger.rs` (with #2020).
  Keep changes to the scheduler behind the existing `pm` hook where possible.
- **Phone time:** stages 2 to 4 need about 10 to 12 boots; stage 5, 2; stage 6, 6; stage 7, 10 or
  more. Batch each stage in one `oneplus6` lease. Stages 0, 6a and any unplugged run are attended.
- **Landing:** branch from `webb3/f84ee13a41`; #2020 merges. Stage 1 can land alone.

## 10. Risks and decisions

| Risk | How it shows | What separates it | Response |
|---|---|---|---|
| Firmware refuses the state value | `CPU_SUSPEND` returns a negative code | Code printed in 3a | Stop; compare with stage 2's feature bits; do not guess values |
| Core does not resume | 3a prints nothing more; watchdog ends the boot | Core 0 still prints "cpuN late" | Check the resume entry under QEMU; one retry with the other core type |
| Lost wake (deadline missed) | Fixture slow or times out with idle on, passes with it off | Wake-latency maximum in the statistics | Fix the hand-off; never lengthen a fixture's wait |
| Stale sleep or wake TCS content | Rail or clock drops at first cluster entry; fault or reset | Stage 2 shows non-zero enables | Do not enter the cluster state until a plan for those entries is agreed |
| Watchdog frozen with all cores down | 6a: phone wakes at 40 s, not by the bite | The 40 s backstop | Stop stage 6; user decides between a 12 s pet cycle and no recovery |
| Remote processor faults while the phone sleeps | Fatal SMP2P bit or its watchdog interrupt on wake | Does it happen in prepare-and-abort too? | That driver blocks suspend until its quiesce is fixed |
| Interrupt controller loses settings | Interrupts dead after wake | Read-back compare in 6b | Save and restore as R11 does (`gic_v3_dist_save`) |
| Saving too small to measure | Stage 4 difference inside the spread | Longer windows, gauge instead of counter | Remove the entry path; record the bound |
| Charger state changes mid-run | Windows drift together | A/B alternation shows drift in both modes | Discard the boot; rerun at 30% to 80% |

Decisions that are the user's:

- Attended tests: the unplugged drain reference, stage 6a, and any run with the cable pulled.
- Whether a long suspend may run with the watchdog frozen or stopped, with a key reset as the only
  recovery, or must wake every 12 s or so.
- Any sleep-set value that lowers a rail, and any write to the PMIC RTC alarm.
- Whether modem events may wake the phone, which only matters once the modem is registered.
- Who owns the display driver, and whether the small FIFO command path is acceptable before it.
- Whether to keep idle code whose saving is below what the gauge can show.

## 11. Reference

### 11.1 PSCI (Linux v6.12 `include/uapi/linux/psci.h`)

| Function | ID | Note |
|---|---|---|
| `PSCI_VERSION` | `0x84000000` | |
| `CPU_SUSPEND` (64-bit) | `0xC4000001` | arguments: state, entry address, context |
| `CPU_OFF` | `0x84000002` | not used by this plan |
| `CPU_ON` (64-bit) | `0xC4000003` | already used |
| `PSCI_FEATURES` | `0x8400000A` | for `CPU_SUSPEND`: bit 0 OS-initiated supported, bit 1 extended state format |
| `SYSTEM_SUSPEND` (64-bit) | `0xC400000E` | stock never calls it; support unknown |
| `SET_SUSPEND_MODE` | `0x8400000F` | 0 platform-coordinated, 1 OS-initiated |
| `STAT_RESIDENCY`, `STAT_COUNT` (64-bit) | `0xC4000010`, `0xC4000011` | |

Return codes: 0 success, -1 not supported, -2 invalid parameters, -3 denied.

### 11.2 Idle states

| State | Value | Entry, exit, minimum stay (µs), mainline | Stock latency (µs) |
|---|---|---|---|
| Little core "pc" | `0x40000003` | not listed | 461 |
| Little core "rail-pc" | `0x40000004` | 350, 461, 1890 | 531 |
| Big core "pc" | `0x40000003` | not listed | 621 |
| Big core "rail-pc" | `0x40000004` | 264, 621, 952 | 1061 |
| Cluster "llcc-off" | `0x4100c244` | 3263, 6562, 9987 | 6562 |

Little cores are 0 to 3, big cores 4 to 7. Sources: mainline `/cpus/idle-states` and
`/cpus/domain-idle-states`; stock `/soc/qcom,lpm-levels`.

### 11.3 Addresses and interrupts

| Item | Value | Source |
|---|---|---|
| RSC driver 2 | `0x179e0000`, TCS at `+0xd00`, stride 672, command-enable at TCS `+0x1c` | both trees; `rpmh.rs:59-91`; Linux `rpmh-rsc.c` |
| Control wake words | driver base `+0x38` (high, bit 31 valid), `+0x40` (low) | Linux `rpmh-rsc.c` |
| PDC | `0xb220000`; enable bank `+0x10`, pin configuration `+0x110 + 4*pin` (hardware before 3.2) | Linux `qcom-pdc.c` |
| PDC pin types | level low 0, falling 2, level high 4, rising 6, both 7 | Linux `qcom-pdc.c` |
| Timer frame 0 | `0x17ca0000`, SPI 7 and 6 | both trees |
| Watchdog | `0x17980000`, bark SPI 0, bite SPI 1 | `WATCHDOG.md` |
| Stats | `0xc3f0000 + 0x48`, 2 records of 32 bytes | Linux `qcom_stats.c`; see 4.3 |
| SPMI arbiter interrupt | SPI 481 | both trees |
| Modem GLINK, SMP2P | SPI 449, SPI 451 | both trees |

## 12. Sources

Local: the two device trees named in section 4;
`results/oneplus-6t/experiments/linux/upstream-master/sdm845-oneplus-common.dtsi` and
`sdm845-oneplus-enchilada.dts`; `results/oneplus-6/boot-20261111/stock-kernel-config.log`
(`CONFIG_MSM_PM`, `CONFIG_QTI_SYSTEM_PM`, `CONFIG_QTI_PDC_SDM845`, `CONFIG_RTC_DRV_QPNP`);
`results/oneplus-6/gps-20261112/kernel-half.md`; the in-tree files cited above.

Linux, tag `v6.12`, under `https://raw.githubusercontent.com/torvalds/linux/v6.12/`:
`include/uapi/linux/psci.h`, `drivers/firmware/psci/psci.c`, `drivers/cpuidle/cpuidle-psci-domain.c`,
`drivers/soc/qcom/rpmh.c`, `drivers/soc/qcom/rpmh-rsc.c`, `include/dt-bindings/soc/qcom,rpmh-rsc.h`,
`drivers/irqchip/qcom-pdc.c`, `drivers/pinctrl/qcom/pinctrl-sdm845.c`,
`drivers/soc/qcom/qcom_stats.c`, `drivers/soc/qcom/smp2p.c`, `drivers/rpmsg/qcom_glink_smem.c`,
`drivers/watchdog/qcom-wdt.c`, `drivers/gpu/drm/panel/panel-samsung-sofef00.c`,
`arch/arm64/boot/dts/qcom/sdm845-cheza.dtsi`. The change of SDM845 to OS-initiated idle states is
commit `a1ade6cac5a2` (<https://patchew.org/linux/20220630101403.1888541-1-abel.vesa@linaro.org/>).

OnePlus kernel, branch `oneplus/SDM845_R_11.0` of
`https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845` (read at the branch head on
2026-11-12; pin the commit in `PROVENANCE.md`, `WATCHDOG.md` names
`1f584f0fefc7a67853f95b00880847a0d4302d1c`): `drivers/cpuidle/lpm-levels.c`,
`drivers/firmware/psci.c`, `drivers/soc/qcom/system_pm.c`, `drivers/soc/qcom/rpm_stats.c`,
`drivers/soc/qcom/smp2p_sleepstate.c`, `drivers/soc/qcom/watchdog_v2.c`,
`drivers/irqchip/qcom/pdc-sdm845.c`, `drivers/gpu/drm/msm/dsi-staging/dsi_ctrl_hw_cmn.c`,
`Documentation/devicetree/bindings/arm/msm/msm_watchdog.txt`.

Reports: <https://wiki.debian.org/InstallingDebianOn/OnePlus/OnePlus6> (edited 2026-06-30).
The postmarketOS wiki page for this phone and pmaports issue 1505 refused automated fetches; read
them by hand before stage 7.
