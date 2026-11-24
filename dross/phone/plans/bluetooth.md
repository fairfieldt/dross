# Bluetooth: development plan

Written 2026-11-12. Baseline: webb3/f84ee13a41 at 01fea7fa.

## 1. Summary

Bluetooth on the OnePlus 6 (enchilada) is the second half of the Qualcomm WCN3990 chip that also
does Wi-Fi. The two halves share supply rails and an antenna, but they are reached differently.
Wi-Fi goes through the modem. Bluetooth is a plain HCI controller (HCI is the standard command and
event protocol between a Bluetooth host and its radio) on a 4-wire UART of the main processor:
serial engine 6 of QUP wrapper 0, at `0x00898000`. Nothing in the secure world, the modem or a DSP
is involved, and mainline Linux drives this controller on this board with open code only. The work
is feasible.

The work has three parts:

1. A GENI UART driver (new bus, owned by this plan): FIFO mode, hardware flow control, 2400 and
   115200 baud for start-up and 3.2 Mbaud for use.
2. The Qualcomm controller start-up: a power-on byte on the TX line (this chip has no enable
   GPIO), a version query, a baud switch, and a download of a 217 KiB patch and a 4.6 KiB
   configuration file.
3. A Bluetooth LE host stack, of which Dross has none. This plan builds the smallest one that
   proves the radio end to end: passive LE scan, then connect to one known peripheral and read one
   GATT characteristic.

**Hardest part:** everything above the UART is new. There is no HCI, L2CAP, ATT or any other
Bluetooth code in the tree for any platform.

**Biggest unknown:** the serial engine's clock. 3.2 Mbaud needs a 102.4 MHz engine clock and
115200 needs 7.3728 MHz. On this phone the engine clock of the touch I2C bus was found under
"DFS" (the boot firmware pre-programs up to eight rates and the engine picks one by index). Whether
engine 6 is under DFS, and which rates its table holds, is not known. Stage 2 reads it. The answer
decides whether a baud change is one write inside the engine or a new kernel-owned write to a
shared clock generator.

## 2. Definition of done

Observable on the phone, each from the console lines filmed by the camera:

1. **Controller up, 10 boots in a row.** Rails held, power-on byte sent, version read, baud
   switched, patch and configuration downloaded, `HCI_Reset` answered, local version and LE buffer
   size read. Time from first UART write to HCI ready is printed; target under 3 s.
2. **Passive LE scan, 5 boots in a row.** A 5 s passive scan prints the number of advertising
   reports, the number of distinct advertisers and minimum/median/maximum signal strength. With
   the user's known peripheral advertising within 2 m, "known peer seen: yes" on every boot.
3. **Connect and read, 5 boots in a row.** The phone connects to that one peripheral, exchanges
   the ATT MTU, reads one characteristic whose value the peripheral changes per run, prints a
   match, disconnects, and the controller reports the disconnect. Total under 10 s.
4. No UART overrun, framing error or dropped HCI packet counted in any of those boots.
5. Stock Android returns after every boot with Bluetooth working as before (toggle and state
   check under Android, without recording nearby devices).

Out of scope: classic Bluetooth (BR/EDR), audio (A2DP, HFP), advertising and the peripheral role,
pairing, bonding and encryption, HID devices, a settings UI (the session's service, btd, is
built after the plan: "The long-lived owner" in section 7),
Wi-Fi/Bluetooth coexistence tuning, low-power operation of the link, and using the phone's
factory Bluetooth address.

What audio would depend on, for whoever plans it: a BR/EDR host (paging, L2CAP for BR/EDR, SDP,
AVDTP), an SBC encoder and the audio service for A2DP; and for calls (HFP) also the voice path,
which the stock tree routes outside HCI, through a second SLIMbus controller (`slim@17240000`,
child `btfmslim_slave`) and ADSP ports `bt_sco_rx`/`bt_sco_tx` (stock-input.dtb, decompiled lines
3190-3209 and 18136-18142). That needs the ADSP audio stack (#2020), a SLIMbus driver (earpiece
plan) and the microphone rules.

The follow-up with the most use is an LE keyboard (HID over GATT). It adds pairing (SMP), stored
bonds, GATT discovery and notifications, and needs a boot that lasts longer than 15 s. It is not
part of this plan.

## 3. Baseline

### 3.1 What exists

| Area | State | Evidence |
|---|---|---|
| GENI I2C, FIFO mode, polled, kernel-private | Works for touch (I2C12) and a speaker register probe (I2C4, wrapper 0) | `driver/qcom-geni/src/i2c.rs`, `README.md`; `dross/kernel/src/platform/aarch64/qcom_touch.rs`, `qcom_speaker_probe.rs` |
| GENI register names shared by all protocols | `reg` module: status, clock, firmware revision, clock select, FIFOs, watermarks | `driver/qcom-geni/src/i2c.rs:5-34` |
| Wrapper 0 clocks and wrapper MMIO admitted in the kernel | For the speaker probe only (`0x8c0000+0x6000`, engine `0x890000`) | `qcom_speaker_probe.rs:19-27` |
| DFS clock-bank model (read-only) | Reads the eight rate banks and the engine's selector; labels only 19.2 MHz | `dross/user/qcom-platform/src/geni.rs:404-430`; `driver/qcom-geni/RO-TELEMETRY.md` |
| v2 pin table rule | TLMM tile + `0x1000` x GPIO; source pinned | `qcom_geni_power.rs:14-17`; `driver/qcom-geni/PROVENANCE.md` |
| WCN3990 rails for Wi-Fi | Fixed votes: L5A 800 mV, L7A 1800 mV, L17A 1304 mV, L25A 3104 mV, all high-power mode, plus reference clock `rfclka2`. 13 of 13 acknowledged on the phone | `dross/user/qcom-platform/src/wlan.rs:22-25`; `results/oneplus-6/port-20261111/wlan-modeon-1/observations.json` |
| Those rails are tied to the modem lease | Voted only from `mss_wlan_rails`, after Wi-Fi firmware is ready; registered only when the modem profile is | `qcom_power.rs:343-346`, `:940` |
| Rail ledger accepts an identical second vote | Same address and value: accepted. Different value: refused | `dross/user/qcom-platform/src/ledger.rs:67-76`, `:132-145` |
| Verified OTA extractor | Extracts named partitions with payload, operation and image hash checks | `driver/wcn3990/tools/extract-ota.py` |
| Fixed-purpose link syscalls as a model | `MODEM_ATTACH`, `MODEM_SERVE`, `QRTR_SEND`, `QRTR_RECV`: bounded steps on a kernel-owned link | `dross/abi/src/lib.rs:66-98` |
| Wireless control protocol as a model | Wi-Fi control v1 (describe, status, scan, join) | `dross/user/wifi-control/PROTOCOL.md` |

### 3.2 What is missing

- **GENI UART:** not found. Searched `driver/` and `dross/` for `uart`, `geni-serial`, `898000`,
  `SE_UART`. The only GENI protocol code is I2C.
- **Bluetooth host stack:** not found, for any platform. Searched all `.rs`, `.md`, `.toml`,
  `.py` for `bluetooth`, `l2cap`, `hci`, `gatt`, `btd`, `rfcomm`, `BLE`. Hits are unrelated:
  `dross/user/ufsd/src/hci.rs` is the UFS host controller; `driver/wifi/src/coex.rs` parks the
  Realtek chip's Bluetooth side; `driver/apple-wifi/README.md:63-66` only notes that the M2's
  Bluetooth is a PCIe function. The M2 worktrees have no Bluetooth lane.
- **A Bluetooth power profile:** not found. The three shared rails can only be voted through the
  modem lease today.
- **Clock control for engine 6:** not found. No code votes its branch clock or touches its rate.
- **Pins GPIO45-48:** not configured or read anywhere.
- **Wi-Fi/Bluetooth coexistence:** not found in `driver/wcn3990/` or the kernel WLAN files
  (searched `coex`, `bluetooth`, `bt`).
- **Bluetooth firmware in the image:** not packed. The enchilada `bluetooth` partition has not
  been extracted into `results/`.

## 4. How it works on this phone

