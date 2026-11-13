# CPU speed control and thermal limits: development plan

Written 2026-11-12. Baseline: webb3/f84ee13a41 at 01fea7fa.

## 1. Summary

The OnePlus 6 has eight CPU cores in two groups ("clusters"): four small Kryo 385 "silver" cores
and four large "gold" cores. Their clock frequency and voltage are set by a hardware block Qualcomm
calls OSM (Linux: `qcom-cpufreq-hw`). Software picks a row from a table that firmware has already
programmed into the block; the block changes clock and voltage by itself. The same block has a
hardware throttle, LMh ("limits management hardware"), that can cap the frequency when a core is
hot. Temperatures come from 21 on-chip sensors behind two TSENS controllers, plus PMIC and board
sensors that need the PMIC bus.

Dross today starts all eight cores, never reads or sets their frequency, and reads no temperature.
Nothing in Dross limits heat. The work is mostly: read what firmware left (frequency, table,
throttle state, temperatures), add a kernel guard that stops work when the chip is hot, then set
frequencies, turn on the hardware throttle with the stock limits, and only then decide by
measurement whether a governor (code that changes frequency with load) is worth keeping.

- **Hardest part:** protection that does not depend on Dross being healthy. On SDM845 the hardware
  throttle is switched on and given its limits by calls into the secure world (SCM), which on this
  phone are only allowed under the watchdog guard, and it has to be proven without overheating the
  phone.
- **Biggest unknown:** the state at handoff. Nobody has measured the frequency the cores run at
  under Dross, whether LMh is active, or whether any hardware limit would stop a runaway load.

## 2. Definition of done

Observable on the phone, each in three boots in a row unless stated:

1. Every Dross boot prints, from measurements and not from assumptions: cores online per cluster,
   the frequency of each cluster and of the L3 cache clock (read from OSM and measured with the
   cycle counter, agreeing within 1%), the LMh cap, and the highest and lowest TSENS reading with
   the count of valid sensors (21 of 21).
2. The same numbers are available to a user process through one read-only syscall, and each
   performance result recorded on the phone carries them (AGENTS.md: sample clocks with numbers).
3. A kernel thermal guard polls TSENS, caps frequency at the cap limit and ends the session with
   a reset to Android at the stop limit. A test build with the stop limit set just above idle
   resets to Android in 3 of 3 boots, with the reason on screen.
4. Each table row the policy may use has been set on each cluster and measured within 1% of the
   table value, and the inherited row is restored on exit.
5. LMh is enabled with the stock limits (arm 65 C, low 94.5 C, high 95 C) and a qualification
   with a temporary lower limit shows the hardware cap register drop without Dross acting.
6. A 20-minute soak with eight busy threads ends with every sensor below the stop limit, three
   runs in a row, with a temperature trace in `results/`.
7. A CPU benchmark and the compositor workload have been run at fixed frequencies; the default
   operating point (and a governor, only if it shows a repeatable end-to-end gain) is chosen from
   those numbers.

Out of scope: CPU idle states and core parking (sleep plan); GPU frequency and GPU thermal control
(section 4.6 notes the current state); battery, charger and battery-current limits (battery plan);
memory-bus and cache-controller bandwidth scaling; capacity-aware scheduling; the stock
low-temperature voltage floor (section 4.5); modem, camera and Wi-Fi cooling.

## 3. Baseline

### 3.1 What exists

| Area | State | Evidence |
|---|---|---|
| CPU start | Boot CPU, then every enabled `/cpus` node in tree order, one at a time, 1 s limit each | `dross/kernel/src/platform/fdt/boot.rs:153-213` |
| Start method | PSCI `CPU_ON` (`0xc4000003`) by `smc`; the stock tree says `enable-method = "psci"`, `method = "smc"` | `dross/kernel/src/platform/aarch64/mod.rs:434-445,616`; stock tree lines 20, 19261-19264 |
| Cores online on the phone | 8, counter 19,200,000 Hz (read from console frames by OCR) | `results/oneplus-6/port-20261111/adsp-inventory-2/console026-ocr.txt:8`, same line in four other runs |
| Timer | ARM generic virtual timer; rate from `CNTFRQ_EL0`. Independent of CPU frequency | `dross/kernel/src/platform/aarch64/generic_timer.rs`, `mod.rs:525-529` |
| Idle | `wfi` in the idle loop; no deeper state | `dross/kernel/src/arch/aarch64/context.rs:45-49`, `dross/kernel/src/platform/fdt/pm.rs` |
| Scheduler | Per-CPU queues; new threads go to the CPU with fewest threads, highest index on a tie. No notion of big and small cores | `dross/kernel/src/sched.rs:624-633`, `sched/affinity.rs:14-18` |
| Load accounting | Busy ticks per CPU, readable with `SYSTEM_CPU_TIME` (syscall 98) | `dross/kernel/src/sched.rs:797-814`, `dross/kernel/src/syscall/task.rs:110-123` |
| Busy loops today | The kernel spins one core for 30 s to hold the result on screen; modem sessions may run 30 min | `mod.rs:82,477-485`; `qcom_watchdog_runtime.rs:63` |
| Watchdog | 15 s bark, 18 s bite; one pet rule; only the modem session may pet for a long span | `dross/phone/WATCHDOG.md`; `qcom_watchdog_runtime.rs:275-296,785-797` |
| SCM calls | A stepping SCM engine exists in the kernel (used for PAS) | `dross/kernel/src/platform/aarch64/qcom_scm.rs` |
| Read-only register grants | Pattern exists (`readonly(...)` named grants for GCC pages and the RSC) | `dross/kernel/src/platform/aarch64/qcom.rs:48,85-87,132-134` |
| GPU frequency | One fixed level (257 MHz GPU, 200 MHz GMU) set through the GMU at start; no scaling | `driver/adreno630/src/power.rs:13-15`, `gmu.rs:261-281`, `dross/user/qcom-platform/src/adreno.rs:122-136` |
| Temperature on other ports | Apple M2: `apple-smc` discovers sensors and prints the highest; `powerd` carries battery temperature only | `dross/user/apple-smc/src/main.rs:332-460`; `dross/user/powerd/src/battery.rs:36` |
| Frequency control on other ports | None. The Deck's GPU clocks are firmware-managed and sampled; x86 P-state MSRs are a stated goal only | `driver/docs/vangogh.md:362-395`; `dross/README.md:470` |

