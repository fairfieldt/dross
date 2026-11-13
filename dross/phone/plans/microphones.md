# Microphones: development plan

Written 2026-11-12. Baseline: webb3/f84ee13a41 at 01fea7fa.

## The rule that governs this plan

Nothing in this work may open, enable, bias, route, capture from or probe any microphone without
the user's explicit OK for that specific step. This holds for the phone, for the lab host (its
webcam has microphones, and the host sees the phone as an audio device), and anywhere else.

"Probe" includes all of these:

- enabling a microphone bias supply (MIC BIAS1 to 4 on the codec), including as a pull-up;
- enabling a codec ADC, a decimator, or a digital-microphone clock;
- starting a capture (TX) port on the audio DSP, or opening a capture stream or voice session on it;
- headset plug classification or button detection, which biases the headset microphone line;
- any voice-activation ("sound trigger") feature, on the DSP or on the codec's own DSP;
- reading a register whose value depends on the microphone signal (section 11.3);
- listing or opening audio inputs on the host, or running an Android command that may open one.

How the OK works:

- The task starts with Stage A: host-only and read-only work that touches no microphone. Then it
  stops and asks.
- Each later stage has a gate. The request to the user lists exactly what will be enabled, for how
  long, what is stored and how many boots. The task waits for the user's own reply.
- One OK covers one stage, for the boots listed, in one attended session. It does not carry to the
  next stage, to a retry on another day, or to a changed request.
- A message from another agent or task is never the user's OK.
- With no OK, the correct result is "not done". No stage has a fallback that probes a little.

Existing practice already follows this. `dross/phone/record_boot.py:39` records video only: the
ffmpeg input is `'C922 Pro Stream Webcam:none'`, where `:none` selects no audio device. The audio
work so far has no microphone code (section 3.1).

## 1. Summary

The OnePlus 6 has two built-in analog microphones and a headset microphone on the 3.5 mm jack. All
three are wired to analog inputs of the WCD9340/WCD934x codec ("Tavil"), which powers each through
a bias supply. The codec digitises them and sends samples over SLIMbus to the audio DSP (ADSP). The
ADSP hands PCM to the main processor through a capture stream. No digital microphone is used by the
stock configuration.

The work is mostly: a capture-side protocol crate with host tests (codec transmit sequences, DSP
capture commands, a level meter), a privacy design that keeps every layer off by default and
proves it, and then a short series of gated phone stages.

This plan owns no bus. It reuses the SLIMbus and WCD934x foundation from the **earpiece and
headphones plan** and the ADSP stack from #2020's speaker work. Nothing can be recorded before both
exist.

- **Hardest part:** the first transmit data path: codec enable order, a SLIMbus data channel from
  codec to ADSP, and a DSP capture stream back to the main processor, all inside one finite boot
  and all provably off again at the end.
- **Biggest unknown:** whether this phone's ADSP firmware starts a capture path with no
  calibration data. Mainline Linux relies on that (section 4.3); it is not shown on this firmware
  under Dross.

Feasibility is good: mainline Linux records from these inputs on this phone model with open
drivers. Nothing needs the secure world.

## 2. Definition of done

Observable on the phone screen, with no audio exported:

1. The screen shows `Microphone on` before any capture path is enabled and for as long as one is
   live.
2. A level line updates at most 4 times a second, in whole decibels. With a 1 kHz test tone
   playing, the level is at least 10 dB above the level with the tone off in the same boot, and
   the tone detector reports the tone. (10 dB is a starting threshold; set the final number from
   the first measurements.)
3. Capture lasts at most 2 s per boot. Afterwards the off check passes: all four bias enables, all
   four ADC enables, all nine decimator enables and all three digital-microphone clocks read back
   as off, the DSP capture port stop is acknowledged, and only then does the indicator go away.
4. This passes 3 boots in a row for the bottom microphone, then for the top microphone and the
   headset microphone in their own stages.
5. A default image, built without a stage OK, contains no capture code, and its off check passes.
6. Stock Android returns after every run.

Out of scope: voice calls and the modem voice path; Bluetooth and USB audio input; voice
activation of any kind; noise suppression, echo cancellation and other processing; stereo or
dual-microphone capture; continuous recording; saving or sending audio; headset buttons; jack
detection itself (earpiece and headphones plan); microphone calibration.

## 3. Baseline

### 3.1 What exists