"Stock" below means the tree the phone runs: `stock-input.dtb` with stock DTBO entry 5 applied.
The base tree alone has the UART disabled and no Bluetooth node; both come from the overlay. A
kept copy of the overlay is `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dtbo`
(with `entry-09.dts` beside it): its SHA-256, `0905d548...99dd5`, is the hash recorded for the
phone's entry 5 in `results/oneplus-6/port-20261111/touch/ownership/
geni-overlay-lineage-4.json`. "R11" is OnePlusOSS `android_kernel_oneplus_sdm845` at `1f584f0f`.
"v6.12" is Linux at `adc218676eef`.

| Fact | Value | Source | Status |
|---|---|---|---|
| Controller | WCN3990 Bluetooth, stock node `/vendor/bt_wcn3990`, `compatible = "qca,wcn3990"` | Live Android tree lists the node and its 17 properties: `results/oneplus-6/port-20261111/android-dload-node-search.log:36-53`; values in overlay entry 5; R11 `sdm845-mtp.dtsi:23-42` | verified |
| Enable or reset GPIO | None, for Bluetooth or the whole chip. The live node's 17 properties are supplies, voltages and currents only (no `*-gpio`, `pinctrl`, `clocks` or `qca,bt-chip-pwd`); R11 `bluetooth-power.c` drives `qca,bt-reset-gpio` only when the node has one (`:566-570`, `:319-331`, `:226-257`), and `qca,bt-chip-pwd` is a regulator, also absent (`:602-606`). Stock `qcom,icnss` names two GPIOs, both SMP2P inputs from the modem (`gpio-force-fatal-error`, `gpio-early-crash-ind` on `smp2pgpio-wlan-1-in`; R11 `icnss.c:1279-1330`), no WLAN enable. Linux master's WCN3990 power sequencer: "There are no separate BT and WLAN enablement pins", only vddio, the regulators and an optional clock (`pwrseq-qcom-wcn.c:120-131`, `:296-305`); the enchilada/fajita `wcn3990-pmu` node's `swctrl-gpios` is PM8998 GPIO3 set as an input with pull-down (`sdm845-oneplus-common.dtsi` at master `7e1392a4`, `wcn3990-pmu` and `sw_ctrl_default`), a signal from the chip, which `hci_qca.c` only reads for a debug line | same log; overlay `entry-09.dts:3115-3133`; `stock-input.dtb` `qcom,icnss@18800000`; v6.12 binding `qualcomm-bluetooth.yaml:139-147`; `bt-stage3-5-sources.log` | verified |
| How it is switched on | Byte `0xFC` on TX at 115200 baud with flow control off, after a `0xC0` at 2400 baud; rails alone do not start it | v6.12 `hci_qca.c` `qca_send_power_pulse` (comment at 1388-1397), `qca_wcn3990_init`; `btqca.h` `QCA_WCN3990_POWERON_PULSE` | verified in Linux; unconfirmed on the phone |
| UART | Engine 6, wrapper 0: `0x00898000+0x4000`; wrapper `0x008c0000+0x6000` | Stock overlaid tree `qcom,qup_uart@0x898000`, `status = "ok"`; v6.12 `sdm845.dtsi:1659-1673` | verified |
| Interrupt | GIC SPI 607 (INTID 639); stock also names TLMM GPIO48 as a wake interrupt | same nodes | verified |
| Pins | GPIO45 CTS, GPIO46 RTS, GPIO47 TX (SoC output), GPIO48 RX (SoC input), function `qup6` = function 1 on all four; the role comes with the pin, not with the function value | v6.12 `sdm845.dtsi:3085-3095` (`qup_uart6_tx` gpio47, `qup_uart6_rx` gpio48), `:3097-3116`; R11 `sdm845-pinctrl.dtsi:2273-2311` (`qupv3_se6_tx` gpio47); R11 `pinctrl-sdm845-v2.c:1492-1495`, v6.12 `pinctrl-sdm845.c:1161-1164` | verified |
| GENI IO set-up | Dross's attach makes every `geni_se_init` write that is not DMA: IRQ clears, `GENI_CGC_CTRL` `|= 0x7f`, `SE_DMA_GENERAL_CFG` `|= 0xf`, `GENI_OUTPUT_CTRL` = `0x7f` (output enables), `GENI_FORCE_DEFAULT`, watermarks, IRQ enables (v6.12 `qcom-geni-se.c:203-275`; R11 `qcom-geni-se.c:251-318` makes the same writes without the IRQ clears). Not done: the DMA IRQ clears and DMA routes in `SE_IRQ_EN`. `SE_UART_IO_MACRO_CTRL` (`0x240`, pin swap) is written by Linux only for swapped boards (`qcom_geni_serial.c:1161-1172`); bt-stage3-5 read `0x31c` (no swap); Dross no longer reads it. Two differences remain in the read command: v6.12's path for this port (SE DMA) and R11 start the read with `UART_PARAM_RFR_OPEN` (`qcom_geni_serial.c:843`; R11 `msm_geni_serial.c:1103-1110`, "keep RFR in always ready state"), while the FIFO path, Dross's, passes 0 (`:793`; v6.1 `:648`, the driver Bluetooth used before SE DMA); and v6.1 and R11 stop the read before each line change and start it again after (v6.1 `:1026`, `:1122`; R11 `msm_geni_serial.c:1969`, `:2067-2068`), while Dross started it once at attach, when the S clock is still off (stage 2: `sclk=0`). Both changed in bt-stage3-6 (stage 3 notes) | sources above, `bt-stage3-5-sources.log` | verified in source; RTS not ready under flow measured in bt-stage3-5 |
| Pin electrical setup | Stock: all 2 mA; CTS and RX no pull, RTS pull-down, TX pull-up. Mainline: CTS pull-down, RTS/TX no pull, RX pull-up. The phone ran with stock's | same | verified |
| Pin state at hand-off (stage 2) | Not routed to `qup6`. GPIO45, 46 and 48: CTL `0x1` (function 0, pull-down, 2 mA); GPIO47: CTL `0x3` (function 0, pull-up, 2 mA). The kernel must write all four | `results/oneplus-6/bluetooth-20261112/bt-stage2-boot-1/reading.md` | measured |
| Pin register pages | GPIO45-48 are in the EAST tile: `0x0352d000`, `0x0352e000`, `0x0352f000`, `0x03530000` | R11 `pinctrl-sdm845-v2.c:28-31`, `:1492-1495`; same rule as the tested GPIO88 page | derived |
| Engine clock | `GCC_QUPV3_WRAP0_S6_CLK`: vote register GCC `0x5200c` bit 16, halt `0x17750`, rate generator `0x17754` | v6.12 `gcc-sdm845.c:556-563`, `:2265-2281` | verified |
| Wrapper bus clocks | Same vote register, bits 6 and 7; halt `0x17004`, `0x17008` | v6.12 `gcc-sdm845.c:2446-2470` | verified |
| Rates the engine clock can take | 7.3728, 14.7456, 19.2, 29.4912, 32, 48, 64, 80, 96, 100, 102.4, 112, 117.9648, 120, 128 MHz | v6.12 `gcc-sdm845.c:434-451`; R11 `msm_geni_serial.c:1869-1891` | verified |
| Oversampling | 32 clocks per bit; 16 only on wrapper hardware 2.5 or later | v6.12 `qcom_geni_serial.c:75`, `:1292-1296`; R11 `:106` | verified |
| Wrapper version (stage 2) | `0x10010000` (below 2.5): 32 clocks per bit | `results/oneplus-6/bluetooth-20261112/bt-stage2-boot-1/reading.md` | measured |
| Engine 6 at hand-off (stage 2) | Firmware revision `0x202`: protocol 2 (UART). FIFO interface on, DMA mode off, GSI events 0. TX and RX FIFOs 32 words of 32 bits. No command active | `results/oneplus-6/bluetooth-20261112/bt-stage2-boot-1/reading.md` | measured |
| DFS on this engine | Off. DFS control `0x17768` reads `0x20` (bit 0 clear). The rate generator reads CMD `0`, CFG `0x00100000` (source XO, no divider, M/N off): 19.2 MHz. All eight banks read 0 (19.2 MHz). So clock path (c): the kernel writes the rate generator. Under DFS neither clock driver would program the rate; the engine would select a bank through its own register `0x7c` | `results/oneplus-6/bluetooth-20261112/bt-stage2-boot-1/reading.md`; v6.12 `clk-rcg2.c:1519-1540`; R11 `clk-rcg2.c:395-397` | measured |
| Baud rates | 2400 and 115200 for start-up; 3,200,000 in use (`max-speed`) | v6.12 `sdm845-oneplus-common.dtsi:734`; `hci_qca.c` `qca_proto.init_speed` | verified |
| Rails, stock | S3A 1.352 V, S5A 2.04 V, L7A 1.8 V, L17A 1.304 V, L25A 3.312 V; each "current-level 1" | overlay entry 5, node `bt_wcn3990`; R11 `sdm845-mtp.dtsi:25-41` | verified |
| Rails, mainline | S4A 1.8 V (always on), L7A 1.8 V, L17A 1.3 V, L25A 3.3 V | v6.12 `sdm845-oneplus-common.dtsi:730-733` | verified |
| How the two agree | S3A and S5A are the inputs of L17A and L7A. Both trees enable the same three LDOs | upstream `sdm845-oneplus-common.dtsi:297-301` | verified |
| Rails shared with Wi-Fi | L7A, L17A and L25A are also Wi-Fi's XO, RF and channel-0 rails. L5A is Wi-Fi only | `wlan.rs:5-13`; stock `qcom,icnss@18800000` | verified |
| L25A voltage | Stock Wi-Fi allows 3.104-3.312 V and Dross votes 3.104 V. Stock Bluetooth asks 3.312 V. Mainline asks 3.3 V | stock `qcom,vdd-3.3-ch0-config`; `wlan.rs:22` | verified; needs a decision (section 6) |
| Reference and sleep clocks | Neither tree gives the Bluetooth node a clock. v6.12's optional Bluetooth clock is the 32 kHz sleep clock, enabled after the regulators (`hci_qca.c:2241`, `:2408`, `:2441`; binding `qualcomm-bluetooth.yaml:40-42`). The chip's XO input is the Wi-Fi node's `cxo_ref_clk_pin`, `RPMH_RF_CLK2` = `rfclka2`, enable offset 4, value 1 (`sdm845.dtsi:5464-5465`; `clk-rpmh.c:19`, `:117-119`, `:361`), the word `wlan.rs` sends. Stock's icnss node names no clock either | both trees; `wlan.rs:23` | bt-stage3-3: chip silent without it; voted from bt-stage3-4 |
| Firmware location | Partition `bluetooth_a`/`_b`, FAT16, mounted by Android at `/vendor/bt_firmware` | `results/oneplus-6/boot-20261111/partitions.log`, `getprop.log:74`, `:548` | verified |
| Firmware in the public OTA | Partition `bluetooth`, 765,952 bytes, SHA-256 `a01be531d8f9bcab42beda4c84032492bedbb3c9896902111311420e14fe5721`, extracted with all hash checks from the 11.1.2.2 OTA (payload SHA-256 `9318a11e...`). Directory `image/` holds `crbtfw11/20/21.tlv`, `crnv11/20/21.bin`, `apbtfw10/11.tlv`, `apnv10/11.bin` | extracted for this plan to a temporary directory and deleted; repeat in stage 1 | verified |
| Firmware used from stage 3 | The 6T 11.1.2.2 OTA's `bluetooth.img` (`results/oneplus-6t/firmware/extracted/11.1.2.2/bluetooth.img`). The partition image differs from the enchilada one (SHA-256 `f3c4aa635001f432d8defb91e48394c18c5567458559994123c5cad4f6800ea1`, not `a01be531...`), but `image/crbtfw21.tlv` and `image/crnv21.bin` match the two hashes below byte for byte. The user accepted these copies on 2026-11-12 | `mcopy` of the two files, SHA-256 checked | decided |
| Patch file | `crbtfw21.tlv`, 217,676 bytes, SHA-256 `d2d072cfe6f5f7e0f767d4b16125636384362584d99df1f8b0d88c6ad7f54862`. Header: type 1, product `0x000a`, ROM build `0x0201`, patch version `0x0002`, download mode 3 (no reply per segment) | parsed from that file with the v6.12 `btqca.h` layout | verified |
| Configuration file | `crnv21.bin`, 4,619 bytes, SHA-256 `12b6244bc3819272c94db4d14beb39edd00b4221638389b9f7da5d902dcb0d1b`. 45 tags. Tag 17 starts `82 01 11`: in-band sleep on, baud index 17 = 3.2 Mbaud. Tag 27 is 1: deep sleep on. Tag 2 is a default address | same | verified |
| File names Linux would pick | `crbtfw%02x.tlv` and `crnv%02x.bin` with ROM version `0x21` for ROM build `0x0201` | v6.12 `btqca.c` `qca_uart_setup` | verified; the chip's own answer is unconfirmed until stage 4 |
| Other copies of the files | linux-firmware ships `qca/crbtfw21.tlv` (BTFM.CHE.2.1.3.c7-00024) and `qca/crnv21.bin`, redistributable. The OTA's are newer (strings `BTFM.CHE.2.1.4.c2-...`) and the configuration is the board's | `results/oneplus-6t/experiments/linux/whence.txt:5287-5298` | verified |
| Controller's public address | Not in the tree. The configuration file carries a default shared by every unit. Where stock keeps the phone's own address was not found | v6.12 `btqca.c` `qca_check_bdaddr` | unconfirmed |
| Coexistence with Wi-Fi | One antenna path is shared and arbitration is inside the chip. Linux sends no coexistence command to this controller. Stock tree has no coexistence property. What the Wi-Fi firmware expects when Bluetooth is active was not checked | v6.12 `hci_qca.c:1388-1397`; searches in 3.2 | partly verified |
| Works under mainline Linux | Bluetooth listed as working on the sibling 6T | `results/oneplus-6t/research_notes/OnePlus 6T dross port proposal/linux_subsystem_support.md:80` | reported |

### Start-up sequence (Linux v6.12, `hci_qca.c` and `btqca.c`)

1. Enable the rails. Open the UART.
2. 2400 baud, flow control off: send `0xC0` (forces the chip into its boot state).
3. 115200 baud, flow control off: send `0xFC`. Wait 100 ms. Reopen the port, flow control on.
4. Version query: command `0xFC00` with one byte `0x19`. The answer is a vendor event (`0xFF`)
   holding product, patch version, ROM version and SoC id.
5. Baud switch: flow control off (RTS not ready); send `01 48 FC 01 11` (index 17 = 3.2 Mbaud,
   `btqca.h` `enum qca_baudrate`); wait until the last bit has left; wait 1-10 ms
   (`usleep_range(1000, 10000)`; Dross a fixed 2 ms, bt-stage3-9 and -10); change the host baud; flow control on. The chip's
   reply, held by our RTS until then, arrives at the new speed within 100 ms and is dropped, not
   matched to a command (`hci_qca.c:1464-1550`, `:1192-1215`).
6. Patch: the whole file in segments of at most 243 bytes, each as command `0xFC00` with bytes
   `0x1E`, length, data. With download mode 3 only the last segment is answered (vendor event,
   type `0x04`, one result byte). 896 segments, about 223 kB on the wire: 0.7 s at 3.2 Mbaud,
   19 s at 115200. So the baud switch is required to fit a 15 s boot.
7. Wait 10 ms. Configuration file the same way, every segment answered (20 segments). Linux first
   sets bit 7 of tag 17 byte 0, writes the baud index into byte 2 and sets bit 0 of tag 27; the
   stock file already has all three.
8. `HCI_Reset`. From here the controller speaks standard HCI plus in-band sleep ("IBS"): single
   bytes `0xFE` sleep, `0xFD` wake, `0xFC` wake acknowledged, outside any packet. The host must
   wake the chip before sending and acknowledge the chip's wake (v6.12 `hci_qca.c:44-51`: wake
   retransmit 100 ms, host idle 2 s).

## 5. Constraints

- **15 s boots.** All of start-up, a scan and a connection must fit, with results printed last.
  Nothing here needs the modem, so no time goes to its boot.
- **Screen is the only output.** No packet log leaves the phone. Each stage prints counters and
  the first failing step, in a few lines.
- **Shared controls stay in the kernel:** the GCC vote register, the rate generator (if it must be
  written), the pins, the rails. User code gets a byte pipe, not the engine's registers: a raw
  engine page also exposes DMA address registers (`driver/qcom-geni/RO-TELEMETRY.md`, "Next
  peripheral boundary").
- **Read before write.** The engine's registers may only be read after its clocks are voted; a
  read with the clock off can hang the phone.
- **Rails:** only values with a source. The three LDO votes reuse the exact words already
  acknowledged on this phone. No off-vote is ever sent; the reset at the end of the boot returns
  them to stock.
- **Radio.** Stages 0-6 do not transmit: start-up, download and passive scanning are receive
  only. **Stage 7 is the first transmission** (a connection request to one device the user
  owns). Nothing in this plan advertises. Active scanning (which transmits scan requests) is not
  used.
- **Other people's devices.** A scan receives the addresses, names and data of nearby devices.
  They are compared in memory only. Console, camera frames, `observations.json`, Git and messages
  get counts and signal strength, never an address, name or payload. The known peripheral's
  address is the user's; it stays in `~/.config/dross/` and in the boot image, not in Git.
- **The phone's own identity.** Dross never uses the factory address or the shared default from
  the configuration file on air. It sets a fresh random static address each boot.
- **Firmware** comes only from the verified enchilada OTA, or a copy whose files hash the same
  (the user accepted the 6T OTA's `bluetooth.img` files on 2026-11-12; section 4). The configuration file
  holds RF calibration and is sent unmodified unless a baud fallback forces the one-byte change
  Linux also makes.
- **Stock Android must return** with Bluetooth unchanged. Nothing is written to any partition.

## 6. Design

| Piece | Where | New or changed | Purpose |
|---|---|---|---|
| GENI UART | `driver/qcom-geni/src/uart.rs` (+ tests, fake engine) | new file in existing crate | Read-only inventory; attach (refuses wrong protocol, DMA mode, unexpected FIFO geometry); line setup (baud divider, 8N1, CTS honoured or masked, RTS automatic or forced off); bounded FIFO send and receive; error counters; internal loopback |
| Provenance | `driver/qcom-geni/PROVENANCE.md` | changed | Pin `qcom_geni_serial.c` (v6.12 and `4dd10fbbeb9c` for the clock-select write), R11 `msm_geni_serial.c`, `gcc-sdm845.c` |
| Engine 6 power and clock owner | `dross/kernel/src/platform/aarch64/qcom_bt_uart.rs`, `dross/user/qcom-platform/src/bt.rs` | new | Fixed profile: wrapper and engine clock votes; L7A/L17A/L25A with the same words as `wlan.rs`; pin checks or fixed pin writes for GPIO45-48; the rate change in whichever form stage 2 selects |
| Profile registration | `qcom_power.rs` (policy freeze near `:343`, profile tables near `:390`) | changed, shared with #2020 | Register the Bluetooth votes independently of the modem profile |
| UART link syscalls | `dross/abi/src/lib.rs`, `dross/kernel/src/syscall/uart.rs` | new | `UART_ATTACH` (power lease to link), `UART_LINE` (one of a fixed list of line states), `UART_SEND`, `UART_RECV`, each a bounded step. Numbers 137-140 (141-143 held for Wi-Fi) |
| Controller start-up | `driver/qca-bt/` (`no_std`, own `PROVENANCE.md`) | new crate | H4 packet framing, IBS, power bytes, version query, baud switch, TLV checks and segmenting, configuration download, reset. Runs over a `Port` trait; a fake controller for host tests |
| LE host | `driver/bt-host/` (`no_std`) | new crate | HCI command/event/ACL codec with flow control, passive scan, connect as central, L2CAP fixed channel 4, ATT client: MTU exchange, read |
| Phone checker | `dross/phone/btcheck/` | new | Finite stage binary; prints the result lines |
| Image inputs | `dross/phone/build_enchilada.py` via `--module` | unchanged tool | `crbtfw21.tlv`, `crnv21.bin`, and for stages 6-7 the known peer's address |
| Reference tool | `driver/qca-bt/tools/check-source.py` | new | Compiles the pinned Linux TLV and segment code on the host and compares bytes with the Rust encoder, as `driver/wcn3990/tools/check-source.py` does |

**Where the line between kernel and user falls.** The kernel owns the engine and offers bytes.
`UART_LINE` takes one value from a fixed list (`Boot2400NoFlow`, `Init115200NoFlow`,
`Init115200Flow`, `Run3200000Flow`, plus one fallback rate if stage 2 requires it), never a
divider or a register. `UART_SEND` returns when the bytes are in the FIFO or its bound is
reached, and reports whether the transmitter is empty, which the baud switch needs. `UART_RECV`
drains what the FIFO holds. Start-up and HCI run in user space on the `driver/qca-bt` state
machine. This keeps the kernel part small and makes the UART reusable (the debug UART at
`0xa84000` would be one more entry in the port table, if a physical route to it is ever found).
The alternative, start-up inside the kernel as touch does, would put a 217 KiB download and a
packet parser in the kernel for no gain.

**Between qca-bt and bt-host** (agreed with the M2 Bluetooth lane, #2051): `bt-host` stays
sans-I/O (`handle_packet(now, PacketType, bytes)`, `poll_transmit()`, `tick`) and holds all
protocol code. Each platform's transport crate, after its own start-up and vendor commands, offers
a non-blocking `send(PacketType, &[u8])` and `recv() -> Option<(PacketType, Vec<u8>)>` before
`Host::start` sends `HCI_Reset`. Here that is `qca_bt::link::Link::send` and `Link::recv` on the
link `Startup::into_link` returns. No H4 byte crosses: qca-bt adds and strips the type byte, and
in-band sleep stays inside it.

**Polling first, no interrupt.** With automatic RTS the engine stops the chip when the receive
FIFO is nearly full (Linux programs the threshold to depth minus 2 and leaves manual RTS off:
`qcom-geni-se.c` `geni_se_init`, `qcom_geni_serial.c:229-244`). So a polled reader loses nothing;
it is only slower. HCI events are small and the download is transmit-only. Add the interrupt
(INTID 639) only if stage 5 or 6 measures a need. FIFO mode only: Linux's DMA mode needs an SMMU
mapping for the wrapper and is not needed at these sizes.

**The clock.** Three outcomes of stage 2, in order of preference: (a) DFS is on and the table
holds 7.3728 and 102.4 MHz: a baud change is the divider plus the engine's own selector, no
shared write. (b) DFS is on but 102.4 MHz is missing: pick the fastest rate the table supports
from the chip's list (921600 needs 29.4912 MHz, 1 M 32, 2 M 64, 3 M 96, 4 M 128) and patch the
baud byte in tag 17 as Linux does; even 921600 downloads in 2.4 s. (c) DFS is off: the kernel
profile writes the rate generator with the two table rows for 7.3728 and 102.4 MHz
(`gcc-sdm845.c:435`, `:445`), nothing else. Decide from the measurement; build only the one path.
Stage 2 measured DFS off: path (c) is the one built.

**In-band sleep.** Implement it. It is what both Linux and stock run with this configuration
file, it is three byte values and two small state machines, and the alternative (clearing the
sleep bits before download) changes a calibrated file in a way no reference driver does.

**Rails and L25A.** The profile registers L7A 1800 mV, L17A 1304 mV and L25A 3104 mV in
high-power mode, word for word what Wi-Fi registers, so the ledger holds one value whichever
radio starts first. That is 0.2 V below what stock asks for Bluetooth on L25A. It is acceptable
for stages that do not transmit. Before stage 7, #2020 and this task settle one value for both
radios; 3312 mV is inside both stock ranges and is what stock ends up with when both are on. It
is one change to `wlan.rs:22` and its test, with a Wi-Fi regression boot. S3A is already held by
the UFS profile at stock's value. `rfclka2` is voted from bt-stage3-4 (after bt-stage3-3's silent
chip), with Wi-Fi's word after the rails. S5A is added only if stage 4 shows it is
needed (section 10).

**Host stack: write or adopt.** For this plan's goal the needed stack is small: about fifteen HCI
commands and events, one L2CAP fixed channel, four ATT messages. Write it in-tree with a fake
controller. Before the keyboard follow-up, evaluate adopting an existing `no_std` LE host
(`embassy-rs/trouble`, MIT/Apache, central role and GATT client; it runs over the `bt-hci`
controller traits) against extending this one; pairing is where the size goes.

**Licences.** `uart.rs` and `qca-bt` follow Linux sources and are GPL-2.0-only like `qcom-geni`.
`bt-host` is written from the Bluetooth Core Specification and can carry the project's usual
licence.

## 7. Work plan

Stages 0 and 1 can start at once and run in parallel. Stages 2-7 need the phone, in order.
Total phone boots: about 32, in six batches.

### How the bring-up works now (stages 2-5 done, bt-stage3-boot-10)

1. btcheck takes power profile 8 (`resource/qcom-bt-power`, `PLATFORM_POWER_ACQUIRE`): the QUP
   wrapper 0 and SE6 clock votes, L7A 1800, L17A 1304 and L25A 3104 mV in HPM, then `rfclka2`.
2. `UART_ATTACH` (137): the kernel reads the engine, wrapper, RCG and pins twice, requires the
   stage 2 hand-off (UART firmware, idle, FIFO mode, DFS off), routes GPIO45-48 to `qup6` with
   stock's pulls and attaches engine 6 in polled FIFO mode with the read started `RFR_OPEN`.
3. qca-bt runs Linux's WCN3990 start-up over `UART_LINE` (138, four fixed line states; the kernel
   sets the SE6 RCG to 7.3728 or 102.4 MHz), `UART_SEND` (139) and `UART_RECV` (140): `0xC0` at
   2400, `0xFC` at 115200, 100 ms, the version query, the controller's Command Complete behind it,
   leftovers dropped, the baud command with RTS held, 2 ms, 3.2 Mbaud with flow, the vendor event
   that ends the baud window, the patch (896 segments, last answered), 10 ms, the NVM file (20
   segments, each answered), `HCI_Reset`. In-band sleep is on from then.
4. bt-host's start-up runs over the qca-bt link (reset, local version, address flag, buffer sizes,
   event masks), with no radio command.
5. Pre-shutdown command and the power-off byte, so Android finds the chip idle.

On the phone this reaches HCI ready 1.2 s after the first UART byte. A failure prints one report
(btcheck, stage 3 notes); the success console is listed there.

### Stage 0: reference under stock Android (0 boots; needs the `oneplus6` lease)

Purpose: record what the controller reports under stock, and how long stock takes to start it.

1. `getprop` lines for Bluetooth; `ls` of `/vendor/bt_firmware/image` (may be denied; the OTA
   listing in section 4 stands in); presence of `898000.qcom,qup_uart` under
   `/sys/bus/platform/devices`.
2. Ask the user whether Bluetooth may be switched off and on once (it is their radio). If yes:
   `svc bluetooth disable`, `svc bluetooth enable`, then `logcat -d` filtered on the host to the
   vendor Bluetooth service's lines about product, ROM, patch and SoC version, file names, baud
   rate and timestamps.
3. `dumpsys bluetooth_manager`, passed through a host-side filter that keeps state and controller
   version lines only and replaces anything shaped like an address. Raw output is never written
   to disk. Paired-device sections are dropped whole.

Which fields Android 11 prints here is unconfirmed. Exit: a `stage0.json` under
`results/oneplus-6/bluetooth-DATE/` with ROM and patch versions (or "not shown"), the start-up
duration, and a statement that it holds no addresses or names.

### Stage 1: host-only (0 boots)

1. Extract `bluetooth` from the OTA with `extract-ota.py`; keep the manifest under `results/`;
   check the two SHA-256 values in section 4. The OTA archive is in #2020's worktree
   (`dross/target/phone-bringup/`), which is disposable; ask #2020 for it.
2. `uart.rs` with a fake engine: packing, FIFO status decoding (word count, last-word bytes),
   divider table for the three rates, flow-control bits, bounded send/receive, overrun and
   framing counters, refusal cases.
3. `qca-bt` with a fake controller that enforces the real order: ignores everything until `0xFC`
   at 115200, answers at the old baud until the switch, replies only to the last patch segment,
   speaks IBS after reset. Byte-compare segmenting and the configuration edit with the pinned
   Linux code.
4. `bt-host` against scripted HCI traces: scan reports, connection, MTU exchange, read, credits
   (`Number_Of_Completed_Packets`), disconnect, and every error path.
5. `btcheck` built for the phone with every stage selectable from `init.conf`.

Exit: all host tests pass; `cargo build --target aarch64-unknown-none` passes; source comparison
log saved.

### Stage 2: read-only inventory of engine 6 (2 boots). Done

Result: `results/oneplus-6/bluetooth-20261112/bt-stage2-boot-1` (section 4: UART firmware, DFS off,
pins not routed; clock path (c)).

Purpose: answer the clock question and confirm the hand-off state. Writes: only the clock votes
(wrapper bits 6 and 7, engine bit 16) and their RPMh prerequisites, as touch profile 4 did.

Read: engine `0x40`, `0x48`, `0x4c`, `0x64`, `0x68`, `0x7c`, `0x258`, `0x908`, `0xe24`, `0xe28`;
wrapper version at `0x8c0004`; rate generator `0x17754`, `0x17758`, DFS control `0x17768` and the
eight banks; control and input words of GPIO45-48. Two identical snapshots.

Exit, printed: protocol field of `0x68` is 2 (UART); FIFO interface enabled; DMA mode off; FIFO
depths; wrapper version (decides 32 or 16 clocks per bit); DFS on or off and the list of bank
rates; pin function and pulls. This selects clock path (a), (b) or (c) and whether pins need
writing. If the protocol field is not 2, stop: loading engine firmware is a different job, and
the plan needs revising.

### Stage 3: UART loopback (3 boots). Done, replaced

The loopback check never worked on the phone (bt-stage3-1) and was dropped; the chip itself proved
the driver and both rates (bt-stage3-7 at 115200, bt-stage3-9 and bt-stage3-10 at 3.2 Mbaud). The
images named bt-stage3-N ran stages 3-5 in one boot; their history follows.

Purpose: prove the driver and the three rates without the chip. Internal loopback
(`SE_UART_LOOPBACK_CFG`), rails not voted. The pattern never contains `0xFC` or `0xC0`, in case
the TX pin still moves.

Exit: 4096 bytes echoed without error at each line state; elapsed transmit time within 3% of
bytes x 10 / baud (355.6 ms at 115200, 12.8 ms at 3.2 Mbaud), which measures the real engine
clock; with the reader paused, no overrun and the transmitter stalls (automatic RTS in loopback),
or a note that loopback cannot show it.

Result, bt-stage3-1 (stages 3-5 in one boot, `results/oneplus-6/bluetooth-20261112/
bt-stage3-boot-1`): votes, rails, inventory, pins, attach and the 7.3728 MHz RCG write were as
expected. The 8-byte loopback transmit at 115200 with flow never finished (cause not known; no
state was printed), loopback off was refused Busy by UART_LINE's transmit check (not by the
register list), and nothing could end the command, so start-up and shutdown were refused too and
no power byte was sent. Since then, loopback off and a flush (UART_SEND flush 1, which qca-bt
sends before each power byte, as `qca_send_power_pulse`) cancel an unfinished transmit, every
refusal prints its call and reason, and the loopback check is off unless `%bt-loopback=1`.

Result, bt-stage3-3 (`bt-stage3-boot-3`): profile 8 with 13 acknowledgements (rails, no
`rfclka2`), inventory, pins and the 7.3728 MHz rate as expected; both power bytes sent; no version
event in 1 s. RX read 0 before the power-on byte and 1 from 100 ms after it, CTS 0 throughout; all
UART error counters 0. RX rising to idle-high after the power-on byte suggests the chip's UART
output came up (not proven: the RX pin has no pull), but the chip never answered. Image
bt-stage3-4 changes one thing: `rfclka2` is voted (section 10, first response). btcheck now looks at the line four times (before and after each power byte, and where
start-up stopped): CTS/RX, transmitter empty, bytes received and error counters.

Result, bt-stage3-4 (`bt-stage3-boot-4`): rails 9/9 and `rfclka2` 1/1 acknowledged; both power bytes
sent; no version event in 1 s. CTS 0 throughout; RX 0 before 0xC0 and after it, 1 from 0xFC on; TX
empty, 0 bytes in, no UART error. So `rfclka2` changed nothing visible.

Image bt-stage3-5 (sources checked: `results/oneplus-6/bluetooth-20261112/bt-stage3-5-sources.log`;
no enable line exists, section 4; the GENI IO set-up already matches `geni_se_init`, section 4):
- RTS asserted during the settles, as v6.12: qca-bt selects 115200 with flow as soon as each power
  byte has left (`hci_qca.c:1408-1409`).
- The start-up waits up to 3 s for each reply (Linux 10 s).
- UART_SEND reports the pad levels of GPIO45-48 (TLMM "in" bit, which reads the pad whatever the
  function); UART_ATTACH prints `SE_UART_IO_MACRO_CTRL`. btcheck prints them in five looks (before
  0xC0, after its settle with flow on, as soon as 0xFC has left, at the reopen, at the stop), counts
  TX-pin-low samples while 0xC0 and 0xFC leave (with the time each took), and samples RX (engine
  and pin), the RTS pin and CTS during the version wait.
The bt-stage3-1 loopback transmit at 115200 with flow never finished: in loopback CTS comes from
the engine's own RTS, so RTS may not have been asserted in the flow line state. The RTS pin level
under flow is the first thing to read in bt-stage3-5.

Result, bt-stage3-5 (`bt-stage3-boot-5`): FAIL at version. TX moved during both power bytes (low in
544 of 913 samples during 0xC0, 5 of 19 during 0xFC); pins cts/rts/tx/rx `0110` before 0xFC and
`0111` after; `SE_UART_IO_MACRO_CTRL` `0x31c` (no swap); during the version wait the RTS pin read
high (not ready) in all 207383 samples, RX high, CTS ready; no byte in, no UART error. So our RTS
never asserted, even with flow on and manual RFR 0, and the chip, probably up, had nothing to send
into.

Image bt-stage3-6 (`bt-stage3-image-6.json`, write list `bt-stage3-6-write-list.md`, host checks
`bt-stage3-6-*.log`): the two read-command differences of section 4 are gone. The read starts with
`UART_PARAM_RFR_OPEN` (`S_CMD0` `0x08000080`; R11 `msm_geni_serial.c:1103-1110`, v6.12
`qcom_geni_serial.c:843`), at attach and after each line change, and UART_LINE stops the read
(cancel, else abort, as `stop_rx_fifo`) before the line words and starts it after them and manual
RFR (R11 `msm_geni_serial.c:1969`, `:2067-2068`). Without flow, manual RFR not-ready still holds RTS
off while the read runs, the state Linux leaves. btcheck is unchanged (same binary), so the stage 3-5
diagnostics stay. On the host, the fake engine drives RTS only for an `RFR_OPEN` read, the fake chip
sends only while our RTS is ready, and qca-bt's start-up over the fake engine fails at the version
without `RFR_OPEN` and reaches HCI ready with it (`bt-stage3-6-qcom-geni*.log`). Expected on the
console: attach says "read running (RFR open)"; RTS (the second pin digit) reads 0 at "after 0xC0",
"0xFC left" and "after 0xFC" (it stays 1 at "before 0xC0", a no-flow line); the version wait reads
"rts pin high 0".

Image bt-stage3-7 (`bt-stage3-image-7.json`, host checks `bt-merge-main-*.log`): bt-stage3-6 rebuilt
after merging main (28a9d7cb), not yet booted. The Bluetooth sources, btcheck and `init.conf` are
unchanged. btcheck now takes its lease through `PLATFORM_POWER_ACQUIRE` 151 (main's number; it was
120). The UART calls stay 137-140, profile 8. Main also adds two `qcom-display:` console lines at
boot. The record lists main's other boot-path changes. Expected on the console: as for
bt-stage3-6.

Result, bt-stage3-7 (`bt-stage3-boot-7`): FIRST CHIP REPLY, FAIL at the baud switch. RTS asserted as
bt-stage3-6 intended; the version came 104 ms after 0xFC: product `0x0000000a`, patch `0x0001`, ROM
`0x0201`, SoC `0x400102..`, first bytes `04 ff 0e 00 02 0a 00 00`. Then the RCG went to 102.4 MHz
(`cfg=2601 m=80 n=ff08 d=fe88`, root on), 16 more bytes came in with one more framing error and
one break, no vendor event was decoded, and start-up stopped at `Timeout(Baud)`; the bytes
themselves were not printed.

Checked for bt-stage3-8 (`bt-stage3-8-sources.log`): the clock is as Linux and R11 run it. The
row is `gcc-sdm845.c:445` F(102400000, GPLL0_OUT_EVEN, 1, 128, 375): 300 MHz x 128/375; CFG
`0x2601` = pre-divider 1 (2h-1), source 6 (`gcc_parent_map_0`, `:113-117`), dual-edge M/N; N =
`~(n-m)` = `0xff08`, D = `~n` (2d clamped to [m, 2(n-m)]) = `0xfe88` (`clk-rcg2.c:396-446`). 32
clocks per bit below wrapper 2.5 (`qcom_geni_serial.c:75`, `:1292-1296`, `geni-se.h:297`); R11 always
32 (`msm_geni_serial.c:106`) and picks 102.4 MHz, divider 1, for 3.2 M (`:1869-1935`). The NVM's
tag 17 byte 2 is `0x11` = index 17 = 3.2 M, the byte we send. The one difference is time: Linux
holds RTS not ready for `usleep_range(1000, 10000)` after the command has left, then two
`set_termios` (`hci_qca.c:1351-1365`, `:1515`, `:1526`); Dross held it 2 ms. The controller answers
only when RTS is ready and at the rate its UART runs then; a controller still at 115200 after 2 ms
would give exactly framing errors and a break at 3.2 Mbaud. Not proven: the bytes were not kept.

Image bt-stage3-8 (`bt-stage3-image-8.json`): the settle after the baud command is 10 ms, Linux's
upper bound (qca-bt `BAUD_SETTLE_MS`). The host fake's controller now switches its UART 5 ms after
the command (unknown on the real chip) and its answer leaves at the rate it runs when RTS is
ready, so the start-up fails at the baud switch with 2 ms and passes with 10 ms. btcheck keeps
the bytes from the baud command on (up to 64, hex; bytes the kernel drops with a GP1 or parity
error never arrive) with the counters just before and after the 3.2 Mbaud line change; on a baud
timeout it sends the version query at 3.2 Mbaud and, unanswered, at 115200, and prints which
answers. `%bt-baud=115200` stops after the version ("baud stage skipped"; diagnostics only, the
patch would take 19 s at 115200). No kernel change; the write list is bt-stage3-6's.

Result, bt-stage3-8 (`bt-stage3-boot-8`): FAIL at the baud switch, controller silent. Version as in
bt-stage3-7. 3.2 Mbaud came 11903 us after the baud command's send (about 11.5 ms after it left);
no byte from the command on and no new error (framing 1 before and after the change, the one the
2400-baud `0xC0` gave). The version query then went unanswered at 3.2 Mbaud and at 115200, with no
byte and no error. At the failure CTS ready, RX high, pins cts/rts/tx/rx `0011` (RTS ready).

Checked for bt-stage3-9 (v6.12; R11; fetched with `target/phone-bt/fetch-ref9.sh`):
- The command is written raw: `qca_set_baudrate` queues the five bytes `01 48 FC 01 11` (type
  byte included) straight on `qca->txq` and calls `hci_uart_tx_wakeup`, outside `__hci_cmd_sync`
  and `qca_enqueue`, so no IBS byte can precede it; it waits for the queue, then
  `serdev_device_wait_until_sent` (100 ms bound), then `usleep_range(1000, 10000)` for WCN399x
  (`hci_qca.c:1321-1365`, `:1278-1283`, `:879-908`; `hci_serdev.c:57-86`).
- `hci_uart_set_flow_control(hu, true)` turns flow control off and clears RTS (serdev:
  `set_flow_control(!enable)`, `set_rts(!enable)`, `hci_ldisc.c:308-319`; `serdev-ttyport.c:181-193`;
  `qcom_geni_serial.c:229-244` writes manual RFR not ready); `false` turns both back on.
  `qca_set_speed` for WCN3990: flow off, `QCA_DROP_VENDOR_EVENT` set, the command, the host rate
  (`serdev_device_set_baudrate`, one `set_termios`), flow on (a second `set_termios`, then RTS),
  then up to 100 ms for the completion (`hci_qca.c:1464-1550`). `qca_check_speeds` only requires
  an init or operating speed for WCN399x (`:1440-1462`).
- The reply is required: `qca_recv_event` drops every event while the flag is set and completes on
  a vendor event, whenever it comes, before or after the host's rate change (`:1192-1215`). No
  completion in 100 ms is `-ETIMEDOUT`; `qca_setup` then powers the chip off and retries, up to
  three times (`:1536-1545`, `:1940-1943`, `:1990-2003`, `MAX_INIT_RETRIES` `:65`).
- Next is the patch download (`qca_uart_setup`, `btqca.c:733`): no second version query and
  no WCN3990-specific step after the switch. IBS stays disabled until setup succeeds, but the
  controller's wake indications are answered all along (`device_want_to_wakeup`, `:738-787`).
- `usleep_range` is an hrtimer programmed for its upper end; it ends earlier only if another
  interrupt runs the timer queue after the lower end (`kernel/time/timer.c:2802-2814`,
  `hrtimer.c:527`, `:1752`). On an idle CPU Linux therefore waits close to 10 ms.
- The port: v6.12 runs this UART in SE DMA mode (`qcom_geni_uart_pops`, `qcom_geni_serial.c:1620-1625`)
  and its `set_termios` changes the clock and words with the read running (`:1270-1394`); R11 stops
  the read, sets the clock, writes the words, writes manual RFR 0 under CRTSCTS and restarts the
  read, with no delay after the clock change (`msm_geni_serial.c:1938-2073`, `:1179-1243`,
  `:1096-1144`).

Differences found and changed for bt-stage3-9: Dross did not read the UART between the command and
the line change, and the line change's stop of the read dropped a stale last word from the RX FIFO
and cleared the error status without counting it. So a reply or garbage arriving in the wait left
no trace in bt-stage3-8, and could not end the wait as it would in Linux. Now qca-bt reads during
the wait (a vendor event there completes it), the kernel keeps the FIFO's bytes across a line
change and counts the errors it clears, and the kernel stops the read before reprogramming the RCG
(R11's order) and prints the RCG line after the change.

Root-cause candidates after bt-stage3-8, most likely first: (1) the controller's reply came during
the wait, at 3.2 Mbaud or 115200, and was lost unseen (above); it does not explain the unanswered
probes. (2) Our 3.2 Mbaud link is wrong in one or both directions: never measured on the phone;
explains the bt-stage3-7 garbage and the unanswered 3.2 Mbaud probe if the controller did switch.
(3) The controller stalls when its reply is held too long (2 ms gave bytes, 11.9 ms none, then
silence at both rates). (4) The 11.9 ms wait, outside Linux's window by the line change.

Image bt-stage3-9 (`bt-stage3-image-9.json`): the wait is `%bt-baud-wait-us` (1000-10000, default
10000, Linux's probable value; 2000 is bt-stage3-7's) measured on the microsecond clock from the
transmitter empty. btcheck prints the RTS pin when the command has left; samples RTS, RX pin and
CTS at every receive poll in the wait and after the change, as runs of RTS levels with their start
times; times UART_LINE; keeps up to 128 bytes from the command on with the first byte's time from
the change; prints the error deltas from the command to the change and from the change to the end;
on a baud timeout reads 100 ms more, then sends the version query at 3.2 Mbaud and at 115200 and
prints both. `%bt-loopback=1` (off) also times 96 bytes through the internal loopback at 115200 and
3.2 Mbaud (8333 and 300 us expected), which measures candidate (2) without the chip.

Result, bt-stage3-9 (`bt-stage3-boot-9`, 10 ms; `bt-stage3-boot-9-wait2000`, 2 ms, same image with
`%bt-baud-wait-us=2000`): THE 3.2 MBAUD LINK WORKS; both FAIL at the baud switch. With 2 ms, 3.2
Mbaud came 2489 us after the command's send (UART_LINE 339 us) and 14 bytes followed the command:
`01 20` 28 us after the send, then at 3.2 Mbaud `04 ff 02 92 01` (vendor event, baud reply type
0x92) and `04 0e 04 01 00 00 00` (Command Complete, opcode 0x0000). The version query at 3.2 Mbaud
was answered (`04 ff 0e .. 40` then `04 0e 04 ..`: the controller follows its version reply with a
Command Complete), at 115200 not. With 10 ms only `01 20`, then nothing at either rate. Why start-up
rejected the 2 ms reply: btcheck took the version reply and moved on while that Command Complete
was still arriving, and the line change for the baud command (RTS not ready) cut it after
`04 0e 04` (inferred: `01 20` is probably its next byte `01` and a byte cut mid-way; the first bytes
were read before the capture began). The receiver kept `04 0e 04` as an unfinished event, took
`01 20 04 ff` as its four parameters, rejected `02 92 01 04 0e` as an over-long ACL header and never
saw the vendor event: the host reproduces this exactly (qca-bt
`the_phones_baud_switch_stream_reaches_hci_ready` fails on fd03cea6 with `Timeout(Baud)`). Linux
keeps a partial packet across reads too (hci_h4.c:154-274), so the same leftover would lose the
reply there. So 2 ms is the wait; why 10 ms loses the reply (also bt-stage3-8) is not known: the
controller may drop a reply held too long.

Image bt-stage3-10 (`bt-stage3-image-10.json`, host checks `bt-stage3-10-*.log`, sources from
`bt-stage3-10-fetch-ref.sh`): kernel, device tree and init byte-identical to bt-stage3-9, so no
write-list change. qca-bt: the start-up waits up to 10 ms for the version's Command Complete, and
before the baud command drops whatever is left of earlier answers, an unfinished event included;
every event in the baud window is dropped and a vendor event ends it (`qca_recv_event`,
hci_qca.c:1197-1215); the H4 receiver skips junk one byte at a time and counts it, instead of
failing the read as Linux does (`-EILSEQ`, hci_h4.c:176-193; `qca_recv` drops the rest of the read,
hci_qca.c:1266-1273), and during start-up takes only Command Complete, Command Status, Hardware
Error and vendor events up to 64 bytes, a whole event inside an unfinished one winning; while a
segment answer is awaited a vendor event of another type is dropped; the default wait is 2000 us
and init.conf says so. btcheck prints one baud line on success and the looks and traces only on
failure; UART errors at the power bytes and the switch no longer fail the run. The fake controller
now sends the phone's reply bytes and can cut the version's Command Complete, add line-change junk,
add junk before every reply and drop a reply held too long. Expected on success: "3.2 Mbaud ~2000
us after the baud command left, patch N us after that; dropped S stale, J junk bytes; errors ...",
the timings line (patch 896 segments, nvm 20), the HCI and LE buffer lines, "HCI ready N ms after
the first UART byte", the ibs/skip counters, "shutdown: pre-shutdown answered, power-off byte sent",
the UART counters and "stage 3 PASS".

Result, bt-stage3-10 (`bt-stage3-boot-10`, lease oneplus6 #49): STAGE 3 PASS. Baud switch 15 ms (3.2
Mbaud 2028 us after the baud command left, no stale or junk byte, no error at the switch); patch 896
segments in 947 ms; NVM 20 segments in 29 ms; reset 112 ms; `HCI 9 rev 0000, LMP 9 sub 02be,
manufacturer 001d`; LE ACL 251 bytes x 16; HCI ready 1227 ms after the first UART byte; IBS sent
wake 1, got ack 1; 383 bytes in, none skipped; pre-shutdown answered, power-off byte sent; UART
framing 4 (all at the power bytes and the switch), no overrun, break or parity error; clean
shutdown, ADB back after 41 s.

Clean-up after the pass (image bt-final-1, `bt-final-image-1.json`, host checks
`bt-final-1-*.log`), as AGENTS.md asks for options without a continuing use:
- The baud wait is fixed at 2000 us (qca-bt `BAUD_SETTLE_US`); `%bt-baud-wait-us` is gone. 2 ms
  works and 10 ms did not; Linux allows 1-10 ms.
- `%bt-baud=115200` (diagnostic only) and `%bt-loopback` are gone, with UART_LINE's loopback
  operand and `qcom_geni::uart::Port::set_loopback`. The loopback register is still written 0 at
  each line change, as Linux's `set_termios` does.
- btcheck keeps one failure report: the step and error, the receiver's dropped bytes, the last
  refused call, the line where start-up stopped (CTS/RX, the four pad levels, transmitter state,
  bytes in, error counters) and the bytes received (up to 128; from the baud command on once it
  was sent) with the baud command's and the switch's times and the errors since. Gone: the four
  looks around the power bytes, the TX pin samples, the version-wait and RTS run traces, the 100
  ms linger and the rate probes after a baud timeout.
- The kernel prints one attach line on success; the inventory, pin words and RCG values only on
  a refusal. The profile 8 vote line is gone (qcom_power prints the held profile).
  `SE_UART_IO_MACRO_CTRL` is no longer read. UART_SEND still returns the pad levels, which the
  failure report uses.
- btcheck no longer prefixes its lines (the kernel adds `btcheck: `).

Expected console on success: `bt-uart: engine 6 attached: fw 202, wrapper 10010000, FIFO 32
words, DFS off; pins to qup6 1->4 1->5 3->7 1->4`, then from btcheck the version, the 3.2 Mbaud
line, the timings, the HCI and LE ACL lines, HCI ready, the ibs/rx line, shutdown, the UART
counters and `stage 3 PASS`.

Checked against the sources for bt-stage3-4 (v6.12; R11; stock overlay entry 5):
- Rails. v6.12 asks vddio S4A (fixed, always on), vddxo L7A, vddrf L17A, vddch0 L25A, loads 15,
  80, 300 and 450 mA (`sdm845-oneplus-common.dtsi:730-733`, `hci_qca.c:2047-2056`). Stock asks, in
  this order, S3A 1352, S5A 2040, L7A 1800, L17A 1304, L25A 3312 mV, each set voltage, load 1 uA
  ("LPM/PFM"), enable (`entry-09.dts:3115-3133`; R11 `sdm845-mtp.dtsi:23-42`,
  `bluetooth-power.c:88-126`, `:260-301`). S5A is L7A's input (`sdm845-oneplus-common.dtsi:191`) and
  is on under v6.12 through always-on L14A; under Dross, Wi-Fi runs with L7A and no S5A vote
  (`wlan-modeon-1`), so S5A is on. Not added.
- Nothing waits for Wi-Fi or the modem: `hci_qca.c` has no such dependency and v6.12's
  power sequencer covers only QCA6390/WCN6855/WCN7850 (`pwrseq-qcom-wcn.c:328-336`); stock
  `bluetooth-power.c` touches cnss only for a sysfs file under `CONFIG_CNSS_PCI` (`:32-34`,
  `:376-401`), which the phone's kernel lacks.
- Timing matches: 0xC0, 1-10 ms (Dross 10), 0xFC, 100 ms, reopen (`hci_qca.c:1382-1416`,
  `:1711-1781`). Two differences: v6.12 turns flow control back on (RTS asserted) right after each
  power byte has left, so RTS is asserted during both settles (`hci_qca.c:1408-1414`;
  `hci_ldisc.c:316-319`); Dross keeps RTS deasserted until the reopen. And v6.12 waits up to 10 s
  for the version reply (`btqca.c:40-41`, `HCI_INIT_TIMEOUT`); btcheck waits 1 s.

### Stage 4: first contact (3 boots). Done

Result: `results/oneplus-6/bluetooth-20261112/bt-stage3-boot-7`: version reply 104 ms after 0xFC,
product `0x0000000a`, ROM `0x0201`, the patch header's values.

Purpose: rails, power bytes, version. Still 115200 only.

Exit: 10 of 10 RPMh votes acknowledged (voltage, mode and enable for three rails; `rfclka2`); version event
received; product and ROM build equal the
patch header's `0x000a` and `0x0201`; time from `0xFC` to the reply printed. On silence the
checker prints CTS and RX levels before and after the pulse, which separates "chip not started"
from "UART not hearing".

### Stage 5: firmware (4 working boots, then 10 acceptance boots). Done

Result: `results/oneplus-6/bluetooth-20261112/bt-stage3-boot-10` (stage 3 notes). The 10 boots in a
row of done item 1 are still to run, with image bt-final-1.

Purpose: baud switch, patch, configuration, reset, standard HCI.

Exit per boot: reply to the baud switch seen at the new rate; last patch segment result 0; 20 of
20 configuration replies; `HCI_Reset` complete; `Read_Local_Version` and `LE_Read_Buffer_Size`
printed (HCI version, manufacturer, LE packet length and count); total time; zero overruns. Done
item 1 is 10 of these in a row. Before reset the checker sends `HCI_Reset` and the power-off byte
so the chip is idle when Android boots.

### Stage 6: passive scan (5 boots, can share the acceptance boots)

Purpose: first use of the radio, receive only. Set event masks, passive scan (type 0), duplicate
filter off, 5 s, disable.

Exit: the done-item-2 line. If the known peer is missing with reports present, the peer is the
problem; with zero reports in a room that has devices, the radio or its clock is.

Built for image bt-discover-1 (not yet booted): btcheck stage 4, the Bluetooth owner
(`dross/user/bt-owner`). After the stage 3 start-up it runs the shared service of
`dross/user/bluetooth-control` (from the M2 lane, #2051): `HostBackend` over bt-host on the qca-bt
link, configured for a passive LE-only discovery (`HostBackend::with_discovery`; the default is an
active scan and an inquiry). Through the service: power on (bt-host's start-up, a random static
address from the kernel's entropy), one Discover of 5 s, SetPower(false); then the stage 3
shutdown. The link passes only start-up, event-mask, random-address and passive-scan commands;
anything else fails the run. It prints advertising reports, distinct devices and RSSI
min/median/max over the reports; zero reports fails. From bt-discover-3 the counts are
discovery's own (bt-host's `DiscoveryComplete`, passed on by `Notice::Discovered`): reports taken
from scan enable to disable, and an RSSI histogram of 5 dB bins from -100 to -20 dBm with one bin
below and one above, exact minimum and maximum, the median as its bin's lower edge (not below
the minimum). bt-discover-1 and -2 counted reports at the link and took RSSI per device. The
known-peer check is not built: the image holds no peer address.

Result, bt-discover-3 (`bt-discover-3-boot`, lease oneplus6 #55): STAGE 4 PASS. Patch 896 segments
in 950 ms; HCI ready 1231 ms; scan 5002 ms, passive: 154 advertising reports, 25 devices, RSSI per
report -97/-90/-41 dBm; power off idle; UART framing 4, no overrun; ADB back after 41 s.

**Serving through the broker (btcheck stage 5, image bt-broker-1).** The owner stays inside
btcheck, the process that holds power profile 8 and the UART lease: a separate `btd` would need
the link handed across processes, and a finite boot gains nothing from it. Stage 5 registers
`bluetooth/control` on its `services` grant (a broker admin connection) before it touches the
chip, runs the stage 3 start-up, then `bt_owner::Serve`: the service of
`dross/user/bluetooth-control` over bt-host on the receive-only link, answered with `Server::poll`
from the owner's loop as wifi-control's server is. The host starts with the radio off (reset and
start-up, no random address). Another process, `bluetooth-control-check %mode=counts` (packed as
`btclient`, with a view whose rule is `bluetooth/control:bluetooth`), drives it with
`counts::run`: Describe until ready, Status, SetPower(true) (start-up again and a random static
address), one Discover read to its end, Pair and Connect with a made-up address, SetPower(false).
It prints counts and RSSI per device only, then `PASS` or `FAIL at STEP`.

Refusals on the phone, at two levels: the backend (`bt_owner::Phone`) answers Pair, Confirm,
Connect and Disconnect with Denied before bt-host sees them, and describes only discover and
power; no request selects an active scan, as the discovery configuration is the owner's
(passive, LE only). Under it the link passes only start-up, event masks, the random address and
passive scan parameters; any other command (active scan parameters, inquiry, a connection,
advertising) or ACL data is refused and ends the run at "receive-only rule".

The session ends when the client has discovered, powered off and gone; or 8.5 s after the first
UART byte (`SESSION_MS`), when the owner powers off itself (up to 1 s) and the run fails at
"client". Then the stage 3 shutdown (pre-shutdown command, power-off byte). Stage 5 passes only
if the client's pair and connect were both refused. init.conf:

```text
check-timeout 12000
channel btadmin
channel btview
broker @btadmin=admin/bluetooth @btview=view/check %rules/check=bluetooth/control:bluetooth
native btclient @btview=view %mode=counts
native-check btcheck 0 @btadmin=services @resource/qcom-bt-power=resource/qcom-bt-power @module/crbtfw21=firmware/crbtfw21 @module/crnv21=firmware/crnv21 %btcheck-stage=5 %bt-patch-bytes=217676 %bt-nvm-bytes=4619
sleep 1000
reboot
```

init waits for btcheck (the owner), not for the client, so the chip is shut down before
`reboot`. Worst case: about 0.3 s before the first UART byte, 8.5 s of session, 1 s forced
power-off, 2 s shutdown bound, 1 s sleep: under 13 s, inside the 15 s probe watchdog. The
expected run is about 7 s. Host tests (`dross/user/bt-owner`): the client's session through
the protocol codec and the server's dispatch (`server::answer`, what `Server::poll` sends) against
qca-bt's fake chip and scripted controller; the refusals of pairing and connections; active
scanning and inquiry refused at the link; a client that leaves the radio on; and that neither
side's output holds an address or a name.

### Acceptance runs (done items 1 and 2; image bt-accept-1)

One image, booted again and again unattended: btcheck stage 4 (start-up, the owner's own passive
scan of 5 s, power off, shutdown), whose last two btcheck lines are the result, each short
enough for one console row with the prefix:

```text
btcheck: BT-ACCEPT PASS ready=NNNNms reports=R devices=D
btcheck: BT-ACCEPT rssi=A/B/C overrun=0 framing=F
```

or `btcheck: BT-ACCEPT FAIL at STEP` (a start-up step, `no advertising report`, `random address`,
`scan`, `scan time`, `host`, `link`, `receive-only rule`, `power off`, `time`, `uart errors`,
`shutdown`, `ready`, `overrun`, `uart counters`); before the UART is attached a failure prints
`btcheck: stage 4 FAIL at firmware|power|attach` instead. `ready` is the time from the first UART byte to
HCI ready; `rssi` is per report, minimum/median (to 5 dB)/maximum, or `none`; `framing` counts the
framing errors since attach, which come at the power bytes and the baud switch (4 in
bt-discover-3); an error after the baud reply fails the run as `uart errors`.

How to run (coordinator, under the `oneplus6` lease): boot `bt-accept-1/dross-enchilada.img` as
bt-discover-3 was, keep the last console frame and `return.json`, wait for authorized ADB, repeat.
Record each boot as `bt-accept-1-boot-N` with the two lines read off the frame. Stop at the first
FAIL and keep that frame. A boot takes about 9 s on the phone and ADB returns about 41 s after
the send.

Acceptance:
- Done item 1: 10 boots in a row with `BT-ACCEPT PASS` and `ready` under 3000 ms.
- Done item 2: 5 of those in a row (the same boots) with `reports` at least 1 and the `devices`
  and `rssi` values present. "Known peer seen" stays open: the image holds no peer address.
- Done item 4 for these boots: `overrun=0` on every boot, no `uart errors` failure, and the
  `ibs ... rx N bytes, 0 skipped` line above (bytes the receiver dropped).
- ADB returns after every boot. Bluetooth under Android (done item 5) is checked once after the
  batch, with the user's permission (stage 0).

Entropy across boots of one image. `build_enchilada.py` packs a fresh 32-byte `entropy.seed` per
build, but on this phone the kernel takes the boot loader's `/chosen/rng-seed` first and erases
the bundled seed (`random: firmware seed` on enchilada boots:
`results/oneplus-6/main-landing-1/enchilada-console-1.log:7`; `kernel/src/random.rs`,
`platform/fdt/boot.rs` `tree`). So each boot is seeded by the loader, not by the image. And the
only randomness the run uses is the random static address, which a passive scan never sends: had
the loader given no seed, the repeated address would still never leave the phone. So the batch
reuses one image. Not checked per boot: the `random:` line scrolls off the frame, and the seed's
freshness is the loader's.

### The long-lived owner (btd; image bt-shell-1, not yet booted)

For a phone shell session, so a Settings panel can turn Bluetooth on and off and scan through
`bluetooth/control`. One process, **btd** (`dross/user/phone-btd`, binary
`phone-btd`), serves the service for the whole session; `bt_owner::radio` is its owner.
It reuses what stage 5 tested on the phone: btcheck's UART port (now
`dross/user/phone-btd/src/phone.rs`, which btcheck includes), qca-bt's start-up and shutdown,
`bt_owner::Phone` (bt-host over the receive-only `PhoneLink`, passive LE-only discovery, Denied
pairing and connections) and bluetooth-control's server. What is new is the power cycle:

- **Bluetooth on** (SetPower(true)): qca-bt's whole start-up (power-off and power-on bytes,
  version, baud switch, patch and NVM download, `HCI_Reset`), then bt-host's start-up and a fresh
  random static address. Status shows On at HCI ready. The NVM file gets a fresh copy each time,
  as start-up edits it in place.
- **Bluetooth off** (SetPower(false)): bt-host's reset when the host is idle (a running scan is
  instead cut short by the next step), then qca-bt's shutdown: the pre-shutdown command and the
  power-off byte. Status shows Off once the byte has left. The rails stay voted (no off-vote).
- A start-up failure, a host that stops answering, a link error or a refused command ends in the
  shutdown with Bluetooth off; the next SetPower(true) tries again.
- **Hardware at the first power-on.** btd registers the service at once and starts with
  Bluetooth off, but takes power profile 8 and `UART_ATTACH` only when a client first asks for
  power; from then it holds both to the session's end. Before that it touches nothing (no rails
  voted when Bluetooth is never used), and its acquisition stays clear of the session's own at
  start-up: dwc3d does not ask again when its acquisition meets another (Busy), so a concurrent
  btd acquisition could stop the console and with it the USB session. If the profile or the UART
  cannot be had, the service stays, described as unavailable.
- **Session end:** `%session-ms` after btd starts it powers the controller off, prints the UART
  counters and `btd: session PASS on=N off=N scans=S framing=F` (or `session FAIL at STEP ...`),
  writes `done` on its `done` channel and exits.

**Watchdog.** Power profile 8's acquisition borrows the probe guard for 5 s (`Kind::Power(8)`),
once, and needs 6 s left on it; the held lease and the UART steps borrow nothing, so the lease
lasts across watchdog windows. In a session the boot stays up because dwc3d's USB session steps
(every 500 ms) pet while the host's frames move (`qcom_watchdog_runtime.rs`, `usb_session_step`).
One kernel change: an acquisition whose guard borrow meets another guarded operation in flight
(a USB session step, a touch poll) used to quarantine the whole power coordinator (and keep the
acquisition gate), which in a shell session would end touch and the console too. It is now
refused ShouldWait with nothing armed or written, as touch and USB steps already treat Busy
(`qcom_power.rs` `acquire`; check-kernel-power.py `bt-guard-busy`, which failed before the
change). btd asks again for up to 3 s.

**Starting it in the shell session** (`phone/shell_image.py` on `oscar/phone-shell`): pack the
modules `btd` (`phone-btd` through `rv64/module.py`), `crbtfw21` and `crnv21` (the verified
files, section 4) and `serviced` (`-p dross-serviced --bin serviced`, the broker), and add to the
configuration, after `dwc3d`:

```text
channel btadmin
channel btdone
channel btui
broker @btadmin=admin/bluetooth @btui=view/bluetooth %rules/bluetooth=bluetooth/control:bluetooth
native btd @btadmin=services @btdone=done @resource/qcom-bt-power=resource/qcom-bt-power @module/crbtfw21=firmware/crbtfw21 @module/crnv21=firmware/crnv21 %bt-patch-bytes=217676 %bt-nvm-bytes=4619 %session-ms=SESSION_MS
```

and `wait btdone 5000` after `wait usbdone ...`, before `reboot` (btd is long done by then; the
line records that it powered the controller off). The Settings panel's process gets
`@btui=view` and connects with `oscar_bluetooth_control::client` (`directory::Client::connect`
to `bluetooth/control`, protocol `PROTOCOL_BLUETOOTH_CONTROL`), as `bluetooth-control-check`
does. It should show Bluetooth as unavailable when Describe says so, Off/On from Status, and
offer only discovery and power (the operations Describe lists). Device lists hold nearby
devices' addresses and names: show them on screen only, never log them.

**Test image bt-shell-1** (`results/oneplus-6/bluetooth-20261112/bt-shell-1-capture.py`): the
shell session's mechanism without the shell (the shell is not on main): dwc3d as the USB console
holding a USB session (`--probe-watchdog --usb-session-ms 40000`), btd, and two runs of
`bluetooth-control-check %mode=counts` (packed as `btclient`) 5 s apart:

```text
check-timeout 20000
channel usbdone
channel btdone
channel btadmin
channel btview1
channel btview2
broker @btadmin=admin/bluetooth @btview1=view/first %rules/first=bluetooth/control:bluetooth @btview2=view/second %rules/second=bluetooth/control:bluetooth
native dwc3d @usbdone=done USB-GRANTS %usb-until-ms=27000 %usb-session-ms=40000
native btd @btadmin=services @btdone=done @resource/qcom-bt-power=resource/qcom-bt-power @module/crbtfw21=firmware/crbtfw21 @module/crnv21=firmware/crnv21 %bt-patch-bytes=217676 %bt-nvm-bytes=4619 %session-ms=24000
sleep 2000
native-check btclient 0 @btview1=view %mode=counts
sleep 5000
native-check btclient 0 @btview2=view %mode=counts
wait btdone 20000
wait usbdone 15000
sleep 300
reboot
```

(USB-GRANTS: dwc3d's grants as `user/dwc3d/tools/capture-console-image.py` and the shell give
them.) The 2 s before the first client keep btd's acquisition clear of dwc3d's. Each client:
Describe, Status (Off), SetPower(true) (the whole start-up), one 5 s passive Discover, Pair and
Connect refused, SetPower(false) (the shutdown). The boot lasts about 27 s, so the phone must be
on a USB host that enumerates it (the session pets only while the host's frames move); without
one the watchdog resets the phone about 18 s in. Expected console, in order (values vary with
the room; btclient prints its lines after its power-off):

```text
btd: serving bluetooth/control for 24 s; Bluetooth off
qcom-power: profile8 held, epoch1, 14 RPMh acknowledgements
bt-uart: engine 6 attached: fw 202, wrapper 10010000, FIFO 32 words, DFS off; pins to qup6 ...
btd: version product 0000000a patch 0001 rom 0201 soc 40010214
btd: start-up: patch 896 segments in ~950 ms, nvm 20 in ~30 ms, reset ~110 ms
btd: HCI 9 rev 0000, LMP 9 sub 02be, manufacturer 001d
btd: LE ACL 251 bytes x 16
btd: power on: HCI ready ~1230 ms after the first UART byte
btd: scan ~5000 ms, passive: R advertising reports, D devices, RSSI per report ... dBm (median to 5 dB)
btd: power off: pre-shutdown answered, power-off byte sent
btd: uart overrun 0 framing F break 0 parity 0
btclient: backend QualcommWcn3990 ready, ops 0x9, transports 0x1
btclient: power Off, on after ~1300-1600 ms
btclient: scan ~5000 ms: D LE, 0 BR/EDR devices
btclient: RSSI per device min/median/max a/b/c dBm
btclient: pair and connect refused: Denied, Denied
btclient: power off after ~50 ms
btclient: PASS
init: btclient exited with Ok(0)
btd: start-up: ...                       (the second client, 5 s later: the same without the
btd: power on: HCI ready ~1230 ms ...     version, HCI and LE ACL lines; "on after ~1250 ms")
...
btclient: PASS
btd: session over: Bluetooth off
btd: denied 4 pair and connect requests
btd: HCI ready at most ~1235 ms after the first UART byte, 2 power-ons
btd: session PASS on=2 off=2 scans=2 framing=F
init: wait btdone 20000: Ok("done")
init: wait usbdone 15000: Ok("done")
init: all checks passed
```

Failures: `btd: session FAIL at STEP on=N off=M scans=S` (power, time, files, a start-up step,
host, link, receive-only rule, random address, no advertising report, scan, uart errors, power
off, shutdown, overrun, uart counters) and `btclient: FAIL at STEP` (as stage 5). The first
power-on includes the acquisition; the client allows 2 s from SetPower(true) to On.

Host tests (`dross/user/bt-owner`, `src/tests/radio.rs`), against qca-bt's fake chip and the
scripted room, clients through the codec and the server's dispatch: two counts sessions with a
pause, each power-on the whole start-up and each power-off the shutdown, the controller
unpowered and the UART quiet between; five on/off cycles; off during a start-up and during a
scan; Pair, Confirm, Connect and Disconnect Denied with Bluetooth on or off; an active scan and
an inquiry refused at the link (Bluetooth goes off); the session's end with Bluetooth on and
scanning (powered off, power-on refused after); a controller that never answers (powered off,
tried again); a session that never powers on (nothing touched) and a refused acquisition
(unavailable); no address or name in any line.

### Stage 7: connect and read (5 boots). First transmission; needs the user's go-ahead

Purpose: the end-to-end goal. Set a random static address; create a connection to the known
peer's address with own-address type random; on connection complete exchange MTU, read the agreed
characteristic by UUID, compare with the per-run value packed into the image, disconnect.

The peer is a device the user names. If none is at hand, a lab machine running a small GATT
server (BlueZ `btgatt-server`, or a CoreBluetooth peripheral on a Mac) serves a characteristic
whose value the test script sets before each boot.

Exit: the done-item-3 line on 5 boots in a row, and the peer's own log showing one read per boot.

## 8. Tests and evidence

| Level | What | Command or tool |
|---|---|---|
| Host unit | UART register model, refusals, counters | `cargo test -p qcom-geni --lib` (from `driver/`) |
| Host unit | Start-up against the fake controller, IBS, TLV | `cargo test --manifest-path driver/qca-bt/Cargo.toml` |
| Host unit | HCI, L2CAP, ATT against scripted traces | `cargo test --manifest-path driver/bt-host/Cargo.toml` |
| Host unit | The owner, alone and served to a client through the codec; the long-lived owner's power cycles; refusals; no address or name in output | `cargo test --manifest-path dross/user/bt-owner/Cargo.toml` |
| Source comparison | Segments and configuration edit vs pinned Linux C | `python3 driver/qca-bt/tools/check-source.py` |
| Cross build | All three crates, `btcheck` and `btd` | `cargo build --release --target aarch64-unknown-none` |
| Kernel host harness | New profile in the power coordinator: missing metadata, partial acknowledgement, quarantine | extend `dross/user/qcom-platform/tools/check-kernel-power.py` |
| Phone | Stages 2-7 | `build_enchilada.py --config ... --module ... --probe-watchdog`, then `record_boot.py` under the `oneplus6` lease |
| Android | Stage 0, and Bluetooth still works after each batch | adb with the host-side filter |

Each phone run records, in its own directory under `results/oneplus-6/bluetooth-DATE/`: source
SHA, image SHA-256, firmware SHA-256s, gpuq lease, the console frame, `observations.json` with
the printed lines, UART error counters, timings, and `return.json` (ADB return time). Scan runs
record counts and signal strength only. No run records an address, a device name or advertising
data, and the frame is checked for that before it is kept.

## 9. Working alongside other work

- **Provides:** GENI UART as a bus (`uart.rs` and the link syscalls). No other plan needs it yet.
- **Depends on:** nothing unbuilt for stages 0-7. Not on the modem link, SPMI, TLMM interrupts or
  USB. A longer session (the #2035 watchdog rule, or the USB device plan's shell) is needed only
  for the keyboard follow-up.
- **Shared files:** `qcom_power.rs` (profile registration; #2020 edits it often),
  `dross/abi/src/lib.rs` (syscall numbers), `driver/qcom-geni/` (touch and the battery plan's I2C
  service live there; `uart.rs` only adds, and reuses `reg`), `wlan.rs` (the L25A value).
  Agree each with #2020 before writing.
- **Wi-Fi at the same time:** stages 2-7 run without the modem and Wi-Fi. One combined boot
  (Wi-Fi to firmware-ready, then Bluetooth scan) belongs after both work alone, to check the
  shared rails; coexistence behaviour is for #2020 and this task to look at then.
- **Phone time:** six batches of 2-10 boots; each batch is one lease. Stage 0 needs the lease
  but no boot.
- **Landing:** branch from `webb3/f84ee13a41`; #2020 merges. Order: `uart.rs` and host crates
  (no hardware effect), then the kernel profile and syscalls with stage 2-3 evidence, then
  `btcheck` with stage 4-7 evidence.

## 10. Risks and decisions

| Risk | How it shows | What separates it from the alternatives | Response |
|---|---|---|---|
| Engine clock cannot reach 102.4 MHz | Stage 2 bank list lacks it; or stage 3 timing is off | Stage 3 transmit time measures the real rate | Fallback rate from section 6 (b); record the measured download time. Stage 2: DFS off, so the kernel programs the 102.4 MHz row itself (path c); the rate is read back after the write |
| Engine 6 has no UART firmware at hand-off | Stage 2 protocol field is not 2 | Direct read | Stop and replan (engine firmware loading from `qupfw`) |
| Pins not routed at hand-off | Stage 2 shows another function | Direct read | Fixed pin writes with stock's values in the profile. Stage 2: all four pins are GPIO function 0; the writes are needed |
| Chip silent after the power byte | Stage 4 no version event | CTS/RX levels before and after; from bt-stage3-5 the pad levels of all four pins, TX pin samples during each power byte, RX/RTS samples during the version wait | Done: `rfclka2` (bt-stage3-4, no change), RTS asserted during the settles and a 3 s wait (bt-stage3-5; RTS pin still high), the read started with `UART_PARAM_RFR_OPEN` and restarted after each line change (bt-stage3-6). Then by what bt-stage3-6 shows: RTS pin still high under flow: one boot with manual RFR ready (`0x80000001`, `UART_MANUAL_RFR_EN | UART_RFR_READY`, v6.12 `qcom_geni_serial.c:64-66`) in the version wait, which separates the engine's automatic RFR from the pin path (GPIO46 function and pull, IO macro); RTS low but no byte (RX never low): S5A 2040 mV (stock's value), then the 2400-baud byte timing |
| Automatic RTS does not hold the chip off | Overrun counter non-zero in stage 5/6 | Counter is zero with a fast reader, non-zero with a slow one | Interrupt-driven receive into a kernel ring |
| Baud switch races | Stage 5 no reply at the new rate | Fake reproduces by delaying the switch; on the phone, vary only the wait within Linux's 1-10 ms | Fix the order; never retry in the same boot. bt-stage3-7 (2 ms): framing error and break, no reply; bt-stage3-8 (11.9 ms): no byte, no answer at either rate after; bt-stage3-9 reads during the wait, keeps bytes across the line change, traces RTS, and the wait is `%bt-baud-wait-us`. bt-stage3-9: 2 ms brings the reply at 3.2 Mbaud, 10 ms loses it; the reply was then lost to a leftover partial event. bt-stage3-10: 2 ms default, the start-up waits for the version's Command Complete, drops leftovers before the command and skips junk: PASS. The wait is now fixed at 2 ms |
| IBS state lost | Commands time out after an idle gap | Count of `0xFE`/`0xFD` seen vs sent | Fix the state machine against the fake |
| Rail word conflict with Wi-Fi | Ledger refuses the profile at boot | Kernel prints which word | One agreed L25A value (decision below) |
| Scan output leaks private data | An address or name on screen | Review of the checker's print paths; frame check | Counts only; treat a leak as a failed run and delete the frame |
| Controller state disturbs Android | Bluetooth fails under Android after a batch | Stage 0 check repeated | Reset and power-off byte before reboot; rails return at reset |

Answered by stage 2 (section 4): DFS is off and every bank reads 19.2 MHz; wrapper version
`0x10010000` (32 clocks per bit), FIFOs 32 words; the pins are not routed to `qup6`.

Open questions for the task (all unconfirmed here): whether loopback drives the TX pin;
whether `rfclka2` or S5A must be voted (bt-stage3-4 tests `rfclka2`); what Android's `dumpsys` and log show; where stock keeps
the phone's public address; whether the Wi-Fi firmware expects coexistence configuration.

Decisions that are the user's:

1. Switching Bluetooth off and on under Android in stage 0.
2. The go-ahead for stage 7, the first transmission, and which device is the known peer.
3. L25A at 3312 mV for both radios before stage 7 (recommended), with #2020.
4. Whether Dross may later use the phone's factory Bluetooth address. This plan does not.
5. What comes after: the LE keyboard, or nothing until a persistent session exists.

## 11. Reference

GENI UART registers (engine base `0x00898000`; v6.12 `qcom_geni_serial.c:27-66`, `geni-se.h`):

| Offset | Name | Use |
|---|---|---|
| `0x40` | status | bit 0 main command active, bit 12 secondary active |
| `0x48`, `0x4c` | main, secondary clock | bit 0 enable, bits 15:4 divider |
| `0x68` | firmware revision | bits 15:8 protocol; UART is 2 |
| `0x7c` | clock select | bits 2:0 DFS bank |
| `0x22c` | loopback | 3 = RX/TX and CTS/RTS looped |
| `0x25c` | TX config | bit 1 set = ignore CTS |
| `0x268`, `0x28c` | TX, RX word length | 8 |
| `0x26c` | TX stop bits | 0 = one |
| `0x270` | TX length | bytes in this transmit command |
| `0x294` | RX stale count | Linux: 160 bit times |
| `0x2ac` | manual RTS | bit 31 manual, bit 1 not ready; 0 = automatic |
| `0x600`, `0x630` | main, secondary command | opcode 1 in bits 31:27 = start TX, start RX |
| `0x610`/`0x614`/`0x618` | main interrupt status/enable/clear | bit 0 done, bit 30 TX watermark |
| `0x640`/`0x644`/`0x648` | secondary status/enable/clear | bit 25 overrun, 26 RX watermark, 27 RX last, 9-12 parity/break |
| `0x700`, `0x780` | TX, RX FIFO | 4 bytes per word |
| `0x800`, `0x804` | TX, RX FIFO status | RX: bits 24:0 words, bit 31 last, bits 30:28 valid bytes in last word |
| `0x80c`, `0x810`, `0x814` | TX, RX, RTS watermarks | Linux: 2, 2, depth minus 2 |
| `0x908` | line inputs | bit 1 CTS level, bit 0 RX level |
| `0xe24`, `0xe28` | hardware parameters | bits 21:16 FIFO depth (TX, RX) |

Clock (GCC base `0x00100000`; v6.12 `gcc-sdm845.c`, `clk-rcg2.c:52-57`): vote `0x5200c` bits 6,
7, 16; halts `0x17004`, `0x17008`, `0x17750`; rate generator `0x17754`; DFS control `+0x14` (bit
0 on, bits 4:1 current level); banks `+0x1c`, `+0x5c`, `+0x9c`, each `+4 x level`. Dividers at 32
clocks per bit: 2400 = 7.3728 MHz / 96; 115200 = 7.3728 MHz / 2; 3.2 M = 102.4 MHz / 1.

Qualcomm vendor protocol (v6.12 `btqca.h`):

| Item | Value |
|---|---|
| Power on, power off byte | `0xFC`, `0xC0` |
| Vendor command opcode | `0xFC00`; first byte `0x19` version, `0x1E` segment |
| Version reply | vendor event, bytes `00 02`, then product u32, patch u16, ROM u16, SoC id u32 |
| Segment reply | vendor event, bytes `00 04`, result u8 |
| Baud command | opcode `0xFC48`, one byte: 0 = 115200, 10 = 921600, 14 = 3 M, 17 = 3.2 M |
| Baud reply type | `0x92` |
| Segment size | at most 243 bytes |
| Configuration tags | 2 address, 17 HCI transport (byte 0 bit 7 IBS, byte 2 baud), 27 deep sleep |
| Pre-shutdown command | `0xFC08` |
| IBS bytes | `0xFE` sleep, `0xFD` wake, `0xFC` wake acknowledged (`hci_qca.c:44-46`) |

HCI, L2CAP and ATT values used (v6.12 `include/net/bluetooth/hci.h`, `l2cap.h`; BlueZ 5.79
`src/shared/att-types.h`): packet types 1 command, 2 ACL, 4 event. Commands: Reset `0x0c03`,
Set_Event_Mask `0x0c01`, Read_Local_Version `0x1001`, Read_Buffer_Size `0x1005`, Read_BD_ADDR
`0x1009`, Disconnect `0x0406`, LE_Set_Event_Mask `0x2001`, LE_Read_Buffer_Size `0x2002`,
LE_Set_Random_Address `0x2005`, LE_Set_Scan_Parameters `0x200b` (type 0 passive),
LE_Set_Scan_Enable `0x200c`, LE_Create_Connection `0x200d`, LE_Create_Connection_Cancel `0x200e`.
Events: `0x05` disconnect complete, `0x0e` command complete, `0x0f` command status, `0x10`
hardware error, `0x13` completed packets, `0x3e` LE meta (sub-event 1 connection complete, 2
advertising report), `0xff` vendor. ATT channel 4; ATT opcodes 1 error, 2/3 MTU, 8/9 read by
type, `0x0a`/`0x0b` read; default MTU 23.

## 12. Sources

- Linux v6.12 (`adc218676eef25575469234709c2d87185ca223a`),
  `https://github.com/torvalds/linux/blob/v6.12/`: `drivers/bluetooth/hci_qca.c`, `btqca.c`,
  `btqca.h`, `hci_ldisc.c`; `drivers/tty/serial/qcom_geni_serial.c`;
  `drivers/soc/qcom/qcom-geni-se.c`; `include/linux/soc/qcom/geni-se.h`;
  `drivers/clk/qcom/gcc-sdm845.c`, `clk-rcg2.c`; `arch/arm64/boot/dts/qcom/sdm845.dtsi`,
  `sdm845-oneplus-common.dtsi`; `Documentation/devicetree/bindings/net/bluetooth/
  qualcomm-bluetooth.yaml`; `include/net/bluetooth/hci.h`, `l2cap.h`.
