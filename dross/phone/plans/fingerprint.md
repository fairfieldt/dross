# Fingerprint reader: development plan

Written 2026-11-12. Baseline: webb3/f84ee13a41 at 01fea7fa.

## 1. Summary

The OnePlus 6 has a capacitive fingerprint sensor on the back. (The 6T's optical in-display sensor
is a different part and is not covered.) OnePlus fitted one of two parts and the kernel tells them
apart at boot from three ID pins: a Goodix sensor served by the trusted application `gfp5288`, or a
Fingerprint Cards sensor served by `fpc1228`. Which one this phone has is not yet known.

**Feasibility, plainly: fingerprint matching under Dross is probably not achievable, and this plan
recommends not attempting it.** Under stock Android the normal-world kernel never talks to the
sensor. Both stock drivers are platform devices with no SPI bus; they only drive reset and enable
pins and forward one interrupt line to user space. Image capture, enrolment and matching run in a
signed vendor trusted application (TA) inside Qualcomm's secure world (QSEE, the TrustZone OS),
loaded by Android's fingerprint service through the QSEECOM interface. The SPI controller the
sensor is wired to is not named anywhere in the normal-world device tree.

The work in this plan is therefore a short feasibility stage: one Android reference session, two
host-only checks, and at most four phone boots. It ends with a recorded answer and, if the answer
is no, with the probe code removed.

- Hardest part: none of the stages is hard. The hard part would be route (b) in section 6, driving
  the vendor TA from Dross, which this plan does not schedule.
- Biggest unknown: which serial engine carries the sensor's SPI bus and whether the secure world
  owns it exclusively. Every piece of evidence found says it does; none of it is direct.

## 2. Definition of done

Done means a written answer in `results/oneplus-6/fingerprint-YYYYMMDD/summary.md`, backed by:

1. The fitted sensor identified (Goodix or FPC) from Android and, independently, from the ID pins
   under Dross, with both agreeing.
2. The trusted-world ownership of the sensor's SPI bus either read from the firmware's own table
   (stage 1) or recorded as still unknown, with what was tried.
3. A yes or no on "finger present without the secure world": the count of rising edges on the
   interrupt pin while the user touches the sensor at least five times, the same in two boots.
4. All probe code deleted from the branch if the answer to 3 is no; evidence kept in `results/`.

Out of scope: capturing images, enrolment, matching, loading or calling any trusted application,
any QSEECOM call, a GENI SPI driver (unless gate A in section 6 opens), the 6T sensor, the
Qualcomm ultrasonic sensor (`qcom,qbt1000`, disabled on this board), unlocking anything with a
fingerprint.

## 3. Baseline

### 3.1 What exists

| Area | State | Evidence |
|---|---|---|
| Fingerprint code in Dross | None. Searched `dross/kernel`, `dross/phone`, `dross/user/qcom-platform`, `driver/qcom-*` for `fingerprint`, `goodix`, `fpc`, `qseecom`, `rpmb`: not found | snapshot |
| SCM (secure monitor call) support | Fixed frames only: PAS (firmware authentication) for GPU, modem, ADSP; memory assign; download-mode and convention probes. All use the SIP owner. No call to a trusted application or to the QSEE OS | `dross/kernel/src/platform/aarch64/qcom_scm.rs:2`, `driver/qcom-mdt/src/scm.rs:9-53`, `qcom_recovery.rs:20-29`, `driver/qcom-mss/src/assign.rs:145` |
| SCM serialisation | One lane; an uncertain call stays locked until reset | `dross/kernel/src/platform/aarch64/qcom_scm_lock.rs` |
| GENI serial engines | I2C only (touch, speaker amplifier adapter). No SPI, no UART | `driver/qcom-geni/README.md`, `driver/qcom-geni/src/` |
| TLMM (pin controller) access | Kernel-private, fixed pages. Read on the phone: GPIO 49, 50, 99 (NORTH tile) and 88, 125 (EAST). Written: the touch reset sequence. No general GPIO or interrupt service | `qcom_geni_power.rs:17`, `ENCHILADA.md:125-139`, `port-20261111/touch-v2-telemetry-1/` |
| SOUTH-tile TLMM pages | Addresses for GPIO 89/90 exist in code; the only record found is a source check that says "No physical operations" | `qcom_speaker_probe.rs:22`, `port-20261111/audio/speaker-probe-qualification-2-1.log` |
| Forbidden TLMM pages | `0x03500000-0x03503fff`, `0x03951000-0x03954fff`. These are GPIO 0-3 and 81-84 in the v2 pin table | `dross/phone/README.md:182-183`, section 11 |
| Human-timed test pattern | Eight-second window with a full-screen cue | `driver/qcom-geni/CONTACT-CUE.md`, `ENCHILADA.md:160-163` |
| Stock Android evidence | Services and TA files listed; nothing about the sensor in the inventory logs | section 4 |

