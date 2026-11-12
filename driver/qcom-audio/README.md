# OnePlus6 audio foundations

`qcom-audio` is a `no_std` library for the observed A6003/enchilada SDM845 board. It implements real GENI/MAX98927 register transactions, APR framing and bounded AFE configuration/ACK tracking. The fixed native owner remains kernel-private. This library does not boot ADSP or play audio.

- `apr`: exact 20-byte APR v0 header; complete-packet AFE channel; one in-flight request; monotonic 100 ms command deadline plus independent poll bound; token/opcode/domain/length matching. ACCEPTED/events cannot complete a command. Partial sends, timeout, reset or malformed replies permanently poison the endpoint.
- `afe`: in-band SET_PARAM_V2 I2S payload and acknowledged configuration/stop states. The speaker constructor selects 48 kHz, 16-bit stereo slots, SD1 and internal word-select. `Configured` means the AFE command ACKed, not that clocks, route or speaker playback work. Start returns Unsupported.
- `max98927`: fixed address 0x3a, BE16 register index/8-bit data; readonly revision and inherited enable state. Serial-format setup requires both global and amp enables already zero, preserves unrelated bits and verifies every write. No reset, power-stage enable, gain, boost, DSM or calibration writes.
- `native`: actual adapter into the tested `qcom-geni` FIFO controller. It retains register, clock/pin/supply owners before the first GENI write, including admission failures. Unsafe construction requires a real admitted platform owner; flags and raw addresses do not qualify.
- `adsp`: exact OEM Hexagon image geometry, using the common `qcom-mdt` parser. The non-LOAD hash stays private metadata; only the thirteen PT_LOAD ranges enter the plan, including zero-file BSS. The fixed 96-byte ADSP AOP packet is data for the sole shared mailbox owner, not another mailbox implementation.
- `pas_prepare`: fixed cold Probe64→InitImage→MemSetup sequencing with original absolute lifecycle and strict raw transport/result checks. This pure state is not an initialized capability; the native kernel retains actual process/power/private NC ownership. Initial shutdown is absent from the matching R11 cold loader.
- `q6core`: one read-only GET_STATE packet and a bounded response reducer. It preserves the raw AVCS value; an ACK, ACCEPTED, event or unsupported query never substitutes for a state response. It opens no transport and grants no ADSP lifecycle authority.

Owners are retained until reset. There is no automatic retry, release/off sequence, new RSC writer, QMP link or SMEM backend. The physically qualified profile6 ADSP power owner shares the sole kernel AOP/QMP broker with MSS. Cold PAS1 initialization is under qualification; it grants no DSP/SMEM write or audio readiness.

## Board evidence and dependencies

Observed stock FDT plus live read-only Android XML capture:

- ADSP PAS 1: 0x17300000+0x100, firmware `adsp`, SMEM 423, proxy CX/XO, `adsp-pil` AOP mailbox. ADSP reserved memory 0x8c500000+0x1a00000. Public OTA adsp.mdt is 7,452 bytes, SHA256 cbb454a45ba52683b6b6e6d05276a244e561069c9d6044ea4ccc8c8c1106db0b. Static ELF parsing is not authentication or boot.
- APR travels via the LPASS GLINK SMEM transport: 0x86000000+0x200000, IPC 0x1799000c mask 0x100, raw GIC SPI 156. Shared SMEM/no-map validation and GLINK handshake remain prerequisites.
- Tavil/WCD934x uses audio SLIM-NGD 0x171c0000+0x2c000 and BAM 0x17184000+0x2a000, 9.6 MHz MCLK, PGD elemental address 00:01:50:02:17:02 and IFD 00:00:50:02:17:02. Codec reset GPIO 64. Five codec supplies reference the stock 1.8 V pm8998_s4 stub node; this is not an implemented regulator owner.
- Speaker uses one mono MAX98927L, GENI 4 I2C 0x890000+0x4000, address 0x3a, reset GPIO 69. I2C GPIO 89/90 use qup4. GCC SE vote 0x5200c bit 14, halt 0x174f0, RCG 0x174f4; wrapper clocks and actual 19.2 MHz source must be held. Stock resets low 10 ms/high 5 ms, but this library never toggles reset.
- R11 `sdm845.c` selects the MAX98927 codec for QUAT_MI2S_RX/TX, AFE 0x1006/0x1007. Actual quat RX line mask 2 selects SD1 (GPIO 61); TX mask 1 selects SD0 (GPIO 60). Clock/WS use GPIO 58/59, qua_mi2s function. CPU master uses QUAD_MI2S_IBIT 0x106, 1.536 MHz for 48 kHz x 2 x 16.
- Captured `mixer_paths_tavil.xml` has `deep-buffer-playback quat_i2s`/MultiMedia1 and `low-latency-playback quat_i2s`/MultiMedia5 routing to QUAT_MI2S_RX. Its base `speaker` and `speaker-mono` controls are commented out. These names alone do not establish the active HAL route or a speaker protection/calibration profile.

Before playback: fixed kernel ADSP power/PAS owner and finite recovery; shared AOP load-state ACK; SMP2P/GLINK/APR handshakes; LPASS clock and GPIO ownership; admitted amp supplies/reset; ASM PCM/shared-memory handling and ADM route; validated board DSM/protection profile. Missing dependencies fail closed. No profile is guessed from factory calibration or copied from a different board.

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
watchdog or restart. It never calls the PAS1 shutdown: on success the phone
reboots with the ADSP running; on failure the checker parks and the armed
watchdog resets the phone. Build the image (no phone commands) with:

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
