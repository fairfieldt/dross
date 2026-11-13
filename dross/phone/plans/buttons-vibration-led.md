# Buttons, alert slider, vibration motor and notification LED: development plan

Written 2026-11-12. Baseline: webb3/f84ee13a41 at 01fea7fa.

## 1. Summary

The OnePlus 6 has a power key, two volume keys, a three-position alert slider, a hall (magnet)
sensor, a vibration motor and an RGB notification LED. None of them works under Dross. They sit
behind three things Dross does not have yet:

- the **SPMI PMIC arbiter**: the SoC block through which the application processor reads and
  writes registers of the two power-management chips (PM8998 and PMI8998) and receives their
  interrupts. Power key, volume keys, motor and LED are all PMIC peripherals;
- a general **TLMM GPIO input and interrupt path**: TLMM is the SoC's pin controller. The slider
  and the hall sensor are plain SoC pins. Today only the touch code touches TLMM, with a fixed
  private sequence;
- **key events** from a phone into the input stack, and a way for a bring-up test to wait for a
  key.

The work is mostly the two shared services (other plans depend on them: battery and charging, CPU
thermal, sleep, sensors, NFC, fingerprint), then four small clients. Order follows risk: read-only
inventory, polled inputs, interrupts, LED (a low-risk write), vibration (a write that drives an
actuator).

**Hardest part:** access control for PMIC writes. The same bus reaches the charger, the fuel gauge
and reset configuration, so the kernel must offer only named operations with bounded values, never
"write register X". Getting PMIC interrupts right also needs writes to each peripheral's interrupt
registers, so "read-only" ends as soon as interrupts start.

**Biggest unknown:** what state the boot chain leaves the PMIC and pins in when Dross starts: the
arbiter's channel ownership table, whether PM8998 GPIO5/6 are already inputs with pull-ups, which
physical key drives the PON `RESIN` input, and which long-press reset configuration is live (it is
the only manual recovery for a hung phone). All of these are settled by one read-only stage.

Feasibility: everything here is ordinary register access from the normal world. Nothing needs the
secure world or a vendor program. The one part that cannot be made fully safe in software is the
motor: no source shows that the haptics block stops by itself, so a hang between "play" and "stop"
leaves it running until the watchdog reset and the next boot stage reconfigure it (section 10).

## 2. Definition of done

On the phone, by RAM boot, 5 boots in a row with the same image:

1. Power, volume-up and volume-down each produce one press and one release event per physical
   press: 20 presses per key, 0 missed, 0 duplicated, press reported within 50 ms.
2. The slider reports the correct one of three positions at start and after each of 10 moves.
3. A test step can wait for "press volume down" for up to 60 s and continue within 100 ms of the
   press, with no touchscreen and no camera reading involved. With no press it ends cleanly.
4. Key events reach the desktop seat as `Input::SeatKey` and a test window shows them.
5. The LED shows red, green and blue in turn and a slow blink; camera frames show the right
   dominant colour; the LED is off at the end.
6. Three 100 ms vibration pulses run; after each the haptics busy bit reads clear and the module
   enable reads 0; a person confirms the buzz once.
7. Before and after every run the PON reset-configuration registers (section 11.3) read the same.
8. Stock Android returns after every run.

The two services are done when another task can add a PMIC peripheral or a TLMM pin by adding one
table row with its source, and get a grant, without touching arbiter or TLMM code.

Out of scope: waking from sleep by key (needs the PDC wake path; sleep plan), power-key policy
(screen off, sleep; sleep plan), any change to PON reset, shutdown or debounce configuration,
software power-off, reboot-to-bootloader by PMIC write (described in 6.5, a user decision), camera
flash LEDs, display backlight (WLED), charging-status LED policy (battery plan), haptic effect
libraries and overdrive pulses, audio volume handling, hall-sensor policy (it is read, not acted on).

## 3. Baseline

### 3.1 What exists

| Area | State | Evidence |
|---|---|---|
| SPMI arbiter driver | None. No code names the arbiter; QEMU model's tree builder drops the node | search below; `dross/phone/qemu/linux/make_dtb.py:33-34` |
| PMIC rails | Voted through RPMh only (`PLATFORM_POWER_ACQUIRE`, fixed profiles); no direct PMIC register access | `dross/user/qcom-platform/BROKER.md`; `dross/user/qcom-platform/src/geni.rs:156` |
| PS_HOLD / restart node | Kernel checks the exact stock `qcom,pshold` node (PS_HOLD `0x0c264000`, TCSR `0x01fd3000`) only to prepare download-mode state; it never writes PS_HOLD | `dross/kernel/src/platform/aarch64/qcom_recovery.rs:63-72` |
| Reset and power-off | PSCI `SYSTEM_RESET` by SMC. On the phone "off" holds the result on screen, then resets | `dross/kernel/src/platform/aarch64/mod.rs:446-482` |
| TLMM | Touch only: five fixed pin pages (GPIO 49, 50, 88, 99, 125), a fixed write sequence gated per stage, no TLMM interrupt (attention is polled) | `dross/kernel/src/platform/aarch64/qcom_geni_power.rs:14-17`; `qcom_touch.rs:142` (`initialize`), `pad_write_allowed` |
| Other ports' GPIO | Apple: one user owner for one pin, no general pin service. Deck: reads one pin level. RISC-V: PMIC over I2C, read-only | `dross/user/apple-pinctrl/README.md`; `dross/user/deck-input/PROVENANCE.md`; `dross/user/rv-board/README.md` |
| Wired interrupts to user processes | `IRQ_BIND` (102) / `IRQ_ACK` (103) bind a GIC interrupt to a Notification, given an `Irq` Resource | `dross/abi/src/lib.rs:298-302`; `dross/kernel/src/syscall.rs:698-711` |
| Read-only MMIO grants | `readonly()` publishes a page as a READ/MAP Memory grant | `dross/kernel/src/platform/aarch64/qcom.rs:48-53` |
| Key events in the seat protocol | `Input::SeatKey { usage, state, modifiers }`, `usage` a USB HID keyboard usage, valid `4..=0xe7` | `dross/desktop/core/src/protocol.rs:157-175`, `:1130-1132` |
| Buttons on other ports | Deck: `deck-power` sends 16-byte `DPW1` packets (power, volume up/down) on a channel and logs them; no consumer acts on them. ACPI: `acpid` logs the power button | `dross/user/deck-power/src/main.rs:219-241`; `dross/user/acpid/src/platform.rs:582` |
| `powerd` | Battery state service; no key handling | `dross/user/powerd/POWER.md` |
| Phone touch to desktop | Kernel session syscall 125, `qcom-touchd` worker, private records to a supervisor that owns the seat | `dross/user/qcom-platform/src/touch_ipc.rs`; `results/oneplus-6/port-20261111/touch-window-human-2/` |
| Waiting for a person | The whole-boot watchdog (15 s bark, 18 s bite) may be pet only by a guarded operation's owner; a touch poll may pet for 60 s | `dross/kernel/src/platform/aarch64/qcom_watchdog_runtime.rs:36-55` |
| Stock Android reference | Input device nodes listed, names unreadable; no `getevent` capture yet | `results/oneplus-6/port-20261111/inventory/input.log` |

