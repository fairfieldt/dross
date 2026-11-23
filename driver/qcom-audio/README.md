# OnePlus6 audio foundations

`qcom-audio` is a `no_std` library for the observed A6003/enchilada SDM845 board. It implements real GENI/MAX98927 register transactions, APR framing, bounded AFE configuration/ACK tracking and the packets and amplifier table of one short speaker test tone. The native owners (ADSP start, APR channel, speaker amplifier, SMMU bank) are kernel-private; this library touches no hardware.

- `apr`: 20-byte APR v0 header on send; replies may be version 0 or 1 with a 5..15-word header whose extra words are skipped, as Linux apr.c and R11 apr.c accept; complete-packet AFE channel; one in-flight request; monotonic 100 ms command deadline plus independent poll bound; token/opcode/domain/length matching. ACCEPTED/events cannot complete a command. Partial sends, timeout, reset or malformed replies permanently poison the endpoint.
- `afe`: in-band SET_PARAM_V2 I2S payload and acknowledged configuration/stop states. The speaker constructor selects 48 kHz, 16-bit stereo slots, SD1 and internal word-select. `Configured` means the AFE command ACKed, not that clocks, route or speaker playback work. Start returns Unsupported.
- `max98927`: fixed address 0x3a, BE16 register index/8-bit data; readonly revision and inherited enable state. Serial-format setup requires both global and amp enables already zero, preserves unrelated bits and verifies every write. For the tone: `TONE_SETUP` is R11 `reg_channel_map[0]` + `reg_common_map` with the amplifier's V/I feedback transmit and measurement left off, the lowest non-mute speaker gain (+3 dB instead of R11's +15 dB) and R11's digital gain (-2 dB); `prepare_tone`, `enable` and `disable` read back the enables and gains The output cap (digital 0x38, speaker +3 dB, `tone::MAX_PEAK` -12 dBFS) is enforced in `write`, `tone_write_allowed` and `pcm_at`; `tone_write_allowed`/`tone_read_allowed` are the kernel bus fence. No DSM or calibration.
- `tone`: one 5 s, 1 kHz, -12 dBFS stereo tone (identical channels, 20 ms fades) on QUATERNARY_MI2S_RX, in Linux v6.12 order: LPASS clock (QUAD_MI2S_IBIT 1.536 MHz, COUPLE_NO), AFE I2S config (SD1, stereo, internal WS) and start, ASM map (one 940 KiB region at IOVA 0x10000000, SID nibble 1 in the upper word as q6asm-dai.c does), open write (legacy, NULL POPP, PCM v2), ADM open (legacy, NULL COPP) and matrix route, media format, run, amplifier on, fifty 100 ms writes each after the previous WRITE_DONE, EOS until RENDERED_EOS, amplifier off, close, unmap, ADM close, AFE stop, clock off (R11 shutdown; Linux leaves the clock on). Any failure turns the amplifier off first and closes only what was opened, each step bounded. `tools/check-tone.py` compiles the R11 `apr_audio-v2.h` structs with the Linux values and compares all 65 packets, the opcode constants, the PCM and the MAX98927 table; `tests/tone.rs` runs it over the APR probe against the simulated ADSP.
- `native`: actual adapter into the tested `qcom-geni` FIFO controller. It retains register, clock/pin/supply owners before the first GENI write, including admission failures. Unsafe construction requires a real admitted platform owner; flags and raw addresses do not qualify.
- `adsp`: exact OEM Hexagon image geometry, using the common `qcom-mdt` parser. The non-LOAD hash stays private metadata; only the thirteen PT_LOAD ranges enter the plan, including zero-file BSS. The fixed 96-byte ADSP AOP packet is data for the sole shared mailbox owner, not another mailbox implementation.
- `pas_prepare`: fixed cold Probe64→InitImage→MemSetup sequencing with original absolute lifecycle and strict raw transport/result checks. This pure state is not an initialized capability; the native kernel retains actual process/power/private NC ownership. Initial shutdown is absent from the matching R11 cold loader.
- `q6core`: one read-only GET_STATE packet and a bounded response reducer. It preserves the raw AVCS value (the first payload word; R11 refuses only payloads under 4 bytes); the state response counts whether it comes as a response or an event (both sources dispatch on the opcode; the ADSP sends an event), but an ACK, ACCEPTED, other event or unsupported query never substitutes for it. It opens no transport and grants no ADSP lifecycle authority.
- `adsp_glink`: the LPASS GLINK SMEM edge (host items 478/479, remote FIFO 480, doorbell 0x1799000c bit 8) over platform-supplied volatile access. It checks every index, writes only the host TX head/RX tail and TX FIFO, and poisons itself on a foreign write.
- `adsp_apr`: one `apr_audio_svc` exchange over that edge: VERSION, OPEN/OPEN_ACK, 20 x 512 intents, one GET_STATE under the q6core 100 ms bound (plus 0.4 s to report a late reply). As Linux qcom_glink_native.c does, the APR endpoint drops commands for channels it does not serve (the ADSP opens five others) and keeps at most 64 remote intents, ignoring further, duplicate or unusable ones instead of failing (adsp-apr-1 stopped at the 65th); the modem profile keeps its strict checks. It keeps counters and raw bytes for the console. Host tests run it against a simulated ADSP (`tests/adsp_apr.rs`).