| Area | State | Evidence |
|---|---|---|
| Host recording | Video only; audio input set to `none` | `dross/phone/record_boot.py:39`; also `dross/deck/camera-server.py:40`, `scripts/deck-camera.sh:7` |
| ADSP boot, one APR exchange | Works on the phone; no AFE, ASM or ADM command sent | `driver/qcom-audio/README.md:67-80` |
| APR framing, AFE I2S config | Host-tested library; `afe` has no start | `driver/qcom-audio/src/apr.rs`, `afe.rs:123-127` |
| Playback wire planner | Host only, receive (RX) direction only: port `0x1006`, open-write | `driver/qcom-audio/src/pcm_probe.rs:14-15` |
| MAX98927 adapter | Identity and muted serial setup; leaves the sense-ADC rate bits unchanged | `driver/qcom-audio/src/max98927.rs:96-110` |
| Microphone, codec, SLIMbus code | None. Searched `driver/`, `dross/phone`, `dross/user`, `dross/kernel`, `dross/abi` for `MICB`, `mic bias`, `AMIC`, `DMIC`, `microphone`, `slimbus`, `wcd934`, `tavil`, `MBHC`, `LSM`, `wdsp`, `sound trigger`: only two prose mentions (`driver/qcom-audio/README.md:23`, `SPEAKER-ROUTE.json:8`) | search |
| `audiod` | Intel HDA playback only; recording listed as remaining work | `dross/user/audiod/README.md:66`, `src/lib.rs:15-17` (PLAY, CLOSE, INFO) |
| Access model | A channel endpoint grants one exclusive playback session; no global device path | `dross/user/audiod/README.md:5`, `dross/API-DESIGN.md:135` |
| Stock configuration captured | Mixer paths and audio policy, read-only | `results/oneplus-6/port-20261111/inventory/audio-config/` |

**One capture-direction item exists and should be known.** `driver/qcom-audio/src/afe.rs:8,37,69`
accepts port `0x1007` (QUATERNARY_MI2S_TX) for `configure` and `stop`. That port is the speaker
amplifier's current/voltage sense line into the ADSP (`SPEAKER-ROUTE.json:7`), not a microphone
input, but it is a capture port, and a speaker's sense signal can carry room sound. Nothing can
start it (`afe.rs` has no device start), and no caller passes it: tests and the example use
`0x1006` only (`src/tests.rs:57,98,118,133`, `examples/wire_dump.rs:26`). Treat it as covered by
the rule (section 4.4).

### 3.2 What is missing

- Everything on the capture side: codec transmit sequences, SLIMbus transmit channel use, AFE
  SLIMbus port config, ASM read stream, ADM transmit route. Not found.
- Any capture path in `audiod` or elsewhere in Dross. Not found.
- Any permission prompt, capture access control beyond channel grants, or "recording" indicator.
  Searched `dross/desktop/*.md`, `dross/API-DESIGN.md`, `dross/user/*` for `indicator`,
  `recording`, `microphone`, `permission`, `privacy`: nothing about capture.
- Routing and bias in the base tree. The stock base tree `stock-input.dtb` has the sound card
  node with no routing or bias properties; they are in the overlay (DTBO entry 5). Section 4 reads
  the overlay from `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dts`, which is
  this phone's overlay (see 4.1).

## 4. How it works on this phone

Status words: **verified** = read in the named source; **reported** = a community source says so;
**unconfirmed** = not established.

### 4.1 Microphones

| Microphone | Codec input | ADC | Bias, voltage | Source and status |
|---|---|---|---|---|
| Built-in, main (bottom) | AMIC4, with `AMIC4_5 SEL` = AMIC4 | ADC4 | MIC BIAS1, 1.8 V | Input, ADC: stock `mixer_paths_tavil.xml:2025-2033` and `handset-mic` at `:2265`, verified. Bias: stock overlay and mainline routing, verified. "Bottom": community UCM (section 12), reported |
| Built-in, second (top) | AMIC3 | ADC3 | MIC BIAS4, 1.8 V | `mixer_paths_tavil.xml:2016-2023`; used alone by `handset-mic-rec` (`:2274`) and with ADC4 by `handset-dmic-endfire` (`:2639`), verified. "Top": community UCM, reported |
| Headset, through the jack | AMIC2 | ADC2 | MIC BIAS2, 2.7 V | `mixer_paths_tavil.xml:1969-1976`, `headset-mic` at `:2401`, verified |
| A third built-in | AMIC5 is routed to MIC BIAS4 in both trees | ADC4 with `AMIC4_5 SEL` = AMIC5 | MIC BIAS4, 1.8 V | Unconfirmed that a microphone is fitted: the `amic5` path (`:2035`) is used by no device path |
| Digital microphones | DMIC0 to 5 appear in the stock routing | - | - | Generic Qualcomm entries; no stock single- or dual-microphone path selects a DMIC. Treated as absent, unconfirmed |

Routing and bias sources, which agree with each other:

- Stock: `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dts:4802` (OnePlus override
  of `qcom,audio-routing`): AMIC2-MIC BIAS2-"Headset Mic", AMIC3-MIC BIAS4, AMIC4-MIC BIAS1,
  AMIC5-MIC BIAS4. Bias values `:3881-3884`: 1800, 2700, 1800, 1800 mV. Verified in that file.
  It is the entry for project 17819, hardware version 22 (`oem,project-id = <0x459b>`,
  `oem,hw-id = <0x16>`), which matches this phone's `ro.boot.project_name` and
  `ro.boot.hw_version` (`results/oneplus-6/boot-20261111/getprop.log`). Its binary
  `entry-09.dtbo` has the SHA-256 (`0905d548...99dd5`) recorded for the phone's own entry 5 in
  `results/oneplus-6/port-20261111/touch/ownership/geni-overlay-lineage-4.json`, so it is the
  phone's overlay even though it sits in the 6T directory.
- Mainline v6.12: `sdm845-oneplus-enchilada.dts:60-64` (routing) and `:74-77` (bias values), and
  the same in `mainline-input.dtb`. Verified.
- The stock widget names ("ANCRight Headset Mic" on AMIC3, "Handset Mic" on AMIC5) are generic
  board-file names (`asoc/sdm845.c:3347-3351` in the OnePlus techpack) and do not say where a
  microphone sits. The mixer paths decide.

Which mixer file Android loads is not observed; `mixer_paths_tavil.xml` matches the stock card
name `sdm845-tavil-snd-card` (`stock-input.dtb`, node `/soc/qcom,msm-audio-apr/sound-tavil`).

### 4.2 Headset microphone and detection

- Headset microphone bias is MIC BIAS2 at 2.7 V. The OnePlus machine driver sets
  `.mbhc_micbias = MIC_BIAS_2` and `.hs_ext_micbias = true` (`asoc/sdm845.c:623-644`, verified).
- Detection lives in the codec's MBHC block (multi-button headset control). Stock properties:
  jack switch types `qcom,msm-mbhc-hphl-swh = <1>` and `gnd-swh = <1>` (1 is normally open in
  the OnePlus binding's and Linux's naming), headset
  microphone thresholds 50 to 1700 mV (`entry-09.dts:3781-3784`, verified).
- In Linux, classifying a plug as headset or headphone turns MIC BIAS2 on
  (`sound/soc/codecs/wcd-mbhc-v2.c:495-508`, verified). Classification and button detection are
  therefore microphone probes under the rule. Mechanical insertion detection alone is not shown
  to need bias; the earpiece and headphones plan must check that before relying on it.

### 4.3 The capture chain

| Step | Fact | Source, status |
|---|---|---|
| Codec | WCD934x on SLIMbus; reset GPIO 64, interrupt GPIO 54, 1.8 V supplies from PM8998 S4, 9.6 MHz clock | `entry-09.dts:3815,3833,3865-3885`; mainline `sdm845-wcd9340.dtsi`, `sdm845-oneplus-common.dtsi:858-863`. Verified. Owned by the earpiece and headphones plan |
| Bias | `ANA_MICBn`: bits 7:6 enable (0 off, 1 on, 2 pull-up), bits 5:0 voltage code = (mV - 1000) / 50 | `registers.h:137-155`, `wcd934x.c:2409-2499,2534-2541`. Verified |
| ADC | `ANA_AMICn` bit 7 enables ADCn; ADC4's input is chosen by `TX_NEW_AMIC_4_5_SEL` bit 7 | `wcd934x.c:1163,5619-5626,5802-5805`. Verified |
| Decimator | `CDC_TXn_TX_PATH_CTL` bit 5 enables decimator n (0 to 8); input mux in `CDC_TX_INP_MUX_ADC_MUXn_CFG0/1` | `wcd934x.c:1025-1038,1134,5583-5618`. Verified |
| Digital mic clock | `CPE_SS_DMIC0/1/2_CTL` bit 0 | `wcd934x.c:4805-4880`. Verified. Must stay 0 |
| Codec to bus | `CDC_IF TXn MUX`, then SLIMbus transmit port n; port config on the codec's interface device | `wcd934x.c:1165,1707-1774`. Verified |
| SLIMbus channels | Linux numbers transmit channels 128 to 143 for ports 0 to 15 | `sound/soc/qcom/sdm845.c:250-252`. Verified for Linux; the stock numbers are not read |
| DSP port | AFE port SLIMBUS_0_TX = `0x4001`, configured with `AFE_PARAM_ID_SLIMBUS_CONFIG` | `q6afe.c:28-42,91,420-446,1236-1255`. Verified |
| Stock route | `audio-record`: `MultiMedia1 Mixer SLIM_0_TX` | `mixer_paths_tavil.xml:1494-1496`. Verified |
| Mainline route | "SLIM Capture 1": SLIMBUS_0_TX with codec interface 1 (AIF1 capture) | `sdm845-oneplus-common.dtsi:655-668` at v6.12. Verified |
| Stream | ASM open-read, PCM encoder block, shared-memory read buffers; ADM device open in live-record mode on the transmit matrix | `q6asm.c:25-51,193-214,1500-1530`; `q6adm.c:24-35,346-348,494-497`; `q6adm.h:5-6`. Verified |
| Calibration | Mainline opens the route with the null topology and sends no calibration | `q6routing.c:393`. Verified for Linux. On this firmware under Dross: unconfirmed |

