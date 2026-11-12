# NFC: development plan

Written 2026-11-12. Baseline: webb3/f84ee13a41 at 01fea7fa.

Marks used below: **verified** (read in the named source), **reported** (a user, wiki or commit
message says so), **unconfirmed** (inferred, or not yet observed on this phone).

## 1. Summary

The OnePlus 6 has an NXP NFC controller (PN553, sold with an embedded secure element as the NQ330
package) on I2C address 0x28 of GENI serial engine 3. It has an enable pin, an interrupt pin and a
firmware-download pin on TLMM GPIOs. The host talks to it with NCI, the NFC Forum's controller
protocol: 3-byte header plus payload, commands answered by responses, events sent as
notifications. The chip carries its own firmware and its own stored configuration, so the host
needs no firmware file.

The work is small once two foundations exist: I2C on a second serial engine, and three GPIOs. It
is (a) a `no_std` NCI crate with a Type 2 tag reader and an NDEF parser, testable on the host
today, and (b) a short bring-up on the phone: read-only inventory, power and identity with the
field off, then one bounded read of a test tag.

- **Hardest part:** not NCI. It is fitting the chip's bus behaviour into the existing strict I2C
  code: the chip does not acknowledge its address while in standby (Linux retries after 110 ms),
  reads are bare reads with no register write first, and data is ready only while the interrupt
  line is high. The present GENI crate has no bare read and poisons the controller on any NACK.
- **Biggest unknown:** the chip's reference clock. The stock tree names a PMIC clock (LN_BB_CLK3)
  and a clock-request pin, but the stock driver never touches either. Whether the RF front end has
  a clock with no vote from Dross is not known until Stage 3 reads the chip's clock setting and
  Stage 4 turns the field on.

## 2. Definition of done

On 5 RAM boots in a row, with a dedicated test tag fixed to the back of the phone:

1. The screen shows the tag's NDEF text (for example `Tag text: DROSS-NFC-1`), matching what stock
   Android read from the same tag in Stage 0.
2. The console's last lines give: NCI version, chip hardware and firmware version, time from
   discovery start to tag activation in ms, bytes of NDEF read, and field-on time. Field-on time
   is at most 3 s per boot.
3. One control boot with the tag removed shows `No tag found`, ends discovery cleanly and reports
   no PLL or transmitter error notification.
4. Stock Android returns after every boot and still reads the tag (checked once at the end).

Out of scope, with reasons:

- **Secure element, payments, card emulation.** The secure element is a separate chip (`nxp,p61`)
  on SPI pins GPIO0-3, which the secure world owns (4.3). Its applets and keys belong to the
  vendor and card issuers. Card emulation without it (host card emulation) needs listen-mode
  routing and a long-running service; nothing needs it yet.
- **Writing tags, peer-to-peer, Type 1/3/4/5 tags, MIFARE Classic.** Each adds protocol code and
  none is needed to prove the hardware path. Type 4 (ISO-DEP) is the natural next step.
- **Firmware download, any change to the chip's stored configuration.**
- **Background polling in a persistent session.** No persistent Dross session exists.

## 3. Baseline

### 3.1 What exists

| Area | State | Evidence |
|---|---|---|
| NFC under stock Android | HAL and secure-element services running, `nfc.initialized=true`, `ro.nfc.port=I2C` | `results/oneplus-6/boot-20261111/getprop.log:226,246,310,777` |
| I2C device at 0x28 | Present as `88c000.i2c/i2c-1/1-0028` | `results/oneplus-6/port-20261111/inventory/input.log:15` |
| Stock kernel driver | `CONFIG_NXP_NFC_PN8XT=y`, `CONFIG_NFC` and `CONFIG_NFC_NQ` not set | `results/oneplus-6/boot-20261111/stock-kernel-config.log:1217-1223` |
| GENI I2C protocol code | FIFO transfers at 400 kHz; `write` and `write_read` only; any error poisons | `driver/qcom-geni/src/i2c.rs:169-190,283-291`, `src/lib.rs:32-35` |
| GENI engines modelled | `Touch12` (0xa90000) and `Speaker4` (0x890000) | `dross/user/qcom-platform/src/geni.rs:14-49` |
| GENI I2C run on the phone | Touch engine only (kernel-private PIO, fixed operations, syscall 125) | `dross/phone/ENCHILADA.md:105-163`, `dross/kernel/src/platform/aarch64/qcom_touch.rs` |
| Speaker engine (same wrapper as NFC) | Kernel backend written, marked unregistered; no phone run found | `dross/kernel/src/platform/aarch64/qcom_speaker_probe.rs:2-5` |
| TLMM pads | Written only inside the touch cold sequence, per-stage allow list | `qcom_touch.rs:132,303` |
| Pin table in use | R11 `pinctrl-sdm845-v2` (tile + 0x1000 x pin) | `driver/qcom-geni/PROVENANCE.md`, `qcom_geni_power.rs:14-17` |
| Small device worker to copy | `qcom-touchd` plus fixed 128-byte records | `dross/user/qcom-platform/src/bin/qcom-touchd.rs`, `src/touch_ipc.rs` |
| Android reference tool to copy | `gps_reference.py` | `dross/phone/gps_reference.py` |