Owners are retained until reset. There is no automatic retry, release/off sequence, new RSC writer, QMP link or SMEM backend. The physically qualified profile6 ADSP power owner shares the sole kernel AOP/QMP broker with MSS. Cold PAS1 initialization is under qualification; it grants no DSP/SMEM write or audio readiness.

## Board evidence and dependencies

Observed stock FDT plus live read-only Android XML capture:

- ADSP PAS 1: 0x17300000+0x100, firmware `adsp`, SMEM 423, proxy CX/XO, `adsp-pil` AOP mailbox. ADSP reserved memory 0x8c500000+0x1a00000. Public OTA adsp.mdt is 7,452 bytes, SHA256 cbb454a45ba52683b6b6e6d05276a244e561069c9d6044ea4ccc8c8c1106db0b. Static ELF parsing is not authentication or boot.
- APR travels via the LPASS GLINK SMEM transport: 0x86000000+0x200000, IPC 0x1799000c mask 0x100, raw GIC SPI 156. Shared SMEM/no-map validation and GLINK handshake remain prerequisites.
- Tavil/WCD934x uses audio SLIM-NGD 0x171c0000+0x2c000 and BAM 0x17184000+0x2a000, 9.6 MHz MCLK, PGD elemental address 00:01:50:02:17:02 and IFD 00:00:50:02:17:02. Codec reset GPIO 64. Five codec supplies reference the stock 1.8 V pm8998_s4 stub node; this is not an implemented regulator owner.
- Speaker uses one mono MAX98927L, GENI 4 I2C 0x890000+0x4000, address 0x3a, reset GPIO 69. I2C GPIO 89/90 use qup4. GCC SE vote 0x5200c bit 14, halt 0x174f0, RCG 0x174f4; wrapper clocks and actual 19.2 MHz source must be held. Stock resets low 10 ms/high 5 ms (the kernel's `qcom_speaker_amp` does the same; this library never toggles reset).
- The ADSP reads ASM shared memory through Apps SMMU stream 0x1821 (Linux `q6asmdai` iommus). This SMMU faults unmatched streams (sCR0 0x002f0406 in `smmu-inventory-1`), so the kernel gives 0x1821 a private bank beside the Apps/UFS domain, as for WLAN.
- R11 `sdm845.c` selects the MAX98927 codec for QUAT_MI2S_RX/TX, AFE 0x1006/0x1007. Actual quat RX line mask 2 selects SD1 (GPIO 61); TX mask 1 selects SD0 (GPIO 60). Clock/WS use GPIO 58/59, qua_mi2s function. CPU master uses QUAD_MI2S_IBIT 0x106, 1.536 MHz for 48 kHz x 2 x 16.
- Captured `mixer_paths_tavil.xml` has `deep-buffer-playback quat_i2s`/MultiMedia1 and `low-latency-playback quat_i2s`/MultiMedia5 routing to QUAT_MI2S_RX. Its base `speaker` and `speaker-mono` controls are commented out. These names alone do not establish the active HAL route or a speaker protection/calibration profile.

Speaker protection: the board's DSM profile (R11 AFE DSM modules with OEM calibration) is not applied. The tone instead uses the lowest non-mute speaker gain (12 dB under R11), R11's digital gain, -12 dBFS samples and 5 s: 24 dB (about 1/250 of the power) under a full-scale signal at R11's gains. The listening test tone-listen-1 (-20 dBFS, digital -16 dB) was 22 dB quieter still and was not heard. Normal-volume playback still needs that profile.

Exact source URLs/digests: `PROVENANCE.json` (official OnePlus R11 techpack commit 2c2c0f109ba2a45d60f95155bea1c3ab9524188c; Linux v6.12 commit adc218676eef25575469234709c2d87185ca223a). Primary hardware/XML/source/test evidence is `results/oneplus-6/port-20261111/audio/` and `inventory/audio-config/` in the primary checkout. Android XML manifest pins fingerprint build 2111252325 and digests. Live firmware directory listing was permission denied; public OTA assets were used for static metadata instead.

## Checks

From repository root:

```sh
cargo test --manifest-path driver/Cargo.toml -p qcom-audio --target-dir target/phone-audio/cargo
cargo build --manifest-path driver/Cargo.toml -p qcom-audio --lib --target aarch64-unknown-none --target-dir target/phone-audio/cargo
python3 driver/qcom-audio/tools/fetch-references.py target/phone-audio/reference
python3 driver/qcom-audio/tools/wire-oracle.py --reference target/phone-audio/reference/r11 --build target/phone-audio/oracle-r11
python3 driver/qcom-audio/tools/wire-oracle.py --reference target/phone-audio/reference/linux --build target/phone-audio/oracle-linux
python3 driver/qcom-audio/tools/core-wire-oracle.py --reference target/phone-audio/reference/r11 --out target/phone-audio/core-oracle
```

The oracle compiles original pinned C struct definitions, asserts sizes/offsets and compares all 68 emitted packet bytes with the Rust endpoint. Host models cover mismatched ACKs, error status, partial send, clock reversal/stall, active amplifier refusal, readback failures and owner retention. These checks provide no physical audio validation. Delete generated task outputs when their last consumer ends.

For the ADSP image comparison, supply the exact public OTA directory containing
`adsp.mdt` and `adsp.b00` through `adsp.b13`. Integrity pins are in
`ADSP-FIRMWARE.json`. Fetch the common MDT references using
`driver/qcom-mdt/UPSTREAM.json`, then run:

```sh
python3 driver/qcom-audio/tools/check-adsp-image.py \
  --reference target/phone-audio/mdt-reference \
  --r11-loader target/phone-audio/reference/platform/drivers/soc/qcom/peripheral-loader.c \
  --firmware target/phone-audio/firmware --out target/phone-audio/image-oracle
```

This executes the original Linux metadata/segment loader against host memory,
compares all 26 MiB and checks guard canaries, malformed inputs and BSS. It also
compiles the original R11 AOP message function. Structural parsing does not
authenticate signed bytes or authorize overwriting a warm ADSP reservation.
Native writes require separately reviewed actual PAS1 quiescence, power,
allocator and independent recovery custody. No PAS1 or audio hardware call has
been added by these helpers.

## ADSP start image

`phone-adsp-startcheck` acquires ADSP power, runs PAS1 InitImage/MemSetup,
loads the 13 OEM segments, issues AuthAndReset and waits for the SMP2P
ready bit (10 s, as R11; Linux uses 5 s), then watches 0.5 s for fatal,
watchdog or restart. It then calls `ADSP_CORE_STATE`: the kernel allocates
the GLINK descriptor and TX FIFO, rings the doorbell, polls every 0.2 ms for
the ADSP's FIFO 480 and its commands, negotiates the version, opens
`apr_audio_svc` and sends one AVCS GET_STATE (Linux v6.12 qcom_glink_smem.c,
qcom_glink_native.c, apr.c, q6core.c; R11 glink_smem_native_xprt.c,
apr_tal_glink.c, q6core.c). The stage ends after 6 s at most, 3 s before the
lifecycle guard; it checks the ADSP watchdog IRQ every poll and peer443 every
10 ms. No AFE, ASM or ADM command is sent and nothing plays. It never calls the
PAS1 shutdown: on success the phone reboots with the ADSP running; on failure
the checker parks and the armed watchdog resets the phone. Build the image (no
phone commands) with:

```sh
python3 driver/qcom-audio/tools/capture-start-image.py \
  --firmware RESULTS/oneplus-6/port-20261111/audio/adsp-start-inputs-takeover-1 \
  --stock RESULTS/oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb \
  --mainline RESULTS/oneplus-6/port-20261111/wifi/rfsa-inputs/mainline-input.dtb \
  --out target/phone-audio/start-image --record target/phone-audio/start-image.json
python3 driver/qcom-audio/tools/check-adsp-start.py --out target/phone-audio/start-model \
  --dtb target/phone-audio/start-image/dross-enchilada.dtb \
  --bundle target/phone-audio/start-image/adsp-loads.bin \
  --metadata target/phone-audio/start-image/adsp.mdt
```

Console result lines, last on screen:

- `qcom-adsp-start: PASS ADSP running: ...` then `phone-adsp-startcheck: PASS ...`
- `qcom-adsp-start: no ready bit after N ms: ...` (peer item 443 state and pending LPASS IRQs)
- `qcom-adsp-start: ADSP watchdog IRQ pending ...`, `... fatal or item lost ...`, `... restarted ...`
- `qcom-adsp-start: FAIL <error> in phase <phase>` then `phone-adsp-startcheck: FAIL at <stage>: <error>`

APR stage, after the start lines:

- progress: `qcom-adsp-apr: GLINK items 478/479 allocated at ...`, `... ADSP FIFO 480 at ...`,
  `... GLINK version agreed, features ...`, `... apr_audio_svc open after N ms; ADSP channels ...`,
  `... GET_STATE sent after N ms ...`
- pass: `qcom-adsp-apr: reply 24 bytes: <hex>`, `qcom-adsp-apr: PASS AVCS state=0xS after N ms; ignored intents I, foreign commands F`,
  then `phone-adsp-startcheck: PASS ADSP ready, APR GET_STATE state=0xS; left running for the reboot`
- fail: `qcom-adsp-apr: rx480=... frames rx/tx=... cmds=... last=... version=... apr remote-open/ack=...
  intents=... ignored=... foreign=... irq=... channels ...`, optional `last data`/`reply` hex lines, then
  `qcom-adsp-apr: FAIL <error> [<detail>], <cause> at <stage> after N ms` and
  `phone-adsp-startcheck: FAIL at APR core state: <error>; waiting for the watchdog reset`.
  Stage is RxFifo (no FIFO 480), Version, Channel, Intent or Reply; cause is `timed out`,
  `ADSP watchdog IRQ`, `ADSP fatal or item lost`, `ADSP restarted`, `GLINK items`,
  `ADSP FIFO 480` or `GLINK/APR`.

## Speaker tone image

`phone-adsp-tonecheck` takes UFS power and installs its Apps SMMU domain (UFS
itself is stopped and never used; the ADSP's bank for stream 0x1821 sits beside
that domain as the WLAN bank does), then runs the ADSP start sequence above,
then `ADSP_SPEAKER_TONE`: a private SMMU bank with the whole PCM mapped
read-only, the MAX98927 reset and set up muted at the lowest gains (speaker +3
dB, digital -16 dB, no V/I feedback), the QUAT MI2S pads, the `tone` sequence
(0.5 s, 1 kHz, -30 dBFS), the amplifier off with its reset held low, everything
closed, pads restored. The stage takes at most 6 s and ends 3 s before the ADSP
lifecycle guard. After the tone the checker exits (0 or 1) and init reboots with
the ADSP running; before the ADSP runs, a failure parks for the watchdog. Build
(no phone commands):

```sh
python3 driver/qcom-audio/tools/capture-tone-image.py \
  --firmware RESULTS/oneplus-6/port-20261111/audio/adsp-start-inputs-takeover-1 \
  --stock RESULTS/oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb \
  --mainline RESULTS/oneplus-6/port-20261111/wifi/rfsa-inputs/mainline-input.dtb \
  --out target/phone-audio/tone-image --record target/phone-audio/tone-image.json
python3 driver/qcom-audio/tools/check-tone.py --reference target/phone-audio/reference --out target/phone-audio/check-tone
```

Console lines after the APR stage, last on screen:

- `speaker-power: N RPMh votes acknowledged`, `speaker-amp: pads before ctl/io/intr 89=.../.../... 90=... 69=... 58=... 59=... 61=...`
  (CTL 1 is the TLMM reset value: GPIO, input, pull-down; no boot stage touches these pads)
- `speaker-amp: SE4 fw=... if_disable=... dma=... gsi=... tx_param=... rx_param=... status=... txfifo=... rxfifo=...`, raw, before
  Linux's FIFO-mode selection (i2c-qcom-geni.c probe, geni_se_io_set_mode: DMA mode bit and GSI events cleared)
- `qcom-tone: SMMU stream 0x1821 CBn FSR=...; PCM 98304 bytes at 0x1_10000000; lifecycle left N ms`
- `qcom-tone: amp rev 0xNN set up muted, speaker +3 dB, digital -16 dB, no feedback`
- `qcom-tone: clock, QUAT I2S port, map 0x..., stream, COPP n, route, format, run acknowledged after N ms; amp on next`
- `qcom-tone: amp on, enables and gains read back after R recoveries; raw status before [..] after [..]` (Interrupt_Raw_1..3:
  thermal/brownout; clock stop/start, power-up done; power-up fail, boost UVLO). The amplifier is enabled as R11 does it
  (SPK_EN, GLOBAL_EN, no read in between) and checked after a 10 ms power-up wait; a NACKed check is retried twice after
  GENI4 recovery.
- `qcom-tone: 5 writes done and EOS rendered N ms after amp on; ignored packets N`
- pass: `qcom-tone: PASS 500 ms 1 kHz at -30 dBFS; amp off: enables 0 read back, reset GPIO69 low (ctl ... io ...); stream, map, COPP, port and clock closed; N ms`,
  then `phone-adsp-tonecheck: PASS tone played; amplifier off; ADSP left running for the reboot`
- fail: optional `qcom-tone: last reply at N ms, N bytes: <hex>` and `qcom-tone: smmu CBn FSR=... FAR=...`, then
  `qcom-tone: FAIL [<cause> <error>, ]tone <error> at <stage>[ (write n)], played=0|1; amp off: ...|AMP OFF NOT CONFIRMED: ...; teardown failures K[ (first ...)]; pads Ok(()); N ms`
  and `phone-adsp-tonecheck: FAIL tone: <error>; see the qcom-tone lines; rebooting`. Earlier failures print
  `qcom-tone: FAIL SMMU ...`, `qcom-tone: FAIL PCM map ...`, `qcom-tone: FAIL QUAT MI2S pads ...` or
  `qcom-tone: FAIL amplifier set-up <error> at <gate>; amp off: <bus>, reset GPIO69 low|NOT LOW (ctl .. io ..); nothing played`.
  An amplifier-on failure prints `qcom-tone: amp on failed: I2C NACK|read-back disagreed|... (<error>) on read|write 0xRRRR[=0xVV], transfer n`.
  Every bus failure prints `speaker-amp: bus <same>`; recoveries print `speaker-amp: GENI4 recovery <result>`.
  The last APR reply is printed decoded (`qcom-tone: last reply at N ms: AFE APR_BASIC_RSP_RESULT token 0x.. for <command> (0x..) status 0x..`)
  and raw.
  Gates: FDT admission, second set-up, guard, IRQ637 claim, SE4 votes, SE4 clock source, pad interrupt routing,
  guard (reset low|high), pad read-back, SE4 FIFO mode (protocol 3, FIFO interface, idle), SE4 FIFO depth 16, SE4 attach,
  MAX98927 set-up, SE4 clock source after set-up. The SE4 gates print `speaker-amp: SE4 ... refused access ...` first, the
  MAX98927 one `speaker-amp: bus <error>, refused access ...`. `<bus>` is `enables 0 read back`, `enables 0 read back on the retry
  after recovery (first: <fault>)`, `bus never attached, amp never written` or `I2C disable failed after recovery and one
  retry: <fault>`; the disable is retried once after Linux-style GENI4 recovery before the reset-low fallback. tone-1 printed only `AccessDenied` here: the old mapping turned every SE4
  inventory/attach refusal (wrong protocol, FIFO interface off, DMA mode or GSI events left set, busy engine) and a fence
  refusal into AccessDenied, and the console could not tell them apart.
  Causes: `timed out`, `ADSP watchdog IRQ`, `ADSP restarted`, `ADSP fatal or item lost`, `custody`, `APR send`,
  `APR receive`, `APR reply`, `SMEM`, `SMP2P acknowledge`, `LPASS IRQ state`.

## Headset capture route (feature `headset-capture`)

`src/hfp_route.rs` is the Bluetooth headset's own capture source, and it exists only with this
feature: without it there is no SLIMbus capture port and no `start_capture` in `afe.rs` at all, so a
default build cannot start one.

The route is the plan's §4 source-specific half. It programs the Bluetooth chip's side first
(`src/btfm.rs`), then the AFE port `SLIMBUS_7_TX` (`0x400F`), then opens the read stream; it closes
them in reverse. The stream is the ASM `HandsFree` session, fixed at **16 kHz for both codecs**
(`capture_stream::Source::HandsFree`), so the DSP converts and this route never resamples.

Verified values, with their sources (nothing here is a guess):

| Value | What it is | Source |
|---|---|---|
| `CHRK_SB_PGD_PORT_TX_SCO` = 0, "SCO_Tx" | the chip's SCO TX port | OnePlus `android_kernel_oneplus_sdm845` commit `1f584f0fefc7a67853f95b00880847a0d4302d1c`, `drivers/bluetooth/btfm_slim_wcn3990.c:31-32`, `.h:78` |
| `0x100 = 0x01`, `0x1F0 = 0x03`, `0x050 = 0x03` | its enable sequence (multichannel, over/underrun recovery, enable + WM L1) | same file, `:158-215`; `0x050 = 0x00` disables |
| `AFE_SLIMBUS_DEVICE_2` = `0x1` | the SLIMbus block the Bluetooth ports are on | R11 techpack commit `2c2c0f109ba2a45d60f95155bea1c3ab9524188c`, `include/dsp/apr_audio-v2.h:2458-2461`; `asoc/msm-dai-q6-v2.c:1723-1733` maps `SLIMBUS_7_TX` to it |
| shared channel **161**, one channel | the SCO TX port's channel: `msm_wcn_init` sets `tx_ch[] = {159, 160, 161}`, the codec assigns them to its port table in order so `SCO_Tx` (third) takes 161, and `msm_wcn_hw_params` hands the codec's map to this AFE port; `get_channel_map` returns one slot for `BTFM_BT_SCO_SLIM_TX` | `asoc/sdm845.c:4223,4421`, `btfm_slim_codec.c:222-260,284` |
| order: define → chip port → connect → activate; remove → disconnect → chip disable | the stock sequence, one owner | `btfm_slim.c:120-215,248-285`; `src/slimbus.rs` |
| the manager's messages: `CONNECT_SRC` 0x2C / `DISCONNECT_PORT` 0x2E, payload `[src_la, port, chan, tid]` / `[port, tid]`, to logical address 0; `CHANGE_VALUE` 0x68 for a register, `ec = slice \| 8 \| (offset & 0xFFF) << 4` | what is actually sent, with matching ACK (LA, code, TID) | `slim-msm.h`, `slimbus.h`, `slim-msm-ngd.c:414-600`, `slimbus.c:1070-1110` |
| the define, activate and remove are the ADSP manager's (core reconfiguration messages the NGD does not transmit) | `slimbus::Manager`, the power/NGD owner's side | `slim-msm-ngd.c:437-441` |
| IFD access, `SLIM_SLAVE_REG_OFFSET` = 0x800 | the register writes go through the interface device with the base offset added, so the "PGD" register names are the block, not the access path | `btfm_slim.c:30-58`, `btfm_slim_wcn3990.h:137-141` |
| back end 8 kHz (CVSD), 16 kHz (mSBC) | the port's rate | `asoc/sdm845.c:416` (`slim_tx_cfg[SLIM_TX_7]` = 8 kHz, s16, mono); the wideband path sets `BT SampleRate KHZ_16` |
| `0x400F`, `SET_PARAM_V2`, `DEVICE_START/STOP`, `0x00010212`, API version 1 | the AFE port, commands, parameter and version | Linux v6.12 `adc218676eef25575469234709c2d87185ca223a`, `q6afe.c:28-30,42,81,89-115,420-466` |

The stream and the mixer are the shared capture work's: `hfp_route::Stream` (open at a rate with one
20 ms period's size, read a period, close and confirm) and `hfp_route::Mixer` (`MultiMedia1 Mixer
SLIM_7_TX` connect and disconnect), so one owner holds the ASM read session, the mapped periods and
the lease for both sources. The chip's bus is `btfm::Port` (one one-byte register write), which the
SLIMbus driver provides. The cutoff reaches the capture through the HFP window
(`hfp::headset::Config::cutoff`): without it the window refuses and releases the eSCO link, and this
route is never asked to open.

A failed step unwinds what may be open — AFE stop, stream close, chip disable, mixer unmap, every
error kept — and the route is then `Idle` (retryable) only if the unwind was confirmed; otherwise it
is `Uncertain`, refuses to reopen, and waits for the caller's `recover()` once the DSP and the chip
are known quiet. A short, odd or over-long read is a fault, not a truncation. The period scratch is
zeroed on every way out — a read, a fault, a close, and the drop — and no sample is ever logged.

Checks: `cargo test --offline -p qcom-audio --features headset-capture` (133 tests). The values
themselves are checked by `tests/oracle.rs`, which **parses the pinned sources** under `reference/`
(the exact files and line-numbered excerpts, with their URLs, commits and hashes in
`reference/PROVENANCE.json`): the TX port table's order, `tx_ch[]`, which channel the SCO port takes,
the AFE device id and DAI mapping, the register macros and the base offset, the IFD access path, and
the channel sequence. The unit tests cover the rest: the configure/start/poll/stop life on the wire,
a refused start, a frozen clock, the bus owner's order and failures, and the route's open, 16 kHz
reads, refusals, unwinding, uncertain teardown, failed reads and erased scratch.