Stock single-microphone settings worth copying: `ADC4 Volume` 12 and `DEC0 Volume` 84 (defaults,
`mixer_paths_tavil.xml:360-361`), decimator 0 on SLIMbus transmit port 0 (`:2025-2033`).

### 4.4 Other things on the phone that can listen

All are covered by the rule. None is in scope; none may be started.

| Listener | What it is | Source, status |
|---|---|---|
| ADSP sound trigger (LSM) | Voice activation in the ADSP; a client opens a session (`LSM_SESSION_CMD_OPEN_TX_V2`) | `dsp/q6lsm.c:587-652` in the techpack; `msm-lsm-client` in the stock card's platform list. Verified. Runs only if a client opens it |
| Codec DSP ("wdsp", CPE) | A DSP inside the WCD934x that can listen with the main processor asleep. Stock loads `cpe_9340` over SPI | `entry-09.dts:3840-3848,3893-3899`; `soc:qcom,wcd-dsp-mgr` in `inventory/audio.log`; `asoc/codecs/wcd-dsp-mgr.c:379-508`. Verified. Dross has no SPI driver and must never load it |
| `MADINPUT` route | Microphone activity detection input in the stock routing | `entry-09.dts:4802`. Verified |
| Modem voice path | A call routes a transmit port to the modem's vocoder through the ADSP voice services | `dsp/q6voice.c:2430-2442`. Verified |
| Bluetooth headset audio | SCO audio on a second SLIMbus (`slim@17240000`, WCN3990); stock route `audio-record bt-sco` uses `SLIM_7_TX` | `stock-input.dtb`; `mixer_paths_tavil.xml:1510-1512`. Verified |
| USB audio | `usb-audio-tx` DSP port and `audio-record usb-headset-mic` | `inventory/audio.log`; `mixer_paths_tavil.xml:1506-1508`. Verified. Also: a USB audio function in Dross's own USB device mode would make the phone a microphone for the host |
| Speaker sense line | QUATERNARY_MI2S_TX `0x1007`, amplifier current/voltage sense | `driver/qcom-audio/SPEAKER-ROUTE.json:7`. Covered by this plan's judgment, see 3.1 |
| Stock Android | Android may keep its own hotword detection running between runs. That is the installed system's behaviour, not this work | Not inspected |

## 5. Constraints

- The governing rule, above. It also binds other plans where they touch these parts (section 9).
- Every boot is finite (`dross/phone/WATCHDOG.md`). A capture stage needs ADSP start, SLIMbus,
  codec setup, a capture window, teardown and the off check in one boot. It uses whatever
  long-boot mechanism the speaker and headphone stages use; it adds none.
- The screen is the only output channel. Results are short lines read from camera frames. This
  also means audio cannot leave the phone today; the design must keep that true when a network or
  USB path exists.
- The room may contain other people's speech. Sessions are short, attended and announced.
- No register sweeps. The off check reads a fixed list (section 11.2).
- Shared SoC controls stay in the kernel behind fixed profiles; user processes get named grants.
- Evidence under the primary checkout's `results/`. No audio in Git, task messages or outside
  requests, ever.
- On-screen text is short and plain.

## 6. Design

| Piece | Where | New or changed | Purpose |
|---|---|---|---|
| Codec transmit sequences | The codec crate the earpiece and headphones plan creates; a `tx` module | New | Fixed on and off sequences per microphone, and the off-check register list |
| Capture wire planner | `driver/qcom-audio/src/capture_plan.rs` | New | Fixed AFE, ADM and ASM capture packets with deadlines, modelled on `pcm_probe.rs` |
| Level meter | `driver/qcom-audio/src/meter.rs` | New | Peak, RMS and one tone bin from a block; returns numbers and zeroes the block |
| Fakes and tests | `driver/qcom-audio/tests/capture.rs`, `tests/support/` | New | Fake ADSP capture side and fake codec register file |
| Wire oracle | `driver/qcom-audio/tools/check-capture.py` | New | Compares packets with the pinned C structs, as `check-pcm-probe.py` does |
| Source pins | `driver/qcom-audio/PROVENANCE.json` | Changed | Adds the files in section 12 |
| Capture lease | `dross/kernel/src/platform/aarch64/qcom_capture.rs` | New | The only way to enable anything; owns the deadline, the indicator and the forced-off path |
| Indicator | `dross/kernel/src/fbcon.rs`; later the phone compositor | Changed | Draws `Microphone on` while a lease is live |
| Stage checker | `dross/phone/miccheck/` | New | One finite stage per boot; prints result lines |
| Build switch | `dross/phone/build_enchilada.py` | Changed | `--capture-stage N --capture-ok FILE`; without it no capture code is built |
| Input endpoint | The audio service #2020's speaker work lands; `dross/user/audiod/src/lib.rs` message set | Changed, last stage | A separate input channel |