### 3.2 What is missing

- **Any read of CPU frequency.** Searched `dross/` and `driver/` for `cpufreq`, `dvfs`,
  `governor`, `osm`, `epss`, `17d4` (the OSM addresses): not found in kernel or phone code.
- **Any temperature read on the phone.** Searched for `tsens`, `thermal`, `throttl`, `lmh`,
  `c263000`, `c265000`: not found for the phone. The hits are the Apple SMC, speaker protection,
  Wi-Fi transmit power and Deck documents.
- **LMh.** No SCM service `0x13` call, no LMh register use: not found.
- **PMIC temperature.** No SPMI code exists (searched `spmi`, `c440000`): only a compatible string
  in the QEMU model's tree builder. Depends on the buttons plan.
- **A measurement of the handoff frequency.** `results/oneplus-6t/research_notes/.../
  dross_gap_analysis.md:414` already says clocks stay where firmware left them and must be
  recorded; nobody has recorded them.
- **A benchmark on the phone.** No CPU benchmark program exists under `dross/phone/` or
  `dross/user/` (searched `bench`); `dross/phone/windowcheck` is the compositor fixture.

## 4. How it works on this phone

Sources: **[S]** the phone's stock tree, `results/oneplus-6/port-20261111/wifi/rfsa-inputs/
stock-input.dtb` (SHA-256 `2c01abd0...`). `results/oneplus-6t/firmware/extracted/11.1.2.2/boot/
appended-01.dts` is a decompile of a byte-identical file (same hash, checked); line numbers below
are in that `.dts`. **[M]** Linux v6.12 `arch/arm64/boot/dts/qcom/sdm845.dtsi` (the phone's
`mainline-input.dtb` was decompiled and agrees). **[L]** Linux v6.12 drivers. **[O]** OnePlus
kernel at `1f584f0f`. **[B]** `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dts`,
the overlay for project 17819, hardware 22 (the phone's IDs per `dross/phone/ENCHILADA.md:227`).
Its binary, `entry-09.dtbo`, has the SHA-256 (`0905d548...99dd5`) recorded for this phone's own
DTBO entry 5 in `results/oneplus-6/port-20261111/touch/ownership/geni-overlay-lineage-4.json`,
so it is the phone's overlay even though it sits in the 6T directory.
URLs are in section 12. "Verified" means read in that source, not seen on the phone.

### 4.1 Cores

| Fact | Source | Status |
|---|---|---|
| 8 cores, `reg` 0x0-0x300 (silver) and 0x400-0x700 (gold); gold has `efficiency` 1740 against 1024 | [S] 16-342 | verified |
| Mainline calls all eight `qcom,kryo385`, capacity 611 (silver) and 1024 (gold) | [M] 96-275 | verified |
| Dross numbers CPUs in tree order after the boot CPU, so indexes 4-7 are gold only if the boot CPU is `cpu@0` and all start. Use the MPIDR (`PerCpu::hw_id`, Aff1 >= 4), not the index | `boot.rs:164-211`, `cpu.rs:19-20` | verified in code; boot CPU identity on the phone unconfirmed |
| The stock tree has a PMU node (`arm,armv8-pmuv3`, PPI 5), so the stock kernel uses the PMU cycle counter at EL1 under Qualcomm's hypervisor | [S] 2768 | verified in tree; EL1 access under Dross unconfirmed |

### 4.2 Frequency hardware (OSM)

| Fact | Source | Status |
|---|---|---|
| Three domains, 0x1400 bytes each: L3 cache `0x17d41000`, silver `0x17d43000`, gold `0x17d45800` | [S] 2896-2899; [M] 5434-5436, 5444-5447 | verified, trees agree |
| Stock compatible is `qcom,clk-cpu-osm-v2`, which selects the "V2" offsets (`0x920`, `0x9c0`) | [S] 2897; [O] `clk-cpu-osm.c:61-71,1259` | verified |
| Firmware programs and enables the block; both drivers only read the table and write a row index. Mainline refuses a domain whose enable bit is clear | [O] `clk-cpu-osm.c:209-236,1039-1058`; [L] `qcom-cpufreq-hw.c:542-546` | verified |
| Table: up to 40 rows of 32 bytes. Frequency word at `0x110 + 32*i`: bits 31:30 source, 18:16 core count, 7:0 L value. Voltage word at `0x114 + 32*i`: bits 11:0 millivolts | [L] `qcom-cpufreq-hw.c:22-26,238-247,399-407`; [O] `clk-cpu-osm.c:46-57,1039-1058` | verified, drivers agree |
| Frequency = 19.2 MHz x L value when source is not 0, else 300 MHz (GPLL0 / 2). Two rows in a row with the same frequency end the table. A core count of 1 marks a boost row | [L] `:27-28,249-272,651`, [M] 5451 (clocks); [O] `:44-45,1051-1054` | verified |
| Request: write the row index to `0x920` (and to `0x920 + 4*n` for each further core when bit 0 of `0xbc` says per-core control) | [L] `:121-125,548-549`; [O] `:227-232,1291-1297` | verified |
| Status: `0x700` bits 23:16 = L value now in use (stock polls it after lowering); `0x704` bits 9:0 = L value of the LMh cap; `0x9c0 + 4*n` = running cycle count per core | [O] `clk-cpu-osm.c:51,59,256-263,1000-1023`, `msm_lmh_dcvs.c:67-76`; [L] `:133-143,404` | `0x704` verified in both; `0x700` and `0x9c0` stock only; cycle unit unconfirmed |
| Stock raises the shared MX rail to "turbo" when L3 is at or above 1,478.4 MHz or silver at or above 1,689.6 MHz; gold never needs it | [S] 2902; [O] `:1088-1095,1183-1230` | verified in stock. Mainline has no such vote; whether the rail is already high enough under Dross is unconfirmed |
| Expected tables (mainline OPP tables): silver 18 rows 300-1,766.4 MHz, gold 32 rows 300-2,803.2 MHz | [M] opp tables; section 11.3 | reported; the phone's own table is the authority |
| Stock moves L3 with a cache-miss governor through a CPU-to-L3 frequency map | [S] 2742-2760 | verified in tree |

### 4.3 Hardware throttle (LMh)

| Fact | Source | Status |
|---|---|---|
| Two instances: cluster 0 at `0x17d78800`, SPI 32; cluster 1 at `0x17d70800`, SPI 33; interrupt clear at offset 8 | [M] 3958-3981; [L] `lmh.c:29,56`; [S] 2909-2925; [O] `msm_lmh_dcvs.c:69-70` | verified, trees agree |
| Both drivers switch the algorithms on at probe by SCM service `0x13`: command `0x10` with a 5-word payload per setting, then command `0x01` (profile 1) | [L] `lmh.c:157-208`, `qcom_scm.c:1433-1482`, `qcom_scm.h:134-136`; [O] `msm_lmh_dcvs.c:232-352,569-591` | verified |
| Limits: arm 65 C, low 94.5 C, high 95 C. Stock derives the same numbers from its `lmh-dcvs` zones (trip 95 C, hysteresis 30 C, low = high - 0.5 C); it refuses a high limit of 120 C or more | [M] 3963-3965; [S] 5074-5106; [O] `msm_lmh_dcvs.c:63-65,282-315` | verified |
| Linux says: "on certain SoCs like sdm845 LMh has to be configured from kernel" | [L] `drivers/thermal/qcom/Kconfig` (`QCOM_LMH`) | reported |
| **With no driver, is LMh throttling?** Probably not: both kernels have to enable it. Whether the bootloader enabled it earlier is unknown | inference from the three rows above | **unconfirmed**; Stage 2 reads the cap register, Stage 5 settles it |

### 4.4 Temperature sensors (TSENS)

| Fact | Source | Status |
|---|---|---|
| Two version-2 controllers. Measurement pages `0x0c263000` (13 sensors) and `0x0c265000` (8 sensors); control pages `0x0c222000`, `0x0c223000` | [M] 5009-5029; [S] 6759-6777 | verified, trees agree |
| Interrupts: upper/lower SPI 506 and 507, critical SPI 508 and 509 | same | verified |
| Reading: `0xa0 + 4*n`, bits 11:0 signed tenths of a degree C, bit 21 valid; no calibration by the kernel on version 2 | [L] `tsens-v2.c:25,35,94-95`, `tsens.c:329-349`; [O] `tsens2xxx.c:53-60` | verified, drivers agree |
| Firmware must have enabled the controller (control page offset 4, bit 0); both drivers stop if it is off and neither turns it on | [L] `tsens.c:971-981`; [O] `tsens2xxx.c:540-545` | verified in source; state on the phone unconfirmed |
| Neither tree lists a clock or power domain for these nodes, so a read needs no vote | [S] 6759-6777; [M] 5009-5029 | verified in trees; first read on the phone is Stage 2 |
| Sensor placement: section 11.2 | [S] 4350-4766; [M] thermal zones | verified, trees agree |
| The status word has a "max threshold violated" bit, which suggests a firmware-set hard limit; where that limit is set and what it does (reset?) is not in either driver | [L] `tsens-v2.c:101`, `tsens.h:478` | **unconfirmed** |

### 4.5 Stock limits (the source for policy values)

| Limit | Value | Source | Status |
|---|---|---|---|
| LMh hardware throttle, per cluster | 95 C (release 94.5 C, arm 65 C) | 4.3 | verified |
| Mainline per-core passive trips; critical | 90 C and 95 C; 110 C | [M] `cpuN-thermal` zones | verified |
| Stock per-core "emergency" step (maximum cooling state for that core, polled every 100 ms) | 110 C, hysteresis 10 C | [S] 4866-5072 | verified |
| Stock memory-package and GPU steps | 95 C | [S] 4767-4792, 4825-4865 | verified |
| Stock cluster "virtual max" trips; user-space trips; thermal HAL trips | 120 C; 125 C; 115 C (hysteresis 5 C) | [S] 4793-4824; 4350-4766 | verified |
| TSENS trip range Linux accepts | -40 C to 120 C | [L] `tsens-v2.c:38-39` | verified |
| PMIC die alarm zones (PM8998, PM8005) | 105, 125, 145 C | [S] 5108-5244 | verified in tree |
| Stock cold floor: below 5 C stock raises CPU, GPU and rail floors | 5 C, hysteresis 5 C | [S] 5246-5316 | verified; Dross has no equivalent (risk table) |
| Stock `thermal-engine` configuration | not in any local tree; `thermal-engine` and `android.thermal-hal` are running on the phone | `results/oneplus-6/boot-20261111/getprop.log:94,181` | **unknown**; Stage 0 tries to read it |

### 4.6 PMIC sensors, board thermistors, GPU

| Fact | Source | Status |
|---|---|---|
| PM8998 temperature alarm at SPMI device 0, `0x2400`; PM8005 at device 4, `0x2400`; die temperature is ADC channel 6 | [S] 2247-2255, 2407-2420, 2519-2525 | verified |
| The alarm has three stages; the PMIC shuts down by itself at stages 2 and 3 unless software sets the override bits (register `0x40`: bit 6 for stage 2, and in the stock driver bit 7 for stage 3). The stock driver clears both | [O] `qpnp-temp-alarm.c:52-53,378-384`; [L] `qcom-spmi-temp-alarm.c:34,228-261` | verified in source; register state under Dross unconfirmed |
| Stage temperatures depend on the alarm's subtype and threshold setting (105/125/145 C or 90/110/140 C at the lowest setting) | [L] `qcom-spmi-temp-alarm.c:44-57,412-417` | verified; which applies to this PMIC unconfirmed |
| Board thermistors on the PM8998 ADC: `xo_therm` 0x4c, `msm_therm` 0x4d, `pa_therm1` 0x4f, `quiet_therm` 0x51 | [B] 3345-3520 | verified in the overlay |
| Mainline's board file enables none of them (`adc-tm` is disabled) | `results/oneplus-6t/experiments/linux/upstream-master/sdm845-oneplus-common.dtsi` (no thermistor nodes) | verified |
| A battery-current limiter also caps CPU frequency in stock | [B] 2315-2322, 2793-2930 | verified in the overlay; belongs to the battery plan |
| GPU: the GMU applies one fixed level chosen at start. Dross does no GPU scaling and reads no GPU temperature; TSENS sensors 11 and 12 of controller 0 are on the GPU | 3.1; 11.2 | verified |

### 4.7 What protects the phone from overheating under Dross today

| Protection | Works without a Dross driver? | Status |
|---|---|---|
| Sessions end: 15/18 s watchdog, about 24 s stall-to-blank, 30 min cap on the one long session; Android then manages heat | Yes | verified (`dross/phone/WATCHDOG.md`) |
| Idle cores sleep in `wfi` | Yes | verified in code |
| LMh frequency cap at 95 C | Probably not on SDM845 | unconfirmed (4.3) |
| TSENS hard limit or reset set by firmware | Unknown | unconfirmed (4.4) |
| PMIC shutdown at alarm stage 2 or 3 | Hardware default says yes, but it watches the PMIC die, not the SoC, and the override bits have not been read | unconfirmed |
| Secure world or hypervisor acting on temperature | No source found | unconfirmed |
| Charger and battery limits | See the battery plan | not covered here |

Until Stage 3 lands, treat the phone as having **no proven thermal protection beyond the session
ending**. `dross/phone/README.md` already says not to leave a hung phone on overnight.

## 5. Constraints

- **Read first.** Stage 2 only reads. The register list is fixed and taken from the two drivers:
  no sweeps. The 40-row table read is a bounded list both drivers perform, not a sweep.
- **Writes are bounded.** A frequency request is a row index that the kernel validated at boot;
  nothing else is ever written to OSM. LMh limits are the stock numbers (or lower, for the
  qualification). TSENS control and threshold registers, LMh registers other than the interrupt
  clear, PMIC shutdown overrides and the MX rail are not written by this plan.
- **Safe state on failure:** the lowest validated row on every domain, then a reset to Android.
  An invalid or missing temperature reading counts as hot.
- **Shared SoC control stays in the kernel.** OSM, LMh and TSENS are global to the machine; user
  processes get fixed-purpose syscalls, not register grants.
- **Secure calls only under the watchdog guard** (`dross/phone/WATCHDOG.md`). Never `hvc`.
- **The screen is the only output.** Each stage ends with a few short lines; long tables are
  reduced on the phone to a count and a CRC32 and compared on the host with the expected table.
- **Every boot is finite.** Anything longer than the 15 s window needs the long-session pet rule.
- **AGENTS.md:** an option stays only with a repeatable end-to-end gain; failed candidates and
  their switches are removed. Clocks are sampled with every performance number.
- Nothing manages the battery. Soaks drain it with no charging control: check the level in
  Android before and after, and do not start a soak below 40%.

## 6. Design

| Piece | Where | New or changed | Purpose |
|---|---|---|---|
| `qcom-cpu-power` crate (`no_std`) | `driver/qcom-cpu-power/` | new | OSM table decode and validation, request encoding, LMh payloads, TSENS decode, guard and policy logic; fake register device; host tests; `PROVENANCE.md` |
| OSM owner | `dross/kernel/src/platform/aarch64/qcom_cpu_perf.rs` | new | Admit the stock node, map the three domains, snapshot, set a validated row, measure with the cycle counters |
| TSENS reader | `.../qcom_tsens.rs` | new | Admit both nodes, read 21 sensors with bounded valid-bit retries |
| Thermal guard | `.../qcom_thermal_guard.rs` | new | Timer-driven poll; cap, stop and reset; owns the limits table |
| LMh owner | `.../qcom_lmh.rs`, `qcom_scm.rs` | new, changed | The fixed SCM sequence with fixed limits; cap register and interrupt status |
| Watchdog kind | `.../qcom_watchdog_runtime.rs` | changed | A pet kind for thermal soaks: pets only after a full valid sample set below the stop limit |
| Syscalls | `dross/abi/src/lib.rs`, `dross/kernel/src/syscall/` | changed | `CPU_PERF_READ` (snapshot into a caller page), `CPU_PERF_SET` (domain, row index), `THERMAL_READ`. Numbers 137-143 are held for Wi-Fi (`lib.rs:99`); #2020 assigns the next free ones |
| Phone check program | `dross/phone/cpucheck/` | new | Runs each stage, prints the result lines (model: `dross/phone/windowcheck`) |
| Benchmark | `dross/phone/cpucheck` modes | new | Fixed CPU and memory workloads; drives the compositor fixture |
| Governor (only if kept) | `dross/user/cpufreqd/` | new | Reads `SYSTEM_CPU_TIME`, calls `CPU_PERF_SET` |
| Image | `dross/phone/build_enchilada.py` | changed | Pack `cpucheck` as a module for the stage boots |

**Measurement.** Three independent readings, in this order so a fault in a later one cannot lose
an earlier one: (a) OSM status: enable bit, per-core bit, requested row, L value in use, LMh cap,
table; (b) the OSM per-core cycle counter over a 10 ms interval of the generic timer, on each core
while it runs a busy loop with interrupts masked; (c) the architectural cycle counter
(`PMCCNTR_EL0`) over the same interval. A fixed-count loop is the fallback if (c) traps. The
generic timer is the time base and does not move with CPU frequency.

**Guard in the kernel, policy in user space.** The guard must work when user processes are
stuck in a busy loop or dead, so it runs from the kernel timer on the boot CPU: every 250 ms
(mainline's passive polling delay), every 100 ms above the cap limit (stock's). Limits, each from
4.5: cap at 90 C (lowest validated row on all domains; release below 85 C, the stock 5 C
hysteresis); stop at 95 C until LMh is proven, then 110 C. Stop means: print the reason, stop
petting, reset to Android through the existing reset path. Before Stage 4 there is no cap, only
stop. Four invalid polls in a row are a stop.

**Fixed points before a governor.** The recommended first policy is one fixed row per cluster,
chosen in Stage 6. A step-wise governor by load (raise a row when a cluster is more than 80% busy
over 100 ms, lower below 30%) is built only if a fixed point cannot give both acceptable
performance and an acceptable soak temperature. It lives in user space because the kernel already
exports what it needs and the guard does not depend on it. Rows at or above the stock MX-turbo
thresholds (4.2) stay off limits unless a later, separately measured step adds the MX vote to the
kernel's RPMh coordinator.

**Reporting.** A console line per boot and the two read syscalls. `powerd` carries only battery
temperature and has no phone adapter; the battery plan owns that adapter and can add SoC
temperature through `THERMAL_READ`. This plan does not change `powerd`.

**PMIC and board sensors** are a last, read-only stage that needs SPMI register reads from the
buttons plan. They are not needed for the guard: TSENS covers the SoC.

## 7. Work plan

Stages 0 and 1 can start at once and in parallel. Phone boots total about 25.

**Stage 0. Android reference (no Dross boot; one lease, adb only).**
Read `/sys/devices/system/cpu/cpu{0,4}/cpufreq/` (`scaling_available_frequencies`,
`related_cpus`, `scaling_governor`, `scaling_cur_freq`, `cpuinfo_max_freq`,
`stats/time_in_state`); AOSP 11 policy lets every domain read this directory. Run
`dumpsys thermalservice`, `dumpsys cpuinfo`, `dumpsys battery`. Try
`/sys/class/thermal/thermal_zone*/{type,temp}` and `/vendor/etc/thermal-engine*.conf` and record
whether they are readable (AOSP's shell policy has no thermal rule, so expect a refusal). Take
the set idle, then during 60 s of eight shell busy loops, sampling every 5 s.
Exit: the two frequency lists, the sensor names and idle and loaded temperatures are in
`results/`, with the CRC32 of each frequency list for Stage 2.

**Stage 1. Host crate.** Table decode with the end-of-table and boost rules, validation
(monotonic, at most 40 rows, known source values), TSENS decode with sign and valid bit, guard
state machine, LMh payload builder, fake device, provenance file with hashes of the pinned
sources. A check script compiles the pinned Linux table reader against the same fake, as
`driver/qcom-mdt/tools/check-watchdog.py` does for the watchdog.
Exit: host tests pass; the fake fed with the mainline tables yields section 11.3.

**Stage 2. Read-only inventory (2 boots, identical).** Within the 15 s window: admit nodes, read
OSM state for three domains, validate tables, read the LMh caps, read 21 sensors and the two
control words, measure each core by (b) and (c), print MPIDR and MIDR per core.
Exit: lines such as `cpu-freq silver row R F MHz meas F`, `gold ...`, `l3 ...`,
`lmh cap silver F gold F`, `table silver N crc X gold N crc X`, `temp max T min T valid 21/21`
are identical in both boots except temperatures; table CRCs match Stage 0; OSM and measured
frequencies agree within 1%.

**Stage 3. Guard and soak without frequency control (3 boots).** Needs the long-session pet rule.
Boot 1: stop limit set 5 C above the Stage 2 idle maximum, eight busy threads; expect the stop
line and Android back. Boots 2 and 3: real limits, eight busy threads for 10 minutes at the
inherited frequency, one line every 10 s.
Exit: boot 1 stops by itself; the soaks record the rate of rise and end below 95 C, or stop
cleanly, which is also a result. If the inherited state reaches 95 C, later stages run shorter
loads until Stage 5.

**Stage 4. Set a frequency (3 boots).** For silver, then gold, then L3: step through the allowed
rows upward and back, wait for `0x700` to show the row's L value, measure by (b) and (c), restore
the inherited row. The guard is active with its cap.
Exit: every allowed row measures within 1%; settle time recorded; a forced guard cap (test limit)
drops all domains to the lowest row within one poll.

**Stage 5. LMh (3 boots).** Under the watchdog guard, per cluster: the four enable calls, profile
change, then arm, high, low, as both drivers do. Boot 1: check the function IDs against the stock
Image first (the method of `driver/qcom-mdt/tools/check-stock-reset.py`), make the calls with
stock limits, read back the cap registers. Boot 2: temporary limits just above the idle reading
(for example arm 40 C, low 49.5 C, high 50 C), a busy load, watch the cap register and SPI 32/33
status fall without the guard acting, then restore stock limits. Boot 3: repeat boot 2.
Exit: every call returns success; the cap register drops and recovers in boots 2 and 3. If a call
fails or the cap never moves, stop here: the guard remains the only protection, the stop limit
stays 95 C, and long sessions keep a hard time cap.

**Stage 6. Measurements at fixed frequencies (8 boots).** Per boot one operating point (for
example silver and gold at lowest, inherited, middle and highest allowed rows), each running: a
single-thread compute loop on one silver and one gold core, the same on 4+4 threads, a memory
pass larger than the L3 cache, and the two-window compositor fixture timed per presentation.
Each result line carries rows, measured MHz and maximum temperature. Each point is run twice.
Power: the fuel-gauge reading if the battery plan provides one; otherwise the Android charge
counter before and after, which is coarse.
Exit: a table of throughput, frame time, temperature (and power if available) per point, with
run-to-run spread; a chosen default; a decision on the governor.

**Stage 7. Policy and long soak (4 boots).** Install the default point (and the governor only if
Stage 6 justified it; otherwise delete its code). Three 20-minute eight-thread soaks, plus one
run of the longest real session available (GPS).
Exit: definition of done items 6 and 7.

**Stage 8. PMIC and board sensors, read-only (2 boots; needs SPMI reads from the buttons plan,
stage 1 or its equivalent).** Read the two alarm status and control bytes and type and subtype;
if the ADC read path exists, die temperature and the four thermistors.
Exit: alarm stage 0 and the override bits recorded; section 4.6 statuses updated.

## 8. Tests and evidence

| Level | What | Command or tool |
|---|---|---|
| Host unit | Table decode, validation, TSENS decode, guard transitions, LMh payload bytes | `cargo test -p qcom-cpu-power` |
| Host source check | Pinned Linux readers against the same fake registers | new `driver/qcom-cpu-power/tools/check-sources.py` |
| QEMU (voyage KVM or HVF, not TCG on the Mac) | Syscall admission and refusal without the stock node; guard stop path with a fake hot sensor | existing phone QEMU model and `phone/test_*.py` pattern |
| Android reference | Stage 0 | `adb -s SERIAL shell ...` under the lease |
| Phone | Stages 2-8 | `dross/phone/build_enchilada.py --module cpucheck=...`, `dross/phone/record_boot.py` |

Each phone run records, in a new directory under `results/oneplus-6/` with `observations.json`:
source commit, image hash, the stage and its limits, the console frames and OCR text, every
result line, the temperature trace for soaks, room temperature if known, battery level and
temperature from Android before and after, and the time for Android to return.

## 9. Working alongside other work

- **Depends on:** the long-session watchdog pet rule (#2035/#2020) for Stages 3, 6 and 7: the
  smallest slice is one more pet kind with a fixed span. SPMI register reads (buttons plan) for
  Stage 8 only. Optional: the battery plan's fuel gauge for power numbers; the USB device plan's
  second output channel would remove the CRC step but is not needed.
- **Provides:** the frequency and temperature snapshot other plans should print with their
  performance numbers; the thermal guard every long session relies on; `THERMAL_READ` for the
  battery plan's `powerd` adapter. The sleep plan should read section 4.2 before adding idle
  states: a core that powers down may come back at a different row.
- **Shared files:** `dross/abi/src/lib.rs` (syscall numbers), `platform/aarch64/mod.rs` and
  `qcom.rs` (module list, admission), `qcom_watchdog_runtime.rs`, `qcom_scm.rs`,
  `build_enchilada.py`, the `driver/` workspace manifest.
- **Phone time:** about 25 boots in batches of 2 to 8, plus one adb-only lease.
- **Landing:** branch from `webb3/f84ee13a41`; merged by #2020. Stages 1-3 can land before any
  frequency write exists. Stage 3 should land before other plans run sessions longer than a
  minute.

## 10. Risks and decisions

| Risk | How it shows | What separates it from the alternatives | Response |
|---|---|---|---|
| Reading OSM or TSENS faults or hangs | No result lines, watchdog reset | Order the reads; print after each block | Drop that block; keep the others |
| The PMU read traps to the hypervisor | Fault line at step (c) | Steps (a) and (b) already printed | Use the fixed-count loop |
| Cycle counter unit is not CPU cycles | (b) disagrees with (a) and (c) by a constant factor | Constant across rows | Scale or drop (b) |
| Cores run slow at handoff | Stage 2 shows a low row | Measured, not guessed | Stage 4 fixes it; note it in every earlier benchmark |
| Cores run at the top row with no LMh | High row, cap register at maximum, fast rise in Stage 3 | Stage 3 trace | Keep sessions short; do Stage 5 before Stage 6 |
| Table differs from mainline's | CRC differs from section 11.3 | Compare with Stage 0's list | The phone's table wins |
| A row above the MX threshold is unstable | Fault or hang after a silver or L3 step | Only at or above 1,689.6 or 1,478.4 MHz | Rows stay off limits; MX vote is separate work |
| LMh SCM calls refused or stall | Error status, or watchdog reset | Status printed per call | Stop at Stage 5's exit rule |
| LMh enabled but cap never moves | Boot 2 of Stage 5 shows no change | Guard trace shows temperature above the test limit | Same |
| Guard starved by a masked-interrupt loop | Poll gaps in the trace | Kernel code path, not user load | Session watchdog still ends the boot; fix the loop |
| Cold room: stock's 5 C voltage floor is absent | Instability only when cold | Temperature in the trace | Do not run below 10 C; out of scope |
| Battery drains during soaks | Level drop in Android | Before and after readings | 40% floor; charge in Android between batches |

Decisions that are the user's:

1. Whether Dross may program LMh through the secure world (stock values; a temporary lower limit
   for the test).
2. How hot a soak may run: this plan stops at 95 C (110 C once LMh is proven); a lower ceiling
   costs performance.
3. The default operating point: faster and warmer, or slower and cooler, given that nothing
   manages the battery.
4. Whether rows above the inherited one may be used before Stage 5 passes.
5. Whether to allow the MX-turbo rows (needs a new rail vote) at all.

Open questions for the task (all marked unconfirmed above; none was settled by research):

- The frequency of each cluster and of L3 at handoff, and which core is the boot CPU (Stage 2).
- Whether LMh is active with no driver, and whether its SCM calls work from Dross (Stages 2, 5).
- Whether firmware set a TSENS hard limit, and what it does (Stage 2 reads the status bits only).
- The unit of the OSM cycle counter, and whether EL1 may read the PMU under the hypervisor.
- Whether the MX rail is already high enough for the turbo rows under Dross.
- The PMIC alarm subtype, its stage temperatures and the override bits as inherited (Stage 8).
- The stock `thermal-engine` configuration, and whether unrooted adb can read it or the thermal
  sysfs zones (Stage 0).
- How Qualcomm builds the SMC function ID for service `0x13` on this firmware: check it against
  the stock Image before the first call; it is not asserted here.

## 11. Reference

### 11.1 Registers (fixed list; nothing else is touched)

| Block and base | Offset | Meaning | Access | Source |
|---|---|---|---|---|
| OSM domain (`0x17d41000` L3, `0x17d43000` silver, `0x17d45800` gold) | `0x000` | bit 0 enabled | read | [L] `qcom-cpufreq-hw.c:400`; [O] `clk-cpu-osm.c:55` |
| | `0x0bc` | bit 0 per-core control | read | [L] `:401`; [O] `:58` |
| | `0x110 + 32*i`, i < 40 | frequency row | read | [L] `:402`; [O] `:56` |
| | `0x114 + 32*i` | voltage row | read | [L] `:403`; [O] `:57` |
| | `0x700` | bits 23:16 L value in use | read | [O] `:51,59` |
| | `0x704` | bits 9:0 LMh cap L value | read | [L] `:404`; [O] `msm_lmh_dcvs.c:67-76` |
| | `0x920 + 4*n` | requested row | read, write | [L] `:405`; [O] `:62` |
| | `0x9c0 + 4*n` | cycle counter | read | [O] `:68` |
| LMh (`0x17d78800` cluster 0, `0x17d70800` cluster 1) | `0x008` | interrupt clear, write `0xff` | write, Stage 5 only | [L] `lmh.c:29,56` |
| TSENS measurement (`0x0c263000`, `0x0c265000`) | `0x014` | critical and watchdog status | read | [L] `tsens-v2.c:20` |
| | `0x0a0 + 4*n` | bits 11:0 temperature, 16-20 min/lower/upper/critical/max, 21 valid | read | [L] `tsens-v2.c:25,94-101` |
| | `0x0e4` | bit 0 ready | read | [L] `tsens-v2.c:26,104` |
| TSENS control (`0x0c222000`, `0x0c223000`) | `0x000`, `0x004` | version; bit 0 enabled | read | [L] `tsens-v2.c:12-13,56-60` |

LMh SCM constants ([L] `lmh.c:15-27`, identical in [O] `msm_lmh_dcvs.c:42-59`): service `0x13`,
commands `0x10` and `0x01`; node `0x44435653`; clusters `0x6370302D`, `0x6370312D`; functions
thermal `0x54484D4C`, current `0x43524E54`, reliability `0x52454C00`, battery `0x42434C00`;
settings enable `0x454E424C`, high `0x48494748`, low `0x4C4F5700`, arm `0x41524D00`. Payload:
`[function, 0, setting, 1, value]`, 20 bytes, passed by physical address as a read-only buffer.

### 11.2 TSENS sensors ([S] 4350-4766; mainline names agree)

| Controller 0 | | Controller 1 | |
|---|---|---|---|
| 0 | always-on block | 0 | always-on block |
| 1-4 | silver cores 0-3 | 1 | modem DSP |
| 5-6 | L3 cache | 2 | memory (package on package) |
| 7-10 | gold cores 0-3 | 3 | WLAN |
| 11-12 | GPU | 4 | compute DSP |
| | | 5 | camera |
| | | 6 | multimedia |
| | | 7 | modem core |

### 11.3 Expected frequency tables, MHz ([M] opp tables; the phone's table is the authority)

Silver (18): 300, 403.2, 480, 576, 652.8, 748.8, 825.6, 902.4, 979.2, 1056, 1132.8, 1228.8,
1324.8, 1420.8, 1516.8, 1612.8, 1689.6, 1766.4.

Gold (32): 300, 403.2, 480, 576, 652.8, 748.8, 825.6, 902.4, 979.2, 1056, 1132.8, 1209.6, 1286.4,
1363.2, 1459.2, 1536, 1612.8, 1689.6, 1766.4, 1843.2, 1920, 1996.8, 2092.8, 2169.6, 2246.4,
2323.2, 2400, 2476.8, 2553.6, 2649.6, 2745.6, 2803.2.

## 12. Sources

Linux v6.12 (`adc218676eef25575469234709c2d87185ca223a`), under
`https://github.com/torvalds/linux/blob/v6.12/`:
`drivers/cpufreq/qcom-cpufreq-hw.c`, `drivers/interconnect/qcom/osm-l3.c`,
`drivers/thermal/qcom/lmh.c`, `drivers/thermal/qcom/Kconfig`, `drivers/thermal/qcom/tsens.c`,
`tsens-v2.c`, `tsens.h`, `drivers/thermal/qcom/qcom-spmi-temp-alarm.c`,
`drivers/firmware/qcom/qcom_scm.c`, `qcom_scm.h`, `arch/arm64/boot/dts/qcom/sdm845.dtsi`,
`Documentation/devicetree/bindings/thermal/qcom-lmh.yaml`, `qcom-tsens.yaml`.

OnePlus kernel, `https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845/blob/
1f584f0fefc7a67853f95b00880847a0d4302d1c/`: `drivers/clk/qcom/clk-cpu-osm.c`,
`drivers/thermal/qcom/msm_lmh_dcvs.c`, `drivers/thermal/tsens2xxx.c`,
`drivers/thermal/qpnp-temp-alarm.c`.

AOSP policy, tag `android-11.0.0_r1`: `https://android.googlesource.com/platform/system/sepolicy/`
`public/domain.te:212` (CPU sysfs readable by all domains), `public/shell.te` (no thermal rule).

Local: the stock and mainline trees and the overlay named at the top of section 4;
`results/oneplus-6/boot-20261111/stock-kernel-config.log:636-664,2693-2729,4325` (stock frequency
and thermal drivers built in); `getprop.log`; `battery-before.log`;
`results/oneplus-6/port-20261111/*/console026-ocr.txt`.

In-tree: the files cited in section 3.1; `dross/phone/README.md` (rules), `dross/phone/WATCHDOG.md`,
`driver/qcom-geni/PROVENANCE.md` (provenance model), `AGENTS.md`.