Searched the snapshot (excluding `target/` and `driver/linux/`) for `spmi`, `pmic`, `pm8998`,
`pmi8998`, `pshold`, `haptic`, `vibrat`, `triled`, `lpg`, `tri-state`, `gpio-keys`: the only hits
are the rows above, RPMh regulator names, and a `dwc3d` comment that no driver reports VBUS on
PMI8998 (`dross/user/dwc3d/src/qcom.rs:132`).

### 3.2 What is missing

- Any SPMI arbiter code: channel map, read, write, interrupt handling. Not found.
- A grant type for PMIC registers or PMIC interrupts. Not found (`dross/kernel/src/resource.rs`).
- A TLMM pin table, pin read, input configuration, and the TLMM summary interrupt (GIC INTID 240).
  The touch code leaves INTID 240 unclaimed.
- Any reader of PON, PMIC GPIO, haptics, LPG or TRILED registers.
- A watchdog pet rule for "waiting for a key".
- A phone process that turns key state into `SeatKey` or into a test-step signal.
- The merged stock tree in `results/` (the overlay alone is kept, section 4.1). The slider,
  gpio-keys, haptics, LED and every PMI8998 node exist only in the stock DTBO overlay;
  `stock-input.dtb` is the base tree without it.

## 4. How it works on this phone

Status words: **verified** (I read it in the named source), **reported** (a guide, wiki or user
says so), **unconfirmed** (not read anywhere, or a source exists but the phone's live state may
differ). "R11" is the OnePlus kernel at commit `1f584f0f` (section 12). "ML" is Linux v6.12.

### 4.1 Which tree says what

The phone's stock description is the base tree plus DTBO entry 5 (project 17819, hardware 22;
`oem,project-id = <0x459b>`, `oem,hw-id = <0x16>`).

| Artifact | SHA256 | Where |
|---|---|---|
| Base tree `stock-input.dtb` | `2c01abd0...8805b` | `results/oneplus-6/port-20261111/wifi/rfsa-inputs/` |
| DTBO entry 5 | `0905d548...99dd5` | a byte-identical copy is `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dtbo`, decompiled beside it as `entry-09.dts`; the hash is recorded for the phone's entry in `results/oneplus-6/port-20261111/touch/ownership/geni-overlay-lineage-4.json` |
| Merged `stock-merged.dtb` | `85e72b78...d32f9` | not in `results/`; hash recorded in `results/oneplus-6/port-20261111/wifi/watchdog-dtb-provenance.json` |

The base tree has the arbiter, PM8998 (PON, GPIOs), TLMM and PDC. Entry 5 adds PMI8998 (haptics,
RGB LED, LPG), `tri_state_key`, `gpio_keys` and the hall sensor. Stage 1 starts by checking the
overlay hash above against the kept copy and re-reading the nodes used here in `entry-09.dts`.
Below, "stock" means that merged tree; node paths are given because the decompiled line numbers
are not stable.

### 4.2 SPMI arbiter

| Fact | Value | Source | Status |
|---|---|---|---|
| Node | `qcom,spmi-pmic-arb` at `/soc/qcom,spmi@c440000`, `qcom,ee = 0`, `qcom,channel = 0` | stock base tree; ML `sdm845.dtsi:5059-5075` (same) | verified |
| Regions | core `0x0c440000+0x1100`; chnls `0x0c600000+0x2000000`; obsrvr `0x0e600000+0x100000`; intr `0x0e700000+0xa0000`; cnfg `0x0c40a000+0x26000` | same | verified |
| Interrupt | `periph_irq` = GIC SPI 481 = INTID 513, level high | same | verified |
| Version | Register `core+0x0`; layout "v5" when `>= 0x50000000` | R11 `spmi-pmic-arb.c` probe (`PMIC_ARB_VERSION_V5_MIN`) | verified in source; phone's value unconfirmed |
| PMICs on the bus | PM8998 at slave IDs 0 and 1; PMI8998 at 2 and 3; PM8005 at 4 and 5 | stock merged tree | verified |
| Execution environment (EE) | The application processor is EE 0. Each peripheral has one write-owner EE and one interrupt-owner EE, fixed by firmware tables; the arbiter refuses others (status "denied") | R11 `pmic_arb_read_apid_map_v5`, `pmic_arb_wait_for_done` | verified in source; this phone's table unconfirmed |

A PMIC register address is 4-bit slave ID plus 16-bit address; the top 8 bits of the address
select a **peripheral** (256 registers). Slave ID and peripheral together are the 12-bit PPID. The
arbiter talks in **APIDs** (channel numbers, up to 512). Version 5 mechanics, all from R11
`drivers/spmi/spmi-pmic-arb.c` and matching ML v6.12 (`pmic_arb_read_apid_map_v5` at ML line
1163, `pmic_arb_offset_v5` at 1305):

- **Channel map**: for APID `n`, `core + 0x900 + 4n` holds the PPID in bits 19:8 and an
  "interrupt owner" flag in bit 24; zero means unused. `cnfg + 0x700 + 4n` bits 2:0 give the
  write-owner EE. With core size `0x1100` that is 512 entries. Several APIDs can map one PPID (one
  per writing EE); Linux prefers the one owned by its EE. Reading this table is the documented
  discovery step of both drivers. It is a fixed, bounded table, not a register sweep.
- **Read**: observer channel at `obsrvr + 0x10000*ee + 0x80*apid`. Write the command to `+0x00`,
  poll status at `+0x08`, take up to 8 bytes from `+0x18` and `+0x1c`.
- **Write**: channel at `chnls + 0x10000*apid`. Data to `+0x10`/`+0x14`, command to `+0x00`, poll
  status at `+0x08`.
- **Command word**: `(opcode << 27) | ((addr & 0xff) << 4) | (bytes - 1)`; opcode 1 is extended
  read long, 0 is extended write long.
- **Status**: bit 0 done, bit 1 failure, bit 2 denied, bit 3 dropped. R11 busy-waits at most
  100 us; ML v6.12 allows 1000 us.
- **Interrupts**: per EE, `intr + 0x10000*ee + 4*i` has one bit per APID (word `i` covers APIDs
  `32i..32i+31`). Per APID: enable `chnls + 0x100 + 0x10000*apid` bit 0, status `+0x104` (one bit
  per peripheral interrupt 0-7), clear `+0x108`. The peripheral side is eight registers at
  offsets `0x10-0x18` inside every peripheral: `0x10` real-time status, `0x11` edge/level,
  `0x12`/`0x13` polarity high/low, `0x14` latched clear, `0x15` enable set, `0x16` enable clear,
  `0x18` latched status. To acknowledge, Linux writes the arbiter clear register and then the
  peripheral's `0x14`. To enable, it sets the arbiter enable bit and writes `0x14`+`0x15`.
  So interrupts need SPMI writes to the peripheral; polling real-time status needs none.
- Non-data bus commands (reset, sleep, shutdown, wakeup) are not supported by v2+ in either
  driver and must never be issued.

### 4.3 Power key, volume keys, long-press reset