**Off by default at every layer.**

- Build: capture code is behind a Cargo feature that only `--capture-stage` turns on. The switch
  needs a file holding the user's OK for that stage (saved under `results/`); the build records its
  hash. A default image has no capture code to misuse.
- Codec: bias fields 0, ADC enables 0, decimators 0, digital-microphone clocks 0. The codec
  foundation must leave them so; this plan's off check verifies it.
- DSP: no transmit port is started, no read stream or voice or LSM session opened. Dross cold-loads
  the ADSP each boot, so nothing is inherited.
- Service: no input endpoint exists unless a named grant creates it.

**The capture lease** is the single owner. A stage asks the kernel for a lease naming one
microphone and a duration no longer than the stage's limit. The kernel shows the indicator first
and refuses the lease if it cannot draw. Only then may the codec sequence and the DSP port start.
At the deadline, or on any error, the owner runs the off sequence and the off check. If either
fails, the kernel forces the codec into reset by driving GPIO 64 low, which removes every bias and
ADC regardless of software state, and lets the watchdog end the boot. The indicator is cleared
only after the off check passes. This needs kernel control of GPIO 64, which the codec foundation
must provide as a fixed operation.

**Proving "off".** Three kinds of evidence, in rising cost:

1. Static: the image has no capture code. Needs no OK and no hardware; it is a build check.
2. The codec reset line: GPIO 64 low means the codec is in reset and nothing on it is powered.
   Reading that pin is a read of an SoC pin register. It sends nothing to the codec, changes
   nothing, and cannot depend on sound. That is the precise argument that it is not a probe.
3. Codec register read-back of the fixed list in 11.2. These are configuration bits, not signal.
   Reading them needs the codec out of reset with its clock and bus running.

The cautious default applies anyway: kinds 2 and 3 run on the phone only after the user's OK at
Gate 1, where the request offers them as a standing permission for later images. Until then only
kind 1 is used. Registers whose value depends on the microphone line are never in the list.

**Data handling.** Samples exist only in the DSP read buffer and one working block. The meter
reduces each block to numbers and zeroes it; the DSP buffer is zeroed before it is unmapped. The
capture owner has no file, network or USB handle. Nothing is written to UFS. Kept as evidence:
which paths were on and for how long, level and tone numbers, the off-check values, camera
frames. Not kept: audio. A recording is made only if the user asks for one in a gate reply, is
stored only under `results/oneplus-6/`, and is never shared outside.

**Stream design.** Use what mainline uses: AFE SLIMBUS_0_TX, ADM live-record with the null
topology, ASM read stream, 48 kHz, 16-bit, one channel, on an ASM session separate from the
speaker's session 1. The stock tree also lists an AFE-only PCM platform (`msm-pcm-afe`); it was
not examined and is not recommended as a start.

**Input endpoint (last stage).** Input is a different authority from output. It gets its own
channel name in `init.conf`, granted to named clients only; the output endpoint's INFO does not
reveal inputs. A request names a duration, capped by the service. Every open takes a capture
lease, so the indicator cannot be bypassed by a client. One client at a time.

**Screen text.** Indicator: `Microphone on`. Meter: `Level -42 dB`. Tone: `Tone found` or
`No tone`. End: `Microphone off`. Stage result lines for the developer follow the port's existing
`name: PASS/FAIL ...` pattern and are printed last.

## 7. Work plan

Later stages need the earpiece and headphones plan's codec stage (register access over SLIMbus,
codec clock and reset control, one working SLIMbus data channel) and #2020's ADSP stack with AFE,
ASM and ADM commands working for the speaker. Stage A needs neither and can start at once.

### Stage A: host-only code and design. No OK needed. 0 boots.

Touches no microphone and no phone.

1. Check the SHA-256 of `entry-09.dtbo` against the lineage record named in 4.1, and re-read the
   routing and bias lines cited there.
2. Write the codec transmit sequences for the bottom microphone from the stock `amic4` path and
   Linux `wcd934x.c`; check every register and bit against the pinned source in a host test.
