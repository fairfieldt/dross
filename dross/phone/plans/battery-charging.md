# Battery, charging and fuel gauge: development plan

Written 2026-11-12. Baseline: webb3/f84ee13a41 at 01fea7fa.

Short names for sources used throughout (full list in section 12):

- **OVL**: `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dts`. This is the stock
  overlay for project 17819, hardware 22 (lines 9-10). Its binary (`entry-09.dtbo`, SHA-256
  `0905d548...99dd5`) is byte-identical to this phone's own overlay, DTBO entry 5, as recorded in
  `results/oneplus-6/port-20261111/touch/ownership/geni-overlay-lineage-4.json`. It is therefore an
  enchilada source even though it sits in the 6T directory.
- **BASE**: `results/oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb` (decompile with `dtc`).
- **ML**: `results/oneplus-6t/experiments/linux/upstream-master/` (mainline DTS copies).
- **L612**: `torvalds/linux` tag `v6.12`. **R11**: `OnePlusOSS/android_kernel_oneplus_sdm845` at
  `1f584f0fefc7a67853f95b00880847a0d4302d1c`.
- **XBLCFG**: `results/oneplus-6t/firmware/extracted/11.1.2.2/xbl-fv/x.fv0.f3.s0.s1.fv0.f82.s1.raw`,
  the bootloader's `QcomChargerCfg.cfg`, from the **6T** bootloader. The enchilada copy has not been
  extracted; every XBLCFG value below is **unconfirmed for this phone** until stage 0 compares them.

Marks: **verified** = I read it in the named source. **reported** = someone says so.
**unconfirmed** = not established for this phone.

## Status

**Normal charging at the stock rate on main's architecture (2026-11-23, branch `phone/charge-main-2`).** The 6T
charges as the stock phone does, to full. This replaces the low-pack recovery windows (open only at or below 30 %
and under 3.8 V, 50-75 mA, five-minute windows) #2250 used to qualify the hardware, and the 500 mA input cap and
100-500 mA ramp that followed; neither was a hardware or user limit. The PMI8998's own charger does constant
current, constant voltage, termination, recharge and JEITA from the OEM setup (4.35 V float, hard and soft JEITA on,
precharge 250 mA), none of which Dross changes. The owner sets the input current limit the source offers and the
OEM's charge current, and feeds the PMIC's charge watchdog (bite disables charging) after each bark while the paired
readings are sane; if it stops feeding it, the bite stops charging by itself.