### 3.2 What is missing

- Fingerprint nodes in the base tree. They are in the overlay, not in `stock-input.dtb`. This
  plan read them from the 6T firmware package's `dtbo.img`, entry 9, which is the overlay for
  project 17819, hardware 22 (the OnePlus 6). Its SHA-256 (section 12) is the one recorded for
  this phone's own entry 5 in `results/oneplus-6/port-20261111/touch/ownership/
  geni-overlay-lineage-4.json`, so it is the phone's overlay.
- Which sensor is fitted. `getprop.log` has no sensor property (searched `fp`, `goodix`, `fpc`).
- Which serial engine and pins carry the sensor's SPI. Not found in any normal-world source.
- The rail behind the Goodix enable pin. The driver asks for a `vdd-3v2` regulator but the overlay
  gives none; power is gated by GPIO 80 alone. The supply is **unconfirmed**.
- The sensor's SPI wire protocol for the Goodix part: not found in public (searched libfprint,
  kernel trees, GitHub by function and chip names).

## 4. How it works on this phone

Paths: `R11` is `OnePlusOSS/android_kernel_oneplus_sdm845` at
`1f584f0fefc7a67853f95b00880847a0d4302d1c`, directory `drivers/oneplus/drivers/input/fingerprint/`.
`OVL` is `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dts` (see 3.2).
`BASE` is `stock-input.dtb` decompiled.

| Fact | Source | Status |
|---|---|---|
| Stock kernel builds the detect, FPC, Goodix and Silead drivers, QSEECOM, GENI SPI; no generic TEE | `boot-20261111/stock-kernel-config.log:4910-4914, 1378, 2360, 4893` | verified |
| `fingerprint_detect` reads ID pins GPIO 91, 92, 95 after driving GPIO 21 high, three times with pulls up, down, up | OVL 4829-4838, 5556-5700; R11 `fingerprint_detect/fingerprint_detect.c:166-234` | verified |
| ID to sensor table for the OnePlus 6 (section 11) | R11 `fingerprint_detect.c:236-281` | verified |
| Goodix node: interrupt GPIO 121, reset GPIO 35, enable GPIO 80, `status = "okay"`, no bus, no supply | OVL 4851-4860 | verified |
| FPC node: interrupt GPIO 121, reset GPIO 35, no bus, no supply, no enable pin | OVL 4841-4849 | verified |
| Goodix driver is a platform driver; its SPI clock code is compiled out | R11 `goodix/gf_spi.h:115-117` | verified |
| Goodix driver's whole job: enable pin high, reset pulse (low 3 ms, then high), rising-edge interrupt forwarded as netlink event 1 on protocol 25, key events injected on request from user space | R11 `goodix/platform.c:179-191`, `gf_spi.c:322-354, 426-530`, `netlink.c:15` | verified |
| FPC driver "will NOT send any commands to the sensor"; it toggles reset and reports the interrupt through sysfs | R11 `fpc/fpc1020_tee.c:1-25, 147-172, 325-337` | verified |
| Each driver loads only for its sensor: Goodix when detect reports version 3 or 4, FPC for 1 or 2 | R11 `gf_spi.c:1048-1050`, `fpc1020_tee.c:372-373` | verified |
| Input device names: `gf_input` (Goodix), `fpc1020` (FPC) | R11 `gf_spi.c:68, 920`, `fpc1020_tee.c:286` | verified |
| Trusted applications on the phone's modem partition: `gfp5288`, `fpc1228` (and `gfp9508`, the 6T's), plus `cmnlib`, `cmnlib64` | `port-20261111/wifi/modem-fat-list.log:50-63, 109-135` | verified |
| Android services: `vendor.fps_hal` (binary `android.hardware.biometrics.fingerprint@2.1-service`), `vendor.qseecomd`, both running | `boot-20261111/getprop.log:210, 239`; `port-20261111/wifi/vendor-init-directory.log:6, 65` | verified |
| `qfp-daemon` runs but its device `qcom,qbt1000` is disabled by the overlay | `getprop.log:168`; OVL 4825-4827, 5100-5107 | verified |
| QSEECOM node: app region `0x86d00000`+`0x3e00000`, `commonlib64-loaded-by-uefi`, re-entrancy level 2 | BASE node `qseecom@86d00000` | verified |
| No SPI node has a fingerprint child. Enabled SPI engines: SE0 `spi@880000` (GPIO 0-3) with child `nxp,p61` (the NFC secure element), SE8 `spi@a80000` with no child | OVL 3261-3267, 6609-6622; BASE nodes `spi@880000`, `spi@a80000` | verified |
| SE15 `spi@a9c000` uses GPIO 81-84 (`qup15`), is disabled in the base tree and untouched by the overlay | BASE `spi@a9c000`, `qupv3_se15_spi_active` | verified |
| Mainline reserves GPIO 0-3 and 81-84 on this board. The file has no comment; the binding says such pins are "reserved for trusted applications", and the commit that added the mechanism says touching them will "reset the device" | Linux v6.12 `sdm845-oneplus-common.dtsi:797`, `qcom,tlmm-common.yaml:47-52`, commit `691bf5d5a7bf` | verified |
| The sensor's SPI is on SE15, GPIO 81-84 | inference: mainline runs with only those two ranges reserved, and stock uses 0-3 itself | **unconfirmed** |
| The interrupt fires on finger contact only after the TA has put the sensor in a detect mode over SPI | inference from the drivers above; an old FPC102x driver enters finger-detect by command | **unconfirmed**; stage 3 tests it |
| Mainline and postmarketOS: fingerprint listed among features that do not work, no reason given. Ports that reuse the Android kernel and vendor programs (Ubuntu Touch, Sailfish) report it working or flaky | pmaports MR 2088; UBports and Sailfish forum threads | reported |

So the question "does the secure world own capture?" is answered yes for stock: the normal world
has no bus to the sensor and no code that speaks to it. The question "could the normal world reach
the bus anyway?" is open, with every indirect sign pointing to no.

Public protocol status. libfprint v1.94.9 has one SPI driver (`elanspi`); its Goodix and FPC
drivers are USB match-on-chip parts. A register-level, normal-world SPI driver for the older
FPC102x family is public under GPL-2 (`kernel/msm` at `de70770205a6`, `drivers/input/fingerprint/`:
hardware ID at register 252, finger-present status at 212). Whether an FPC1228 answers to that
register set is unconfirmed. For Goodix, an unmerged libfprint pull request (April 2026) drives a
"GF5288" over USB through the laptop module's own encrypted framing; nothing was found for the
phone part's SPI.

## 5. Constraints

- Never read or write `0x03951000-0x03954fff` or `0x03500000-0x03503fff`, and never touch a serial
  engine's registers at `0x00a9c000` or `0x00880000`. A wrong TLMM page already cost one boot
  (`touch-cold-1`). GPIO 80's page, `0x03950000`, is the page directly below a forbidden one.
- No register sweeps; the stage reads seven named pages and nothing else.
- Every boot is finite: the touch window must fit inside the 15 s bark with margin (8 s).
- No new SCM call of any kind in this plan.
- Biometric data: no stage here captures any. If a later route does, images and templates never
  leave the phone, never appear on the filmed screen in recognisable form, and enrolment happens
  only with the user present and willing.
- Screen text: "Touch the back sensor" and a colour cue; results as short lines at the end.
- `AGENTS.md`: a failed experiment's code and switches are removed; logs stay.

## 6. Design

Three routes were weighed.

**(a) Talk to the sensor from the normal world.** Needs the bus to be reachable from EL1 and the
wire protocol to be known. Reachability is unconfirmed and unlikely. The protocol is public only
for an older FPC family. If both turn out true, this plan would build GENI SPI as a second protocol
in `driver/qcom-geni/` beside I2C, then identity read, then capture and an open matcher. That is a
large project even in the good case, and the matcher's quality would be the next problem.

**(b) Load the vendor TA and drive it through SCM.** What it takes, from R11
`drivers/misc/qseecom.c` and `include/soc/qcom/qseecomi.h`: a new class of SCM calls (TZ-apps and
QSEE-OS owners; Dross has only SIP); loading `cmnlib` and the TA from the modem partition
(`qseecom.c:2450-2497`); listener services the secure world calls back into, at least RPMB
(replay-protected storage, id `0x2000`) and SSD (`0x3000`) by name in the kernel
(`qseecom.c:87-88`), plus file and time listeners registered by `qseecomd` whose ids were not
verified; blocked-request re-entrancy; and the command protocol between Android's fingerprint
library and the TA, which is closed and was not found in public. The TA binary is already on the
phone, so nothing would be redistributed, but it is signed vendor code that Dross would feed
opaque buffers. Its templates live in secure storage shared with Android; enrolling from Dross
could change RPMB or secure-file state that Android depends on, which breaks the rule that stock
Android comes back unchanged. A synchronous SMC can also outlast the watchdog. Mainline Linux
does not do this either: v6.12 `qcom_scm.c` can only look up and message an already-loaded app,
warns on listener requests, and is allow-listed to a few laptops.

**(c) Do not support matching.** Keep at most a "finger present" input if stage 3 shows the
interrupt works without the secure world.

**Recommendation: (c), after stages 0 to 3.** Two observations would reopen it:

- Gate A (reopens route a): stage 1 shows the sensor's serial engine is owned by, or shared with,
  the normal world, **and** stage 0/3 identify an FPC sensor. Then plan GENI SPI and a read of the
  FPC hardware-ID register as the next single step.
- Gate B (reopens route b): the user decides fingerprint unlock is worth running vendor secure
  code and risking Android's enrolled state. That needs its own plan.

Pieces for the recommended work:

| Piece | Where | New or changed | Purpose |
|---|---|---|---|
| Pin-table oracle | `driver/qcom-geni/tools/` (pattern: `check-platform.py`) | changed | Prove the seven page addresses in section 11 from the pinned pin table before any boot |
| Fixed probe | `dross/kernel/src/platform/aarch64/qcom_fp_probe.rs` | new, temporary | Operation 0: read CTL, IO, INTR_CFG of seven pages. Operation 1: stock ID sequence, enable, reset pulse, then sample the interrupt pin for 8 s |
| Syscall | `dross/abi/src/lib.rs`, next free number | new, temporary | Exact resource, operation 0 or 1, one output page; no caller addresses, values or timing (pattern: `TOUCH_SESSION`, 125) |
| Checker | `dross/phone/fpcheck/` (pattern: `dross/phone/adspcheck/`) | new, temporary | Shows the cue, prints result lines last |
| GENI SPI | `driver/qcom-geni/src/spi.rs` | not built unless gate A opens | Owned by this plan; see section 9 |

The probe polls the interrupt pin's input bit instead of taking an interrupt, so it needs no TLMM
interrupt service. If the answer is positive, the lasting feature is a small one, "finger present"
as a button, and should be rebuilt on the buttons plan's GPIO interrupt path, not on this probe.

If a later route ever stores templates, a secure design needs: templates encrypted under a key
that user processes cannot read, held by one small service; that service answers only "match or
no match" for a named purpose (unlock) to named callers; raw images never leave it or reach the
framebuffer or logs; enrolment and deletion only from an interactive, user-present session.

## 7. Work plan

Stages 0 and 1 can run at once and in parallel. Stage 2 needs stage 1's oracle. Stage 3 needs 2.

**Stage 0: Android reference (no Dross boot; one `oneplus6` lease, adb only).**
Record: `getevent -p` (look for `gf_input` or `fpc1020`); `dumpsys fingerprint`;
`service list | grep -i finger`; `ls /vendor/bin/hw /vendor/lib64 | grep -i -E 'finger|gf|goodix|fpc'`;
`ls /sys/class/spi_master /sys/bus/spi/devices /sys/bus/platform/devices`. Then, user present,
touch the sensor five times with the screen on and try to see the interrupt count move: the Goodix
handler holds wake source `fp_wakelock` on each interrupt (`gf_spi.c:327`), so try
`dumpsys suspend_control_internal` and `dumpsys batterystats` (whether either shows it unrooted is
unconfirmed). Exit: sensor vendor named; whether touch raises the interrupt under Android recorded
or marked unobtainable.

**Stage 1: host-only.** (1) Check the overlay's SHA-256 against the lineage record (3.2) and
re-read the fingerprint and SPI nodes cited in section 4.
(2) From the hash-verified enchilada OTA (`boot-20261111/firmware-download.log`) take `devcfg` and decode the table named by the strings `qupv3_perms` and
`spi_device_config`: per serial engine, protocol and owner. A quick pattern scan of the 6T's
`devcfg.img` did not find the table; it needs the structure worked out properly. (3) Write the
pin oracle. Exit: overlay confirmed or differences listed; SE ownership table or "not decoded".

**Stage 2: read-only snapshot (1 boot).** Operation 0 only. Why reading these pages is safe: the
stock normal-world kernel requests and drives all seven pins as plain GPIOs (section 4), none is
in mainline's reserved ranges, and NORTH-tile reads are proven on this phone. SOUTH-tile reads are
new here: read GPIO 121 and 80 (NORTH) first and print them before the first SOUTH read, so a
fault separates the tiles. Result lines: `fp: gpioN ctl=.. io=.. cfg=..` for seven pins. Exit: all
seven read, Android back.

**Stage 3: identify and watch (2 boots, user present).** Operation 1, values and order from the
stock drivers: GPIO 21 high; read ID pins with pulls up, down, up, 5 ms apart; GPIO 80 high;
GPIO 35 low 3 ms then high; sample GPIO 121 at 1 kHz for 8 s under a full-screen cue. Result lines:
`fp: id=NNN sensor=NAME`, `fp: irq after reset=N`, `fp: edges=N`. Exit: same ID in both boots and
equal to stage 0's vendor; `edges` either follows the touches in both boots (feature possible) or
is 0 or touch-independent in both (not possible without the secure world). One spare boot allowed.

**Stage 4: close.** Write the summary. On a negative result delete the probe, syscall and checker.
On gate A, write the follow-up plan instead of starting it.

Phone boots: 3, at most 4. No stage transmits radio or writes storage.

## 8. Tests and evidence

| Level | What | Tool |
|---|---|---|
| Source | Seven pin pages match the pinned `pinctrl-sdm845-v2.c` (SHA256 `c3fcc8d8...b324` as in `driver/qcom-geni/PROVENANCE.md`); forbidden pages rejected | oracle script |
| Host | Probe refuses any page outside the seven; sequence order and delays; poll bound | kernel host test with a recording register model (pattern: `check-kernel-platform.py`) |
| QEMU | Forbidden-page access traps | `dross/phone/qemu/probes/test.py` already checks GPIO 0-3 and 81-84 (lines 404-411) |
| Phone | Stages 2 and 3 | `dross/phone/build_enchilada.py --probe-watchdog`, `dross/phone/record_boot.py` |

Each phone run records: source SHA, image hash, the recording, the cropped result lines,
`observations.json` (pins, ID bits, edge count, touches the user made, ADB return time), and the
stage 0 output it is compared with.

## 9. Working alongside other work

- Shared files: `dross/abi/src/lib.rs` (one syscall number), the kernel platform module list.
- Depends on: nothing. Uses the existing watchdog guard and cue pattern.
- Provides: nothing lasting unless stage 3 is positive; then a "finger present" input, built on the
  buttons plan's TLMM interrupt path (depends on that plan's GPIO input stage or its equivalent).
- GENI SPI stays this plan's to own but is not built without a consumer. The NFC plan should know
  the stock overlay puts the NFC secure element on SE0 SPI, GPIO 0-3, which are pages this port
  forbids; if that plan needs SPI first, hand it GENI SPI.
- Phone time: one adb session and up to four boots, in one batch after stage 1.
- Landing: branch from `webb3/f84ee13a41`; on a negative result only this document's follow-up
  note and `results/` change, so there is nothing to merge.

## 10. Risks and decisions

| Risk | How it shows | What separates it | Response |
|---|---|---|---|
| A page address is wrong | SError or reset during stage 2 | Lines printed before the fault name the last good pin | Stop; fix the oracle; do not retry blind |
| SOUTH tile differs from the source table | Fault at the first SOUTH read | NORTH lines already on screen | Record; drop ID read; stage 0 alone names the sensor |
| Sensor unpowered after enable | `irq after reset=0`, `edges=0` | Stage 0 shows interrupts under Android | Conclude "needs more than the enable pin"; do not hunt for rails |
| Edges appear without touches | `edges` nonzero with no contact | Run one window with no touch | Treat as noise; answer is no |
| Android's fingerprint state disturbed | Enrolled fingerprints fail after the run | Compare `dumpsys fingerprint` before and after | Stop; report; the probe never calls the secure world, so this would be unexpected |

Decisions that are the user's:

- Whether to stop at (c), as recommended.
- Whether gate B (running the vendor trusted application from Dross) is ever wanted.
- Being present to touch the sensor in stages 0 and 3.

## 11. Reference

TLMM base `0x03400000` (BASE `pinctrl@03400000`, `qcom,sdm845-pinctrl-v2`). Tiles and layout from
R11 `drivers/pinctrl/qcom/pinctrl-sdm845-v2.c:28-31, 34-73`: EAST `+0x100000`, NORTH `+0x500000`,
SOUTH `+0x900000`; page = base + tile + `0x1000` x pin; CTL `+0`, IO `+4` (in bit 0, out bit 1),
INTR_CFG `+8`. Addresses below are computed from that table; none has been read on the phone.

| GPIO | Tile | Page | Use | Stock setting |
|---|---|---|---|---|
| 121 | NORTH | `0x03979000` | interrupt (both sensors) | input, no pull, 2 mA |
| 80 | NORTH | `0x03950000` | Goodix enable | output high, pull-up, 8 mA |
| 35 | SOUTH | `0x03d23000` | reset (both sensors) | output, pull-up, 8 mA |
| 21 | SOUTH | `0x03d15000` | ID read enable | output high, pull-up, 8 mA |
| 91 | SOUTH | `0x03d5b000` | ID0 | input, pull-up or none, 2 mA |
| 92 | SOUTH | `0x03d5c000` | ID1 | same |
| 95 | SOUTH | `0x03d5f000` | ID2 | same |
| 0-3 | EAST | `0x03500000-0x03503fff` | forbidden | - |
| 81-84 | NORTH | `0x03951000-0x03954fff` | forbidden | - |

ID pins to sensor on the OnePlus 6 (R11 `fingerprint_detect.c:236-281`; version 1 or 2 loads the
FPC driver, 3 the Goodix driver):

| ID0 ID1 ID2 | Reported name | Version |
|---|---|---|
| 1 1 1 | fpc1228 | 1 |
| 1 0 0 | fpc1245 | 1 |
| 0 0 0, 0 1 0 | fpc1263 | 2 |
| 0 0 1 | gf5228 | 3 |
| 1 1 0 | goodix5228 | 3 |
| 0 1 1, 1 0 1 | gfp5288 | 3 |

Only `fpc1228` and `gfp5288` have a trusted application on this phone, so expect 111, 011 or 101.

## 12. Sources

- `OnePlusOSS/android_kernel_oneplus_sdm845` at `1f584f0fefc7a67853f95b00880847a0d4302d1c`:
  `drivers/oneplus/drivers/input/fingerprint/{fingerprint_detect,goodix,fpc}/`,
  `drivers/pinctrl/qcom/pinctrl-sdm845-v2.c`, `drivers/misc/qseecom.c`,
  `include/soc/qcom/qseecomi.h`.
- `torvalds/linux` tag `v6.12` (`adc218676eef25575469234709c2d87185ca223a`):
  `arch/arm64/boot/dts/qcom/sdm845-oneplus-common.dtsi`,
  `Documentation/devicetree/bindings/pinctrl/qcom,tlmm-common.yaml`,
  `drivers/firmware/qcom/qcom_scm.c` (QSEECOM section and `qcom_scm_qseecom_allowlist`),
  `drivers/spi/spi-geni-qcom.c` (reference if gate A opens);
  commit `691bf5d5a7bfedc60b7218f4d9b915bf356df767`.
- `https://android.googlesource.com/kernel/msm` at `de70770205a6f15d50cb5e1d4bc114b5c872e764`,
  `drivers/input/fingerprint/` (FPC102x normal-world driver).
- libfprint `v1.94.9` `meson.build`, `https://gitlab.freedesktop.org/libfprint/libfprint`;
  `https://github.com/goodix-fp-linux-dev/libfprint/pull/35` (open, unmerged).
- `https://gitlab.com/postmarketOS/pmaports/-/merge_requests/2088`;
  `https://gitlab.com/sdm845-mainline/linux/-/issues/30` and `/31` (questions, no answers).
  The postmarketOS wiki page could not be fetched (bot wall).
- Local: `results/oneplus-6/boot-20261111/{getprop.log,stock-kernel-config.log,firmware-extract.log}`,
  `results/oneplus-6/port-20261111/wifi/{modem-fat-list.log,vendor-init-directory.log,vendor-bin-directory.log,rfsa-inputs/stock-input.dtb}`,
  `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.{dtbo,dts}`
  (SHA256 of the `.dtbo`: `0905d5482a86ccaf32e5dbf84edcc7522e3e5b8665b1da671f6ca2b4d0999dd5`).
- In tree: files cited in section 3.1.