3. Write the capture planner, meter, fakes and oracle. Tests include: deadline expiry forces off;
   any error forces off; off check fails if one bit is left set; blocks are zeroed.
4. Write the capture lease and indicator against a host model. Test: no enable is possible before
   the indicator is drawn.
5. Add a build check that a default image has no capture symbols, and a test that the three host
   recording commands keep `:none`.
6. Write the input endpoint design into `dross/user/audiod/README.md` as a proposal.
7. Raise the `0x1007` item (3.1) with #2020.
8. Write the Gate 1 request.

Exit: tests and oracle pass; the build check passes on a default image; the request is ready.
**Then stop and ask.**

### Stage 0: Android reference. Gated. 0 Dross boots, one adb session.

**Gate 0. Runs only with the user's OK for this stage.** Enabled: nothing by this work. Run:
`dumpsys media.audio_policy` and `dumpsys media.audio_flinger`, read-only, once each. Stored: the
text output under `results/`, with no audio. These list devices and open streams and are not
expected to open an input, but no source was found that rules it out, so they wait for the OK.
Never use Android's recorder, `tinycap`, `tinymix` writes, or any command that opens an input.

Exit: the device list and whether Android has an input open are recorded. Optional; skip if the
user prefers.

### Stage B: off check on the phone. Gated. 2 boots.

**Gate 1. Runs only with the user's OK for this stage.** Enabled: no bias, ADC, clock or port.
Done: read GPIO 64's state, then read the fixed register list in 11.2 once the codec is up for
playback. Duration: one read pass per boot. Stored: the register values.

Exit: `phone-miccheck: PASS off; reset=R micb=0000 adc=0000 dec=000000000 dmic=000`, 2 of 2 boots.

### Stage C: bottom microphone, level only. Gated. 4 boots.

**Gate 2. Runs only with the user's OK for this stage.** Enabled: MIC BIAS1 at 1.8 V, ADC4 from
AMIC4, decimator 0, SLIMbus transmit port 0, DSP port `0x4001`, one read stream. Duration: at most
2 s per boot, 4 boots. Stored: level numbers only; each block is reduced to a level and zeroed.
Note for the request: samples do reach main-processor memory for a few milliseconds; "level only"
describes what is kept.

Boots: one with no tone, three with a tone. The tone is the 1 kHz tone the speaker work has
qualified, at its qualified gain, or an external source the user starts at a time they choose.

Exit: indicator seen in frames before the first level line; tone-on level at least 10 dB over
tone-off; off check passes; 3 tone boots in a row.

### Stage D: short capture to memory with summary statistics. Gated. 3 boots.

**Gate 3. Runs only with the user's OK for this stage.** Enabled: as Stage C. Duration: at most
1 s held in memory per boot. Stored: peak, RMS, DC offset, level in a few frequency bands, clipped
sample count. No audio; the buffer is zeroed before the off check.

Exit: `Tone found` with the 1 kHz band highest; no clipping; off check passes; 3 of 3.

### Stage E: headset microphone. Gated. 3 boots.

**Gate 4. Runs only with the user's OK for this stage.** Enabled: MIC BIAS2 at 2.7 V, ADC2 from
AMIC2, then as Stage C. Needs a wired headset plugged in by the user. Duration: at most 2 s per
boot. Stored: level numbers. No plug classification or button detection unless the request lists
it.

Exit: as Stage C, with the tone at the headset microphone.

### Stage F: second microphone. Gated. 3 boots.

**Gate 5. Runs only with the user's OK for this stage.** Enabled: MIC BIAS4 at 1.8 V, ADC3 from
AMIC3, then as Stage C. Duration: at most 2 s per boot. Stored: level numbers.

Exit: as Stage C. Covering one microphone opening by hand shows which is top and which is bottom;
record the result. AMIC5 is tried only if the user asks.

### Stage G: an input through the audio service. Gated. 3 boots.

**Gate 6. Runs only with the user's OK for this stage.** Enabled: the bottom microphone path,
opened by a test client through the input endpoint. Duration: at most 2 s per boot. Stored: level
numbers computed by the client.

Exit: the client gets a level; a client without the grant is refused; indicator and off check as
before; 3 of 3.

Total: 18 boots at most, batched per stage. Stages E and F can swap. Stage A runs in parallel
with the codec and speaker work.

## 8. Tests and evidence

| Level | What | Command or tool |
|---|---|---|
| Host | Codec sequences, planner, meter, lease model | `cargo test --manifest-path driver/Cargo.toml -p qcom-audio --target-dir target/phone-mic/cargo` |
| Host | Packet bytes against pinned C structs | `python3 driver/qcom-audio/tools/check-capture.py --reference ... --build ...` |
| Host | Default image has no capture code; host recorders keep `:none` | build check and Python unit test under `dross/phone/` |
| Phone | Stage checks | `dross/phone/build_enchilada.py`, then `dross/phone/record_boot.py` under a gpuq `oneplus6` lease |

