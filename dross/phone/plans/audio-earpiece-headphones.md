# Earpiece and headphone jack: development plan

Written 2026-11-12. Baseline: webb3/f84ee13a41 at 01fea7fa.

Source shorthand used below (full pins in section 12):
**L** = Linux v6.12; **R11a** = OnePlus audio techpack; **R11k** = OnePlus kernel;
**stock** = `results/oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb` (base tree, no overlay);
**ovl** = `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dts` (this phone's stock
overlay; see the note at the top of section 4); **ml** = `mainline-input.dtb` next to
stock (Linux v6.12 enchilada tree); **xml** =
`results/oneplus-6/port-20261111/inventory/audio-config/vendor/etc/mixer_paths_tavil.xml`.

## 1. Summary

The earpiece (the small receiver at the top of the screen) and the 3.5 mm headphone jack are both
driven by one chip, the Qualcomm WCD9340/WCD9341 audio codec ("Tavil"). The codec is not on I2C. It
sits on SLIMbus, a two-wire bus that carries both register access (messages) and audio samples
(data channels). The SoC's SLIMbus controller for audio is the "NGD" (non-ported generic device) at
0x171c0000. The bus itself is run by the audio DSP (ADSP): the ADSP is the bus manager and clock
source, and the application processor is a satellite that must first ask the ADSP, over a QMI
service, to power the bus.

Sound for these outputs takes this route: PCM stream in the ADSP (ASM) → routing (ADM) → an AFE
port of type SLIMbus (`SLIMBUS_0_RX` for the earpiece, `SLIMBUS_6_RX` for headphones under Android)
→ SLIMbus data channel → codec receive port → digital interpolator → DAC → earpiece amplifier
(EAR PA) or headphone amplifiers (HPHL/HPHR). The application processor never touches the samples
on the bus; it configures both ends and tells the bus manager to define the channel.

The work is four new layers on top of the speaker work: (1) a QMI client on the ADSP's QRTR edge,
(2) a SLIMbus satellite driver (NGD registers, message framing, logical addresses, value-element
register access, channel setup), (3) a WCD934x codec driver (reset, clock, power-up, earpiece and
headphone paths, class-H supply control, plug detection), (4) AFE SLIMbus ports and an output
choice in the audio service. None of these exist in the snapshot.

**Hardest part:** the size of the stack. The first audible result needs every layer working, on a
phone whose only output is a filmed screen and whose every boot ends after a few seconds. The plan
therefore has an early exit that needs no sound path at all: bring the bus up and read the codec's
chip ID register.

**Biggest unknown:** whether the NGD can be driven without DMA. The OnePlus kernel has a register
(programmed I/O) message path besides the BAM DMA path; Linux only has the DMA path. If register
mode works on this phone, the first exit needs no BAM pipes and no SMMU context. If not, both are
needed before the first codec register can be read.

## 2. Definition of done

Observable on the phone, three RAM boots in a row for each automatic item:

1. Bus up: console line with the NGD controller version, the two logical addresses assigned to the
   codec's SLIMbus devices, and the codec chip ID bytes.
2. Earpiece: a 1 kHz tone at the bounded level of section 5 plays; the automatic check passes
   (codec path registers read back as programmed, all bus and DSP commands acknowledged, the
   stream's rendered-end event arrives, no codec port underflow, path powered down and read back
   off). One attended session confirms a person hears it.
3. Headphones: the same on HPHL/HPHR, left and right separately identifiable in the attended
   session.
4. Plug detect: with no microphone bias enabled, `plugged` / `unplugged` is reported within 1 s
   of a person inserting or removing a plug, 5 of 5 times in the attended session.
5. The phone audio service plays to speaker, earpiece or headphones, and moves between speaker and
   headphones on a plug event (section 6).
6. Stock Android returns after every boot and still plays through earpiece and headphones.