| Fact | Value | Source | Status |
|---|---|---|---|
| PON peripheral | PM8998, slave 0, base `0x0800` (`qcom,qpnp-power-on`; ML `qcom,pm8998-pon`) | stock base tree; ML v6.12 dtb | verified |
| Power key | PON `KPDPWR`: real-time status `0x0810` bit 0; interrupt (slave 0, peripheral `0x08`, irq 0); key code 116 | stock; R11 `qpnp-power-on.c` (`QPNP_PON_KPDPWR_N_SET`); ML `pm8941-pwrkey.c:33-35` | verified |
| `RESIN` input | `0x0810` bit 1; interrupt irq 1; stock labels it key code 114 (volume down); ML leaves `resin` disabled on this board | stock `qcom,pon_2`; ML v6.12 dtb | verified in trees; **which key drives it is unconfirmed** |
| Volume down | PM8998 GPIO5, active low, pull-up, 15 ms debounce (peripheral `0xC400`, interrupt (0, `0xc4`, 0)) | stock entry 5 `gpio_keys/vol_down`, `key_vol_down_default`; ML master `sdm845-oneplus-common.dtsi:110-115, 621-629` | verified |
| Volume up | PM8998 GPIO6, same shape (peripheral `0xC500`, interrupt (0, `0xc5`, 0)) | stock `gpio_keys/vol_up`; ML master `:117-122, 631-639` | verified |
| PMIC GPIO level | Register `+0x10` bit 0 when the pin is an enabled digital input; config at `+0x40` mode, `+0x41` voltage source, `+0x42` pull, `+0x46` enable (bit 7) | ML `pinctrl-spmi-gpio.c` (`PMIC_MPP_REG_RT_STS`, `PMIC_GPIO_REG_*`) | verified in source; live config unconfirmed |
| Hardware debounce | Stock asks for 15625 us (`qcom,pon-dbc-delay`), register `0x0871` | stock; R11 | verified in tree; live value unconfirmed |
| Long-press reset as stock Android sets it | Power alone: stage-2 reset disabled (`qcom,pon_1 support-reset = 0`). Power + `RESIN` together: 6720 ms, then 2000 ms, then type 7 (hard reset) (`qcom,pon_3`) | stock entry 5 and base; R11 `qpnp_config_reset` | verified |
| Stage-3 reset (PMIC-only, cannot be blocked by software) | Source register `0x0874` (write-once), time `0x0875`; stock tree sets neither, so the boot loader's values apply | R11 `qpnp-power-on.c` | unconfirmed on the phone |
| Manual recovery in practice | "hold the keys" in project docs; guides disagree: power alone 10-15 s, or power + volume up 10-20 s | `dross/phone/README.md`; `results/oneplus-6t/research_notes/.../debug_access_and_prior_art.md:182` | reported |

What is live under Dross is unknown: the PON registers hold whatever the last Android session and
the boot loader left. Stage 2 reads them. **This plan never writes PON offsets `0x40-0x4B`, `0x5A`,
`0x5B`, `0x70`, `0x71`, `0x74`, `0x75`, `0x80`, `0x8F` or `0xD0`.**

### 4.4 Alert slider and hall sensor