- Linux mainline `drivers/tty/serial/qcom_geni_serial.c` at
  `4dd10fbbeb9c33709edc89916e19c03c780a0751` (clock-select write in `geni_serial_set_rate`).
- OnePlus R11, `https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845/blob/
  1f584f0fefc7a67853f95b00880847a0d4302d1c/`: `drivers/bluetooth/bluetooth-power.c`,
  `drivers/tty/serial/msm_geni_serial.c`, `drivers/clk/qcom/clk-rcg2.c`, `gcc-sdm845.c`,
  `drivers/pinctrl/qcom/pinctrl-sdm845-v2.c`, `arch/arm64/boot/dts/qcom/sdm845-mtp.dtsi`,
  `sdm845-qupv3.dtsi`, `sdm845-pinctrl.dtsi`, `sdm845-v2.1-mtp-overlay.dts`.
- BlueZ 5.79 (`0066a27a43f1`), `src/shared/att-types.h`. `embassy-rs/trouble` at `042bd1c3bdc5`
  (README only).
- Local: `results/oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb`, `mainline-input.dtb`;
  `android-dload-node-search.log`; `wlan-modeon-1/observations.json`;
  `touch/ownership/geni-overlay-lineage-4.json`; `results/oneplus-6/boot-20261111/getprop.log`,
  `partitions.log`, `stock-kernel-config.log` (`CONFIG_MSM_BT_POWER`, `CONFIG_BTFM_SLIM_WCN3990`,
  no `CONFIG_BT_HCIUART`: stock drives the UART from a vendor user-space service);
  `results/oneplus-6t/experiments/linux/upstream-master/sdm845-oneplus-common.dtsi`, `whence.txt`;
  `results/oneplus-6t/research_notes/OnePlus 6T dross port proposal/linux_subsystem_support.md`.