Out of scope: every microphone and every microphone bias (headset microphone, classification of a
plug as headset or headphones, headset buttons: the microphones plan); headphone impedance
measurement; the speaker (task #2020); voice calls; Bluetooth and USB-C audio; active noise
cancelling; the codec's SoundWire master and WSA amplifiers (disabled on this board); the codec's
own DSP ("CPE", firmware `cpe_9340`); 44.1 kHz and DSD paths; volume policy beyond a fixed ceiling;
sleep and ADSP restart handling.

## 3. Baseline

### 3.1 What exists

| Area | State | Evidence |
|---|---|---|
| ADSP power (profile 6), PAS load, authenticate, ready | Passed on the phone | `adsp-power-1/`, `adsp-cold-1/`, `adsp-start-1/` under `results/oneplus-6/port-20261111/` |
| GLINK on the LPASS edge, `apr_audio_svc`, one AVCS GET_STATE | Passed: state=0x1 after 17 ms | `adsp-apr-3/observations.json`; syscalls 128-130 in `dross/abi/src/lib.rs` |
| ADSP's other GLINK channels | Seen and ignored: `IPCRTR`, `apr_apps2`, `glink_ssr`, `fastrpcglink-apps-dsp`, `LOOPBACK_CTL_LPASS` | `adsp-apr-1/observations.json`; `driver/qcom-audio/README.md` (adsp_apr) |
| APR framing, AFE I2S config and stop encoders | Host-tested only. Port IDs limited to 0x1006/0x1007; `start_playback` returns `Unsupported` | `driver/qcom-audio/src/apr.rs`, `afe.rs` |
| Speaker PCM plan (AFE clock/config/start, ASM, ADM, 100 ms tone, stop) | Pure planner with host tests; not exported by `lib.rs`; never run on the phone | `driver/qcom-audio/src/pcm_probe.rs`, `PCM-PROBE.json` |
| MAX98927 register adapter and kernel probe | Host-tested; kernel file is not referenced by `platform/aarch64/mod.rs` | `driver/qcom-audio/src/max98927.rs`, `SPEAKER-PROBE.json`, `qcom_speaker_probe.rs` |
| SMMU context for ADSP PCM memory (stream 0x1821) | Proposal only | `driver/qcom-audio/PCM-SMMU.json` |
| QRTR router, QMI, GLINK pump | Exist for the modem edge only (`MODEM_ATTACH`, `MODEM_SERVE`, `QRTR_OPEN/SEND/RECV`) | `driver/wcn3990/src/{pump,router,qmi,qrtr}.rs`; `results/oneplus-6/gps-20261112/kernel-half.md` |
| RPMh clock vote by cmd-db name (VRM enable at offset 4) | Exists for `rfclka2` (Wi-Fi) | `dross/user/qcom-platform/src/wlan.rs` |
| Fixed TLMM pin sequences in the kernel | Exist for touch (GPIO 49/50/88/99/125) | `qcom_touch.rs`, `dross/phone/ENCHILADA.md` |
| Apps SMMU inherited state | No stream match for 0x1806; unmatched entries are type fault | `smmu-inventory-1/observations.json` |
| Android mixer paths, audio policy | Captured, hashed | `inventory/audio-config/manifest.json` |
| Android sysfs names for the codec | `171c0000.slim`, `tavil-slim-pgd/tavil_codec`, `soc:wcd9xxx-irq`, `soc:audio_ext_clk_lnbb`, pin nodes `hph_en0/1`, `us_euro_sw` | `inventory/audio.log` |
| Audio service protocol | `audiod`: 32-byte PLAY/CLOSE/INFO, one endpoint owns the output, speaker/headphone chosen inside the HDA driver from pin sense at play time; "device change events" listed as not done | `dross/user/audiod/README.md`, `src/lib.rs`, `src/hda.rs:344` |

Where the speaker work stands, exactly: the ADSP boots and answers one APR query. No AFE, ASM or
ADM command has been sent to the real DSP, no PCM memory has been mapped for it, and nothing has
played. This plan starts where that work ends. It assumes these exist for the speaker and reuses
them: a general APR client (more than the one-shot `ADSP_CORE_STATE`), AFE port config/start/stop
with acknowledgements, one PCM stream path (ASM with mapped memory, or AFE-direct) and ADM routing
to a chosen AFE port.

### 3.2 What is missing

Searched the snapshot's `*.rs`, `*.md`, `*.json`, `*.py`, `*.toml` for `slim`, `wcd9`, `tavil`,
`171c0000`, `17184000`, `mbhc`. Found only: the facts paragraph in `driver/qcom-audio/README.md`,
a note in `SPEAKER-ROUTE.json` that the codec is not on the speaker path, and compatible strings in
`dross/phone/qemu/linux/make_dtb.py`. Not found, and to be written:

- QRTR/QMI over the ADSP's `IPCRTR` channel (the router is bound to the modem link).
- Any SLIMbus code: NGD registers, BAM pipes, message framing, logical address query, value
  elements, channel definition.
- Any WCD934x code: register map, reset, clock, power-up, paths, class-H, interrupts, MBHC.
- AFE SLIMbus port config (parameter 0x00010212) and ports 0x4000/0x400c.
- A vote for the codec clock (`lnbclka2`); control of GPIO 64 (codec reset); read of GPIO 54.
- An SMMU context for stream 0x1806 (only if the BAM path is needed).
- Output selection or plug events in any phone audio service (no phone audio service exists).
- A codec node in the base tree: `stock-input.dtb` has none. The codec nodes are in the overlay.
  The merged tree used by #2020's audio notes (`stock-merged.dtb`) was under `target/` and is
  gone. See the note on **ovl** in section 4.

## 4. How it works on this phone

Status words: **verified** = read in the named source; **reported**; **unconfirmed**.
**ovl** is this phone's own overlay. `entry-09` in the 6T firmware package is the overlay for
project 17819 (`oem,project-id` 0x459b), hardware 22 (`oem,hw-id` 0x16), and its binary has the
SHA-256 (`0905d548...99dd5`) recorded for the phone's DTBO entry 5 in
`results/oneplus-6/port-20261111/touch/ownership/geni-overlay-lineage-4.json`. The facts below
were first read in the package's `entry-05.dts` (hardware 0x18, a sibling board revision); a diff
of the two files shows they differ only in an added fast-charge controller fragment and the
symbol lists that follow from it, so every audio node is the same in both. The facts also agree
with what #2020 read from the phone's merged tree (`driver/qcom-audio/README.md`: device
addresses, reset GPIO 64, 9.6 MHz, five supplies).

### 4.1 Bus controller

| Fact | Value | Source | Status |
|---|---|---|---|
| NGD block | 0x171c0000 + 0x2c000 | stock `/soc/slim@171c0000`; ml `slim-ngd@171c0000` | verified, both |
| Compatible | stock `qcom,slim-ngd`, `cell-index` 1; ml `qcom,slim-ngd-v2.1.0`, child `slim@1` | same | verified |
| NGD register base | controller base + 0x1000 | L `qcom-ngd-ctrl.c` `of_qcom_slim_ngd_register` (id 1, offset 0x1000); R11k `slim-msm-ngd.c:43` `NGD_BASE_V2` | verified in source |
| NGD interrupt | GIC SPI 163 | stock `interrupts <0 0xa3 0>`; ml | verified |
| BAM (DMA engine) | 0x17184000 + 0x2a000, SPI 164, v1.7.4, execution environment 1 of 2, "controlled remotely" (the ADSP sets it up; never reset it) | ml `dma-controller@17184000`; stock reg/irq | verified |
| Message pipes | receive = BAM pipe 3, transmit = pipe 4 | ml `dmas`; R11k reads the receive pipe number from `NGD_STATUS` bits 9:2 and uses +1 for transmit (`slim-msm.c:998,1058`, `slim-msm-ngd.c:1217`) | verified in source; value on phone unconfirmed |
| SMMU stream | 0x1806 mask 0 (ml, NGD and BAM). Stock lists 0x1806, 0x180d, 0x180e/1, 0x1810/1 and `qcom,iommu-s1-bypass` | stock `qcom,iommu_slim_ctrl_cb`; ml | verified; purpose of the three extra streams unconfirmed (likely apps data pipes, unused here) |
| Clocks, power | none in either tree: the ADSP powers the block after the QMI power request. Do not read NGD or BAM registers before that reply | L `qcom_slim_ngd_power_up` | verified in source; consequence of an early read unconfirmed |
| Bus manager | the ADSP (apps selects "master" mode for the ADSP in the QMI request) | L `qcom_slim_qmi_init(ctrl, false)` | verified in source |