| Piece | Where |
|---|---|
| Gauge power and grants | kernel `qcom_gauge_power.rs`: power profile 9 (QUP wrapper 1 clocks and SE10's branch, no rail), `resource/qcom-gauge-se` mapped only under the lease, `hardware/qcom-tlmm-gpio55/56`; admitted only on the stock fajita tree with `oem,use_external_fg`. SMP4 soak 31/35 vs main 33/35 over two rounds (19/20 each in the second), every failure a signature main also shows |
| TI gauge | `user/qcom-gauged`: pads, standard-mode I2C, BQ27411 identify, four read-only ops (sample, status, capacity, thermometry) on channel `pack-gauge`; never another address, never a gauge write |
| PMIC writes | spmid's battery client: FCC 0x1061 up to 78 (1950 mA), USBIN_CURRENT_LIMIT_CFG 0x1370 up to 72 (1.8 A), WD_CFG 0x1651 0/1, 0x1653 0x0f/0x83, the 0x1643 pet (write-only); each read back except the pet; CHGR, USBIN and MISC channels mapped writable |
| Policy | driver/fajita-charger `normal.rs`: input limit, OEM current per region, sanity check, register sequences; `unwind.rs` takes back a charge an earlier run left |
| Owner | powerd `fajita_charge.rs`; `%end-stop=1` so init stops it before every restart and power-off |
| Image | `[features.charging]` in platforms/phone.toml, fajita only; `cargo xtask image phone ...` |

The owner:

- starts after 10 s of a clean, plugged baseline with the charge path enabled: watchdog armed (0x83, then timer on),
  the input limit, then the OEM's charge current;
- input limit (`normal::icl_for`): what the source offers, only with the limit in register mode and AICL on (so the
  PMIC backs off a sagging source): a Type-C 1.5 A advertisement or a BC1.2 CDP/DCP gives 1.5 A, Type-C 3.0 A gives
  DTBO 21's `qcom,usb-icl-ua` 1.8 A, anything else USB 2.0's 500 mA. USB-PD and HVDCP are not negotiated yet. The
  Mac's port advertises Type-C 1.5 A;
- charge current (`normal::fcc_for`): the OEM's for the pack's temperature region, R11 `op_check_battery_temp` with
  DTBO 21: 1625 mA from 12 C (little-cool) to 16 C (pre-normal), 1950 mA from 16 C to 45 C (warm). Both regions'
  vbatmax is 4.40 V, above the PMIC's 4.35 V float. Below 12 C and from 45 C the OEM lowers the current or the float,
  which Dross doesn't, so it doesn't charge there; in practice the input limits the current;
- stops (FCC zero, then the inherited watchdog and input limit back once both gauges show quiet for 2.5 s) on an
  unplugged cable at once, and otherwise only after 10 bad samples in a row (4 s at its 400 ms poll): one bad sample
  never stops it. A sample is bad if the gauge is unreachable or not ready, the pack is outside 12-45 C, either
  voltage is above 4.40 V or they differ by more than 100 mV, either current is above FCC + 150 mA, the TI's
  one-second average and the PMIC's (averaged over its last five samples) differ by more than 200 mA or a fifth of the
  current, a charger protection field is set, or the OEM setup has changed. Load bursts dip the PMIC's instantaneous
  current for a sample or two (641 mA against the TI's 1051 mA at full rate); that never stops it;
- starts again by itself on a clean baseline after a 30 s rest; a third stop for a fault (anything but the cable, the
  temperature or the gauge being unreachable) within 30 minutes closes it until the cable is reconnected;
- keeps the watchdog fed through termination; the PMIC recharges by itself at its threshold (DTBO 21:
  `qcom,auto-recharge-soc`);
- on a planned stop (init's, before every restart) zeroes FCC and restores the watchdog once both gauges are quiet,
  within 6 s, else leaves it armed. A watchdog left armed through a restart bites, and the charger then stays
  disabled (phase 7) into the next boot until the cable is reconnected; R11 has no software path out of it and Dross
  doesn't force-enable the charger. The owner never starts on such a charger and says once that it needs a reconnect.

At the stock rate on the Mac's Type-C 1.5 A port (results/charge-2300/ram-9, install-5, long-run-stock-rate.log):
input 1500 mA, 1.12-1.27 A into the pack (TI and PMIC within 15 mA), stored charge rising about 19-21 mAh a minute.
The earlier 500 mA measurements (100-500 mA FCC steps, results/charge-2300/ram-6, ram-8-ramp) showed the 500 mA input
saturating at about 220 mA into the pack, which is why the user saw 40-70 mA once the phone's own load was added.

**The watchdog-bite latch, and how it is now handled (2026-11-23).** Stock never meets it: R11 qpnp-smb2.c:2157-2163
writes SNARL_BARK_BITE_WD_CFG with BITE_WDOG_DISABLE_CHARGING_CFG in the mask but not the value (a bite never
disables charging there) and pets on every bark, including once at probe; R11 has no code that clears the latch.
Dross keeps bite-disables-charging because its owner is the only temperature supervision (the PMIC's own battery
thermistor reads a fixed 25 C on this board). Three layers:

- **Prevention, planned ends.** powerd is `%end-stop=1`: init stops it before every restart and power-off (Unix
  `reboot`, `reboot bootloader`, `usb_console.py --restart/--fastboot`, a finite image's `reboot` line). Its stop zeroes
  FCC and restores the watchdog once the charger itself shows no current for 1 s (FCC zero, post-JEITA status zero,
  PMIC current not inward); the TI's one-second average lags and once kept a stop past its bound. Seen at 1.2 A:
  "charging off for the stop ... watchdog restored", powerd stopped in 2.2 s (results/charge-2300/ram-11-guard).
- **Prevention, everything else.** spmid, in every phone image, watches the battery client once it has armed the
  watchdog: 3 s of silence, spmid's own stop, or a bootloader reset request, and spmid zeroes FCC and restores the
  watchdog itself. A watchdog found armed at spmid's start is watched the same way. A crashed powerd is restarted by
  init within milliseconds; the new run unwinds the charge (FCC zero at once) on the same charger-quiet rule.
- **Recovery.** Only a reset with no software at all can still leave a bite. powerd, finding the charger disabled with
  the watchdog clean, tries once per plug-in WDOG_RST (MISC 0x40; named in R11, never used: it did **not** clear the
  latch on the 6T) and then one USB input suspend and resume (USBIN_CMD_IL bit 0, R11 smblib_set_usb_suspend), which
  **did**: on the 6T latched by #2265's qualification image, "the bitten charger is enabled again after an input
  suspend and resume; no reconnect needed", charging at 1.19 A from then (results/charge-2300/ram-10-latch-2). The
  input is always resumed, also at start if an earlier run died with it suspended; a pack under 3.5 V gets no suspend.
  Only if both fail does it ask for a reconnect.

Measuring this found one more hazard: a session that rebooted mid-charge left the watchdog armed, it bit during the
restart, and the charger stayed disabled into the next boot until the cable was replugged (the user did,
2026-11-23). Since then every planned stop puts the watchdog back first; seen on the phone as "charging off for the
stop ... watchdog restored", then "powerd stopped for the session's end (4163 ms)".


2026-11-12, branch `phone/battery`. Round 1 is read-only PMIC state over SPMI, on both phones, ahead of the
I2C gauge (stage 2), and covers stage 1's charger decode and stage 3's reads.

| Piece | State |
|---|---|
| `driver/pmi8998-battery` (replaces the planned `driver/qcom-smb2`) | Done, host-tested (18 tests, one replaying the OnePlus 6's boot). 32 reads, 81 registers on slave 2: REVID, PMIC fuel gauge (BATT_SOC `0x4000`, BATT_INFO `0x4100`), charger CHGR, USBIN, MISC. Decodes as R11 does. `tools/check-sources.py`: 302 values against pinned R11 and L612 files, 0 mismatches. `PROVENANCE.md` cites each. No writes, no gauge SRAM |
| Grants | Done. `resource/qcom-pmic-revid-read` (`0x0100`), `-charger-read` (`0x1000-0x16ff`, section 6), `-fg-read` (`0x4000-0x41ff`), read only; `qcom-spmi` tests every battery read against them |
| dwc3d `%ufs-check=battery` | Built for both phones (`capture-console-image.py --ufs-check battery`); three samples a second apart over the USB console. Booted once on each phone (below); the 6 lost its verdict line, now fixed by running the samples on the console thread |
| Shell battery | `pmi8998_battery::status::Poller` answers `StatusSource::battery` (cached, 30 s); not merged into `oscar/phone-shell` |
| I2C gauge, soak, powerd, writes | Not started |

The percent printed here is the **PMIC gauge's**, not the TI gauge Android shows. Stock marks the PMIC gauge
`oem,use_external_fg` but still loads its profile (`qcom,fg-force-load-profile`, OVL:2351-2353; R11
`qpnp-fg-gen3.c:5526-5528` only changes which gauge answers), so it keeps running across the reboot into Dross.
The 6T's overlay (DTBO entry 21) carries the same profile data under the name `OP_3700mAh`; whether the PMIC
estimate tracks Android's level on either phone is for the first boots to show.

**First boots, 2026-11-12** (`results/oneplus-6/battery-20261112/console-1.log`,
`results/oneplus-6t/battery-20261112/console-1.log`). Both phones: PMI8998 v2.1, every read answered, the
samples steady over 2 s.

| | OnePlus 6 | 6T |
|---|---|---|
| Gauge | 100 % (raw `ff`, ready), 4331 mV, 97 mA out, 25.0 C | 100 %, 4326 mV, 161 mA out, 25.0 C |
| USB | SDP, Type-C 1.5 A advertised, online | the same |
| Input limit | 500 mA in force; `USBIN_ICL_OPTIONS` `03` (register mode), `USBIN_CURRENT_LIMIT_CFG` `0x14` | the same |
| Charger | taper phase, enabled; **fast-charge current setting 0** (`0x1061 = 00`, post-JEITA current `0x100a = 00`); pre-charge 250 mA; float 4350 mV; hard JEITA on, soft limits on, 1000 mA cold/hot reduction | the same |
| Watchdog | off (`WD_CFG 00`); timeouts `0f` (bark 128 s, bite 8 s); `WDOG_STATUS` bit 0 (`BARK_BITE_STATUS`) set | the same |
| Errors | none | none |

What follows from them, unconfirmed until a lower charge level is seen:

- The battery takes no charge under Dross: the fast-charge current is 0 and both phones gave current out while
  the charger said taper. Which side left it at 0 (Android at full, its shutdown path, or the bootloader) is not
  known; a boot below 100 % settles whether it stays 0. If it does, a long session drains the battery even on a
  charger, and stage 5 needs a charge-current write, not only the input limit.
- The current sign is the stock driver's: positive out of the battery (R11 `qpnp-fg-gen3.c:3562` negates it for
  time-to-full; `:3748-3751` uses it as is for time-to-empty), and with no charge current allowed a nonzero
  current can only be out.
- Both phones read exactly 298.0 K (`0x4150 = a8 04`). That may be a default rather than a thermistor reading;
  stock takes temperature from the TI gauge. Compare with `dumpsys battery` before trusting it.
- `Poller` shows charging only with the stock state *and* a fast-charge current above zero, so these phones show
  100 % without a charging mark.
- A line one thread logs while another reads the log ring is dropped from the ring (`log_ring::user_line` uses
  `try_lock`); that is the likely loss of the 6's verdict. dwc3d now samples on the thread that reads the log.
  Any program that logs from a second thread beside the USB console can lose lines the same way.

## 1. Summary

The OnePlus 6 has a 3300 mAh single-cell battery. Three separate pieces of hardware look after it:

- A **fuel gauge** (a chip that tracks charge, voltage, current and temperature): a TI bq27xxx-family
  part on I2C bus 10 at address 0x55. Stock Android uses this chip, not the gauge built into the PMIC.
- A **charger**: the "SMB2" switching charger inside the PMI8998 power-management chip, reached over
  SPMI (the PMIC bus). It runs from its own registers and needs no CPU to charge.
- A **Dash fast-charge microcontroller** on the same I2C bus at 0x26, which takes over only when the
  stock driver switches the USB data lines to it. Dross will never do that.

Nothing in Dross reads or writes any of these today. The work is mostly reading: bring up I2C bus 10
as the first user of a reusable I2C bus service, read the gauge, read the charger's status and inherited
settings over SPMI, feed the existing `powerd` service, then log a long session. Charger writes come
last, one at a time, each as a user decision.

The first thing to establish is what the charger does with no driver. Sources suggest the bootloader
leaves a 500 mA battery charge-current cap, a 4.35 V float voltage and hardware temperature limits, but
all of that comes from a sibling phone's bootloader file and a Linux commit message. Nothing has been
read from this phone's charger.

- **Hardest part:** the I2C bus service. The bus is shared with a microcontroller whose I2C interface is
  a firmware programmer, so the service must make it impossible to address anything but the gauge.
- **Biggest unknown:** the charger registers Dross inherits (input current limit, charge current, float
  voltage, temperature limits, charger watchdog), and so whether the battery gains or loses charge
  during a long Dross session on a Mac USB port.

## 2. Definition of done

1. **Gauge.** In 5 boots in a row the console prints gauge type, state of charge, voltage, current,
   temperature, remaining and full capacity. Against `dumpsys battery` taken under Android within
   2 minutes before the boot: voltage within 100 mV, temperature within 3.0 °C, level within 5 points
   (Android's level is smoothed by the OnePlus driver, R11 `bq27541_fuelgauger.c:529`).
2. **Charger status.** In 3 boots in a row the console prints USB present, source type, input current
   limit (set and actual), charge-current setting, float-voltage setting, charge phase, temperature-limit
   enables, charger-watchdog configuration and error bits, with the same values each boot.
3. **Soak.** One 60-minute session logs a sample every 5 s (720 expected, at least 700, no gap over
   15 s) and ends with a written verdict: net current, change in state of charge, peak battery
   temperature, charger phase changes.
4. **powerd.** `power-statecheck` passes on the phone in 2 boots: `State` and `Watch` return a fresh
   snapshot with capacity, voltage, current, temperature, full and design charge, charger present,
   charging and full.
5. **Guards.** The low-battery guard ends a session by restart (shown with a forced threshold in one
   boot), and `record_boot.py` refuses to send an image below the agreed battery level.
6. **On screen.** Battery percent and a charging mark, once a persistent phone session exists.

Out of scope: Dash fast charging and anything addressed to the microcontroller; raising charge current
or float voltage; the PMI8998 built-in gauge; the PMI8998 RRADC (input voltage/current ADC, needs
trigger writes); USB power delivery, role swap and powering accessories; a charging screen for a
powered-off phone; CPU thermal limits (thermal plan); sleep (sleep plan); gauge configuration or
data-flash writes of any kind.

## 3. Baseline

### 3.1 What exists

| Area | State | Evidence |
|---|---|---|
| GENI I2C FIFO protocol | `no_std`, host-tested, fixed 400 kHz timing | `driver/qcom-geni/src/i2c.rs:141-142` |
| Touch on I2C12 | Works; kernel-private path, fixed operations | `dross/kernel/src/platform/aarch64/qcom_touch.rs`, syscall 125 (`dross/abi/src/lib.rs`) |
| Speaker amp on I2C4 | Kernel adapter written, not registered | `qcom_speaker_probe.rs:2` ("UNREGISTERED") |
| GENI clock facts | Two engines only: `Touch12`, `Speaker4` | `dross/user/qcom-platform/src/geni.rs:14-17` |
| Power profiles | 1 UFS, 2 GPU, 3 MSS, 4/5 touch, 6 ADSP | `qcom_power.rs:28-36` |
| User driver with scoped registers after a kernel lease | UFS does this | `qcom.rs:138`, `dross/user/qcom-platform/BROKER.md` |
| `powerd` | Service, wire format, client, watch; one source, Apple SMC | `dross/user/powerd/POWER.md`, `src/main.rs:26` |
| M2 feed | `apple-smc` answers `SPQ1` with an 80-byte `SPA1` holding the 64-byte snapshot | `dross/user/apple-smc/src/battery.rs`, `powerd/src/smc.rs:240-267` |
| Deck feed | None. `deck-power` prints its own line; a Deck adapter is listed as remaining work | `deck-power/src/main.rs:350`, `POWER.md` "Remaining work" |
| Android reference, one sample | Level 82, 4110 mV, 34.1 °C, USB powered, max charging current 500000 µA | `results/oneplus-6/boot-20261111/battery-before.log` |
| Charger screen (off-mode charging) | Enabled, never changed | `results/oneplus-6/boot-20261111/fastboot-oem-device-info.log` |
| Rules | Two battery rules | `dross/phone/README.md:230-232` |
| USB | VBUS forced valid; no plug detection | `dross/user/dwc3d/src/qcom.rs:132-134` |

### 3.2 What is missing

- **I2C10 (`0xa88000`)**: no engine row, no profile, no code. Searched `a88000`, `bq27`, `fuel`, `0x55`
  under `dross/phone`, `dross/kernel/src/platform/aarch64`, `dross/user/qcom-platform`,
  `driver/qcom-geni`, `driver/qcom-audio`: not found.
- **100 kHz timing** in `driver/qcom-geni`: not found; `attach_powered` writes only the 400 kHz values.
- **A bus service**: each I2C device so far has its own kernel file. No user process can do I2C.
- **SPMI**: not found in any `.rs` file except a comment in `dwc3d/src/qcom.rs`. Owned by the buttons,
  vibration, LED plan.
- **Gauge and charger crates**: none.
- **A phone source for powerd**: none. `powerd` requires a handle named `smc` (`main.rs:26`), prints
  "read-only Apple state" (`main.rs:49`) and reports platform 1 (`wire.rs:17`, `:237`).
- **Battery indicator in the desktop shell**: not found (searched `battery` and `capacity_percent` under
  `dross/desktop`; the only hit is a word list).
- **Battery readings per run**: `record_boot.py` records none (searched `battery`, `dumpsys`).
- **Low-battery handling, charge limits, long-session logging**: none.

## 4. How it works on this phone

### 4.1 Chips and buses

| Fact | Value | Source | Mark |
|---|---|---|---|
| Gauge bus | `qupv3_se10_i2c`, `i2c@a88000`, size 0x4000, SPI 355 (INTID 387) | BASE node `i2c@a88000`; L612 `sdm845.dtsi:1877-1897` | verified |
| Bus enabled by overlay | `status = "ok"` | OVL:3294-3298 | verified |
| Bus speed | 100 kHz in both trees | OVL:5198 (`0x186a0`); ML `sdm845-oneplus-common.dtsi:509` | verified |
| Bus pins | GPIO 55, 56, function `qup10`, 2 mA, no pull | BASE `qupv3_se10_i2c_active`; L612 `sdm845.dtsi:2886-2889`; ML common `:719-722` | verified |
| Pin tile | NORTH, so pages `0x3937000`, `0x3938000` by the formula in `qcom_geni_power.rs:15-17` | R11 `pinctrl-sdm845-v2.c:1506,1508` | verified (addresses derived) |
| Wrapper | `qupv3_1` at `0xac0000`, shared with touch (I2C12) | BASE `qcom,qupv3_1_geni_se@ac0000` | verified |
| Clocks | SE: vote `0x5200c` bit 24, halt `0x18274`, RCG `0x18278`. Wrapper AHB: bits 20, 21, halts `0x1800c`, `0x18010` | L612 `gcc-sdm845.c:2337-2342, 620-621, 2473-2493` | verified |
| 0x55 | Gauge. Stock: `ti,bq27541-battery` with `qcom,modify-soc-smooth`. Mainline: `ti,bq27411` | OVL:5200-5205; ML common `:511-514` | verified |
| 0x26 | Dash microcontroller, `microchip,oneplus_fastchg`; I2C is its firmware-update interface (`op,fw-erase-count`, `op,fw-addr-*`) | OVL:5207-5224; R11 `oneplus_fastchg.c:296-450` | verified |
| 0x08, 0x0c | SMB1355 parallel-charger nodes inherited from Qualcomm's reference board | OVL:3016, 3062 | verified (nodes) |
| SMB1355 fitted? | Stock kernel does not build the driver; mainline says these phones have one charger chip | `results/oneplus-6/boot-20261111/stock-kernel-config.log:2546`; ML `sdm845-oneplus-enchilada.dts:22-27` | reported absent |
| Android's I2C list | 0x08, 0x0c, 0x26, 0x55 on `a88000.i2c`. Linux lists a node whether or not a chip answers | `results/oneplus-6/port-20261111/inventory/input.log:11-14` | verified |
| Stock drivers built | `FG_BQ27541`, `ONEPLUS_FASTCHG`, `QPNP_SMB2`, `QPNP_FG_GEN3` | `stock-kernel-config.log:2540-2548` | verified |
| Charger | `qcom,qpnp-smb2`, PMI8998 at SPMI slave 2, peripherals `0x1000`-`0x16ff` | OVL:2082, 2199-2301; ML `pmi8998.dtsi:6-30` | verified |
| SPMI arbiter | `qcom,spmi@c440000`, EE 0, channel 0 | BASE node | verified |
| PMIC gauge | Present (`qcom,fg-gen3`, `0x4000`-`0x44ff`) but marked `oem,use_external_fg` | OVL:2335-2353 | verified |

**Which chip gauges the battery.** The I2C gauge at 0x55. The stock driver handles two parts and picks
one at run time: it sends Control subcommand 0x0001 and reads back the device type, `0x0421` for
bq27411 or `0x0541` for bq27541, then selects one of two register maps (R11 `bq27541_fuelgauger.c:47-48,
1262-1279, 1361-1380`). Mainline declares bq27411. Which one this phone carries is **unconfirmed** until
stage 2 reads the type; the two maps differ (state of charge is at 0x1c on one and 0x2c on the other),
so the type must be read before any value is trusted.

**What Android leaves in the gauge.** On every shutdown or reboot the stock driver unseals a bq27411 and
rewrites three parameters to "shutdown" values (R11 `:117-128, 2135-2145`). `adb reboot bootloader` runs
that hook, so Dross always meets the gauge in its shutdown parameter set. The effect on readings is
unconfirmed; one parameter is a coulomb-counter dead band, so small currents may read as zero. Dross
must not rewrite these (it would need the unseal key and a configuration-mode write).

### 4.2 Battery facts

| Fact | Value | Source | Mark |
|---|---|---|---|
| Design capacity | 3300 mAh | OVL:3236 (`OP_3300mah`); ML enchilada `:19` | verified |
| Maximum voltage | 4370 mV (profile), 4365 mV (charger limit), 4400 mV (mainline, stock normal range) | OVL:3231, 2216, 2227; ML enchilada `:21` | verified |
| Minimum design voltage | 3400 mV | ML enchilada `:20` | verified |
| Thermistor beta, ID resistor | 3450, 200 kΩ | OVL:3235, 3234 | verified |
| Stock termination current | 264 mA (software) | OVL:2242 | verified |
| Stock cutoff with charger | 3250 mV; driver low-battery protect 3250 mV | OVL:2248; R11 `bq27541_fuelgauger.c:481` | verified |
| Full capacity today | About 2.8 Ah if Android's charge counter (2301457 µAh) and level (82) are consistent | `battery-before.log` | unconfirmed |

The stock driver limits charge by battery temperature in software (table in 11.3). Dross has none of it.

### 4.3 What the charger does with no driver

Known from sources, none of it read from this phone:

- **The 500 mA figure.** The proposal's "500 mA charge limit" cites Linux commit
  `23cf50b13e0686cd9929f54f89580d7b22cbeb71`, whose message says the driver enables "charging speeds
  above the default 500mA limit the bootloader sets". That is a developer's statement, **reported**. A
  matching value exists in XBLCFG: `Platform1_ChgFccMax = 500` under `[PlatformMTP]`, with OnePlus's
  comment "Modify ibat_max (ori = 2000)". This is a cap on current **into the battery**, not on USB
  input. Two other 500 mA values are easy to confuse with it: the stock overlay's own default
  `qcom,fcc-max-ua = 500000` (OVL:2214), and Android's "Max charging current: 500000", which is the USB
  input limit on a data port.
- **Bootloader settings (XBLCFG, `[PlatformMTP]`; the overlay's model string is "SDM845 v2.1 MTP PVT"):**
  float voltage 4350 mV; charge current 500 mA; hardware temperature limits hard cold 0 °C, soft cold
  10 °C, soft hot 45 °C, hard hot 60 °C; in the soft ranges current is reduced by 1000 mA, and by
  105 mV when hot; a PMIC-level shutdown at 71 °C "if SW is stuck"; charger watchdog not enabled
  (`EnableChargerWdog = 0`); boot-to-OS threshold 3400 mV; termination 200 mA.
- **Android's settings before the reboot.** The stock driver enables the charger watchdog bark on plug-in
  with an 8 s bite that does not stop charging, and pets it from an interrupt (R11 `qpnp-smb2.c:2157-2175`,
  `smb-lib.c:5354-5362`). It raises charge current to as much as 1950 mA by temperature. Its shutdown
  hook does not undo these (R11 `qpnp-smb2.c:3126-3160`).
- **Safety timers.** No safety-timer configuration register is defined in R11 `smb-reg.h` (searched
  `timer`, `SFT`); only an expiry status bit. Stock uses a 10-hour software timeout (R11 `smb-lib.c:54`).
  Hardware timer state is unconfirmed.

Unknown: whether a warm reboot into fastboot reruns the bootloader's charger setup, and so whether Dross
inherits the bootloader's values, Android's, or a mix. Stage 3 reads the registers and settles it. Until
then the README rule stands: nothing is managing the battery.

Likely consequence, unmeasured: on a Mac port the input is at most 2.5 W, and Dross runs the screen
and all cores with no idle states, so a long session probably discharges the battery while plugged in.

### 4.4 Dash fast charging

Under stock, when the charger detects a dedicated charger the driver raises GPIO 37 and 51, which
switch the USB data lines from the SoC to the microcontroller; the microcontroller then talks to the
adapter and to the kernel over GPIO 43/44, enabled by GPIO 102 (OVL:5211-5215; R11
`oneplus_fastchg.c:250-265`, `smb-lib.c:4590-4593`). While fast charging the kernel stops reading the
gauge (R11 `oneplus_fastchg.c:1098-1103`), which suggests the microcontroller reads the gauge itself on
the shared bus (inferred). On shutdown the driver returns the switch to the SoC and resets the
microcontroller (R11 `:1629-1638`).

Under Dross the switch is never raised, so a Dash adapter should behave as an ordinary 5 V charger. That
is **unconfirmed** and not worth a test early. The plan leaves all five GPIOs and address 0x26 alone.

### 4.5 Off-mode charging and low battery

Plugging USB into a powered-off phone makes the bootloader boot the active slot in charger mode, which
is stock Android's kernel and charging screen (`results/oneplus-6t/firmware/abl-findings.md` section 7,
6T binary; rule in `dross/phone/README.md:230-231`). "Charger screen enabled: true" on this phone. Since
Dross is never flashed, charger mode is always stock, and it is the way back from a flat battery.
`README.md:180` suggests `fastboot oem off-mode-charge 0`; that was written for the 6T proposal and was
never run here. This plan recommends leaving it enabled.

Dross has no low-battery behaviour. The bootloader will not start an OS below 3400 mV (XBLCFG), so a
session that drains past that leaves a phone that does not return to Android by itself.

## 5. Constraints

- RAM boot only, finite, 15 s watchdog unless the long-session rule (#2035) applies. The screen is the
  only output until the USB device plan delivers a second channel.
- Read first. A charger or gauge write needs bounds, a source for each value and a safe state.
- Never sweep registers: every SPMI and gauge address read is listed in section 11, with its source.
- Address 0x26 must never appear on the bus. Neither must 0x08 or 0x0c.
- Never unseal the gauge, enter its configuration mode, or reset it.
- A panic or low battery ends in a restart, never `SYSTEM_OFF` (`README.md:228`).
- Shared SoC controls (GCC votes, pin mux, the QUP wrapper) stay in the kernel.
- USB must be attached to the Mac to boot, so "unplugged" and "wall charger" can only be observed by
  moving the cable during a long session, with a person present.
- On-screen text stays short: a percent, "Charging", "Battery low. Restarting."

## 6. Design

| Piece | Where | New or changed | Purpose |
|---|---|---|---|
| Bus speed | `driver/qcom-geni/src/i2c.rs` | changed | `attach_powered` takes a speed: 100 kHz `{7,10,11,26}` or 400 kHz `{2,5,12,24}` (L612 `i2c-qcom-geni.c:149-153`) |
| Engine row | `dross/user/qcom-platform/src/geni.rs` | changed | `Gauge10`: controller `0xa88000`, wrapper `0xac0000`, root `0x18278`, branches `0x1800c/0x18010/0x18274`, votes bits 20, 21, 24 |
| Bus profile | `dross/kernel/src/platform/aarch64/qcom_i2c_bus.rs`, `qcom_power.rs`, `qcom.rs` | new, changed | One fixed profile per bus: check the handed tree, hold clocks, set the two pins, run the read-only controller inventory, then release that bus's register range and interrupt to one process |
| Bus server | `dross/user/qcom-i2cd/` | new | Owns one bus through `qcom_geni::i2c::Controller`; serves one channel per device with a fixed address and transfer policy |
| Gauge crate | `driver/bq27xxx/` | new | Both register maps, decoding, plausibility checks, fake device, provenance |
| PMIC crate | `driver/pmi8998-battery/` | done (read only) | PMI8998 charger and PMIC fuel-gauge register reads and decode; later, in a separate module, the bounded write encoders |
| Provider | `dross/user/qcom-battery/` | new | Samples gauge and charger, applies guards, answers powerd's `SPQ1`; check programs for each stage |
| powerd | `dross/user/powerd/src/main.rs`, `wire.rs` | changed | Accept a source handle not named `smc`; platform value for the phone; neutral start line |
| Host tools | `dross/phone/battery_reference.py` (new), `record_boot.py` (changed) | | Stage 0 collector; battery reading before and after every run; level gate; long-session frames |
| Rules | `dross/phone/README.md` | changed | Replace the two battery rules with measured ones after stage 4 |

**Bus service: kernel call or user server.** Touch put the whole device protocol in the kernel behind
syscall 125. Repeating that for the gauge, NFC and the amplifier means a kernel file and a syscall
each. UFS shows the other pattern already in the tree: the kernel holds power and clocks behind a fixed
profile, then a user driver gets the controller's own register range. A GENI serial engine's page holds
nothing shared (the shared parts are GCC, TLMM and the wrapper), so it fits that pattern. Recommended:
one kernel bus profile per bus, one user bus server, device drivers as its clients. The kernel refuses a
bus's register grant while a kernel owner (touch today) holds that engine.

**Policy lives in the bus server's board table**, not in clients. A client's channel is bound at start to
one address and one list of permitted transfers; a request names neither a bus nor an address. For the
gauge the list is: read 2 bytes after a 1-byte register pointer from the registers in 11.1, and three
exact 3-byte writes, `00 00 00`, `00 01 00`, `00 02 00` (Control status, device type, firmware version;
R11 `bq27541_fuelgauger.c:133-135, 391-412`). Everything else is refused before the bus is touched.
These three writes are queries, but they are writes on the wire, so they are listed as such; without
them the chip type cannot be read. Safe state on failure: stop, no retry, bus server stays poisoned as
`i2c.rs` already does. The table also carries a per-bus deny list (0x08, 0x0c, 0x26 on bus 10).

**Touch stays where it is.** Moving it to the bus server is a separate step for the touch owner, after a
measurement shows the extra process hop does not cost touch latency.

**Provider and powerd.** The provider builds the same 64-byte snapshot the M2 uses. Gauge: capacity,
voltage, current, temperature, full and design charge. Charger: charger present and adapter online
(input valid and in use, `POWER_PATH_STATUS`), charging (phase trickle to taper), full (phase
terminate). `CHARGER_CAPABLE` stays invalid; there is no equivalent. A field is valid only if its own
read passed its checks, as `battery.rs` requires. Charger type, limits and temperature-limit state do
not fit the snapshot; they go to the console and the soak log. Extending the public wire is deferred
until something needs it. Before stage 3 the provider runs with gauge fields only.

**Guards (provider).** Proposed values, the user's to change: end the session by restart when voltage is
at or below 3600 mV for three samples (200 mV above the bootloader's 3400 mV boot threshold), or
battery temperature is at or above 50 °C (stock stops charging at 53 °C), or the gauge cannot be read
for 60 s. Host side: `record_boot.py` refuses below level 30 for ordinary boots and below 50 for soaks.

**SPMI.** The provider needs a named read grant for slave 2, `0x1000`-`0x16ff`, single registers. Writes
later need a second grant listing exact register and mask pairs. No interrupts are needed at first;
polling every 5 s is enough.

## 7. Work plan

Stages 0 and 1 can start at once and in parallel. Stage 2 needs neither SPMI nor long sessions.

**Stage 0: reference under Android. No Dross boots; one lease of about 40 minutes.**
1. `battery_reference.py`: every 10 s for 10 minutes each with the screen on and off, record
   `dumpsys battery`, `dumpsys batteryproperties`, `dumpsys thermalservice`, and try
   `/sys/class/power_supply/*/uevent`. Record what is refused. Do not collect `batterystats` (app names).
2. Derive average current from the charge counter over each interval, and fix the sign Android uses
   (the stock driver negates the gauge's current, R11 `bq27541_fuelgauger.c:863-892`).
3. Host only: extract `QcomChargerCfg.cfg` from this phone's own 11.1.2.2 `xbl` (the OTA named in
   `results/oneplus-6/boot-20261111/firmware-download.log`, tool `results/oneplus-6t/firmware/tools/
   fv_unpack.py`) and compare with XBLCFG. Re-extract DTBO entry 5 and confirm its SHA-256.
Exit: `results/oneplus-6/battery-<date>/stage0.md` with the samples, the sign, and a line saying
whether each XBLCFG value in 11.4 holds for enchilada.

**Stage 1: host work. No phone.**
`driver/bq27xxx` and `driver/qcom-smb2` with fakes and provenance files; the speed parameter with a
recording-model test for both timing rows; the bus server against a fake controller, including a test
that no request can produce a start condition for 0x26, 0x08 or 0x0c; snapshot mapping tests; powerd
source change checked with the existing `check-provider.py` guest and a synthetic phone source.
Exit: all host tests pass; AArch64 `no_std` builds pass.

**Stage 2: read-only gauge. 4 boots.**
- Boot 1: bus profile only. Controller inventory (protocol 3, FIFO mode, idle, depths), 19.2 MHz source
  check as for touch, pin readback with both lines high at idle. No I2C traffic.
- Boot 2: the three Control queries, then one sample of every register in 11.1.
- Boots 3 and 4: repeat with a fresh `dumpsys battery` before each.
Exit: lines `gauge type=<hex> fw=<hex>` and `gauge soc=.. mv=.. ma=.. dC=.. rm=.. fcc=..`, within the
tolerances of section 2 item 1, twice in a row. Update 11.1 with the map the phone actually uses.

**Stage 3: read-only charger. 3 boots. Depends on the buttons, vibration, LED plan: the stage that
delivers SPMI register read to a named user grant.**
Read the registers in 11.2 twice, 1 s apart, and print them decoded.
Image: `capture-console-image.py --ufs-check battery` (round 1, both phones) reads every register in 11.2 and
prints it raw and decoded, three times a second apart.
Exit: a table of inherited values in `results/`, the same in 3 boots, and a written answer to each
question: float voltage at or below 4400 mV? charge current? hard temperature limits enabled? watchdog
enabled? input limit and what the Type-C port advertises? any error bit set?

**Stage 4: soak. 3 long sessions (20, 60, 60 minutes). Depends on the long-session watchdog rule
(#2035/#2020) and on stage 3 for charger columns.**
The provider samples every 5 s with the guards active. Output: a rolling table on screen and one camera
frame every 30 s, or the USB shell if the USB device plan has landed. Session 1 is 20 minutes idle.
Session 2 is 60 minutes idle. Session 3 is 60 minutes with the modem and GPU fixtures running.
Exit: section 2 item 3, and replacement text for the README's battery rules.

**Stage 5: writes. 2 boots per approved write. Each needs the user's go-ahead.**
Recommended order, and only if stage 3 and 4 show a need:
1. Charger watchdog, only if it is found enabled and interrupting charge: either pet `0x1643` bit 0 as
   stock does, or disable as mainline does (L612 `qcom_pmi8998_charger.c:842-847`).
2. Input current limit: raise `0x1370` to at most the lowest of the Type-C advertisement read from
   `0x130b`, 1500 mA (mainline's ceiling, L612 `:346-348`) and 1800 mA (stock `qcom,usb-icl-ua`,
   OVL:2215). On a plain data port the bound is 500 mA.
3. Charge cap: clear `0x1042` bit 0 at a chosen level, set it again below it (the register stock uses,
   R11 `smb-lib.c:5518-5537`).
Safe state for all three: any reset returns to the bootloader's settings and then Android's driver; on a
failed readback the provider stops writing for the rest of the session and says so on the console.
Raising charge current or float voltage is not planned: it would need the stock temperature table
(11.3) enforced in software.

**Stage 6: powerd and screen. 3 boots.**
Provider, powerd and `power-statecheck` on the phone (2 boots); one boot with a forced guard threshold.
The shell indicator follows when a persistent session exists.

Phone total: 13 short boots, 3 long sessions, plus 2 boots per approved write.

## 8. Tests and evidence

| Level | What | Command or tool |
|---|---|---|
| Host | Gauge decode for both maps, bad values, NACK, type mismatch | `cargo test -p bq27xxx` |
| Host | Charger decode; write encoders refuse out-of-bounds values | `cargo test -p qcom-smb2` |
| Host | 100 kHz and 400 kHz register writes against Linux's table | `cargo test -p qcom-geni` |
| Host | Bus-server policy: deny list, per-device lists, poison on error | `cargo test -p qcom-i2cd` |
| Guest | powerd with a synthetic phone source; existing M2 checks unchanged | `powerd/tools/check-provider.py`, `check-events.py` |
| Phone | Stages 2, 3, 6 | `build_enchilada.py --probe-watchdog`, `record_boot.py` |
| Phone | Stage 4 | `record_boot.py` long-session mode |
| Android | Stage 0 and the before/after reading of every run | `battery_reference.py`, `adb shell dumpsys battery` |

Each phone run records: source SHA and image hash; `dumpsys battery` before and after with times; which
port, cable and charger; console frames and the result lines; `return.json`; for soaks, the full sample
table. Evidence goes under `results/oneplus-6/battery-<date>/` in the primary checkout.

## 9. Working alongside other work

- **Provides:** the I2C bus service. NFC (`88c000.i2c` address 0x28 in Android's list) and the speaker
  amplifier (`890000.i2c` 0x3a) each add an engine row, a bus profile entry and a device policy.
  The NFC plan needs two things the gauge does not, so leave room for them in the transfer
  policy: a read with no register write before it, and a NACK that is reported to the client
  without poisoning the controller (its chip does not acknowledge while in standby).
- **Depends on:** buttons, vibration, LED plan for SPMI read (stage 3) and bounded SPMI write (stage 5);
  #2035/#2020 for the long-session rule (stage 4). Helped by, not blocked on, the USB device plan.
- **Shared files:** `driver/qcom-geni/src/i2c.rs` and `qcom-platform/src/geni.rs` (touch uses both; the
  speed parameter must leave touch at 400 kHz); `qcom_power.rs` and `qcom.rs` (every profile);
  `record_boot.py`; `powerd` (the M2 port owns it on main, so make the powerd change against main's copy
  after #2019 lands and re-read `POWER.md` then).
- **Wrapper 1** is shared with touch. Its two AHB votes must be held once by the coordinator, not
  claimed again by the bus profile.
- **Landing order:** stage 1 crates and the speed parameter; bus profile, bus server and gauge check;
  charger read; provider and powerd; soak tooling; writes.

## 10. Risks and decisions

| Risk | How it shows | What separates it | Response |
|---|---|---|---|
| Engine 10 has no I2C firmware or its clock is off | Inventory protocol is not 3, or a read faults | Stage 2 boot 1 does no I2C | Stop. Firmware loading is not implemented. Fall back to the PMIC gauge over SPMI (`driver/pmi8998-battery`, see Status) |
| Gauge is the other part | Device type `0x0541` | Type read comes first | Crate carries both maps |
| No answer at 0x55 | NACK | Pin readback: both high means addressing; a line low means a stuck bus or unpowered pull-ups | Stop; do not clock the bus free |
| Microcontroller drives the bus | Arbitration errors | They would come and go | Back off 1 s, count, report; never retry at once |
| Readings disagree with Android | Outside tolerance | Voltage and temperature right but current wrong points at sign or the shutdown dead band | Record; do not rewrite gauge parameters |
| Inherited charger values are Android's, not the bootloader's | Charge current above 500 mA, watchdog bits set | Stage 3 table | Report to the user before any soak |
| Watchdog unpetted | Charge phase toggles on a fixed period | `0x1651`, `0x1653` | Stage 5 item 1 |
| Net discharge when plugged in | Soak slope negative | Charger phase says charging while gauge current is negative | Guards; level gate; consider stage 5 item 2 |
| Battery under 3400 mV | Android does not return | `dumpsys` impossible; charging screen appears | Leave on a charger; charger mode recovers it |
| Bus-server bug reaches 0x26 | Microcontroller firmware damaged | None after the fact | Deny list tested at crate, server and policy level; review before first boot |
| Heat with no CPU idle | Battery temperature climbs | Gauge temperature trend | 50 °C guard; thermal plan |

Decisions that are the user's:

1. Keep off-mode charging enabled (recommended), so a flat phone recovers in stock charger mode.
2. Guard thresholds: 3600 mV, 50 °C, level 30 and 50.
3. Accept the three Control query writes in the "read-only" gauge stage.
4. Each stage 5 write, with its value.
5. Whether to do attended cable moves (unplugged, wall charger, Dash adapter) during a soak.
6. Leave Dash alone (recommended).

## 11. Reference

### 11.1 Gauge registers (address 0x55, little-endian 16-bit)

| Quantity | bq27411 | bq27541 | Unit |
|---|---|---|---|
| Control | 0x00 | 0x00 | subcommand |
| Temperature | 0x02 | 0x06 | 0.1 K (subtract 2731) |
| Voltage | 0x04 | 0x08 | mV |
| Flags | 0x06 | 0x0a | bit 0 discharging, bit 9 full |
| Remaining capacity | 0x0c | 0x10 | mAh |
| Full charge capacity | 0x0e | 0x12 | mAh |
| Average current | 0x10 | 0x14 | mA, signed |
| State of charge | 0x1c | 0x2c | percent |
| Design capacity | 0x3c | not used | mAh |

Sources: R11 `bq27541_fuelgauger.c:54-96`; L612 `bq27xxx_battery.c:431-452, 62-70, 1682, 1852`
(design capacity and flags for bq27411 are from Linux only). Device types: R11 `:47-48`.

### 11.2 Charger registers to read (SPMI slave 2)

| Address | Name | Read for |
|---|---|---|
| 0x1006 | BATTERY_CHARGER_STATUS_1 | Phase, bits 2:0: 0 trickle, 1 pre, 2 fast, 3 full-on, 4 taper, 5 terminate, 6 inhibit, 7 disabled |
| 0x1007 | BATTERY_CHARGER_STATUS_2 | Input limited, timer expired, battery over-voltage, temperature bits 3:0 |
| 0x100a | BATTERY_CHARGER_STATUS_4 | Charge current after temperature limits, 25 mA steps |
| 0x100d | BATTERY_CHARGER_STATUS_7 | Charging stage enables, temperature ADC bits |
| 0x1042 | CHARGING_ENABLE_CMD | Bit 0 |
| 0x1051 | CHGR_CFG2 | Enable source and polarity, termination, recharge |
| 0x1060 | PRE_CHARGE_CURRENT_CFG | Bits 5:0, 25 mA steps |
| 0x1061 | FAST_CHARGE_CURRENT_CFG | 25 mA steps |
| 0x1070 | FLOAT_VOLTAGE_CFG | 3487.5 mV plus 7.5 mV per step |
| 0x1090-0x1092 | JEITA_EN_CFG, FVCOMP, CCCOMP | Hard limit bit 4; soft-limit enables bits 3:0 |
| 0x1307, 0x1308 | APSD_STATUS, APSD_RESULT_STATUS | Source type: bit 0 SDP, 1 OCP, 2 CDP, 3 DCP, 4 float |
| 0x130b, 0x130e | TYPE_C_STATUS_1, _4 | Advertised current (bits 7:5), attach, orientation |
| 0x1310 | USBIN INT_RT_STS | Bit 4 plugged in |
| 0x1340 | USBIN_CMD_IL | Bit 0 input suspended, bit 1 limit override |
| 0x1366, 0x1370 | USBIN_ICL_OPTIONS, USBIN_CURRENT_LIMIT_CFG | Input limit mode and value, 25 mA steps |
| 0x1606, 0x1607 | TEMP_RANGE_STATUS, ICL_STATUS | Charger die temperature range; actual input limit |
| 0x160a, 0x160b | AICL_STATUS, POWER_PATH_STATUS | Input collapse; bit 0 valid source, bit 4 using USB |
| 0x1651, 0x1653 | WD_CFG, SNARL_BARK_BITE_WD_CFG | Watchdog enables and timeouts |

Sources: R11 `smb-reg.h:18-24, 33-62, 127, 140, 165-180, 221-232, 441-453, 477, 509, 540-545, 643, 677,
837-869, 909-935`; scales R11 `qpnp-smb2.c` charge parameters (`fv` 3487500/7500, `usb_icl` 25000) and
L612 `qcom_pmi8998_charger.c:27-135, 251-351` (offsets there are relative to `0x1000`).

### 11.3 Stock software temperature table (not active under Dross)

| Range | Battery temperature | Max current | Max voltage |
|---|---|---|---|
| Cold | below -3 °C | no charging | |
| Little cold | -3 to 0 °C | 275 mA | 3975 mV |
| Cool | 0 to 5 °C | 425 mA | 4400 mV |
| Little cool | 5 to 12 °C | 725 mA | 4400 mV |
| Pre-normal | 12 to 16 °C | 1375 mA | 4400 mV |
| Normal | 16 to 45 °C | 1950 mA | 4400 mV |
| Warm | 45 to 53 °C | 750 mA | 4080 mV |
| Hot | above 53 °C | no charging | |

Source: OVL:2217-2241; cold and hot behaviour R11 `smb-lib.c:6456-6475, 6716-6730`. Which boundary
closes which range is inferred from property order; confirm in `smb-lib.c` before relying on it.

### 11.4 Bootloader charger settings (XBLCFG, 6T file, SHA-256 `fb95a2c8...3862`)

`ChgFvMax = 4350`, `Platform1_ChgFccMax = 500`, `JeitaHardColdLimit = 0`, `JeitaSoftColdLimit = 10`,
`JeitaSoftHotLimit = 45`, `JeitaHardHotLimit = 60`, `HwAfpHotLimit = 71`, `JeitaCcCompCfg = 1000`,
`JeitaFvCompCfg = 105`, `EnableChargerWdog = 0`, `BootToHLOSThresholdInMv = 3400`,
`EmergencyShutdownVbatt = 1000` (OnePlus changed it from 3200), `ChargingTermCurrent = 200`,
`VBatEmpty = 2850`, `NoChargeAndWait = TRUE`. All unconfirmed for enchilada until stage 0 step 3.

## 12. Sources

- Linux `v6.12`, `https://github.com/torvalds/linux/blob/v6.12/`: `drivers/power/supply/
  qcom_pmi8998_charger.c`, `drivers/power/supply/bq27xxx_battery.c`, `drivers/i2c/busses/
  i2c-qcom-geni.c`, `drivers/clk/qcom/gcc-sdm845.c`, `drivers/iio/adc/qcom-spmi-rradc.c`,
  `arch/arm64/boot/dts/qcom/sdm845.dtsi`.
- Linux commit `https://github.com/torvalds/linux/commit/23cf50b13e0686cd9929f54f89580d7b22cbeb71`.
- OnePlus R11, `https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845/blob/
  1f584f0fefc7a67853f95b00880847a0d4302d1c/`: `drivers/power/supply/qcom/bq27541_fuelgauger.c`,
  `oneplus_fastchg.c`, `smb-lib.c`, `qpnp-smb2.c`, `smb-reg.h` (same directory),
  `drivers/pinctrl/qcom/pinctrl-sdm845-v2.c`.
- Local trees and evidence: OVL, BASE, ML, XBLCFG as defined at the top;
  `results/oneplus-6/boot-20261111/` (`battery-before.log`, `stock-kernel-config.log`,
  `fastboot-oem-device-info.log`, `firmware-download.log`);
  `results/oneplus-6/port-20261111/inventory/input.log`;
  `results/oneplus-6/port-20261111/touch/ownership/geni-overlay-lineage-4.json`;
  `results/oneplus-6t/firmware/abl-findings.md`;
  `results/oneplus-6t/research_notes/OnePlus 6T dross port proposal/linux_subsystem_support.md`.
- In-tree: `driver/qcom-geni/` (`README.md`, `PROVENANCE.md`, `src/i2c.rs`),
  `dross/kernel/src/platform/aarch64/` (`qcom_touch.rs`, `qcom_geni_power.rs`, `qcom_speaker_probe.rs`,
  `qcom_power.rs`, `qcom.rs`), `dross/user/qcom-platform/` (`BROKER.md`, `src/geni.rs`),
  `dross/user/powerd/` (`POWER.md`, `src/battery.rs`, `src/smc.rs`, `src/main.rs`, `src/wire.rs`),
  `dross/user/apple-smc/src/battery.rs`, `dross/user/deck-power/`, `dross/abi/src/lib.rs`,
  `dross/phone/README.md`, `dross/phone/WATCHDOG.md`.
- Not read: the postmarketOS wiki page for this phone returned no content to a plain request. TI's
  gauge data sheets were not consulted; register meanings come from the two kernel drivers above.