### 3.2 What is missing

- Any NFC code. Searched the snapshot for the words `nfc`, `nci`, `ndef`, `pn553`, `pn544`,
  `nxp-nci`: not found outside vendored Wi-Fi sources and desktop text fixtures.
- An engine entry, clock vote, pins and power profile for serial engine 3.
- A bare I2C read, and a NACK that leaves the controller usable.
- Any TLMM service: no named output pin, no input read, no GPIO interrupt outside the touch
  sequence.
- An NFC node in the base tree. It is in the overlay: `results/oneplus-6t/firmware/extracted/
  11.1.2.2/dtbo/entry-09.dts:6633`. That file's binary has the SHA-256 (`0905d548...99dd5`)
  recorded for this phone's own DTBO entry 5 in `results/oneplus-6/port-20261111/touch/ownership/
  geni-overlay-lineage-4.json`, so it is the phone's overlay. Stage 2 still checks the tree ABL
  actually hands over.

## 4. How it works on this phone

### 4.1 Where the description comes from

`stock-input.dtb` is the SoC base tree. In it `i2c@88c000` is `disabled` with no child; it holds
only the generic pin states. The NFC node is added by the DTBO overlay that ABL applies at boot
(entry 5 on this phone, `dross/phone/ENCHILADA.md:227`), so the tree handed to Dross has it.

| Fact | Value | Source | Mark |
|---|---|---|---|
| Node | `pn5xx@28`, `compatible = "nxp,pn544"`, `reg = <0x28>`; sibling `nq@28` disabled | OnePlus R11 `arch/arm64/boot/dts/qcom/enchilada.dtsi:2082-2110`; the phone's overlay agrees (`results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dts:6633`, see 3.2), as do the other 23 entries | verified in the overlay; the handed tree is checked in Stage 2 |
| Chip | PN553 in the NQ330 package (NFC + secure element) | Linux commit 50fc93244973 message; OnePlus `drivers/nfc/nxp/nfc/nfc.h:88` (`NFCC_NQ_330 = 0x51`) | reported; Stage 3 reads it |
| Bus | Serial engine 3, QUP wrapper 0, `0x88c000+0x4000`, GIC SPI 604 | decompiled `stock-input.dtb`, `/soc/i2c@88c000` | verified |
| Bus pins | GPIO41, GPIO42, function `qup3`, 2 mA, no pull when active | same tree, `qupv3_se3_i2c_active` | verified |
| Bus speed | 400 kHz | Linux v7.2 `sdm845-oneplus-common.dtsi:487-488` | verified (mainline); stock sets none |
| Engine clock | `GCC_QUPV3_WRAP0_S3_CLK`: halt 0x173c0, RCG 0x173c4, vote 0x5200c bit 13; wrapper AHB bits 6 and 7 (halt 0x17004, 0x17008) | Linux v6.12 `drivers/clk/qcom/gcc-sdm845.c:508,2211,2445,2458` | verified |
| Enable (VEN) | GPIO12, active high | `enchilada.dtsi:2092`; v7.2 dtsi:498 | verified |
| Interrupt | GPIO63; stock requests level high, mainline rising edge | OnePlus `nfc.c:445-446`; v7.2 dtsi:496 | verified |
| Firmware download | GPIO62, active high | `enchilada.dtsi:2093`; v7.2 dtsi:499 | verified |
| Secure element power | GPIO116 | `enchilada.dtsi:2095` | verified |
| "Wake-up" | GPIO129; the built driver never reads this property | `enchilada.dtsi:2097`; OnePlus `nfc.c:286-299` | verified unused |
| Clock request | PM8998 GPIO21, input; never read by the built driver | `enchilada.dtsi:2094`; stock tree `nfc_clk_default` | verified unused |
| Reference clock | `RPMH_LN_BB_CLK3` (index 4), `qcom,clk-src = "BBCLK3"`; never enabled by the built driver | `enchilada.dtsi:2099,2107`; `include/dt-bindings/clock/qcom,rpmh.h:22`; no `clk_` call in `drivers/nfc/nxp/nfc/` | verified unused; real source unconfirmed |
| Rail | `pm8998_s4`, 1.8 V; never requested by the built driver | `enchilada.dtsi:2096`; stock tree `regulator-pm8998-s4` | verified |
| Mainline node | `nfc@28`, `"nxp,pn553", "nxp,nxp-nci-i2c"`; no clock, no supply | Linux v7.2 dtsi:492-503 (absent in v6.12, the project's pinned tree) | verified |

Pad pages, derived from the pinned v2 table (`drivers/pinctrl/qcom/pinctrl-sdm845-v2.c:28-30` and
its `PINGROUP` rows; TLMM base 0x03400000, verified for the pins already used by touch):

| Pin | Tile | Page |
|---|---|---|
| GPIO12 VEN | SOUTH | 0x03d0c000 |
| GPIO41, GPIO42 bus | EAST | 0x03529000, 0x0352a000 |
| GPIO62 firmware download | NORTH | 0x0393e000 |
| GPIO63 interrupt | NORTH | 0x0393f000 |
| GPIO116 secure element power | NORTH | 0x03974000 |

### 4.2 Transport (Linux `drivers/nfc/nxp-nci/i2c.c`, v6.12; all verified)

- **Power:** set the firmware pin low and VEN high, then wait 10 to 15 ms (`i2c.c:45-58`). VEN low
  is cold off. Stock uses 10 ms steps (`nfc.c:621-631`).
- **Write:** one I2C write of the whole packet. If it fails, wait 110 ms and write once more:
  "chip was in standby" (`i2c.c:60-76`).
- **Read:** when the interrupt line is high, read 3 bytes; byte 2 is the payload length; if not
  zero, read that many bytes in a second transfer (`i2c.c:143-187`). Stock checks the line level
  before every read (`nfc.c:128-146`). v7.2 treats a NACK on the header read as "no data yet".
- **Limits:** payload at most 255 bytes, packet at most 258 (`include/net/nfc/nci.h:26-27`).
- **Never used here:** firmware-download mode (2-byte header, CRC; `i2c.c:96-141`).

### 4.3 Secure element (why it is out of reach)

The overlay puts `ese@0` (`nxp,p61`) on `spi@880000` (`enchilada.dtsi:2074-2079`), whose pins are
GPIO0-3 (stock tree `qupv3_se0_spi_pins`). Mainline reserves exactly those pins
(`gpio-reserved-ranges = <0 4>, <81 4>`, v7.2 dtsi:965) and `dross/phone/README.md:182` lists their
pages (0x03500000-0x03503fff) as forbidden. Verified. Dross never drives GPIO116.

### 4.4 Protocol (Linux `net/nfc/nci/`, `include/net/nfc/nci.h`, v6.12; verified)

Linux brings a controller up with CORE_RESET, CORE_INIT, RF_DISCOVER_MAP (`core.c:495-530`), then
RF_DISCOVER to poll. A tag in the field produces RF_INTF_ACTIVATED_NTF (or RF_DISCOVER_NTF when
there are several). Data then flows as data packets on connection 0, with credits returned by
CORE_CONN_CREDITS_NTF. With the Frame interface the last byte of each received data packet is a
status byte (`data.c:290-296`). CORE_RESET answers differ by version: NCI 1.x returns the version
in the response; NCI 2.x returns a 1-byte response followed by CORE_RESET_NTF (`rsp.c:28-45`,
`ntf.c:30-45`). The phone's firmware version is unconfirmed, so the crate handles both.

The mainline NXP driver adds only two things to generic NCI: notifications for "PLL didn't lock"
and "transmitter couldn't start" (`drivers/nfc/nxp-nci/core.c:30-31,96-123`). It sends no vendor
configuration and loads no firmware unless user space asks.

### 4.5 What Android configures, and what Dross must not

Android's NXP HAL (AOSP `hardware/nxp/nfc`, tag `android-11.0.0_r1`, `halimpl/hal/phNxpNciHal.cc`;
verified) reads `NXP_SYS_CLK_SRC_SEL` and `NXP_SYS_CLK_FREQ_SEL` from `libnfc-nxp.conf`, reads the
chip's stored value with CORE_GET_CONFIG for tags A002, A003, A004 (`:2747-2748`,
`20 03 07 03 A0 02 A0 03 A0 04`), and writes A003/A004 only when they differ (`:1382-1389`,
`:2665-2710`). So the clock choice lives in the chip and survives power cycles. For PN553 the
stored byte is 0x08 for a crystal, or 0x00-0x05 for an external clock (0x01 = 19.2 MHz). AOSP's
PN80T example file selects external 19.2 MHz; this phone's file is unconfirmed (Stage 0 reads it).
The HAL's normal reset is `20 00 01 00` (keep configuration, `:563`).

Whether CORE_SET_CONFIG or a reset with "reset configuration" rewrites stored values on this chip
is unconfirmed. Dross therefore sends neither.

### 4.6 What works under mainline Linux (reported)

- The postmarketOS wiki marks NFC partial (`status_nfc = P`) and says the chip works on the OnePlus
  6 and 6T once the tree enables it, with no packaged user-space stack (revision 109449).
- A community script drives the same chip on the 6T over raw I2C using only VEN and the interrupt
  pin: reset, CORE_INIT in the NCI 2.0 form, RF_DISCOVER, tag activation, Type 2 reads. It sets no
  clock and loads no firmware (`biemster/pmos-openbox-conky`, `nxp_nci_i2c.py`).
- Linux v7.2 enables the node with no clock or supply (commit 50fc93244973).

Together these suggest (unconfirmed) that the chip's clock needs no vote from the host.

## 5. Constraints

- **Radio.** The NFC field is a transmission at a few centimetres. Stage 4 is the first stage that
  turns it on and is marked. Stages 0-3 keep it off (no RF_DISCOVER).
- **Power.** Nothing manages the battery. Field-on time is bounded per boot (3 s) and VEN is
  driven low before the stage ends, on success and on every failure path.
- **Identifiers.** A tag's ID is an identifier. Use one dedicated test tag. Never present a
  payment, transit or access card. Dross polls NFC-A only, reads only Type 2, and prints an ID
  only when the tag's text starts with the test marker; anything else is reported as
  `Unsupported tag` with no ID kept.
- **No persistent change to the chip.** GPIO62 stays low. No CORE_SET_CONFIG. Reset type is "keep
  configuration". Android must find the chip as it left it.
- **Finite boots.** The whole stage fits one watchdog guard window (15 s bark) without a pet:
  budget 5 s. Linux's 5 s per-command timeouts are too long; use bounds set from Stage 3 timings.
- **Kernel owns shared controls.** GCC votes, RPMh and TLMM stay in the kernel behind a fixed
  profile and named grants. No register sweeps; pad reads are of the six named pages only.
- **Screen text** is short and instructional. Diagnostics are the last console lines only.
- **Image size:** no firmware; the cost is code only.

## 6. Design

| Piece | Where | New or changed | Purpose |
|---|---|---|---|
| NCI crate | `driver/nxp-nci/` (`nci.rs`, `session.rs`, `t2t.rs`, `ndef.rs`, `fake.rs`, `tests.rs`, `PROVENANCE.md`) | new | Packet codec, bounded state machine, Type 2 read, NDEF text/URI parse, fake controller and tag |
| Transport trait | same crate | new | `write`, `read`, `data_ready`, `set_enable`, `now_us`, `sleep_us`; nothing else reaches hardware |
| Bare read; NACK as a clean result | `driver/qcom-geni/src/lib.rs`, `i2c.rs` | changed (bus service owner) | 4.2 needs both |
| Engine 3 entry and power profile | `dross/user/qcom-platform/src/geni.rs`, `dross/kernel/src/platform/aarch64/qcom_power.rs` | changed (bus service owner) | Clock votes and RPMh for the second engine |
| NFC admission and pins | `dross/kernel/src/platform/aarch64/qcom_nfc.rs` | new | Check the handed node exactly (as `touch_metadata` does), own the fixed pin set, issue named grants |
| Driver process | `dross/user/nfcd/` | new | Holds the grants, runs one bounded session, emits records |
| Records | `dross/user/nfcd/src/ipc.rs` | new | Fixed-size `NFC1` records (modelled on `touch_ipc.rs`): `Identity`, `NoTag`, `Tag {type, text}`, `Error` |
| Check programs | `dross/user/nfcd/src/bin/nfc-inventory-check.rs`, `nfc-identity-check.rs`, `nfc-read-check.rs` | new | One per phone stage; print the result lines |
| Android reference | `dross/phone/nfc_reference.py` | new | Stage 0 capture, modelled on `gps_reference.py` |

**Where NCI runs.** Recommended: in `nfcd`, in user space, over a named grant for "address 0x28 on
engine 3" (write up to 258 bytes, read up to 258 bytes, bounded time) and a named grant for the
pins (`nfc-enable` output, `nfc-irq` input level; the kernel holds GPIO62 low and never grants
it). This matches where the battery plan is taking I2C. If the bus service turns out
kernel-private like touch, the same crate links into the kernel behind one fixed-operation call
(`IDENTIFY`, `READ_TAG`; no caller bytes), as `TOUCH_SESSION` does. The crate is identical either
way, which is why it takes a transport trait and no I/O of its own. Take the next free syscall
number at branch time; 137-143 are held for Wi-Fi (`dross/abi/src/lib.rs`).

**Interrupt or polling.** The line stays high while data is pending, so sampling its level every
2 ms within a bounded wait is enough for every stage here. A real GPIO interrupt only matters for
idle power in a long session; adopt it when the buttons plan's interrupt path exists.

**Session.** VEN high, 15 ms. `20 00 01 00`. CORE_INIT in the form the reset reported. Read-only
`20 03 03 01 A0 03` (clock setting). Stage 4 adds RF_DISCOVER_MAP (Type 2 to Frame), RF_DISCOVER
(NFC-A poll only), a wait of at most 3 s for activation, Type 2 READs from block 0 until the NDEF
terminator or 64 bytes, RF_DEACTIVATE to idle, VEN low. Any protocol other than Type 2: deactivate
at once. A PLL or transmitter error notification ends the session with that result.

**Duty cycle.** The host bounds it: one discovery window per boot. No stored poll period is
changed. A later long session would use windows of 300 ms every 2 s; that is a proposal, not
measured.

## 7. Work plan

Stages 0 and 1 can start now, in parallel. Stages 2-4 need the two foundations. Phone time is
through gpuq, machine `oneplus6`. Total Dross boots: about 12, plus up to 4 for faults.

**Stage 0: Android reference (attended once, 0 Dross boots).** Purpose: prove the tag and its
position, and capture what the chip is configured to do.
1. Record `getprop | grep -i nfc`, `dumpsys nfc` (expected to show the adapter state;
   unconfirmed what else), and `cat /vendor/etc/libnfc-nxp.conf` if readable (unconfirmed). Note
   `NXP_SYS_CLK_SRC_SEL`, `NXP_SYS_CLK_FREQ_SEL`.
2. With the screen unlocked, a person moves the test tag over the back until Android reads it,
   then fixes it there. Capture `logcat` for that window only; keep lines from the NFC tags. If
   the HAL logs raw NCI bytes, keep them as the reference exchange.
3. Use a Text record, not a URL, so Android does not open a browser. Android is reported not to
   dispatch tags while locked, so a fixed tag is inert between runs; check this once.
Exit: `stage0.json` with the tag's text, tag type, config values, firmware version if shown.

**Stage 1: host crate (0 boots).** Purpose: all protocol logic, tested without hardware.
Codec for both reset forms; state machine with a deadline on every wait; one write retry after
110 ms on NACK; refusal of any packet longer than its header says; Type 2 capability container
and TLV walk; NDEF short and long records, Text and URI. The fake controller replays the Stage 0
exchange when available, and injects: NACK in standby, interrupt high with no data, truncated
payload, credit never returned, PLL error, wrong protocol, two tags, tag removed mid-read.
Exit: `cargo test -p nxp-nci` passes on the host and the crate builds for `aarch64-unknown-none`.

**Stage 2: read-only inventory (2 boots).** Depends on the bus service's second-engine stage.
Check the handed tree's `pn5xx@28` against 4.1 exactly. Hold engine 3's clocks and read the same
seven controller registers touch reads (firmware protocol, FIFO or DMA mode, idle). Read control
and input words of the six pad pages. Look up `lnbclka3` in the command database.
Exit: `nfc-inventory: pass node=1 proto=3 fifo=1 ven=<0|1> irq=<0|1> fw=<0|1> lnbclk=<found|absent>`
identical on both boots. Stop if the engine has no I2C firmware.

**Stage 3: power and identity, field off (3 boots).** Depends on Stage 2, the named pins, bare
read. VEN high, reset, init, read the clock setting, VEN low. No RF command is sent.
Exit: `nfc-identity: pass nci=<ver> hw=<byte> fw=<a.b.c> clk=<byte> reset_ms=<n> init_ms=<n>`
identical on 3 boots, `hw` matching the NQ330 value, pads back to their Stage 2 state.

**Stage 4: read the test tag. FIRST FIELD ON (1 control boot + 5 boots).** Needs the user's OK
(section 10). Control boot without the tag, then 5 boots with it fixed in place, unattended.
Exit: section 2 met; `nfc-read: pass type=2 ndef=<n> activate_ms=<n> field_ms=<n>` on 5 of 5.

**Stage 5 (optional, later).** Repeated windows and a GPIO interrupt, once a long session exists.

## 8. Tests and evidence

| Level | What | Command or tool |
|---|---|---|
| Host | Codec, state machine, Type 2, NDEF, fault injection | `cargo test -p nxp-nci` from `driver/` |
| Host | Build for the phone target | `cargo build --release --target aarch64-unknown-none -p nxp-nci` |
| Host | Bare read and clean NACK in the GENI register model | `cargo test -p qcom-geni --lib` |
| Android | Reference capture | `python3 phone/nfc_reference.py` (new) |
| Phone | One stage per image | `python3 phone/build_enchilada.py ... --module ... --probe-watchdog`, then `phone/record_boot.py` |

Each phone run records, under `results/oneplus-6/nfc-YYYYMMDD/RUN/` in the primary checkout: the
source commit and image hashes, camera recording and the console frame with the result lines,
`observations.json` (result line fields, pad words before and after, every NCI packet as hex with
a timestamp), the ADB return time, and battery level before and after. The test tag's ID may
appear; no other tag's ID may.

## 9. Working alongside other work

- **Depends on the battery, charging, fuel gauge plan** (GENI I2C bus service), the stage that
  brings up a second engine, or its equivalent. Smallest slice: an engine entry for wrapper 0
  engine 3 (4.1 values) with its own clock vote and RPMh profile; pins GPIO41/42 in `qup3`; a bare
  read; a NACK that reports and does not poison.
- **Depends on the buttons, vibration, LED plan** (TLMM path), its first GPIO stage or equivalent.
  Smallest slice: read the level of one named input (GPIO63); drive one named output (GPIO12);
  hold one pin low (GPIO62). Outputs may be outside that plan's stated scope; if so this plan
  adds the two named outputs to its service. No SPMI is needed unless the clock risk fires.
- **Provides:** the first user of a bare-read, NACK-tolerant I2C device and of a named output pin.
- **Shared files:** `dross/abi/src/lib.rs`, `qcom-platform/src/geni.rs`, `qcom_power.rs` (profile
  numbers; 1-6 are taken), both `Cargo.toml` member lists, `driver/qcom-geni/src/i2c.rs`.
- **Phone time:** three short batches (2, 3, 6 boots). Stage 0 needs a person once.
- **Landing:** branch from `webb3/f84ee13a41`; #2020 merges. The crate can land before any phone
  stage.

## 10. Risks and decisions

| Risk | How it shows | What separates it | Response |
|---|---|---|---|
| No reference clock without a vote | `61 21` notification, or identity passes and no tag is ever found | Stage 3 `clk` byte: 0x08 means crystal, so look elsewhere; Stage 0 config values | Add an `lnbclka3` RPMh vote to the NFC profile (Linux `clk-rpmh.c:351,397`); if still absent, read PM8998 buffer state through the buttons plan's SPMI read |
| Engine 3 has no I2C firmware or is in DMA mode at handoff | Stage 2 `proto` or `fifo` wrong | Read-only | Stop; firmware loading belongs to the bus service |
| NACK in standby treated as fatal | First write fails right after VEN high | One retry after 110 ms succeeds | Built into the crate; a NACK after the retry means power or address |
| Chip stuck in download mode from an interrupted Android update | No answer to reset; interrupt never rises | Android NFC also broken in Stage 0 | Never raise GPIO62; return to Android, which repairs it |
| Tag position or detuning | Android reads, Dross does not | `61 23` transmitter error versus silence; same tag, same place | Compare the discovery command with Android's log; re-seat the tag |
| NCI version differs from the model | Init refused | Reset bytes in the log | Crate handles both forms |
| A stored setting is changed by accident | Android NFC behaves differently afterwards | Stage 0 values re-read at the end | No set-config, keep-config reset only; restore through Android |
| Interrupt line high with nothing to read | Header read NACKs | Bounded count | Treat as "no data", as v7.2 does |

Decisions that are the user's:

1. Turning on the NFC field (Stage 4).
2. Supplying one dedicated NTAG-style Type 2 tag with a short Text record, and how it gets
   written (stock Android only reads; writing needs an app on some phone).
3. Leaving the tag stuck to the phone's back between runs.
4. Whether to go on to Stage 5 and Type 4 tags, or stop at the demonstration.

## 11. Reference

NCI packets used. Header: byte 0 = message type (bits 7-5: 0 data, 1 command, 2 response,
3 notification), bit 4 = more fragments, bits 3-0 = group or connection ID; byte 1 = opcode;
byte 2 = payload length (`nci.h:170-191`). Bytes not quoted from a source are built from the Linux
structures and marked "derived".

| Packet | Bytes | Source |
|---|---|---|
| CORE_RESET, keep configuration | `20 00 01 00` | AOSP `phNxpNciHal.cc:563` |
| CORE_RESET response | `40 00 03 status ver cfg` (1.x) or `40 00 01 status` then `60 00 ...` (2.x) | `nci.h:323-327,400-407`, `rsp.c:28-45` |
| CORE_INIT | `20 01 00` (1.x), `20 01 02 00 00` (2.x) | `core.c:170-178,511-522` |
| CORE_GET_CONFIG, clock tag | `20 03 03 01 A0 03` | derived from AOSP `get_clock_cmd` |
| RF_DISCOVER_MAP, Type 2 to Frame, poll | `21 00 04 01 02 01 01` | derived, `nci.h:269-279` |
| RF_DISCOVER, NFC-A passive poll | `21 03 03 01 00 01` | derived, `nci.h:282-290`, `core.c:242-258` |
| RF_INTF_ACTIVATED notification | `61 05 len id intf proto tech maxpayload credits plen ...` | `nci.h:496-503`, `ntf.c:539-548` |
| NFC-A poll parameters | SENS_RES (2), ID length, ID, SEL_RES length, SEL_RES | `nci.h:429-435` |
| RF_DEACTIVATE to idle | `21 06 01 00` | derived, `nci.h:300-302` |
| Credits notification | `60 06 ...` | `nci.h:409-418` |
| PLL unlocked; transmitter error | `61 21`; `61 23` | `nxp-nci/core.c:30-31` |
| Type 2 READ of block n | `00 00 02 30 n`; reply `00 00 11` + 16 bytes + status | neard `nfctype2.c:53-58`; `data.c:290-296` |

Type 2 layout (neard v0.19 `plugins/nfctype2.c:58-79`, `include/tlv.h:25-30`): 4-byte blocks; a
READ returns 16 bytes; block 3 is the capability container (byte 0 = 0xE1, byte 2 x 8 = data
bytes); data starts at block 4 as TLVs: 0x00 null, 0x03 NDEF, 0xFE end. NDEF record header
(`src/ndef.c:39-78,1024-1030`): 0x80 first, 0x40 last, 0x20 chunked, 0x10 short, 0x08 has ID, low 3
bits type format (1 = well-known); type `T` (0x54) is Text, whose first payload byte has 0x80 for
UTF-16 and the language-code length in the low 6 bits; type `U` is URI with a prefix index
(`ndef.c:147`).

## 12. Sources

- OnePlus kernel, `OnePlusOSS/android_kernel_oneplus_sdm845` at
  `1f584f0fefc7a67853f95b00880847a0d4302d1c`: `arch/arm64/boot/dts/qcom/enchilada.dtsi`,
  `drivers/nfc/nxp/nfc/{nfc.c,nfc.h,pn8xt.c}`, `drivers/nfc/nq-nci.c` (not built),
  `drivers/pinctrl/qcom/pinctrl-sdm845-v2.c`, `include/dt-bindings/clock/qcom,rpmh.h`.
- Linux, `torvalds/linux` tag `v6.12` (`adc218676eef25575469234709c2d87185ca223a`):
  `drivers/nfc/nxp-nci/{i2c.c,core.c}`, `net/nfc/nci/{core.c,rsp.c,ntf.c,data.c}`,
  `include/net/nfc/{nci.h,nci_core.h}`, `drivers/clk/qcom/{gcc-sdm845.c,clk-rpmh.c}`.
- Linux tag `v7.2`: `arch/arm64/boot/dts/qcom/sdm845-oneplus-common.dtsi` (NFC node, commit
  `50fc93244973f5ebc97eb06857fb6bed0e3cbd39`), `drivers/nfc/nxp-nci/i2c.c`,
  `Documentation/devicetree/bindings/net/nfc/nxp,nci.yaml` (commits `05c9afb9bfa3`, `e72058a4bed0`).
- AOSP `platform/hardware/nxp/nfc`, tag `android-11.0.0_r1`
  (`528ee194626270329b1c482cd7bd7502d01bcd1f`): `halimpl/hal/phNxpNciHal.cc`,
  `halimpl/libnfc-nxp-PN80T_example.conf`.
- neard, `linux-nfc/neard` tag `v0.19` (`a1dc8a75cba999728e154a0f811ab9dd50c809f7`):
  `plugins/nfctype2.c`, `src/ndef.c`, `include/tlv.h`.
- postmarketOS wiki, "OnePlus 6 (oneplus-enchilada)", revision 109449 (2026-10-11);
  `wiki.postmarketos.org` now redirects to `wiki.nura.eco`. It cites
  `gitlab.com/sdm845-mainline/linux` merge request 62 (comment not readable without a login).
- `biemster/pmos-openbox-conky` at `a44cf4ad32a336e27bedda1e97eaf34525454cd2`: `nxp_nci_i2c.py`,
  `NFC.patch`, `README.md`.
- In tree: `driver/qcom-geni/{README.md,PROVENANCE.md,src/i2c.rs,src/lib.rs}`,
  `dross/user/qcom-platform/src/{geni.rs,touch_ipc.rs,bin/qcom-touchd.rs}`, `BROKER.md`,
  `dross/kernel/src/platform/aarch64/{qcom_touch.rs,qcom_geni_power.rs,qcom_power.rs,qcom_speaker_probe.rs}`,
  `dross/abi/src/lib.rs`, `dross/phone/{ENCHILADA.md,README.md,WATCHDOG.md,gps_reference.py}`.
- Local evidence: `results/oneplus-6/boot-20261111/{getprop.log,stock-kernel-config.log,stock-dtbo.log}`,
  `results/oneplus-6/port-20261111/inventory/input.log`,
  `results/oneplus-6/port-20261111/wifi/rfsa-inputs/{stock-input.dtb,mainline-input.dtb}`,
  `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-*.dts`,
  `results/oneplus-6t/experiments/linux/upstream-master/sdm845-oneplus-common.dtsi`.