- In tree: `driver/qcom-geni/` (all), `driver/wcn3990/README.md`, `WLAN-PREREQUISITES.md`,
  `tools/extract-ota.py`; `dross/user/qcom-platform/BROKER.md`, `src/wlan.rs`, `src/ledger.rs`,
  `src/geni.rs`; `dross/kernel/src/platform/aarch64/qcom_power.rs`, `qcom_geni_power.rs`,
  `qcom_touch.rs`, `qcom_speaker_probe.rs`; `dross/abi/src/lib.rs`; `dross/phone/WATCHDOG.md`,
  `ENCHILADA.md`, `README.md`; `dross/user/wifi-control/PROTOCOL.md`.

## SE6 user owner qualification

The phone image's Bluetooth feature gives btd `resource/qcom-bt-uart` and
`resource/qcom-bt-power`. A btcheck image can use the same transport with
these grants after ufsd installs the Apps/UFS domain. The older image
configuration selects the legacy transport by omitting the UART grant. The
first attach selects one path for the boot. Calls 137–140 remain assigned to the legacy path until both
physical profiles pass. When the handlers and clients are removed, reserve
those numbers permanently.

The kernel checks the stock SE6 UART, disabled SE6 I²C alias, pin states,
PDC/GIC parent chain and wrapper 0 DMA stream descriptions. The downstream
PDC forwards SPI 607 to the GIC unchanged. Its SDM845 v2 pin table has no
entry for INTID 639. The UART grant provides exactly that level-triggered GIC
source. The GPIO48 wake interrupt has no grant.
[Qualcomm PDC driver](https://android.googlesource.com/kernel/msm/+/android-msm-crosshatch-4.9-q-preview-6/drivers/irqchip/qcom/pdc.c)
[SDM845 v2 pin table](https://android.googlesource.com/kernel/msm/+/android-msm-crosshatch-4.9-q-preview-6/drivers/irqchip/qcom/pdc-sdm845.c)

After the caller acquires profile 8, `BT_UART_CONTROL` (166) checks the
powered Apps SMMU under its configuration lock. The inherited policy must
fault unmatched streams. No valid match may cover wrapper 0 SE DMA SID
`0x003` or GPI DMA SID `0x016`. A refusal yields no UART mapping. Available
mappings are SE6's first 4 KiB at `0x898000`, GPIO45–48 at
`0x352d000..0x3531000`, and the first QUP0 wrapper page at `0x8c0000`
read-only. Mappings stay in the caller. The IRQ handle cannot be sent or
duplicated. The remaining engine pages, GPI, the SMMU and shared GCC are
outside the grant. The only supported RCG changes are 7.3728 MHz and 102.4 MHz
with the transmit and receive sequencers stopped.

On a clean stop btd sends the controller's power-off byte, stops the GENI
commands, drains RX and disables the interrupt. The kernel checks the idle
engine before recording the stop and again before letting a successor map the
device. A crash after claiming SE6 retains custody until reboot. The parts of
profile 8 that supply shared WCN3990 rails and clock remain held.

### Physical runs

Use the OnePlus 6 A6003 (enchilada, serial `3563e30d`, stock DTBO entry 5)
and OnePlus 6T A6013 (fajita, serial `26f89353`, retail stock DTBO entry 21)
test phones with their existing Dross userdata. The host cases use the
OxygenOS 11.1.2.2 SDM845 v2.1 stock tree, SHA-256
`2c01abd059d0a53d87f2438345a554c6b3cb7daf1a4d471a92274f5bea48805b`,
adapted with the matching Linux v6.12 mainline inputs and overlaid with the
matching DTBO entry on the host. Mainline input hashes are
`4cc75600cdf8c543c8d1eae0ced02f8a262164dba72834650cdd31ca9b941109`
for enchilada and
`a23161b9733cfb2e29da3d3736b98d3571d27d89eff9f0fe9cde46aced842de7`
for fajita. ABL applies the installed overlay on the physical boot.

Build from the clean branch to be qualified. On pinkerton, `INPUTS` is
`/Users/fairfieldt/dev/dross/results/one-graph-phone-restart/voyage-ogpr-branch/inputs`.
`BUILD_ROOT` is an absolute path to a task-owned build directory outside
`target/`. `RECORD` is a new results directory. Save the build SHA,
`phone.json`, `image.json` and the console from each boot. Run these
commands for each board and its USB serial.

```sh
git rev-parse HEAD
(
    cd dross
    cargo xtask image phone --out "$BUILD_ROOT/$BOARD" -- \
        --stock "$INPUTS/$BOARD-stock.dtb" \
        --mainline "$INPUTS/$BOARD-mainline.dtb" \
        --board-dir "$INPUTS/$BOARD-board" --bluetooth "$INPUTS/bt"
)
# With installed Dross, enter fastboot inside the phone's gpuq lease.
python3 dross/phone/usb_console.py --serial "$SERIAL" --fastboot
# After that serial reaches fastboot, start the reader before sending the RAM image.
python3 dross/phone/usb_console.py --serial "$SERIAL" --read 900 --rejoin 30 \
    --out "$RECORD/$BOARD-console.log" &
python3 dross/phone/run.py -s "$SERIAL" boot \
    "$BUILD_ROOT/$BOARD/image/dross-$BOARD.img"
```

1. Open Settings → Bluetooth. With a known BLE advertiser nearby, turn it
   on, scan, and turn it off. Expect `user SE6 attached IRQ 639`, HCI ready,
   nonzero LE reports, IRQ wakes with bytes drained, no new UART overrun or
   framing errors during HCI operation, and `power-off byte sent`. Repeat
   on, scan and off to exercise the same owner a second time.
2. Turn Bluetooth on again. Use the USB link-local SSH host and the matching
   phone's key. Ship and restart btd, then repeat on, scan and off after
   Settings reconnects. Check the stop's power-off byte, `SE6 stopped, FIFO
   and IRQ quiesced`, the new btd service registration, `quiesced SE6
   reacquired` and fresh HCI ready with receive activity.

   ```sh
   python3 dross/desktop/tools/ship.py --host "$PHONE_HOST" --key "$PHONE_KEY" \
       --restart btd --file "$BUILD_ROOT/$BOARD/image/btd.elf"
   ```

3. With Bluetooth on again, run `/usr/bin/initctl kill btd` over SSH. A
   successor should register its service and report retained SE6 when
   Bluetooth is requested. Check that there is no second attach or HCI
   start. Reboot the same image and confirm that Bluetooth works again.
4. Check that USB and SSH remain up through the btd restart and crash. Check
   that Wi-Fi still associates with the saved test network and that the disk
   remains mounted. Restart into installed Dross with the serial-scoped USB
   console and verify the installed slot and direct USB SSH. Retain both board
   receipts before retiring the legacy ABI.