### 4.2 QMI service on the ADSP

| Fact | Value | Source | Status |
|---|---|---|---|
| Transport | QRTR over GLINK channel `IPCRTR` on the LPASS edge (the edge APR already uses) | stock `qcom,ipc_router_q6_xprt` (`xprt-remote = "lpass"`); channel seen in `adsp-apr-1/` | verified |
| Service | 0x0301, version 1, instance 0 | L `qcom-ngd-ctrl.c:51-53`; R11k `slim-msm.h:93-95` | verified in source; announcement by this ADSP firmware unconfirmed |
| Messages | select instance 0x0020, power 0x0021 (check framer 0x0022 unused) | L `:54-59`; R11k `slim-msm.c:1321` | verified |
| Select instance | TLV 0x01 u32 instance = 0 (`id >> 1`); TLV 0x10 u32 mode = 2 (master) | L `:202-206`, `:474-481` | verified |
| Power | TLV 0x01 u32: 2 = active, 1 = inactive; optional TLV 0x10 not sent | L `:212-216`, `:512-524` | verified |
| Replies | TLV 0x02 standard result; Linux waits 1000 ms | L `:66`, `:268` | verified |
| QRTR node number of the ADSP | not pinned | | unconfirmed: read it from the HELLO/NEW_SERVER on the phone |

Linux also waits for the ADSP audio protection domain (`avs/audio`, `msm/adsp/audio_pd`) through
the service registry before starting. R11k does not; it waits for the QMI service to appear. Dross
should wait for the service announcement only.

### 4.3 Bring-up and messages (satellite side)

Sequence, from L `qcom_slim_ngd_power_up`, `qcom_slim_ngd_setup`, `qcom_slim_ngd_master_worker`,
`qcom_slim_ngd_get_laddr` (R11k `ngd_slim_power_up`, `ngd_slim_setup` agree):

1. QMI select instance, then QMI power active. Wait for both replies.
2. Read controller version: register 0 of the controller block, upper 16 bits.
3. Read `NGD_STATUS`. If bit 1 (logical address valid) is set the block kept its state.
4. Otherwise write `NGD_INT_EN`, OR 0x10000 into `NGD_RX_MSGQ_CFG`, then write `NGD_CFG`
   (bit 0 enable; bits 1 and 2 enable the receive and transmit DMA queues).
5. The ADSP sends "master capability" (user message 0x0, source-referred). Reply with "report
   satellite" (0x1) carrying bytes D9 C5 01 01. Linux allows 1 s and retries a NACK 10 times, 10 ms
   apart.
6. For each codec device send "address query" (0xD) to the manager (address 0xFF) with a
   transaction ID and the 6-byte enumeration address; the reply (0xE) carries the logical address
   in byte 6. An all-zero reply means the device has not reported present. R11a retries 5 times,
   1 ms apart (`wcd9xxx-core.c:1200`).

Message word 0 is `length | type<<5 | code<<8 | dest_type<<15 | address<<16`, length excluding the
length field itself; at most 40 bytes per message (L `:97-102`, `qcom_slim_ngd_xfer_msg`).

Two ways to move messages:

- **DMA (both kernels, the only way in Linux):** 32 receive buffers of 40 bytes on pipe 3, a
  transmit ring on pipe 4, descriptors `{addr u32, size u16, flags u16}` (L `bam_dma.c:48`). Needs
  BAM pipe registers and an SMMU mapping for stream 0x1806.
- **Registers (R11k only):** with the queue bits clear in `NGD_CFG`, write the message words to
  `NGD_TX_MSG` (0x30) and wait for interrupt-status bit 31; a received message sets bit 30 and is
  read from `NGD_RX_MSG` (0x70) (`slim-msm.c:747`, `slim-msm-ngd.c:96-140`). The status register can
  be polled. R11k uses this when BAM setup fails or `qcom,rxreg-access` is set; the stock tree does
  not set it, so Android on this phone uses DMA. **Unconfirmed** that this ADSP build serves a
  satellite in register mode.

Codec register access uses SLIMbus "value elements": request value 0x60 (reply 0x64), change value
0x68, element code `slice | 8 | (address & 0xfff) << 4` (L `messaging.c` `slim_xfer_msg`,
`include/linux/slimbus.h:189-192`). Codec registers are 16-bit numbers reached through a page
window: write `reg >> 8` to element 0x800, then access element `0x800 + (reg & 0xff)`
(L `registers.h:554-559`, `drivers/mfd/wcd934x.c` `wcd934x_ranges`).

Audio channel setup (L `stream.c`, `qcom_slim_ngd_enable_stream`): for each codec port send
connect-sink (user 0x2D; fields: device address, port, channel, transaction ID) to the manager;
then "define and activate channel" (0x21) with rate/width fields and the channel list; then
"reconfigure now" (0x24). Each is answered by a generic ACK (0x25). Teardown: disconnect port
(0x2E) and channel removal.

### 4.4 Codec