| Fact | Value | Source | Status |
|---|---|---|---|
| Slider pins | TLMM GPIO 24, 52, 126, function gpio, 2 mA, no internal pull | stock entry 5 `tri_state_key`, `tri_state_key_active`; ML master `:28-61, 985-990` | verified |
| Meaning | Active low, one pin low per position: 126 top (silent), 52 middle (vibrate), 24 bottom (ring) | ML master (`GPIO_ACTIVE_LOW`, labels) | verified in ML; on the phone unconfirmed |
| How OnePlus reads it | Both-edge interrupts on all three pins; on any edge it reads the three levels and publishes them raw as extcon states (not an input device) | R11 `drivers/extcon/tri_state_key.c` | verified |
| Hall sensor | TLMM GPIO 124, active low, switch "lid" | stock `gpio_keys/hallsensor_key`; ML master `:85-100, 964-969` | verified |
| TLMM layout | `qcom,sdm845-pinctrl-v2`, base `0x03400000`; pin page = base + tile + `0x1000*pin`; tiles EAST `0x100000`, NORTH `0x500000`, SOUTH `0x900000` | stock tree; R11 `pinctrl-sdm845-v2.c:28-31` | verified |
| Pin pages | GPIO24 SOUTH `0x03D18000`; GPIO52 NORTH `0x03934000`; GPIO124 EAST `0x0357C000`; GPIO126 EAST `0x0357E000` | computed from the R11 v2 table rows; ML agrees on tiles | verified (computed) |
| Page registers | `+0x0` CTL (pull bits 1:0, function 5:2, drive 8:6, output enable 9); `+0x4` IO (bit 0 in, bit 1 out); `+0x8` INTR_CFG (enable 0, polarity 1, detection 3:2, raw status 4, target 7:5 with 3 = apps, direct-connect 8); `+0xc` INTR_STATUS bit 0 | R11 `PINGROUP` macro, lines 32-73 | verified |
| TLMM interrupt | Summary interrupt GIC SPI 208 = INTID 240; both-edge detection is native (detection width 2) | stock tree; R11 `msm_gpio_irq_set_type` | verified |
| Forbidden pins | GPIO 0-3 and 81-84 belong to the secure world; touching them resets the phone | ML master `:962` (`gpio-reserved-ranges`); `dross/phone/qemu/README.md:87` | verified in ML; not tested, never to be |
| PDC | Stock routes interrupts through the PDC (`0x0b220000`); it matters for wake from sleep. GPIO 24, 52, 124 have PDC wake lines, GPIO 126 has none; PDC on SDM845 lacks both-edge | stock tree; ML `pinctrl-sdm845.c:1277-1293, 1305` | verified; not needed while awake (ML's own SPMI node uses the GIC directly) |

### 4.5 Vibration motor

| Fact | Value | Source | Status |
|---|---|---|---|
| Block | PMI8998 haptics, slave 3, base `0xC000`; interrupts (3, `0xc0`, 0) short-circuit, (3, `0xc0`, 1) play | stock entry 5 `qcom,haptics@c000` | verified |
| Actuator type | LRA (linear resonant actuator): `qcom,actuator-type = 0`, and R11 defines `HAP_LRA 0` | stock; R11 `leds-qpnp-haptics.c` | verified in tree; physical part unconfirmed |
| Drive limits in stock | `qcom,vmax-mv = 2088`; `qcom,ilim-ma = 800`; play period 4255 us (about 235 Hz); sine; brake pattern 3,3,3,3; short-circuit debounce 8 cycles | stock entry 5 | verified |
| Play mode | "buffer": eight amplitude samples at `0xC060-0xC067`, repeat counts in `0xC05E` | stock; R11 | verified |
| Voltage register | `0xC051` bits 5:1, 116 mV per step, so 2088 mV is code 18. R11 can also raise it to 3596 mV, but only when the tree value is >= 2320, which it is not here | R11 `qpnp_haptics_vmax_config`, `qpnp_haptics_auto_mode_config` | verified |
| Stock sample values | Plays over 20 ms: eight samples of `0x28` (amplitude 20 of 31). Plays of 20 ms or less: five of `0x7e` (bit 6 = overdrive, amplitude 31) then three of `0x28` | R11 `qpnp_haptics_auto_mode_config` | verified |
| Start / stop | Start: auto-resonance off, `0xC046 = 0x80` (module on), `0xC070 = 0x80` (play), auto-resonance on. Stop: `0xC070 = 0`; module off `0xC046 = 0` | R11 `qpnp_haptics_play`; sdm845-mainline fork driver | verified in source |
| Does it stop by itself? | R11 stops it from the play interrupt or a timer (capped at 15 s); the fork driver has no timer and plays until told to stop | R11; fork `qcom-spmi-haptics.c` (read through a summary, not line by line) | **unconfirmed; assume it does not** |
| Proof of motion without a person | Status `0xC00A`: bit 1 busy, bit 3 short circuit, bit 4 auto-resonance error; measured resonance period at `0xC00B/0xC00C` | R11 register names | registers verified; usefulness unconfirmed |
| Mainline | No PMI8998 haptics driver at v6.12 or master `7e1392a4`. A series (v7, October 2022) was not merged; the sdm845-mainline fork carries an LRA buffer-mode driver | checked both file names in `torvalds/linux`; lkml | verified absent; fork reported |

### 4.6 Notification LED

| Fact | Value | Source | Status |
|---|---|---|---|
| Blocks | PMI8998 slave 3: LPG (pulse generator) channels 3, 4, 5 at `0xB300`, `0xB400`, `0xB500`; shared pattern table at `0xB000`; TRILED switch at `0xD000` | stock entry 5 (`pwm@b300..b500`, `qcom,leds@d000`); ML `leds-qcom-lpg.c:1751-1766` | verified |
| Colours | Channel 3 = blue (TRILED enable bit 5), 4 = green (bit 6), 5 = red (bit 7); enable register `0xD046` | stock (`red_led` uses `pmi8998_pwm_5`); ML master `sdm845-oneplus-enchilada.dts:71-96`; R11 `RGB_LED_ENABLE_*` | verified, both agree |
| PWM | Stock period 1000 us; brightness is duty only | stock `qcom,pwm-us` | verified |
| Current limit | None in software. `qcom,max-current = 12` is not written to hardware for RGB LEDs (it is only used for other LED types); the sink current is fixed by the chip | R11 `leds-qpnp.c` (`qpnp_led_set_max_brightness`, `qpnp_rgb_set`) | verified |
| Other stock writes | Source select `0xD045` bits 1:0 = 1 (phone supply); `0xD047` enables LED use while trickle charging. ML's PMI8998 data writes neither | R11 `qpnp_rgb_init`; ML | verified; whether needed after the boot loader unconfirmed |
| Stock blink | 11-step duty ramp 0-100 %, 100 ms per step, pause 2000 ms low and 1000 ms high, table start index 1 (red) or 13 (green, blue) | stock entry 5 | verified |
| LPG channel registers | `+0x41` clock and size, `+0x42` pre-divider, `+0x43` type (bit 5 glitch removal), `+0x44/45` 9-bit value, `+0x46` enable control, `+0x47` sync | ML `leds-qcom-lpg.c` defines and `lpg_apply` | verified |
| v6.12 vs master | v6.12's enchilada tree leaves the LPG node disabled; master enables it | `mainline-input.dtb`; ML master | verified |

### 4.7 Power off and reboot

Dross resets with PSCI `SYSTEM_RESET` by SMC, and that returns the phone to Android. The rule
"Never end a panic in `SYSTEM_OFF` on this board" (`dross/phone/README.md:228`) exists because a
phone that powers off looks dead, needs a person to hold the power key, and with USB attached the
boot loader's off-mode charging may start it in charger mode instead. What is known about the
PMIC route: stock Linux, before lowering PS_HOLD, writes the wanted action (1 warm reset, 4
shutdown, 7 hard reset) to PON `0x085A` with an enable bit in `0x085B`, asks the secure world to
halt the arbiter, then writes 0 to PS_HOLD at `0x0c264000` (R11 `msm-poweroff.c`,
`qpnp_pon_reset_config`). Mainline stores a reboot reason (2 = bootloader, 1 = recovery) in PON
`0x088F` shifted left by one (ML `qcom-pon.c:15-18`, v6.12 dtb). What the secure world's PSCI
handler writes on this firmware is unconfirmed. This plan implements none of it; it only reads
`0x085A/0x085B` and the reason registers (11.3) so a later decision has facts.

## 5. Constraints

- **Read first.** Stage 2 performs no SPMI write and no TLMM write.
- **No general PMIC write.** A wrong write can change a supply rail, charger or reset behaviour.
  Writes exist only as named operations in a kernel table, each with a mask, an allowed value set
  or maximum, and a source. The kernel refuses offset `0xD0` (the unlock register that guards
  protected registers) for every peripheral.
- **Never sweep.** The only table read is the arbiter's channel map (4.2). Peripheral reads name
  exact registers. TLMM access is by table row; GPIO 0-3 and 81-84 can never be rows.
- **The long-press reset is the only manual recovery.** Document it; do not change it. Check it
  is unchanged at the end of every run.
- **Every boot is finite** and under the 15 s / 18 s watchdog. Waiting for a person needs a pet
  rule owned by that wait, with a hard span, like the touch poll's.
- **Motor:** bounded voltage (never above stock 2088 mV), bounded duration, stop issued by the
  kernel inside the same operation, no overdrive samples, sources for every value.
- **Keys held across a reset** can send the boot loader to fastboot or recovery (reported
  combinations), and a long power + `RESIN` hold may hard-reset the phone. Tests ask for presses
  under 2 s and show "Release all buttons" before the run ends.
- User-visible text is short and instructional: "Press volume down", "Release all buttons".
- No microphone is used to detect the buzz. A person confirms it once; registers do the rest.

## 6. Design

### 6.1 Pieces

| Piece | Where | New / changed | Purpose |
|---|---|---|---|
| `qcom-spmi` crate | `driver/qcom-spmi/` | new | `no_std` arbiter engine over a register trait: channel map, read, write, interrupt collect/acknowledge; peripheral tables (named registers, write rules); fake arbiter and fake PMIC; `PROVENANCE.md` |
| `qcom-tlmm` crate | `driver/qcom-tlmm/` | new | Pin table type, CTL / INTR_CFG encode and decode for the v2 layout, summary-interrupt dispatch; fake; provenance |
| Kernel arbiter owner | `dross/kernel/src/platform/aarch64/qcom_spmi.rs` | new | Admits the exact stock node, maps the five regions (never delegated), runs the engine, enforces grants, owns INTID 513 |
| Kernel pin owner | `dross/kernel/src/platform/aarch64/qcom_gpio.rs` | new | Fixed pin table, read, input configuration, owns INTID 240 |
| Syscalls `PMIC`, `GPIO` | `dross/abi/src/lib.rs`, `dross/abi/src/pmic.rs`, `dross/kernel/src/syscall/pmic.rs`, `gpio.rs` | new / changed | Fixed operations; numbers assigned by #2020 at merge (132-136 are the modem link's, 137-143 are held for Wi-Fi, `dross/abi/src/lib.rs:99`) |
| Resource kinds | `dross/kernel/src/resource.rs` | changed | `PmicRead` (address range), `PmicControl` (named profile), `PmicIrq`, `Gpio` (pin) |
| Grants | `dross/kernel/src/platform/aarch64/qcom.rs` | changed | Publishes named grants (6.2) |
| Watchdog rule | `dross/kernel/src/platform/aarch64/qcom_watchdog_runtime.rs` | changed | Kind `KeyWait`: may pet for 60 s from arming, same proof rule as `TouchPoll` |
| `qcom-buttons` | `dross/user/qcom-buttons/` | new | Library (debounce, slider decode, event records) with host tests; `qcom-pmic-check` (inventory), `qcom-buttons-check`, `qcom-buttonsd` |
| `qcom-indicator` | `dross/user/qcom-indicator/` | new | `qcom-led-check`, `qcom-vibra-check`, later one small service for LED and vibration requests |
| Source checks | `driver/qcom-spmi/tools/`, `driver/qcom-tlmm/tools/` | new | Compile the pinned R11 / Linux functions and compare offsets, command words and sequences with the crates (the `driver/qcom-geni/tools/check-*.py` model) |

### 6.2 SPMI service

The kernel holds the arbiter. Reasons: observer and interrupt registers of all peripherals share
pages, so they cannot be split between processes by mapping; a transaction is a bounded busy-wait
of at most 1 ms, which fits a syscall; and the kernel's own reset path may later need one PON
write. This matches how RPMh and TLMM are held. The engine is the `qcom-spmi` crate, so it is
host-tested and the kernel file is an adapter, as with `qcom-geni`.

At start the kernel checks the exact stock node, reads the version, reads the channel map once,
and resolves an APID for each peripheral in its table. A peripheral whose write owner or interrupt
owner is not EE 0 is published read-only. Nothing is written at start.

Grants, by example:

| Grant | Kind | Allows |
|---|---|---|
| `resource/qcom-pmic-pon-read` | `PmicRead` slave 0, `0x0800-0x08ff` | `PMIC READ` of 1-8 bytes inside the range |
| `resource/qcom-pmic-keys-read` | `PmicRead` slave 0, `0xC400-0xC5ff` | same |
| `resource/qcom-pmic-keys-irq` | `PmicIrq` (0,`0x08`,bits 0-1), (0,`0xc4`,0), (0,`0xc5`,0) | bind edge interrupts to a Notification |
| `resource/qcom-pmic-keys-pins` | `PmicControl` profile | one operation: set GPIO5/6 to the fixed stock input configuration |
| `resource/qcom-pmic-led` | `PmicControl` profile | `set(channel, duty 0..=511)`, `off` |
| `resource/qcom-pmic-vibra` | `PmicControl` profile | `pulse(ms)` with the caps in 6.4 |

A read grant is an address range and can be narrowed with the existing `RESOURCE_SUB`. A control
grant carries no addresses: the caller names an operation and a small value, the kernel table
holds the registers, masks and limits. Edge interrupts are acknowledged in the kernel handler
(arbiter clear, then the peripheral's latched clear); the client gets a Notification bit and reads
real-time status, so no acknowledge call is needed. Interrupt setup writes only offsets
`0x11-0x16` of a peripheral named in a `PmicIrq` grant, masked to the granted bits. If INTID 513
fires and no bound interrupt explains it, the kernel masks 513, reports it once, and clients fall
back to polling.

Other plans add rows: battery adds the charger, fuel-gauge and ADC peripherals (reads first);
thermal adds temperature alarms; sleep adds wake handling. A row is a peripheral range, its
readable registers, and optional named operations, each with a source line.

### 6.3 TLMM service

One kernel table: pin, tile page, required configuration, whether an interrupt may be bound. Rows
from this plan: 24, 52, 126 (slider) and 124 (hall), all "gpio function, input, no pull, 2 mA",
which is CTL bits 9:0 equal to 0. Operations on a `Gpio` grant: `READ` (level, plus raw CTL and
INTR_CFG for inventory), `CONFIGURE` (apply the row; refuse if the pin is an output or has
direct-connect or an enabled interrupt that the kernel did not set), `IRQ_BIND` (both edges to a
Notification). The handler for INTID 240 walks only table pins, clears the status bit as R11's
`msm_gpio_irq_ack` does, and signals. An interrupt that no table pin explains masks 240 and is
reported, because finding the source would mean reading pins outside the table.

The touch pins stay with `qcom_touch.rs`; the two tables are disjoint and the new file refuses
touch's pins. Moving touch's attention line (GPIO 125) to an interrupt through this service is a
follow-up for the touch owner. Rows for the fingerprint, NFC and sensor interrupt pins are added by
their plans. This plan offers inputs only. The NFC plan needs two named output pins (an enable
pin and one pin held low); it adds an output row type with a fixed level set, in the same table,
and nothing here should assume every row is an input. Before the syscall exists, Stage 2 can read the four pin pages through the existing
`readonly()` grant helper.

### 6.4 Clients

- **Keys.** `qcom-buttonsd` polls at 10 ms first (PON `0x0810`, GPIO `0xC410`, `0xC510`, three
  pins), later waits on interrupts and confirms by reading. Debounce is 15 ms for the volume keys
  (stock value); the PON has hardware debounce. It emits `SeatKey` with HID keyboard usages power
  `0x66`, volume up `0x80`, volume down `0x81` (Linux `hid-input.c` maps these to key codes 116,
  115, 114) through the phone's seat owner, the same route touch uses. The slider and hall sensor
  have no seat message today: `qcom-buttonsd` keeps their state and logs changes; a seat or power
  message for them is for the sleep and audio work to define. For tests, `qcom-buttons-check`
  offers "wait for key K, up to T", backed by the `KeyWait` pet rule: a press is the proof of
  progress.
- **LED.** Per colour: set the channel's clock and pre-divider to a fixed pair giving about the
  stock 1 kHz, write the 9-bit value, enable, sync, then set the TRILED enable bit: the order of
  ML `lpg_apply`. Off clears the TRILED bit and disables the channel. Blink is done by the client
  with timers first; the hardware pattern table is a later, optional step. Read `0xD045` in
  Stage 2; add the stock source-select write only if the LED stays dark without it.
- **Vibration.** One kernel operation does everything: check idle (`0xC00A` busy clear, no short
  circuit), write the fixed configuration from the stock tree (LRA, sine, buffer mode, voltage
  code <= 18, 800 mA limit as stock, period 4255 us, brake pattern), write eight samples no larger
  than `0x28` with bit 6 clear, start, wait the requested time (cap 100 ms at first, 500 ms after
  Stage 6 passes), stop, module off, read back. The stop never depends on a user process. A
  minimum gap between pulses (start with 500 ms) bounds the duty.

### 6.5 Decisions

- **Kernel or owner process for the arbiter:** kernel, for the reasons in 6.2. An owner process
  would hold every write the EE owns, which is the "write any register" facility in another form.
- **Polling before interrupts:** polling needs no PMIC write at all and proves the read path and
  the keys. Interrupts are needed before sleep work, so they are a stage here, not a follow-up.
- **`RESIN`:** read it, bind its interrupt only if Stage 2/3 show a key drives it. If volume down
  drives both GPIO5 and `RESIN`, report the key once, from GPIO5.
- **Reboot to bootloader by PMIC write** (`0x088F`) would let a failed run return to fastboot
  without Android. It is a write to the PON peripheral and changes what "reset" does, so it is
  the user's decision and not part of this plan.

## 7. Work plan

Boot counts are RAM boots of the phone. Stages 0 and 1 can start at once and in parallel.

**Stage 0: Android reference (0 boots, attended session A0).** Needs the gpuq lease (adb) and the
user at the phone for about ten minutes.
1. Unattended part: `adb shell getevent -pl`, `dumpsys input`, `cmd vibrator` help text,
   `dumpsys vibrator`, `getprop | grep -i boot` (reset reason), and attempts to read
   `/sys/class/extcon/*/name` and `/sys/class/leds/` (likely denied; record the result).
2. With the user: run `getevent -lt` while they press power, volume up, volume down, then move the
   slider through all three positions; after each slider move record `dumpsys audio` ringer mode
   and `settings get global zen_mode`. The slider is an extcon device in the stock kernel, so it
   may not appear in `getevent`; say so in the record either way.
3. `cmd vibrator` with a 200 ms request; the user says whether it buzzed.
4. LED: with the screen off and USB attached, film whether a charging light shows; try
   `cmd notification post`. If no unrooted way lights it, record that.
Exit: a log naming which input device reports each key (this answers whether `RESIN` is used),
the three slider states as Android names them, and yes/no for buzz and light.

**Stage 1: host work (0 boots).** Check the overlay copy against its hash (4.1). Write the two
crates with fakes and tests, the user libraries (debounce, slider decode, records), the source
checks, the provenance files. Kernel adapters compile for AArch64. The fake PMIC models write
ownership, denial and the interrupt registers. Exit: tests and source checks pass; logs under
`results/oneplus-6/buttons/`.

**Stage 2: read-only inventory (2 boots, unattended).** One image, run twice. It prints, last on
screen: arbiter version; APID, write owner and interrupt owner for PPIDs `0x008`, `0x0c4`,
`0x0c5`, `0x3b3-0x3b5`, `0x3c0`, `0x3d0`; PON type and subtype, `0x0810`, the registers in 11.3;
GPIO5/6 type, mode, pull, enable and level; haptics status and enable; LPG channel enables and
`0xD045-0xD047`; CTL, IO, INTR_CFG of GPIO 24, 52, 124, 126. No writes.
Exit: both boots show identical values; version is v5; every read ended "done" without failure;
the slider reading matches the position noted before boot. If a peripheral is not owned by EE 0,
stop and replan that client.

**Stage 3: polled keys (3 boots; 1 unattended, 2 in attended session A1).** Add `KeyWait`, the
`GPIO CONFIGURE` rows if Stage 2 showed the slider pins need it, and the GPIO5/6 input operation
only if Stage 2 showed they are not already pull-up inputs. Unattended boot: no press, the wait
ends at its deadline, clean exit. Attended: the screen asks for each key and each slider position
in turn.
Exit: lines `keys: power 1/1 volup 1/1 voldown 1/1`, `slider: 3/3`, `wait: continued in N ms`;
which key sets `RESIN` is recorded; PON configuration unchanged.

**Stage 4: interrupts (3 boots; 1 unattended, 2 in A1).** Bind PON, GPIO5/6 and the four TLMM
pins. Unattended: bind, no events, unbind, no stray interrupt, INTID 513 and 240 counts 0.
Attended: 20 presses per key and 10 slider moves, events counted from interrupts and
cross-checked by polling.
Exit: `irq: pmic N tlmm M stray 0 missed 0 dup 0`. Build the Stage 3 and 4 images before A1 so
the user attends once.

**Stage 5: LED (3 boots, unattended, camera).** Check the LED is in the camera frame first (its
position on the front is not recorded anywhere in `results/`). Red, green, blue for 2 s each at
25 % duty, then a 1 Hz blink, then off.
Exit: three extracted frames with the right dominant colour, `led: off readback ok`, and one
repeat boot. If dark, apply the source-select write (6.4) on the third boot.

**Stage 6: vibration (2 boots unattended, 1 in attended session A2).** Unattended: one 50 ms then
three 100 ms pulses at sample amplitude `0x14`, then `0x28`.
Exit: after each pulse busy clear within 20 ms, module enable 0, no short-circuit flag, and the
auto-resonance registers recorded. In A2 the user confirms the buzz and, by leaving one pulse
unstopped for 300 ms under the same kernel bound, the task records whether busy clears by itself.

**Stage 7: integration and repeat (5 boots in A2).** `qcom-buttonsd` to the seat, a test window
showing key names, the test-step wait, LED and one pulse per boot.
Exit: section 2, items 1-8, five boots in a row.

Totals: about 21 boots; three attended sessions (A0 under Android, A1, A2).

## 8. Tests and evidence

| Level | What | Tool |
|---|---|---|
| Host | Arbiter engine against the fake: map parsing with duplicate PPIDs, read/write, every status bit, timeout, denial, interrupt collect and acknowledge order | `cargo test -p qcom-spmi` |
| Host | Offsets, command words and sequences equal the pinned R11 and v6.12 functions | `driver/qcom-spmi/tools/check-arbiter.py` |
| Host | Write rules: every operation's registers, masks and limits; refusal of `0xD0`, of PON configuration offsets, of unlisted peripherals | `cargo test -p qcom-spmi` |
| Host | Pin encode/decode for the v2 layout, table refusal of pins 0-3, 81-84 and touch's pins | `cargo test -p qcom-tlmm`, `check-tlmm.py` |
| Host | Debounce, slider decode (including zero or two pins low), event records, HID usages | `cargo test -p qcom-buttons` |
| Host | Vibration bounds: voltage code, sample ceiling, duration cap, stop on every error path | `cargo test -p qcom-spmi` with fault injection |
| Kernel build | AArch64 build with the adapters; grants absent when the node does not match | `phone/build_enchilada.py` |
| QEMU | sdm845-lite has TLMM stubs but no arbiter; only the "node absent, no grants" path is checked | `phone/qemu/run.sh` |
| Phone | Stages 2-7 | `phone/record_boot.py` |

Each phone run records: source commit, image hash, `observations.json`, the camera recording, the
console frame, `return.json`, the PON configuration before and after, and for attended runs who
acted and the Ready handshake. Evidence goes to `results/oneplus-6/buttons/RUN/` in the primary
checkout. Camera frames show the room: they stay under `results/`.

## 9. Working alongside other work

- **Provides:** the SPMI service and the TLMM service. Dependent plans can write their host code
  against the `qcom-spmi` fake as soon as Stage 1 lands, and need Stage 2 (ownership table) before
  their own phone stages. Sleep needs Stage 4.
- **Depends on:** nothing unbuilt. Stage 7 uses the existing touch-to-seat route; it does not need
  USB, audio or the modem.
- **Shared files:** `dross/abi/src/lib.rs` (syscall numbers: take them from #2020 at merge),
  `dross/kernel/src/syscall.rs`, `resource.rs`, `platform/aarch64/qcom.rs`,
  `qcom_watchdog_runtime.rs` (also being changed by #2035's long-session rule: add `KeyWait` as
  one more kind, do not restructure), workspace `Cargo.toml` files. `qcom_touch.rs` and
  `qcom_geni_power.rs` are not edited.
- **Phone time:** about 21 boots through gpuq `oneplus6`, plus three attended sessions that must
  hold the lease while the user is present.
- **Landing:** branch from `webb3/f84ee13a41`; #2020 merges. Land Stage 1-2 first (services,
  read-only) so other plans can start, then each later stage as it passes.

## 10. Risks and decisions

| Risk | How it shows | What separates it from the alternatives | Response |
|---|---|---|---|
| EE 0 does not own a peripheral | Status "denied" on write, or owner != 0 in the map | Stage 2 prints owners before any write | Publish read-only; replan that client; never try another EE |
| A PMIC read stalls or fails | Status failure or timeout | Version and map reads (plain MMIO) still work | Bounded wait, mark the service faulted, no retry loop |
| Stray SPMI or TLMM interrupt storm | INTID 513 or 240 fires with no bound source | Kernel counts unexplained interrupts | Mask that INTID, report once, fall back to polling |
| Pins left as outputs or with pulls by the boot loader | Slider reads do not match position | Stage 2 CTL values | `CONFIGURE` from the table; refuse outputs |
| Wrong tile for a pin | Deferred SError, as in `touch-cold-1` | Pages computed from the v2 table and cross-checked with two sources | Source check compares the table with R11 before any boot |
| Keys held at reset | Phone lands in fastboot or recovery instead of Android | `return.json` shows fastboot or no adb | "Release all buttons" prompt; `fastboot reboot`; no holds over 2 s |
| Long-press reset changed by mistake | Before/after PON read differs | Only this plan's operations touch slave 0 | Refused in the kernel table; run fails if the check differs |
| Motor keeps running after a hang | Buzz continues past the pulse | Busy bit and module enable read after stop | Stop inside the same kernel operation; low amplitude first; watchdog reset. Whether a watchdog reset stops the block is unconfirmed, so worst case is stock-level drive until Android's driver starts (about 40 s; stock itself allows 15 s plays) |
| Short circuit or wrong actuator settings | Short-circuit flag, auto-resonance error | Status register after each pulse | Module off, no retry, report |
| LED stays dark | No colour in frames | Channel and TRILED readbacks are correct | Add the stock source-select write; check camera framing |
| `RESIN` wired to an unexpected key | Double events or none | Stage 0 device names, Stage 3 bit 1 | Report from GPIO; leave `RESIN` unbound |

Decisions that are the user's:
- Attending sessions A0, A1 and A2, and saying when a key was pressed.
- Whether Dross may ever write the reboot reason (`0x088F`) or the PS_HOLD action (`0x085A`).
- Whether stronger, shorter pulses with overdrive samples (as stock uses for taps) are wanted.
- What the LED should do by default (this plan leaves it off unless asked).
- Whether the hall sensor matters at all for this phone's use.

Open questions for the task (none researched further here): the live arbiter version and
ownership table; the live PON reset and stage-3 configuration; which key drives `RESIN`; whether
GPIO5/6 arrive configured; whether the haptics block stops at the end of its buffer; whether a
watchdog reset resets PMI8998 peripherals; the LED's place in the camera frame; whether Android
offers any unrooted LED control.

## 11. Reference

### 11.1 Arbiter (v5), from R11 `spmi-pmic-arb.c`; ML v6.12 agrees

| Item | Address or encoding |
|---|---|
| Version | `0x0c440000` |
| Map entry for APID n | `0x0c440900 + 4n`: PPID bits 19:8, interrupt-owner flag bit 24 |
| Write owner for APID n | `0x0c40a700 + 4n`, bits 2:0 |
| Observer channel (EE 0) | `0x0e600000 + 0x80*apid`: command `+0x00`, status `+0x08`, data `+0x18`, `+0x1c` |
| Write channel | `0x0c600000 + 0x10000*apid`: command `+0x00`, status `+0x08`, data `+0x10`, `+0x14` |
| Command | `(op << 27) \| ((addr & 0xff) << 4) \| (n - 1)`; op 1 read, 0 write; n = 1..8 |
| Status | bit 0 done, 1 failure, 2 denied, 3 dropped |
| Accumulated interrupts (EE 0) | `0x0e700000 + 4i`, bit per APID |
| Per-APID interrupt | enable `0x0c600100 + 0x10000*apid` bit 0; status `+0x104`; clear `+0x108` |
| Peripheral interrupt registers | `0x10` real-time, `0x11` type, `0x12` polarity high, `0x13` polarity low, `0x14` latched clear, `0x15` enable set, `0x16` enable clear, `0x18` latched status |

### 11.2 Peripherals used

| Peripheral | Slave | Base | PPID | Interrupts used |
|---|---|---|---|---|
| PM8998 PON | 0 | `0x0800` | `0x008` | 0 power key, 1 `RESIN` |
| PM8998 GPIO5 / GPIO6 | 0 | `0xC400` / `0xC500` | `0x0c4` / `0x0c5` | 0 |
| PMI8998 LPG 3 / 4 / 5 | 3 | `0xB300` / `0xB400` / `0xB500` | `0x3b3`-`0x3b5` | none |
| PMI8998 LPG pattern table | 3 | `0xB000` | `0x3b0` | none (not used at first) |
| PMI8998 haptics | 3 | `0xC000` | `0x3c0` | 0 short circuit, 1 play (not bound at first) |
| PMI8998 TRILED | 3 | `0xD000` | `0x3d0` | none |

### 11.3 PON registers: read-only here (R11 `qpnp-power-on.c`)

| Offset | Name | Use |
|---|---|---|
| `0x04`, `0x05` | type, subtype | selects first- or second-generation offsets |
| `0x10` | real-time status | bit 0 power key, bit 1 `RESIN` |
| `0x40-0x43` | power key S1 timer, S2 timer, S2 control, S2 control 2 | long-press reset, power alone |
| `0x44-0x47` | the same for `RESIN` | |
| `0x48-0x4B` | the same for power + `RESIN` | stock: 6720 ms, 2000 ms, type 7; enable is bit 7 of control 2 |
| `0x5A`, `0x5B` | PS_HOLD reset control | action on PS_HOLD low (1 warm, 4 shutdown, 7 hard) |
| `0x70`, `0x71` | pull-ups, debounce | |
| `0x74`, `0x75` | stage-3 source and time | |
| `0x8F` | soft reboot spare | reboot reason |
| `0xC0`, `0xC2`, `0xC5`, `0xC7`, `0xC8`, `0xCA` | power-on, warm-reset, power-off, off, fault and stage-3 reasons (second-generation offsets; first-generation uses `0x08`, `0x0A`, `0x0C`) | why the last reset happened |

### 11.4 Haptics registers (R11 `leds-qpnp-haptics.c`), base `0xC000`

`0x0A` status (bit 1 busy, 3 short circuit, 4 auto-resonance error); `0x0B/0x0C` measured period;
`0x46` enable (bit 7); `0x48` brake enable (bit 0); `0x4C` actuator type (bit 0, 0 = LRA); `0x4D`
wave shape (bit 0, 0 = sine); `0x4E` source (bits 5:4, buffer = 1); `0x4F` auto-resonance mode;
`0x51` voltage (bits 5:1, 116 mV steps; bit 6 overdrive, leave clear); `0x52` current limit
(bit 0: 0 = 400 mA, 1 = 800 mA); `0x53` short-circuit debounce; `0x54/0x55` period in 5 us units;
`0x5C` brake pattern; `0x5E` repeats; `0x60-0x67` samples (bits 5:1 amplitude, 6 overdrive,
7 sign); `0x70` play (bit 7), pause (bit 0).

### 11.5 Pins

| Pin | Page | Role | Active | Wake line (sleep plan) |
|---|---|---|---|---|
| TLMM 24 | `0x03D18000` | slider bottom (ring) | low | PDC 37 |
| TLMM 52 | `0x03934000` | slider middle (vibrate) | low | PDC 54 |
| TLMM 126 | `0x0357E000` | slider top (silent) | low | none |
| TLMM 124 | `0x0357C000` | hall sensor | low | PDC 99 |
| PM8998 GPIO5 | SPMI `0xC400` | volume down | low | PMIC interrupt |
| PM8998 GPIO6 | SPMI `0xC500` | volume up | low | PMIC interrupt |

## 12. Sources

Pinned online sources:

- OnePlus kernel "R11", commit `1f584f0fefc7a67853f95b00880847a0d4302d1c`,
  `https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845/blob/<commit>/<path>`:
  `drivers/spmi/spmi-pmic-arb.c` (SHA256 `3dcf91e2...4ee68`), `drivers/input/misc/qpnp-power-on.c`
  (`348ac688...bf9ae`), `drivers/extcon/tri_state_key.c` (`0c9b085e...2fd4`),
  `drivers/leds/leds-qpnp-haptics.c` (`df056788...4698`), `drivers/leds/leds-qpnp.c`
  (`e2fa4410...2996`), `drivers/pwm/pwm-qpnp.c`, `drivers/power/reset/msm-poweroff.c`
  (`18fa1f3c...e755`), `drivers/pinctrl/qcom/pinctrl-sdm845-v2.c` (`c3fcc8d8...b324`, the hash
  already pinned in `driver/qcom-geni/PROVENANCE.md`), `drivers/pinctrl/qcom/pinctrl-msm.c`.
- Linux v6.12, commit `adc218676eef25575469234709c2d87185ca223a`,
  `https://github.com/torvalds/linux/blob/v6.12/<path>`: `drivers/spmi/spmi-pmic-arb.c`,
  `drivers/input/misc/pm8941-pwrkey.c`, `drivers/power/reset/qcom-pon.c`,
  `drivers/power/reset/msm-poweroff.c`, `drivers/pinctrl/qcom/pinctrl-spmi-gpio.c`,
  `drivers/pinctrl/qcom/pinctrl-sdm845.c`, `drivers/irqchip/qcom-pdc.c`,
  `drivers/leds/rgb/leds-qcom-lpg.c`, `drivers/hid/hid-input.c`,
  `arch/arm64/boot/dts/qcom/sdm845.dtsi`, `pm8998.dtsi`.
- Linux master at `7e1392a42ea288d70a266f6553fe06f57f8647ea` (2026-11-12):
  `arch/arm64/boot/dts/qcom/sdm845-oneplus-common.dtsi` (identical to the local copy, SHA256
  `5c6eb165...3021`), `sdm845-oneplus-enchilada.dts`. No `qcom-pmi8998-haptics.c` or
  `qcom-spmi-haptics.c` under `drivers/input/misc/` at v6.12 or this commit.
- Haptics series v7 cover letter, 2022-10-15:
  `https://lkml.iu.edu/hypermail/linux/kernel/2210.1/07718.html`. Fork driver:
  `https://gitlab.com/sdm845-mainline/linux/-/blob/sdm845/7.1-dev/drivers/input/misc/qcom-spmi-haptics.c`
  (branch, not a pinned commit; pin it before relying on it).

Local:

- `results/oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb`, `mainline-input.dtb`,
  `inputs.json`; `results/oneplus-6/port-20261111/wifi/watchdog-dtb-provenance.json`;
  `results/oneplus-6/boot-20261111/stock-dtbo.log`, `stock-platform.json`,
  `stock-kernel-config.log` (`CONFIG_TRI_STATE_KEY`, `CONFIG_LEDS_QPNP`,
  `CONFIG_LEDS_QPNP_HAPTICS`, `CONFIG_PWM_QPNP`, `CONFIG_INPUT_QPNP_POWER_ON`,
  `CONFIG_KEYBOARD_GPIO`, `CONFIG_SPMI_MSM_PMIC_ARB` all set).
- `results/oneplus-6t/experiments/linux/upstream-master/` (DTS sources);
  `results/oneplus-6t/research_notes/OnePlus 6T dross port proposal/debug_access_and_prior_art.md`
  (lines 167-192), `hardware_and_boot_chain.md` (lines 306-353), `linux_subsystem_support.md`
  (lines 68-71).
- In the snapshot: the files named in section 3.1, plus `dross/phone/ENCHILADA.md` (v2 pin
  layout lesson), `dross/phone/WATCHDOG.md`, `dross/phone/README.md` (rules),
  `driver/qcom-geni/PROVENANCE.md` and `driver/qcom-geni/tools/` (models for provenance and
  source checks).

## Status, 2026-11-12 (branch phone/buttons)

Hardware-verified: the read-only PMIC and pin inventory (pmic-inv-2: arbiter v5, 262 channels, channels owned by EE 0);
polled power, volume and slider (attended-1, tested by a person); slider interrupts through TLMM (irq-slider-2: 31 edges, 0
stray, 0 missed); a vibration pulse started, timed and stopped in the kernel (vibra-3: the motor ran, `status 82 enable 80`
after the start, `00 00 00` after the stop; the final readback bug is fixed). Unconfirmed: the PMIC key interrupt path
(irq-keys-2 masked the line at the first press; the fix is in irq-keys, unbooted). Settled: volume down is PM8998 GPIO5 only;
RESIN is not a key on this phone (results/.../resin-sources-1.md).

Parked, and removed from the branch: the notification LED. Five runs (led-1 to led-5) never showed light. What was tried and
learned: (1) the LPG enable control `0x46` reads back only its source bit 2, never bits 7, 6 or 5, with or without the
sync write (led-2, led-3); (2) bit 5 of the size/clock register `0x41` does not exist on this LPG-lite channel (type 0x13,
subtype 0x11); (3) the stock R11 sequence (`pwm-qpnp.c`, `leds-qpnp.c`) sets control `0xC4`, TRILED source select 1 and
glitch removal last, and Linux v6.12 sets `0xA4` and the opposite glitch polarity; both were run; (4) TRILED enable bits
read back for green and blue but not red (the charge indicator may own it, `0xD047 = 0xE0`); (5) the SEC_ACCESS unlock
(`0xD0`) is used by R11 only in its DTEST mode. The next attempt should read the channel registers and TRILED state on a
phone with the LED lit by Android (6T `cmd notification` or the charge light) and replay exactly that.