Each phone run records under `results/oneplus-6/mic-YYYYMMDD/<run>/`: the gate reply file and its
hash, source commit, image hash, the stage and its limits, what was enabled and for how long, the
numbers shown, the off-check values, `return.json`, the camera video (video only) and
`observations.json`. It records no audio.

## 9. Working alongside other work

- **Depends on:** the earpiece and headphones plan (SLIMbus, WCD934x register access, clock,
  reset on GPIO 64 as a kernel operation, one data channel) and #2020 (ADSP start, APR, AFE, ASM,
  ADM, the audio SMMU mapping, a long enough boot).
- **Binds other plans:** jack plug classification and headset buttons (earpiece and headphones)
  bias the headset microphone and need their own OK. Speaker protection (#2020) must not start
  `0x1007` without one. Bluetooth must not open SCO audio, and the USB device plan must not add an
  audio function, without one. Sensors and fingerprint must not load the codec DSP over SPI.
- **Shared files:** `driver/qcom-audio/` (#2020), the codec crate, `dross/kernel/src/fbcon.rs`,
  `dross/phone/build_enchilada.py`, `dross/user/audiod/`.
- **Phone time:** gpuq `oneplus6`, one lease per stage, released between stages while waiting for
  a gate. A gate is attended: hold the lease from the user's go.
- **Landing:** branch from `webb3/f84ee13a41`; #2020 merges. Stage A can land early because it
  adds no capture code to default images.

## 10. Risks and decisions

| Risk | How it shows | What separates it | Response |
|---|---|---|---|
| ADSP refuses capture without calibration | ADM open or ASM run returns an error status | The failing opcode and status on screen | Compare with the techpack's capture open; consider the stock topology; new gate if the request changes |
| No samples though all commands succeed | Read-done never arrives or level sits at the digital floor | Off-check style read of the enable bits while live; SLIMbus channel state from the foundation | Fix channel numbers or port config; stock numbers were not read |
| Wrong input chosen | Tone-on and tone-off levels equal | Stage F's cover test | Correct the table in 4.1 |
| Off sequence fails | Off check shows a set bit | Which bit | Forced reset through GPIO 64; stop the stage; report to the user |
| Own-speaker tone too quiet | Under 10 dB rise | External tone gives a rise | Use the external source; do not raise amplifier gain past what #2020 qualified |
| Indicator scrolled or hidden | Not visible in frames while live | Camera frames | Reserved console row drawn by the kernel; refuse the lease if it cannot draw |
| Stage does not fit one boot | Watchdog reset before the off check | Last line on screen | Shorten the window; never skip the off check |
| A foundation enables bias for its own reasons | Off check fails at boot | Stage B | Raise with the owning plan before any capture stage |

Decisions that are the user's:

- Every gate, each time.
- Whether GPIO 64 and codec configuration read-backs get a standing OK after Gate 1.
- Whether Stage 0 is worth running.
- Tone source: the phone's speaker or an external source, and when.
- Whether any recording is ever kept, and for how long.
- Whether voice activation, call audio, or headset buttons are ever wanted.
- Whether to turn off Android's own hotword detection on the stock system.

## 11. Reference

### 11.1 Stock single-microphone path (`mixer_paths_tavil.xml`)

| Path | Controls |
|---|---|
| `amic4` (`:2025`) | `AIF1_CAP Mixer SLIM TX0`=1, `SLIM_0_TX Channels`=One, `CDC_IF TX0 MUX`=DEC0, `ADC MUX0`=AMIC, `AMIC MUX0`=ADC4, `AMIC4_5 SEL`=AMIC4 |
| `amic3` (`:2016`) | same with `AMIC MUX0`=ADC3 |
| `amic2` (`:1969`) | same with `AMIC MUX0`=ADC2 |
| `audio-record` (`:1494`) | `MultiMedia1 Mixer SLIM_0_TX`=1 |

The paths also set `IIR0 INP0 MUX` (sidetone filter); capture does not need it.

### 11.2 Off-check register list (Linux v6.12 `include/linux/mfd/wcd934x/registers.h`)

| Register | Address | Off means |
|---|---|---|
| `ANA_MICB1`, `2`, `3`, `4` | 0x0622, 0x0623, 0x0625, 0x0626 | bits 7:6 = 0 |
| `ANA_AMIC1` to `4` | 0x060e to 0x0611 | bit 7 = 0 |
| `CDC_TX0_TX_PATH_CTL` to `TX8` | 0x0a31 + 0x10 x n | bit 5 = 0 |
| `CPE_SS_DMIC0_CTL`, `1`, `2` | 0x0218, 0x0219, 0x021a | bit 0 = 0 |

Bias voltage codes: 1.8 V = 16, 2.7 V = 34, from (mV - 1000) / 50.

### 11.3 Never read without a capture-stage OK

`ANA_MBHC_RESULT_1` to `3` (0x0617 to 0x0619), `MBHC_NEW_ADC_RESULT` (0x0726) and
`MBHC_NEW_FSM_STATUS` (0x0725): their values depend on the headset microphone line.

### 11.4 DSP identifiers (Linux v6.12)

| Item | Value | Source |
|---|---|---|
| AFE port SLIMBUS_0_TX | 0x4001 | `q6afe.c:91` |
| AFE set-param, start, stop | 0x000100EF, 0x000100E5, 0x000100E6 | `q6afe.c:28-30` |
| AFE interface module, SLIMbus config | 0x0001020C, 0x00010212 | `q6afe.c:34,42` |
| ASM open-read v3, read v2, read-done v2 | 0x00010DB4, 0x00010DAC, 0x00010D9A | `q6asm.c:47-51` |
| ASM encoder block, PCM format, run, close | 0x00010DA3, 0x00010DA5, 0x00010DAA, 0x00010BCD | `q6asm.c:25-41` |
| ASM map, unmap regions | 0x00010D92, 0x00010D94 | `q6asm.c:34-36` |
| ADM open v5, reply, close, map routings | 0x00010326, 0x00010329, 0x00010327, 0x00010325 | `q6adm.c:24-27` |
| ADM live-record mode, transmit matrix | 2, 1 | `q6adm.h:6`, `q6adm.c:35` |

Stage A checks each against the OnePlus techpack headers before use.

## 12. Sources

- Linux v6.12, `torvalds/linux` commit `adc218676eef25575469234709c2d87185ca223a`
  (`https://raw.githubusercontent.com/torvalds/linux/<commit>/<path>`):
  `sound/soc/codecs/wcd934x.c`, `include/linux/mfd/wcd934x/registers.h`,
  `sound/soc/codecs/wcd-mbhc-v2.c`, `sound/soc/qcom/sdm845.c`,
  `sound/soc/qcom/qdsp6/q6afe.c`, `q6asm.c`, `q6adm.c`, `q6adm.h`, `q6routing.c`,
  `arch/arm64/boot/dts/qcom/sdm845-wcd9340.dtsi`, `sdm845-oneplus-common.dtsi`,
  `sdm845-oneplus-enchilada.dts`. Line numbers in this plan are from these files.
- OnePlus audio techpack, `OnePlusOSS/android_kernel_oneplus_sdm845_techpack_audio` commit
  `2c2c0f109ba2a45d60f95155bea1c3ab9524188c` (the commit in `driver/qcom-audio/PROVENANCE.json`):
  `asoc/sdm845.c` (hash matches the pin), `asoc/codecs/wcd934x/wcd934x.c`,
  `asoc/codecs/wcd-dsp-mgr.c`, `dsp/q6lsm.c`, `dsp/q6voice.c`.
- Community UCM, `gitlab.com/sdm845-mainline/alsa-ucm-conf` commit
  `191fd516125449b9eda44b0c4252e5bdc1a8f60f`, `ucm2/OnePlus/enchilada/HiFi.conf`: names ADC4
  "Bottom Microphone", ADC3 "Top Microphone", ADC2 "Headset Microphone". Read through a
  summarising fetch, so reported only.
- Local evidence: `results/oneplus-6/port-20261111/inventory/audio-config/vendor/etc/mixer_paths_tavil.xml`
  and `audio/audio_policy_configuration.xml`, `inventory/audio.log`,
  `wifi/rfsa-inputs/stock-input.dtb` and `mainline-input.dtb`,
  `results/oneplus-6/boot-20261111/getprop.log`, `stock-dtbo.log`, `firmware-extract.log`,
  `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dts`,
  `results/oneplus-6t/experiments/linux/upstream-master/` (newer than v6.12; adds headset
  thresholds).
- In tree: `dross/phone/record_boot.py`, `dross/phone/README.md` (rules), `dross/phone/WATCHDOG.md`,
  `driver/qcom-audio/README.md`, `PROVENANCE.json`, `SPEAKER-ROUTE.json`, `src/afe.rs`,
  `src/pcm_probe.rs`, `src/max98927.rs`, `dross/user/audiod/README.md`, `src/lib.rs`,
  `dross/API-DESIGN.md`, `dross/kernel/src/fbcon.rs`, `AGENTS.md`.