| Fact | Value | Source | Status |
|---|---|---|---|
| Devices on the bus | codec 00:01:50:02:17:02 (manufacturer 0x0217, product 0x0250, index 1, instance 0); interface device 00:00:50:02:17:02 | ovl `tavil_codec`; ml `slim217,250` `codec@1,0`, `ifd@0,0`; `driver/qcom-audio/README.md` | verified |
| Supplies | five inputs, all PM8998 S4 at 1.8 V. Mainline models S4A as a fixed always-on rail; the stock node is a stub regulator. No vote planned | ovl; L `sdm845-oneplus-common.dtsi:130-142`, `:855-864` | verified in trees; rail on at Dross boot unconfirmed (UFS VCCQ2 shares it in ovl) |
| Reset | TLMM GPIO 64, active high = run. Linux: supplies on, wait 600 µs, drive low, 20 ms, high, 20 ms | ovl `qcom,cdc-rst-n-gpio <tlmm 0x40>`; ml `reset-gpios`; L `wcd934x_slim_probe` | verified |
| GPIO 64 registers | TLMM north tile: 0x03400000 + 0x500000 + 64 × 0x1000 = 0x03940000 (CTL +0, IO +4) | R11k `pinctrl-sdm845-v2.c:28,51,1524`; stock `pinctrl@03400000` | verified in source; not in the forbidden pages of `dross/phone/README.md` |
| Interrupt | TLMM GPIO 54, level high, pull-down; 0x03936000 | ovl `wcd9xxx-irq` `qcom,gpio-connect <tlmm 0x36>`; stock `wcd_intr_default`; ml; R11k `:1504` | verified |
| Clock | RPMh `LN_BB_CLK2`, cmd-db name `lnbclka2`, enabled by writing 1 at VRM offset 4. Linux models it as XO/2; the codec divides its input by 2 and is told 9.6 MHz | ml `clocks = <rpmhcc 2>`; ovl `audio_ext_clk_lnbb` (`clock_rpmh` 2), `qcom,cdc-mclk-clk-rate` 9600000; L `clk-rpmh.c:350`, `wcd934x.c:1280-1330` | verified in source; rate at the pin unconfirmed |
| Chip ID | registers 0x0021-0x0022 (minor) and 0x0023-0x0024 (major). Readable after reset without the codec clock in Linux's order | L `wcd934x_bring_up` | verified in source; expected major value (`TAVIL_MAJOR`, R11a `wcd9xxx-rst.c:346`) not read: unconfirmed |
| Variant | WCD9340 or WCD9341, decided from efuse registers 0x0037/0x0038 after efuse sensing | L `wcd934x_get_version` | verified in source; which one is fitted unconfirmed |
| Unused blocks | SoundWire master and four WSA881x nodes `disabled`; `qcom,wsa-max-devs` 0 | ovl | verified (ovl) |
| Codec GPIOs | `us_euro_sw` on codec gpio1, `hph_en0` on gpio4, `hph_en1`; bound under Android | ovl; `inventory/audio.log` | verified; role on this board unconfirmed (see 4.7) |

Power-up writes after reset (L `wcd934x_bring_up`): 0x0009←0x01, 0x071b←0x19, 0x071c←0x15, wait
1 ms, 0x0011←0x05, 0x0011←0x07, 0x0009←0x03, 0x0009←0x07, 0x0011←0x03. Clock and bias enable:
L `wcd934x_enable_ana_bias_and_sysclk` (registers 0x0601, 0x0711, 0x0d42, 0x0d41, 0x0002, 0x0603).

### 4.5 Audio ports and channels

| Item | Earpiece | Headphones | Source | Status |
|---|---|---|---|---|
| Android device path | `handset` | `headphones` | xml:2248, 2333 | verified |
| AFE port | `SLIMBUS_0_RX` = 0x4000 | `SLIMBUS_6_RX` = 0x400c | xml:634, 684; L `q6afe.c:89,113`; R11a `apr_audio-v2.h:951,963` | verified |
| Codec receive inputs | RX0 (stream AIF1) | RX2 left, RX3 right (stream AIF4) | xml:2249, 2334-2335 | verified |
| Codec bus ports | 16 | 18, 19 | L `wcd934x.c:78,84` (`RX_START` 16) | verified |
| Bus channel numbers | 144 | 146, 147 | L `sdm845.c:248`; R11a `sdm845.c:4110` | verified |
| Channels, width | one; width not set by the path | two; `S24_LE` | xml:2251, 2336, 2339 | verified |
| Interpolator | RX INT0 main input = RX0 | RX INT1 and INT2 **mix** inputs = RX2, RX3 | xml:2252, 2341-2342 | verified |
| Modulator output | class-H | class-H (default), mode `CLS_H_ULP` | xml:482-484, 491, 2253 | verified |
| Digital level | `RX0 Digital Volume` 84 = 0 dB | `RX1/RX2 Mix Digital Volume` 80 = −4 dB | xml:349, 2343-2344; scale −84 dB + 1 dB/step: L `wcd934x.c:581` | verified |
| Analog gain | `EAR PA Gain` `G_6_DB` (register 0x060a bits 6:4 = 0) | `HPHL/HPHR Volume` 20; companders 1 and 2 on | xml:344-346, 372-373; R11a `wcd934x.c:5981-6010,6169` | verified; meaning of 20 in register terms unconfirmed |

`EAR SPKR PA Gain G_6_DB` in the handset path only changes interpolator 7 when its compander is on
(R11a `tavil_codec_config_ear_spkr_gain`), so it does not affect the earpiece amplifier.

AFE port configuration is module 0x0001020C, parameter 0x00010212: version 1, bus device 0
(the audio bus), bit width, data format 0, channel count, eight channel-number bytes, sample rate
(L `q6afe.c:420-460`, `q6afe_slim_port_prepare`; R11a `apr_audio-v2.h:2449-2470`). Linux sends no
other codec-related AFE parameter for plain playback. R11a also sends codec register tables to the
ADSP (`msm_afe_set_config`); treated as not needed, **unconfirmed**.

Codec side of a stream, on the interface device (plain 8-bit element addresses): channel mask at
`0x140 + 4×port`, port enable and watermark 0x05 at `0x30 + port`, port interrupt enables from 0x30
(L `wcd934x_slim_set_hw_params`, `registers.h:562-581`).

Path power-up to port from Linux, in this order: clock and bias (4.4); interpolator clock enable
(0x0b41 + 20×n) and main or mix path; class-H state for the output (`wcd-clsh-v2.c`
`wcd_clsh_state_ear`, `wcd_clsh_state_hph_l/r`: buck and flyback supplies in 0x0608, class-H enable
in the path config register); receive bias 0x0608 bit 0; DAC; amplifier (earpiece 0x060a bit 7;
headphones 0x0609 bits 7 and 6); wait (earpiece 5 ms R11a; headphones 20 ms without compander);
clear the path mute bit 4. Functions: L `wcd934x_codec_ear_dac_event`,
`wcd934x_codec_hphl_dac_event`, `wcd934x_codec_enable_hphl_pa`, `wcd934x_codec_enable_interp_clk`;
R11a `tavil_codec_enable_ear_pa`. The routes that select them: L `wcd934x.c:5696-5720`.

### 4.6 Plug detection

The codec's MBHC block ("multi-button headset control") detects a plug mechanically through a
switch contact on the left headphone pin.

| Fact | Value | Source | Status |
|---|---|---|---|
| Switch types | left-pin switch and ground switch both "1" (normally open in Linux's naming) | ovl `qcom,msm-mbhc-hphl-swh`, `-gnd-swh`; L `wcd-mbhc-v2.c:1462-1470` default | verified (ovl) |
| Mechanical detect setup | 0x0722 bits 7:6 pull-up current (2 µA default), bits 3:0 debounce (6 = 96 ms); 0x0614: bit 4 and bit 3 switch types, bit 0 100 kΩ to ground, bit 2 pull-up comparator, bit 7 detect enable; MBHC bias 0x0615 bit 0; MBHC clock | R11a `wcd-mbhc-v2.c:1359-1418`, `wcd934x-mbhc.c:56-115, 278, 365` | verified in source |
| Event | codec interrupt "MBHC switch detect": status register 0x0412 bit 0 (mask 0x040a, clear 0x041a); the handler reads and inverts detection-type bit 5 of 0x0614 | L `drivers/mfd/wcd934x.c` `wcd934x_irqs`, `registers.h:39-41`; R11a `wcd_mbhc_swch_irq_handler` | verified in source |
| Live switch level | 0x0619 bit 4 | R11a `wcd934x-mbhc.c:114` | verified in source; behaviour unconfirmed |
| Microphone bias | **Not needed for mechanical detect.** It is enabled only afterwards, to classify the plug: `wcd_mbhc_adc_detect_plug_type` turns on MIC BIAS 2 | R11a `wcd-mbhc-adc.c:559-583`, `sdm845.c:642` | verified in source; on-board proof is stage 7 |
| USB-C analog switch pins | ovl carries `qcom,usbc-analog-en1/en2-gpio` (GPIO 51) but not `qcom,msm-mbhc-usbc-audio-supported`, so R11a leaves USB-C analog mode off | ovl; R11a `sdm845.c:7646` | verified (ovl) |

Under stock Android a plug event makes Android's driver apply microphone bias to classify the
plug. That is Android's behaviour in stage 0, not something Dross does.

### 4.7 Open hardware questions for the task

- Are HPHL/HPHR wired straight to the jack? ovl routes a "hifi amp" from LINEOUT1/2 with enable pins
  `hph_en0/1` (R11a `msm_hifi_ctrl`), which looks inherited from Qualcomm's reference board; xml's
  `headphones` path uses HPHL/HPHR and sets no "HiFi Function". Unconfirmed.
- Does the earth/microphone swap switch (`us_euro_sw`) need a defined state for a 3-pole plug?
  R11a's swap code is compiled out (`sdm845.c:3884`). First tests use a 3-pole plug.
- Does this ADSP build need the R11a codec tables (above) before starting a SLIMbus AFE port?
- Which register code does `HPHL Volume` 20 give in R11a, and what is the lowest-gain code?

## 5. Constraints

- **Ears and hardware.** A full-scale tone at Android's gains can hurt and can damage the earpiece.
  Limits compiled into the codec driver, not chosen by a caller: 1 kHz sine with 10 ms fades (the
  speaker plan's waveform, `PCM-PROBE.json`); PCM peak at most 519 (−36 dBFS), first tone peak 32
  (−60 dBFS); earpiece amplifier gain code 4 (0 dB; Android uses 6 dB); digital volume at most
  −20 dB (control value 64; Android uses 84 and 80); headphone amplifier at its lowest-gain code
  with companders off, once 4.7 pins that code. Every value is at or below Android's. Amplifiers
  are enabled last and disabled first, with the path muted around both. Louder is the user's
  decision.
- **Nobody wears the headphones** in first tests: on the desk first, then held near the ear.
- **No microphone, phone or host, checks any sound.** No stage writes a MIC BIAS register
  (0x0622-0x0625) or enables any transmit path. The driver's register allow-list excludes them.
- **Every boot is finite** (15 s bark). Each stage's bus and codec work must fit after the ADSP
  start (about 2.2 s) and leave time to power the path down. A failed stage parks for the watchdog
  with the amplifier bits already cleared where possible.
- **Never read NGD or BAM registers before the QMI power reply. Never reset the BAM. Never reset
  the SMMU; never sweep codec or TLMM registers:** every register touched is in section 11.
- The screen is the only output: each stage ends with a few short result lines.
- Screen text in an attended test is instructional only, for example `Tone playing` and
  `Plug in headphones now`.
- Stage 0 `dumpsys` output can name paired Bluetooth devices and their addresses: keep it under
  `results/` and never quote those lines elsewhere.

## 6. Design

| Piece | Where | New or changed | Purpose |
|---|---|---|---|
| `qcom-slimbus` crate | `driver/qcom-slimbus/` | new, `no_std` | QMI request/reply bytes; NGD state machine over a `Registers` trait; message framing; capability exchange; address query; value-element read/write; connect, define-channel, reconfigure; fake manager and fake device for host tests; `PROVENANCE.json` |
| `wcd934x` crate | `driver/wcd934x/` | new, `no_std` | page-window register access over a `ValueElements` trait; allow-listed register set; reset-to-ID, clock, bring-up; earpiece and headphone path tables with read-back; class-H states; mechanical plug detect; fake codec |
| AFE SLIMbus port | `driver/qcom-audio/src/afe.rs` | changed | accept 0x4000 and 0x400c; encode parameter 0x00010212; start/stop with the speaker's AFE code |
| ADSP QRTR link | kernel beside `qcom_adsp_start.rs`, using `wcn3990::pump` and `router` | new, with #2035/#2020 | open `IPCRTR` on the LPASS edge next to `apr_audio_svc`; find service 0x0301; one QMI client |
| Kernel SLIMbus/codec owner | `dross/kernel/src/platform/aarch64/qcom_slim.rs`, `qcom_codec.rs` | new | owns the NGD pages, GPIO 64 sequence, GPIO 54 read, clock vote; runs the crates' state machines; bounded polling |
| Power profile | `qcom_power.rs`, `dross/user/qcom-platform/` | changed | add `lnbclka2` to the ADSP audio profile (or a profile 7 held with it) |
| Syscall | `dross/abi/src/lib.rs` | changed | one fixed-operation call on the `AdspRunning` object: `IDENTIFY`, `ROUTE(earpiece / headphones / off)`, `JACK` (read plug state). No register, address, gain or timing operands |
| Phone checkers | `dross/phone/codeccheck/` | new | one binary per stage family, result lines last, modelled on `adspstartcheck` |
| Phone audio service | where #2020 puts speaker playback | changed | outputs and plug event (below) |
| SMMU group, BAM pipes | `smmu.rs`, `qcom-slimbus` | new, **only if register mode fails** | stream 0x1806, two small private buffers, pipes 3 and 4 |

**Register mode first.** Recommended: try the R11k register message path before DMA. It needs one
MMIO block, no interrupt (poll the status register, as the kernel's APR code polls its FIFO), no
BAM and no SMMU work, and it matches the port's kernel-private PIO pattern (touch I2C). Messages
are short and rare; audio samples never use this path. The test that decides it: after the QMI
power reply and `NGD_CFG` = 1, does "master capability" arrive within 1 s? If no message arrives
in two boots, switch to the DMA design, which is fully described by Linux; do not mix modes in one
boot.

**In the kernel, behind a fixed call.** The NGD faults or hangs if touched while the ADSP has it
off, the reset pin and clock are shared SoC controls, and the APR client is already kernel-side.
So the first version keeps bus and codec in the kernel with fixed operations, as `TOUCH_SESSION`
does. If #2020 moves the APR client to a user driver, the two crates move with it unchanged; only
the owner module changes.

**QRTR on the ADSP edge.** Smallest slice needed from the QRTR work: a second pump and router
instance on the LPASS edge's `IPCRTR` channel, HELLO, the new-server record for 0x0301, one port,
two requests. It must coexist with `apr_audio_svc` on the same edge (one GLINK reader, two
channels), which is the pump's job.

**Plug detect by polling, no bias, no GPIO service.** Program mechanical detect only, then poll the
switch-detect status bit and the live level bit every 250 ms over the bus. This needs neither the
TLMM interrupt path (buttons plan) nor an interrupt from the NGD. Every plug is reported as
"headphones". The codec stays in its clock-off state between polls if detection works there
(stage 7 measures it); otherwise the clock stays voted while the service runs. Reading GPIO 54 is
an optional cross-check.

**Outputs and switching.** No phone audio service exists yet; `audiod`'s protocol has one output
and chooses speaker or headphones itself at play time. Keep that shape: the phone service's INFO
reply gains a bitmask of present outputs and the current one, PLAY's reserved word selects
`automatic`, `speaker`, `earpiece` or `headphones`, and a plug change is delivered as an event
message on the service channel. Policy for `automatic`: headphones when plugged, otherwise speaker;
the earpiece only when asked for. On a plug change while playing, the service stops the stream,
powers the old path down (speaker amplifier or codec path), then starts the new one; on unplug it
stops and does not move sound to the speaker by itself until the client plays again. The protocol
change is shared with `audiod`'s owner; agree it before stage 8.

## 7. Work plan

Boot counts are RAM boots under a gpuq `oneplus6` lease. Stages 1 and 0 can start at once and in
parallel; 2 needs only the baseline; 3 needs the ADSP QRTR slice; 5 onward need the speaker PCM
path.

**Stage 0. Android reference (attended; 0 Dross boots; one lease, one visit by the user).**
With a 3-pole pair of headphones nobody minds losing: record `dumpsys audio`, `dumpsys
media.audio_flinger`, `dumpsys media.audio_policy` and `getevent -lp` before; run `getevent -l`
while the user plugs in and unplugs twice; record the three dumps plugged. Try `tinymix` read-only
(the binary is in `inventory/audio.log`; it may be refused).
Exit: device names for earpiece and wired headphones recorded; a plug event seen with a timestamp
(input switch event or a device change in the dumps).

**Stage 1. Host work (0 boots).** Both crates with fakes; byte-for-byte comparison of QMI
requests, message words, value-element codes, channel messages and AFE payload against compiled
Linux and R11 structures (the method of `driver/qcom-audio/tools/wire-oracle.py`); codec tables
checked against Linux's register header; property tests that no table writes outside the
allow-list and that every power-up has a matching power-down. Pin `TAVIL_MAJOR` and the items in
4.7 from source.
Exit: `cargo test` for both crates and the oracle logs under `results/`.

**Stage 2. Read-only inventory (2 boots).** Read GPIO 54 and 64 CTL/IO; look up `lnbclka2` in
cmd-db; with the ADSP running and the ADSP QRTR slice in place, print its node number and whether
0x0301 is announced. No NGD access.
Exit: `codec-inventory: gpio64 ctl=.. io=.. gpio54 ctl=.. io=.. lnbclka2=0x.. slim-svc node=N port=P`.

**Stage 3. Bus up, chip ID (3 boots; +4 if DMA is needed). First exit of the plan.**
QMI select and power; version; register-mode enable; capability exchange; codec reset sequence;
address query for both devices; read 0x0021-0x0024. The clock vote is not needed here.
Exit: `slim: PASS ver=0x.. la codec=.. ifd=..` and `wcd934x: id major=0x.... minor=0x....`, twice.
Fallback 3b: SMMU group for 0x1806, pipes 3/4, same exit.

**Stage 4. Codec alive, silent (2 boots).** Vote the clock; bring-up writes; bias and clock
enable; efuse sense; version; then clock off. Read back every write.
Exit: `wcd934x: PASS variant=WCD934x efuse=1 writes=N readback=N`.

**Stage 5. Earpiece (3 boots unattended, then attended).** (a) Path up to the DAC with the
amplifier off and the stream running silence: AFE 0x4000 configured and started, channel 144
defined, ADM routed, stream written, rendered-end received, port status clean, all torn down.
(b) Same with the amplifier on and the −60 dBFS tone. Automatic exit:
`earpiece: PASS afe=ack chan=ack eos=1 underflow=0 ear_pa on/off=1/0`.
(c) Attended, earpiece near the ear: three 500 ms tones with `Tone playing` on screen, at −60, −48,
−36 dBFS on successive boots; the user says at which step it was heard. Up to 3 boots.

**Stage 6. Headphones (3 boots unattended, then attended).** As stage 5 on 0x400c, channels
146/147, with over-current status read. Attended: on the desk first, then near the ear; left-only
then right-only tones. Up to 3 boots, in the same session as 5c.
Exit: `headphones: PASS ... hph_pa on/off=3/0 ocp=0`, and left/right confirmed.

**Stage 7. Plug detect (2 boots unattended, 1 attended).** Program mechanical detect with nothing
plugged; print level and status; confirm MIC BIAS registers read as before. Attended, same
session: `Plug in headphones now` / `Unplug now`, five times.
Exit: `jack: plugged`/`unplugged` lines within 1 s of each action, 5 of 5, `micbias writes=0`.

**Stage 8. Service (3 boots, plus 3-in-a-row for done).** Outputs, selection and plug event in
the phone audio service; switch while idle and while playing.

Total: about 21 to 28 boots, one Android visit and one listening session (5c, 6, 7 together; a
second if a level step is repeated).

## 8. Tests and evidence

| Level | What | Command or tool |
|---|---|---|
| Host | crates, fakes, allow-list and pairing properties | `cargo test --manifest-path driver/Cargo.toml -p qcom-slimbus -p wcd934x` |
| Host | wire bytes against Linux and R11 structures | oracle script per crate, as `driver/qcom-audio/tools/wire-oracle.py` |
| Host | AArch64 `no_std` build | `cargo build ... --target aarch64-unknown-none` |
| Kernel | owner module refusals (QMI not acknowledged, wrong `AdspRunning` epoch, second caller) | kernel unit tests beside `qcom_adsp_start_tests.rs` |
| QEMU | negative path: no ADSP → the call refuses without touching MMIO | `dross/phone/qemu` model, as the `adsp-*-negative-qemu` logs |
| Phone | stages 2-8 | `python3 phone/record_boot.py --image ... --out results/oneplus-6/audio-codec-YYYYMMDD/RUN` |
| Android | stage 0 and the "Android still plays" check | `adb shell dumpsys ...`, `getevent` |

Each phone run records: source SHA and image SHA-256, the lease, the camera recording and the
transcribed result lines in `observations.json`, the return-to-Android time, and for attended runs
what the user reported and the level step. Each failure line names the stage, the last message or
register, and the NGD interrupt status.

## 9. Working alongside other work

- **Depends on:** #2020 for the APR client, AFE start/stop, a PCM stream and ADM routing (stages 5
  on) and for where the phone audio service lives (stage 8); #2035/#2020 for the pump and router
  (stage 2's service line, stage 3). Stages 0, 1 and the GPIO half of 2 need neither.
- **Does not depend on** the buttons plan's SPMI or TLMM interrupt work, nor on the battery plan's
  I2C service. If the long-session watchdog rule (#2035) lands, the attended stages can use longer
  tones; they are planned to fit without it.
- **Provides:** SLIMbus and the WCD934x register layer for the microphones plan, which adds
  transmit ports, MIC BIAS and the rest of MBHC behind the user's OK.
- **Shared files:** `dross/abi/src/lib.rs` (one new number; 137-143 are held for Wi-Fi),
  `qcom_power.rs` and `qcom-platform` profiles, `platform/aarch64/mod.rs`,
  `driver/qcom-audio/src/afe.rs`, `dross/phone/build_enchilada.py` module lists, `driver/Cargo.toml`.
- **Phone time:** batch stage 2 with any read-only boot; ask the user once for stage 0 and once
  for the listening session.
- **Landing:** branch from `webb3/f84ee13a41`; #2020 merges. Land stages 1-4 before sound exists.

## 10. Risks and decisions

| Risk | How it shows | What separates it | Response |
|---|---|---|---|
| Service 0x0301 not announced on the ADSP edge | stage 2 prints no service | HELLO and other services seen on the same channel | check whether the audio protection domain must be up first (Linux waits for it); read `adsp-apr` channel list again |
| Register mode unsupported | QMI replies succeed, version reads, no "master capability" in 1 s, twice | `NGD_STATUS`/interrupt status printed each time | switch to DMA (3b) |
| NGD read while unpowered | hang or SError at first NGD access | happens only if QMI power reply was missing | the owner refuses MMIO until the reply; watchdog recovers |
| Codec absent from the bus | address query returns zeros 5 times | GPIO 64 read-back high; rail assumed on | print GPIO state; try reset timing from R11a; question the supply assumption |
| ADSP needs R11's codec tables or a different channel protocol | AFE start NACK, or no data: port underflow/never opened | AFE status code; codec port status bits | send the R11a tables; compare with R11k's channel messages |
| Sound path complete but silent | automatic pass, user hears nothing at −36 dBFS | codec path bits read back on; port has no underflow | stop; ask the user before any level rise; check 4.7 (external amplifier, switch) |
| Too loud | user reports discomfort | n/a | ceiling is fixed in code; lower the first step; never auto-raise |
| Headphone over-current | codec status bits for left/right fault | read after each tone | power down, report, do not retry in that boot |
| Plug detect needs clock or bias | level bit never changes in stage 7 | compare with MBHC clock on and with codec clock held | keep the clock voted; if only MIC BIAS makes it work, stop and hand to the microphones plan |
| Boot window too short for load + bus + tone | watchdog bite before power-down | timestamps on result lines | split stages; shorten tones; ask #2035 for the long-session rule |

Decisions that are the user's:

- When the two attended visits happen, and which headphones are used.
- Any level above the ceiling in section 5, if −36 dBFS is not audible.
- Whether "plugged" may later be refined to headset/headphones (needs MIC BIAS: microphones plan).
- Whether music moves to the speaker by itself on unplug (the plan says no).

## 11. Reference

NGD registers, offsets from 0x171c1000 (L `qcom-ngd-ctrl.c:26-48`; R11k `slim-msm-ngd.c:46-75`):

| Offset | Name | Bits used |
|---|---|---|
| 0x00 | `NGD_CFG` | 0 enable, 1 receive queue, 2 transmit queue |
| 0x04 | `NGD_STATUS` | 1 logical address valid; 9:2 receive pipe (R11k) |
| 0x08 | `NGD_RX_MSGQ_CFG` | OR 0x10000 |
| 0x10 / 0x14 / 0x18 | interrupt enable / status / clear | 31 sent, 30 received, 29 device error, 28 element change, 27 invalid, 26 buffer contention, 25 NACK, 24 reconfigure done |
| 0x30 / 0x70 | `NGD_TX_MSG` / `NGD_RX_MSG` (R11k only) | message words |

User message codes to and from the manager (L `:68-82`): 0x0 master capability, 0x1 report
satellite, 0xD address query, 0xE address reply, 0x21 define and activate channel, 0x24 reconfigure
now, 0x25 generic ACK, 0x2C connect source, 0x2D connect sink, 0x2E disconnect port. Message types:
0 core, 2 destination-referred user, 6 source-referred user (L `slimbus.h:19-21`).

BAM v1.7 (only for 3b; L `bam_dma.c:172-199`): pipe control 0x13000 + 0x1000×pipe, pipe reset
+0x4, pipe interrupt status/clear/enable +0x10/+0x14/+0x18, descriptor FIFO address 0x1381c +
0x1000×pipe, FIFO sizes 0x13820 + 0x1000×pipe, software offsets 0x13800 + 0x1000×pipe.

Codec registers (L `include/linux/mfd/wcd934x/registers.h`):

| Register | Name | Use |
|---|---|---|
| 0x0002, 0x0003 | clock gate, MCLK config | clock on; 9.6 MHz select |
| 0x0009, 0x0011 | reset control, digital power control | bring-up |
| 0x0021-0x0024 | chip ID bytes 0-3 | first exit |
| 0x0025, 0x0037-0x0039 | efuse control, values, status | variant |
| 0x0409 / 0x0411 / 0x0419 | interrupt mask / status / clear, byte 0 (+1 for MBHC byte) | plug event, HPH faults (byte 0 bits 2, 3) |
| 0x0601, 0x0603 | analog bias, RCO | clock and bias |
| 0x0608 | receive supplies | bias, class-H supplies |
| 0x0609, 0x060a | headphone and earpiece amplifier | bits 7/6; bit 7 and gain 6:4 |
| 0x0614-0x0619 | MBHC mechanical, electrical, results | plug detect |
| 0x06d3, 0x06d6 | headphone left/right gain | bit 5 gain source, 4:0 gain |
| 0x0711 | system MCLK programming | external clock buffer, divide by 2 |
| 0x071b, 0x071c | supply start-up | bring-up |
| 0x0722 | plug detect control | pull-up current, debounce |
| 0x0b41, 0x0b42, 0x0b45 | RX0 path control, config, volume | earpiece |
| 0x0b55, 0x0b5a, 0x0b5c; 0x0b69, 0x0b70 | RX1 and RX2 path, mix control, mix volume | headphones |
| 0x0d01; 0x0d03-0x0d06 | interpolator input selects | RX0 to INT0; RX2/RX3 to INT1/INT2 mix |
| 0x0d41, 0x0d42 | codec MCLK control, frame counter | clock |
| 0x0622-0x0625 | MIC BIAS 1-4 (0x0623 named in Linux) | **never written by this plan** |

Android values used as upper bounds are in the table in 4.5.

## 12. Sources

- Linux v6.12, `https://github.com/torvalds/linux` at `adc218676eef25575469234709c2d87185ca223a`:
  `drivers/slimbus/{qcom-ngd-ctrl.c,messaging.c,stream.c,slimbus.h}`, `include/linux/slimbus.h`,
  `drivers/mfd/wcd934x.c`, `include/linux/mfd/wcd934x/registers.h`,
  `sound/soc/codecs/{wcd934x.c,wcd-clsh-v2.c,wcd-mbhc-v2.c}`, `sound/soc/qcom/sdm845.c`,
  `sound/soc/qcom/qdsp6/{q6afe.c,q6afe-dai.c}`, `drivers/dma/qcom/bam_dma.c`,
  `drivers/clk/qcom/clk-rpmh.c`, `include/dt-bindings/clock/qcom,rpmh.h`,
  `arch/arm64/boot/dts/qcom/{sdm845.dtsi,sdm845-wcd9340.dtsi,sdm845-oneplus-common.dtsi}`.
- OnePlus audio techpack,
  `https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845_techpack_audio` at
  `2c2c0f109ba2a45d60f95155bea1c3ab9524188c` (the commit pinned in
  `driver/qcom-audio/PROVENANCE.json`): `asoc/sdm845.c`, `asoc/codecs/wcd934x/{wcd934x.c,
  wcd934x-mbhc.c}`, `asoc/codecs/{wcd-mbhc-v2.c,wcd-mbhc-adc.c,wcd9xxx-core.c,wcd9xxx-rst.c}`,
  `include/dsp/apr_audio-v2.h`.
- OnePlus kernel, `https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845` at
  `1f584f0fefc7a67853f95b00880847a0d4302d1c`: `drivers/slimbus/{slim-msm-ngd.c,slim-msm.c,
  slim-msm.h}`, `drivers/pinctrl/qcom/pinctrl-sdm845-v2.c`.
- Local trees and evidence: `results/oneplus-6/port-20261111/wifi/rfsa-inputs/{stock-input.dtb,
  mainline-input.dtb}`; `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dts`;
  `results/oneplus-6/port-20261111/touch/ownership/geni-overlay-lineage-4.json`;
  `results/oneplus-6t/experiments/linux/upstream-master/` (newer mainline, adds MBHC thresholds);
  `results/oneplus-6/port-20261111/inventory/{audio.log,audio-config/}`;
  `results/oneplus-6/port-20261111/{adsp-apr-1,adsp-apr-3,adsp-start-1,smmu-inventory-1}/`;
  `results/oneplus-6/port-20261111/audio/{board-evidence.json,adsp-inventory-dtc-warnings.log}`;
  `results/oneplus-6/gps-20261112/kernel-half.md`.
- In tree: `driver/qcom-audio/{README.md,PROVENANCE.json,PCM-PROBE.json,PCM-SMMU.json,
  SPEAKER-PROBE.json,SPEAKER-ROUTE.json,src/}`, `driver/wcn3990/src/{pump,router,qmi,qrtr,glink}.rs`,
  `dross/abi/src/lib.rs`, `dross/kernel/src/platform/aarch64/{qcom_adsp_start.rs,qcom_touch.rs,
  qcom_power.rs,smmu.rs}`, `dross/user/qcom-platform/src/wlan.rs`, `dross/user/audiod/`,
  `dross/phone/{README.md,ENCHILADA.md,WATCHDOG.md}`, `AGENTS.md`.
