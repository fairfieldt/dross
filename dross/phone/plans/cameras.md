# Cameras (two rear, one front, and the flash LED): development plan

Written 2026-11-12. Baseline: webb3/f84ee13a41 at 01fea7fa.

Source tags used below (full pins in section 12):
**[SB]** stock base tree `results/oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb`
(cited by node name; decompile with `dtc`);
**[SO]** this phone's stock overlay, `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/
entry-09.dts` (see 3.1 for why this file); **[ML]** Linux v7.3; **[MM]** Linux master 7e1392a4; **[FK]** the
sdm845-mainline Linux fork at 85f1df2a; **[OP]** OnePlus kernel R11 at 1f584f0f.
Each fact is marked **verified** (read in the source), **reported** or **unconfirmed**.

## 1. Summary

The OnePlus 6 has three image sensors, all Sony, all on the SoC's camera subsystem ("Titan"/CAMSS):
a 16 MP rear main (IMX519, with optical stabilisation and autofocus), a 20 MP rear secondary
(IMX376K, autofocus) and a 16 MP front camera (IMX371, fixed focus). A dual LED flash sits on
the PMI8998 power chip. Nothing camera-related exists in the port.

Each sensor sends raw Bayer data (one colour sample per pixel) over a MIPI CSI-2 link to a receiver
(CSIPHY), a decoder (CSID) and an image front end (VFE, also called IFE). There are two ways to
get a picture:

- **(a) Raw capture.** The VFE has "raw dump" (RDI) paths that copy the decoded sensor data
  unchanged into memory. Software then turns Bayer data into colour (demosaic), corrects black
  level and white balance. This is what mainline Linux with libcamera's software ISP does on this
  SoC. It needs no firmware and no secure-world call. **This plan recommends and plans (a).**
- **(b) The full image processor** (IFE pixel path, BPS, IPE, driven by the ICP co-processor with
  firmware `CAMERA_ICP.elf` and proprietary per-sensor tuning). No open implementation exists.
  **Out of scope.**

The work is mostly: a kernel power profile for the camera subsystem (clock controller, power
domain, rails, pins); the camera's own I2C master (CCI); per-sensor register tables; the
CSIPHY/CSID/VFE register sequences; an SMMU context and a DMA buffer for the VFE to write into;
a `camerad` service; and a small program that converts a raw frame and shows it on the panel.

Two findings shape the plan:

- **The rear main camera uses MIPI C-PHY, not D-PHY.** Mainline Linux has no C-PHY support for
  this SoC (v7.3 and master); it exists only in the fork. The first sensor is therefore the rear
  secondary IMX376K (D-PHY, four lanes, a binned 2592x1940 mode).
- **No sensor has a driver in mainline Linux, and the vendor kernel holds no register tables**
  (the vendor's tables live in userspace binaries). The only public tables are in three unmerged
  fork drivers marked "stalled!". A Debian wiki page reports all three cameras working with them.

**Hardest part:** getting the first CSI-2 stream to lock (sensor PLL table, PHY lane settings,
CSID and VFE all correct at once) when the only output is the screen and each boot lasts 18 s.
The plan splits this into exits that each prove one half without the other.

**Biggest unknown:** whether the fork's sensor tables and power sequence work as written on this
phone. They are reported, not verified, and there is no second public source to compare with.

## 2. Definition of done

For the first task (stop here):

1. On the phone, under Dross, one still frame from the rear secondary camera (IMX376K, 2592x1940
   raw 10-bit) is captured through CSIPHY1, CSID0 and VFE0 RDI0, converted in software and shown
   on the panel, with the result lines printed last. The frame shows a printed colour chart placed
   in view, and the on-device check of the chart's colour blocks passes.
2. Repeatable: 5 boots in a row, each ending with stock Android back and authorised adb.
3. In the same boots: chip-ID reads of all three sensors return `0x0519`, `0x0376`, `0x0371`.
4. Two sensor-free proofs pass and stay in the test set: the CSID test pattern generator (TPG)
   to memory, and the sensor's own colour-bar pattern to memory.
5. Numbers recorded per run: frames completed, bytes per frame (6,285,600 expected for packed
   RAW10 at 2592x1940), CSID/VFE error status, time from power-on to first frame, conversion time.
6. Host tests pass for the protocol crate with a fake device; provenance file pins every source.

Out of scope for the first task (later tasks, in this order of value): preview stream (needs a
watchdog pet rule), front camera, rear main camera (C-PHY), autofocus actuators, flash and torch
(needs SPMI), colour tuning, EEPROM calibration, optical stabilisation, video, JPEG. Out of scope
entirely: the full ISP path (b), ICP firmware, face detection, secure camera.

## 3. Baseline

### 3.1 What exists

| Area | State | Evidence |
|---|---|---|
| Camera code | None. Searched the snapshot for `camss`, `csiphy`, `cci`, `imx`, `vfe`, `ife`, `csid`, `camcc`, `titan`, `camera`: hits are only the bench webcam, game cameras and SMMU console paging | `grep` over `dross/kernel`, `dross/user`, `dross/phone`, `driver/` |
| Power coordinator | Profiles UFS 1, GPU 2, MSS 3, TOUCH 4, TOUCH_COLD 5, ADSP 6, USB 7 behind syscall 151 | `dross/kernel/src/platform/aarch64/qcom_power.rs:28-36`, `dross/user/qcom-platform/BROKER.md` |
| RPMh rails already voted by a profile | `smpa3` 1.352 V, `bobb1` 3.6 V, `ldoa1` 0.88 V, `ldoa26` 1.2 V (UFS); not `vsa1`, not `ldoa21` | `dross/user/qcom-platform/src/ufs.rs:65-68` |
| GCC pages admitted (read-only) | 44000, 52000, 71000, 77000, 82000, 8c000. Not b000 (camera branches) | `dross/user/qcom-platform/README.md` |
| TLMM pins | Fixed pages for GPIO 49, 50, 88, 99, 125 only, kernel-private, v2 tile table | `qcom_geni_power.rs:14-17`, `driver/qcom-geni/PROVENANCE.md` |
| I2C | GENI I2C, kernel-private PIO for touch. No CCI | `qcom_touch.rs`, `driver/qcom-geni/` |
| SMMU | Private contexts for UFS, GPU, GMU, WLAN; proven-free bank/SMR chooser for WLAN | `smmu.rs:39-47`, `smmu_wlan.rs` |
| DMA memory | 32 MiB private non-cached pool, syscall 150; cache sync, syscall 148 | `dross/kernel/src/dma_noncached_model.rs:6`, `dross/abi/src/lib.rs:20-25` |
| User interrupts | `IRQ_BIND` 102, `IRQ_ACK` 103 | `dross/abi/src/lib.rs:298-302` |
| Watchdog | Whole-boot guard 15 s/18 s; per-kind budgets; pets only for named kinds | `qcom_watchdog_runtime.rs:15-55`, `dross/phone/WATCHDOG.md` |
| Panel output | Firmware framebuffer 1080x2280 at `0x9d400000`, CPU copy | `dross/phone/ENCHILADA.md:253-255` |
| Stock base tree | Has CAMCC, CCI, CSIPHY0-3, CSID0/1/lite, VFE0/1/lite, camera SMMU streams, GDSCs. **Has no sensor, actuator, EEPROM or flash nodes** | [SB] |
| Stock overlay (sensors, actuators, flash) | The 6T package's DTBO has an entry for project 17819 (0x459b) / hw 22 (0x16). Its binary `entry-09.dtbo` has the SHA-256 (`0905d548...99dd5`) recorded for the phone's own entry 5, so [SO] is the phone's overlay | `results/oneplus-6/port-20261111/touch/ownership/geni-overlay-lineage-4.json`, `ENCHILADA.md:227`, [SO] lines 8-10 |
| Stock kernel config | `CONFIG_SPECTRA_CAMERA=y`, `CONFIG_LEDS_QPNP_FLASH_V2=y`, `CONFIG_MSM_CAMCC_SDM845=y` | `results/oneplus-6/boot-20261111/stock-kernel-config.log` |
| Mainline v6.12 tree used by the port | `camss` and `cci` disabled; PMI8998 flash node present | `mainline-input.dtb` (`camss@acb3000`, `led-controller@d300`) |

### 3.2 What is missing

- SPMI access (needed only for the flash; owned by the buttons plan). Not found.
- A power profile for CAMCC, `TITAN_TOP`/`IFE_0` power domains, camera rails and pins.
- GCC page `0x10b000`, CAMCC `0x0ad00000`, and 19 TLMM pin pages in the kernel's admitted set.
- A CCI driver, sensor tables, CSIPHY/CSID/VFE sequences, an SMMU master for the camera streams.
- Any raw-image conversion code, a `camerad` service, a capture protocol, a demo.
- A second output channel. Frames can only be shown on the panel today.

## 4. How it works on this phone

### 4.1 Sensors

| | Rear main | Rear secondary | Front |
|---|---|---|---|
| Part | Sony IMX519 | Sony IMX376K | Sony IMX371 |
| Chip ID (reg `0x0016`, 16-bit) | `0x0519` | `0x0376` | `0x0371` |
| Stock node [SO] | `qcom,cam-sensor@0` (l.6356) | `@1` (l.6397) | `@2` (l.6437) |
| CSIPHY | 0 | 1 | 2 |
| CCI bus (master) | 0 | 1 | 0 |
| I2C address (7-bit) | `0x1a` | `0x10` | `0x10` |
| Link | C-PHY, 3 trios | D-PHY, 4 lanes | D-PHY, 4 lanes |
| Link frequency in [FK] | 500,399,375 symbols/s | 500 MHz (1000 Mbit/s per lane) | 654 MHz (1308 Mbit/s) |
| Modes with public tables [FK] | 4656x3496, 3840x2160, 2328x1748, 1920x1080, 1280x720 | 2592x1940 only (binned from 5184x3880) | 4656x3496 only |
| Packed RAW10 frame size | 5,086,680 B at 2328x1748 | 6,285,600 B | 20,346,720 B |
| Master clock | MCLK0, GPIO 13, 24 MHz | MCLK2, GPIO 15, 24 MHz | MCLK1, GPIO 14, 24 MHz |
| Reset GPIO (low = reset) | 28 | 23 | 9 |
| Analog rail enable GPIO | 27 | 78 | 104 |
| Digital rail enable GPIO | 8 | 79 | 117 |
| Focus | Actuator LC898217XC at `0x72`, supply enable GPIO 31; OIS, supply L21 2.85 V, GPIO 40 | Actuator LC898217XC at `0x74`, supply enable GPIO 77 | Fixed (no actuator node) |

Sources and marks:

- Part numbers and chip IDs: **verified** in [OP] `cam_sensor_core.c:29-33` (the vendor match
  table lists `0x519 imx519`, `0x376 imx376k`, `0x371 imx371`) and in [FK] `imx519.c:26-27`,
  `imx376.c:24-25`, `imx371.c:24-25`. Which ID sits at which position: **verified** by joining
  [SO] (CSIPHY index, CCI master, MCLK clock index 66/70/68, GPIO lists) with [FK]
  `sdm845-oneplus-common.dtsi:581-745` (local copy `results/oneplus-6t/experiments/linux/fork/`,
  byte-identical to the pin). Megapixel counts: **reported** (earlier research note,
  `hardware_and_boot_chain.md:86`).
- I2C addresses: **verified** in [FK] and in [MM] comments
  (`sdm845-oneplus-common.dtsi:449-463`); the stock tree does not hold them (see 4.6).
  [MM] also names an unidentified device `sa,sa3103` at `0x0d` on bus 1: **unconfirmed**, unused.
- C-PHY on the rear main: **verified** in [FK] DTS (`bus-type = MEDIA_BUS_TYPE_CSI2_CPHY`,
  l.596-598 and 686-690) and its commit b99105a1 ("Tested on OnePlus 6 and 6T ... IMX519").
- GPIO numbers and roles: **verified** in [SO] (`gpios`, `gpio-req-tbl-label` lines 6381-6387,
  6421-6427, 6459-6465, 6185, 6241, 6789). [FK] agrees on every pin. [FK] names the two rear
  secondary regulators the other way round (l.344-385); the stock labels (78 = `CAM_VANA_1`,
  79 = `CAM_DIG_1`) are the ones to follow. All three are switched on together, so the effect
  is the same.
- MCLK index to clock: **verified** in [OP] `qcom,camcc-sdm845.h` (MCLK0 66, MCLK1 68, MCLK2 70),
  rate `0x16e3600` = 24 MHz in [SO].

### 4.2 Rails

| Rail | Source | Value | Mark |
|---|---|---|---|
| Sensor I/O (`cam_vio`) | PM8998 LVS1, RPMh `vsa1` | 1.8 V switch | verified [SO] l.6368, [SB] `regulator-lvs1` |
| Sensor analog, digital (`cam_vana`, `cam_vdig`) | GPIO-enabled external regulators fed from PMI8998 BOB, RPMh `bobb1` (3.312 to 3.6 V) | 2.8 V analog, 1.05 V digital | BOB and GPIOs verified [SO]; the two output voltages only **reported** by [FK] l.288-342 |
| Digital regulator input | PM8998 S3, RPMh `smpa3`, 1.352 V | | reported [FK] l.297 (`vin-supply`) |
| Actuator (`cam_vaf`) | GPIO-enabled 2.8 V from BOB (`0x2ab980` µV) | 2.8 V | verified [SO] l.6177-6188, 6781-6791 |
| OIS | PM8998 L21, RPMh `ldoa21` | 2.85 V requested | verified [SO] l.6230-6249 |
| CSIPHY | L1 `ldoa1` 0.88 V; L26 `ldoa26` 1.2 V | | stock names only L1 (`mipi-csi-vdd-supply`) [SB]; Linux asks for both (`vdda-phy`, `vdda-pll`, [ML] `camss.c:1351-1356`, [FK] l.582-583) |
| Subsystem | CX and MX (`vdd_cx`, `vdd_mx` on the CAMCC node) | levels | verified [SB] `qcom,camcc@ad00000` |

Power-up order and delays: the stock order is **not in any tree** (4.6). [FK] `imx376.c`
`imx376_power_on` (same shape as `imx371.c:954-986`): enable all three supplies, wait 400 to
600 µs, release reset, start the 24 MHz clock, wait 1 to 1.2 ms. [FK] `imx519.c` waits 8 ms after
reset release. **Reported.**

### 4.3 SoC blocks

All **verified** in [SB] and equal in [ML] `sdm845.dtsi` (`camss@acb3000`, `cci@ac4a000`,
`clock-controller@ad00000`). Addresses and interrupts are in 11.1.

- **CAMCC** (camera clock controller) at `0x0ad00000`: four PLLs, the clock dividers, and six
  power domains (GDSCs). Linux configures PLL0 (L `0x1f`, alpha `0x4000`), PLL1 (`0x2a`,
  `0x1556`), PLL2 (`0x32`), PLL3 (`0x14`) at probe ([ML] `camcc-sdm845.c:1717-1739`).
- **GCC camera branches**: `gcc_camera_ahb_clk` `0x10b008`, `gcc_camera_axi_clk` `0x10b020`,
  `gcc_camera_xo_clk` `0x10b02c` ([ML] `gcc-sdm845.c:1248-1285`; Linux marks AHB and XO critical).
- **CCI**: the camera's I2C master, two buses, separate from GENI. Version 2 hardware; timing
  values in [ML] `i2c-qcom-cci.c:713-755` equal the stock tree's `hw-thigh` etc. for 100 kHz,
  400 kHz and 1 MHz with a 37.5 MHz source clock.
- **CSIPHY0-3**: "3-phase v1.0" receivers that can run D-PHY or C-PHY.
- **CSID0, CSID1, CSID-lite**: "gen2"/170. Any CSID can select any CSIPHY (`CSI2_RX_CFG0` field
  `PHY_NUM_SEL`). Each has a test pattern generator at `0x600` ([ML] `camss-csid-gen2.c:123-172`,
  [OP] `cam_ife_csid170.h:226-233`), used by Linux for this SoC (l.206-253).
- **VFE0, VFE1, VFE-lite**: VFE-170. Four RDI lines each. A write master (WM) writes one line's
  data to memory at a 32-bit device address.
- **SMMU**: the camera uses Apps SMMU streams `0x808/0`, `0x810/8`, `0xc08/0`, `0xc10/8`
  ([SB] `msm_cam_smmu_ife`; same in [ML]). They sit behind the `mnoc_hf_0` and `mnoc_hf_1`
  translation units (stream ranges `0x800+0x400`, `0xc00+0x400`), the same units the live display
  uses (streams `0x880/8`, `0xc80/8`). Their GDSC votes are GCC `0x17d040` and `0x17d048` [SB].
  Which of the four camera streams VFE0 uses is not stated anywhere: **unconfirmed**; Linux
  attaches all four to one domain.
- **Hypervisor and secure world**: mainline Linux runs this path at EL1 with no SCM call.
  **Reported** working on this phone (4.5). Nothing here needs PAS or firmware.

### 4.4 Flash and indicator

- Flash: PMI8998 peripheral at SPMI USID 3, base `0xd300` ([SO] l.2631-2636; [ML] `pmi8998.dtsi`
  `led-controller@d300`). The rear flash uses LED channels 0 and 1 (white and yellow per
  [MM] `sdm845-oneplus-common.dtsi:646-666`) through switch 0 ([SO] l.6166-6175). **Verified.**
- Stock limits ([SO] l.2648-2714): flash 1000 mA default, 1500 mA maximum per LED, 1280 ms;
  torch 300 mA default, 500 mA maximum per LED; current step 12.5 mA. [MM] states the same
  maxima. Register map: [ML] `leds-qcom-flash.c:121-135` (PMI8998 three-channel table).
- Indicator: the stock overlay has no camera-activity light. Searched [SO] for `indicator` and
  `privacy`: not found. There is an RGB notification LED (PMI8998 `0xd000`, [SO] l.2465-2520),
  which belongs to the buttons/LED plan. Under Dross the cue that the camera is on is screen text.

### 4.5 What Linux is reported to do

- [ML] and [MM]: CAMSS for this SoC with D-PHY only; CCI; no IMX519/IMX371/IMX376 driver (the
  three files return 404 on master); the OnePlus tree has only comments. **Verified.**
- [FK]: three sensor drivers and the board description, each commit prefixed "stalled!"
  (d764b9a2, 16785f54, 944ebbf2, e4239746), plus a C-PHY series for CAMSS (b99105a1 and
  following). **Verified** that they exist; their correctness is **reported**.
- Debian wiki, OnePlus 6 page (read 2026-11-12): front and rear secondary cameras work from the
  6.12 sdm845 kernel; the rear main needs 6.18. **Reported.** The postmarketOS wiki refused
  automated access; not read.
- libcamera v0.7.2 lists `qcom-camss` in its simple pipeline with the software ISP enabled
  (`src/libcamera/pipeline/simple/simple.cpp:266`). **Verified.** That is path (a).

### 4.6 What the vendor stack does not publish

In [OP] the kernel receives each sensor's I2C address, power sequence and register tables from
userspace in a probe command (`cam_sensor_core.c:450-460`, `801-823`). The tables are in
binaries under the vendor partition, not in the kernel source or the device tree. So:

- IMX376K and IMX371 have exactly one public mode each; IMX519 has five (C-PHY).
- The EEPROM and OIS chips and addresses are **not found** in any public source read. Autofocus
  has a public driver ([FK] `lc898217xc.c`: one 16-bit DAC register `0x84`, range 0 to 2047).
- If a fork table turns out wrong, the only other source is the phone's own vendor binaries
  (Stage 0 lists them; decoding them is a separate research task).

## 5. Constraints

- **Every boot is finite** (15 s bark, 18 s bite). A still capture must finish, convert and be on
  screen within the budget, without pets. The image stays on the panel until the reset. A preview
  stream needs a pet rule and is a later task.
- **Never sweep registers; no reads with clocks off.** CAMCC and every camera block may hang the
  phone if read while its bus clock is off (`dross/phone/README.md:161`). Read GCC `0x10b008`
  first; touch CAMCC only if that clock is running or after the profile has turned it on.
- **Never reset the SMMU; keep valid SMRs.** The camera shares translation units with the live
  display. Only add one bank and its SMRs; never remove a vote on `0x17d040`/`0x17d048`.
- **Shared controls stay in the kernel**: RPMh, GCC, CAMCC, TLMM. No caller-supplied voltage,
  pin, rate, address or timing. Pins must use the v2 tile table (11.3); the non-v2 table has
  already caused one wrong write on this phone (`ENCHILADA.md:117-131`).
- **Regulators and battery**: every rail vote has a fixed value from 4.2. Sensor rails are
  switched off in reverse order on every exit path the kernel still controls; a watchdog reset
  also drops the GPIOs. Nothing is voted off in RPMh (existing rule: never lower a floor).
- **Privacy**: a frame shows the user's room. Frames stay in device memory and on the panel; the
  bench recording of the panel stays under `results/`. No frame, crop or thumbnail goes into Git,
  task messages or any outside request. Do not log the sensor's fuse ID or EEPROM serial data
  ([OP] reads them at probe; Dross has no need to).
- **Flash**: bright, and a real battery load with nothing managing the battery. Bounded current
  and the hardware safety timer always on (6, 7 Stage 8).
- **Memory**: the non-cached pool is 32 MiB and shared with the GPU path. The first task does not
  start the GPU in camera boots and uses one 6.3 MB frame buffer.
- **Image size**: camera boots carry no modem firmware; the additions are small.
- On-screen text is short and plain: "Camera on", "Photo taken", "Camera test passed".

## 6. Design

| Piece | Where | New or changed | Purpose |
|---|---|---|---|
| `qcom-camss` crate (`no_std`) | `driver/qcom-camss/` | new | CCI queue protocol; CSIPHY, CSID, VFE sequences; sensor tables; raw unpack and demosaic; fake device; host tests |
| Provenance and table tools | `driver/qcom-camss/PROVENANCE.md`, `tools/` | new | Pins for every source; a script that re-extracts sensor tables from the pinned fork files and diffs them against the Rust tables |
| Camera power plan (pure) | `dross/user/qcom-platform/src/camera.rs` | new | Fixed votes, clock plan, GDSC order, pin and rail sequence per sensor; host-tested like `ufs.rs` |
| Kernel profile `CAMERA` | `dross/kernel/src/platform/aarch64/qcom_camera_power.rs`, `qcom_power.rs`, `qcom.rs` | new, changed | FDT admission; `resource/qcom-camera-power`; holds rails, GCC branches, CAMCC PLLs/dividers/branches, `TITAN_TOP` and `IFE_0` GDSCs, CCI and MCLK pin functions |
| Fixed sensor power call | `dross/kernel/src/platform/aarch64/qcom_camera_sensor.rs`, `dross/kernel/src/syscall/camera.rs`, `dross/abi/src/lib.rs` | new, changed | `CAMERA_SENSOR(lease, sensor 0..2, ON or OFF)`: runs the fixed rail/reset/MCLK sequence. No other operands |
| SMMU master `Camera` | `smmu.rs`, new `smmu_camera.rs` | changed, new | One private bank, four SMRs, chosen and installed by the WLAN rules; `resource/qcom-camera-dma` |
| Watchdog budgets | `qcom_watchdog_runtime.rs` | changed | Budgets for camera power and one capture; no pet span |
| Data-path grants | `qcom.rs` | changed | `resource/qcom-camera-cci`, `-csiphy1`, `-csid0`, `-vfe0` MMIO and their interrupts, given only to the holder of the lease |
| `camerad` | `dross/user/camerad/` | new | Owns CCI, CSIPHY, CSID, VFE and the frame buffer; serves the capture protocol |
| `camcheck` | `dross/phone/camcheck/` | new | Runs the stage's checks, converts a frame, draws it, prints result lines |
| Stage 0 collector | `dross/phone/camera_reference.py` | new | adb-only reference under stock Android |

**Kernel and user split.** CAMCC is a clock controller, like GPUCC, so it stays in the kernel
with the rails and pins. CCI, CSIPHY, CSID and VFE are camera-only data-path blocks, so `camerad`
gets their MMIO pages and interrupts by name, as `ufsd` gets the UFS controller. This differs from
touch, where I2C runs inside the kernel, because the GENI wrapper is shared and CCI is not. The
kernel must add the CAMCC page, GCC `0x10b000` and the camera pin pages to the ranges that raw
physical grants cannot reach (`qcom_geni_power.rs` `kernel_mmio_owned` is the model).

**Admission.** The kernel checks the handed tree (ABL has applied the phone's own overlay):
`qcom,cam_cc-sdm845-v2` at `0xad00000`, `qcom,cci` at `0xac4a000`, `qcom,csiphy-v1.0`,
`qcom,csid170`, `qcom,vfe170`, and for each `qcom,cam-sensor@N` the exact `csiphy-sd-index`,
`cci-master`, `gpios` and clock index from 4.1. Any difference refuses the profile.

**First sensor: IMX376K.** It is the only sensor that is D-PHY (lane table in mainline), has a
small frame (6.3 MB) and has a public table. The front IMX371 is the fallback: fixed focus, but
only a 16 MP mode (20.3 MB per frame, higher lane rate). The rear main waits for a C-PHY task.
The IMX376K lens rests wherever its unpowered actuator leaves it, so the chart check must not
depend on sharpness (see below).

**Path through the SoC: CSIPHY1 to CSID0 to VFE0 RDI0, write master 0.** This is the non-lite
path that the Linux register definitions and the stock "svs" clock table describe. The lite pair
(CSID-lite, VFE-lite) needs no `IFE_0` power domain and is the fallback if that domain misbehaves;
its CSID RDI registers sit at `0x200` instead of `0x300` ([ML] `camss-csid-gen2.c:70`).

**Buffer.** One frame buffer from the non-cached pool, mapped at a fixed device address at or
above `0x07400000` (the start of the stock "io" region [SB]). The VFE writes packed RAW10
(Linux uses `MODE_MIPI_RAW`: the CSI payload unchanged). A second buffer is not needed for
stills: stop the write master after the chosen frame.

**Sensor tables.** Transcribe from [FK] by script, never by hand, into `const` tables with the
source file, commit and line range beside each. Licence is GPL-2.0, same as the kernel-side files
here. `camerad` sends them over CCI as 16-bit address, 8- or 16-bit data writes (at most 11 bytes
per CCI write, [ML] `i2c-qcom-cci.c:715-718`).

**Capture protocol.** Fixed-size versioned requests, modelled on `qcom-platform`'s `protocol`:
`Identify` (three chip IDs), `Capture{sensor, source}` where source is `Live`, `SensorPattern` or
`CsidPattern`, and `Stop`. The reply carries a read-only memory handle and a header: width,
height, stride bytes, bit depth, packing, Bayer order, frame sequence, CSID and VFE status words.
No caller register, address, exposure table or timing. Exposure is chosen by `camerad` from a
short fixed list using the frame's mean level (at most three tries).

**Conversion and display.** Unpack RAW10; subtract a black level measured from the frame (a fixed
value has no source: **unconfirmed**); make one RGB pixel from each 2x2 Bayer cell (2592x1940
becomes 1296x970); apply grey-world white balance and a fixed gamma; rotate by 90 degrees. The
result, 970x1296, fits the 1080x2280 panel without scaling. The stock tree and the fork disagree
on the rotation direction (roll 90 in [SO] l.6402; `rotation = <270>` in [FK]); the chart has a
corner mark that decides it. CPU only; the GPU path is optional and not planned.

**Proof without exporting a frame.** Three checks run on the device and print numbers only:
(1) CSID TPG: byte pattern rule holds over the whole buffer and two frames are equal;
(2) sensor colour bars (register `0x0600`, value 2, [FK] `imx376.c:69`, `575-581`): eight vertical
bands with the expected colour order; (3) live: mean R, G, B for a 4x4 grid of blocks, compared
with a chart of four large colour quadrants and a corner mark. Large blocks survive defocus.
The bench camera films the panel showing the image, which is the human-readable record.

## 7. Work plan

Boots are batched per stage. Total for the first task: about 20. Stages 1 and 0 start at once.
Stages 4 and 5 are independent of each other after Stage 3 and can be developed in parallel
(one phone, so their boots are queued through gpuq, machine `oneplus6`).

**Stage 0. Stock reference (no Dross boot; adb only).**
`camera_reference.py` records `dumpsys media.camera` (camera count, facing, pixel array sizes,
orientation, flash availability), `getprop` camera lines, and a listing (names and sizes only) of
the vendor camera library directories. Optional, user's choice: one stock photo of the chart per
camera, pulled to `results/` as a visual reference.
Exit: `stage0.json` with three cameras listed.

**Stage 1. Host work (no phone).**
Build `driver/qcom-camss`: CCI engine against a fake that models queues, NACK and the read
buffer; table extraction tool and tables for IMX376K (then IMX371, IMX519); CSIPHY D-PHY
sequence; CSID and VFE sequences against a fake that produces TPG frames; RAW10 unpack,
demosaic, block statistics, with golden vectors. Add `camera.rs` power plan tests (vote list,
order, refusal on any metadata mismatch) and run `tools/check-kernel-power.py` cases for the new
profile. Exit: `cargo test` green; provenance file complete; tool reproduces the tables from
the pinned sources.

**Stage 2. Read-only inventory (2 boots).**
Print: GCC `0x10b008`, `0x10b020`, `0x10b02c`; only if the AHB clock runs, CAMCC `0xb134`
(`TITAN_TOP` GDSC), `0x9004` (`IFE_0`), and the four PLL mode words; CTL and IO words of the 19
pins in 11.3; SMMU rows matching the four camera streams, and the count of free SMRs and banks;
the admitted camera nodes of the handed tree. No writes.
Exit: lines `camera-inventory: ahb=.. gdsc=.. pins ok smr-free=N bank-free=M fdt=match`, equal in
both boots.

**Stage 3. Power profile (2 boots).**
Acquire `CAMERA` under the guard: rail votes (`vsa1` on; `bobb1`, `smpa3`, `ldoa1`, `ldoa26`
at the values in 3.1; CX/MX levels as the stock CAMCC node requires), GCC branches, `TITAN_TOP`
GDSC, PLL0 and PLL2, then `slow_ahb` 80 MHz, `camnoc_axi`, `soc_ahb`, `cpas_ahb`, `cci` 37.5 MHz.
Then `camerad` reads three version words: CCI `0x0`, CSID0 `0x0`, VFE0 `0x0` (after `IFE_0` on).
Exit: `camera-power: gdsc on, 4 clocks running, cci=.. csid=.. vfe=..` with non-zero versions
that match across boots. This is the first proof that the subsystem is alive.

**Stage 4. Test pattern to memory, no sensor (3 boots).**
Install the SMMU bank and SMRs; map the buffer; reset CSID0 (`RST_STROBES`, wait for the reset
interrupt) and VFE0 (`GLOBAL_RESET_CMD`); program the TPG for 2592x1940 RAW10 with the
incrementing payload, RDI0, write master 0, `REG_UPDATE`; wait for two buffer-done interrupts.
Exit: `camera-tpg: 2 frames, 6285600 bytes, pattern ok, csid-err=0 vfe-err=0`. Proves clocks at
capture rates, CSID, VFE, bus, SMMU and memory with no sensor and no I2C.

**Stage 5. Sensors answer (2 boots; independent of Stage 4).**
For each sensor in turn: `CAMERA_SENSOR(ON)`, CCI reset and init at 100 kHz, read `0x0016`,
`CAMERA_SENSOR(OFF)`. One boot covers all three.
Exit: `camera-id: 0519 0376 0371`. Proves rails, reset, MCLK, pins and CCI for every camera.

**Stage 6. Sensor colour bars through the link (3 boots).**
IMX376K: common table, mode table, link table, test pattern on, stream on. CSIPHY1 D-PHY
sequence with four data lanes and the clock lane; CSID0 selects PHY 1; capture one frame after
skipping the first few. Exit: `camera-bars: 8 bands ok, crc-errors=0`. Proves the sensor tables,
the PHY and the lane mapping with a known image and no view of the room. If no frame arrives,
the CSID receive interrupt status says which side failed (section 10).

**Stage 7. A real still on screen (7 boots: 2 to tune, then 5 in a row).**
Test pattern off; exposure from the fixed list; capture; convert; draw; print block means and
the chart verdict. The screen shows "Camera on" while streaming and "Photo taken" with the image.
Exit: `camera-still: 2592x1940, chart ok, convert=.. ms, total=.. ms` in 5 consecutive boots.
**The first task stops here.**

**Later tasks (each its own plan section when taken up).**
- Preview: needs the long-session pet rule (#2035/#2020) or a camera kind in
  `qcom_watchdog_runtime.rs` where each completed frame may pet inside a fixed span; two buffers
  and ping-pong addressing; conversion fast enough for the frame rate.
- Front camera (IMX371): same path with CSIPHY2 and a 20.3 MB buffer.
- Rear main (IMX519): C-PHY lane table and lane-enable bits from [FK]
  (`camss-csiphy-3ph-1-0.c:226-286`, `1209-1340`; the table equals [OP]
  `cam_csiphy_1_0_hwreg.h:222-262`), CSID `PHY_TYPE_SEL` set, sensor C-PHY tables.
- Autofocus: `cam_vaf` enable GPIO and one DAC register over CCI.
- **Stage 8, flash (depends on the buttons plan's SPMI register access, read and write).**
  Read type and subtype (`0xd304` = `0x18`, `0xd305` = `0x03` per [ML] `leds-qcom-flash.c:20-25`)
  and the status bytes first. Then one LED, 100 mA, safety timer enabled at 500 ms, software
  strobe; both numbers are this plan's choice, inside the stock limits in 4.4. Exit: the bench
  recording shows one flash of about half a second and the status bytes show no fault.
- Colour tuning, EEPROM calibration, OIS, video, export over USB.

## 8. Tests and evidence

| Level | What | Command or tool |
|---|---|---|
| Host | CCI engine, sequences, tables, conversion, statistics | `cargo test -p qcom-camss` |
| Host | Tables equal the pinned sources | `driver/qcom-camss/tools/extract-sensor-tables.py --check` |
| Host | Power plan and profile custody cases | `cargo test -p qcom-platform --lib`; `tools/check-kernel-power.py` |
| Host | SMMU chooser for one bank and four SMRs, refusal on overlap | kernel `smmu` unit tests |
| Phone, stock | Reference | `dross/phone/camera_reference.py` |
| Phone, Dross | Stages 2 to 7 | `build_enchilada.py --probe-watchdog --module ...`, `record_boot.py` |

Each phone run records, in a new directory under `results/oneplus-6/cameras-YYYYMMDD/`: source
SHA, image hash, the commands, `observations.json` with the result lines read from the recording,
the recording itself, the adb return time, battery level before and after, and the gpuq ticket.
Recordings from Stage 7 show the room on the phone's screen: they stay in `results/` and are not
attached to messages. `QEMU`: the `sdm845-lite` model has no camera blocks; no QEMU stage.

## 9. Working alongside other work

- **Depends on:** nothing for the first task beyond what is in the snapshot. Flash depends on
  the buttons, vibration, LED plan, stage that delivers SPMI register read and write. Preview
  depends on the long-session watchdog rule (#2035/#2020).
- **Optional and very helpful:** the USB device plan. With a shell over USB, stage results stop
  depending on reading the screen, sessions can be longer, and (the user's decision) frames
  could be copied to `results/` for offline debugging of conversion. It roughly halves the boots.
- **Provides:** a CAMCC/GDSC profile pattern; a generic "GPIO-enabled rail with fixed sequence"
  kernel piece that the fingerprint and sensors plans may reuse; a second SMMU chooser user.
- **Shared files:** `qcom_power.rs` (profile number), `dross/abi/src/lib.rs` (syscall number),
  `qcom.rs`, `smmu.rs`, `qcom_watchdog_runtime.rs`, `ledger`/command-DB resource union (`vsa1`
  is new). Take the next free profile and syscall numbers from #2020 at branch time.
- **TLMM:** this plan writes 16 pins directly in the kernel, as touch does. If the buttons plan
  lands a general TLMM path first, use it for the output pins.
- **Phone time:** about 20 boots, in six batches. No radio is used. Nothing transmits.
- **Landing:** branch from `webb3/f84ee13a41`; #2020 merges. Stage 1 can land alone.

## 10. Risks and decisions

| Risk | How it shows | What separates it from the alternatives | Response |
|---|---|---|---|
| Reading CAMCC with its bus clock off hangs the phone | Stage 2 boot ends at the bite with no line | GCC `0x10b008` is printed before any CAMCC read | Skip CAMCC reads in Stage 2 when the clock is off; read them in Stage 3 |
| Fork sensor table or power order is wrong | Stage 5 passes, Stage 6 has no frame | CSID RX status: no start-of-frame at all (sensor or PHY) against CRC/ECC errors (lane rate or settle) | Try 100 kHz CCI, longer delays; compare with [OP] IMX-family settings; fall back to IMX371; last resort, decode the vendor binaries |
| PHY settings wrong for this board | Same as above | Stage 4 (TPG) passes, so CSID, VFE and memory are good; PHY interrupt status shows lane errors | Settle count per the Linux formula (18 for 500 MHz with a 269.33 MHz timer clock); check lane order |
| Bus bandwidth or translation unit not voted | Stage 4: write master overflow or violation, or an SMMU fault | Stage 3 passes; VFE bus status bits name overflow | Add the multimedia bus votes that the stock `qcom,cam-cpas` node lists [SB]; Linux votes none for CAMSS, so this is **unconfirmed** either way |
| No free SMRs or bank | Stage 2 counts | Printed counts | Stop and review with the SMMU owner; do not reuse a foreign row |
| `IFE_0` GDSC does not come up | Stage 3 VFE version read refused | GDSC status word | Use the lite pair |
| Out-of-focus secondary camera | Stage 7 image is blurred | Block means still pass | Accept for the first task; autofocus task powers the actuator |
| Handed tree differs from [SO] | Admission refuses in Stage 2 | Printed mismatch | Correct tables from the handed tree |
| Rail left on after a failure | Phone warm near the camera after a hung boot | None on screen | Reverse sequence on every controlled exit; the reset drops GPIOs; never leave a hung phone unattended (`README.md` rules) |
| Private image leaves the lab | A frame in Git or a message | Review | Print numbers only; recordings stay in `results/` |

Decisions that are the user's:

- Where the cameras point. The rear cameras need a chart in view (they see the bench if the phone
  lies on its back); the front camera faces the bench webcam side. A printed chart of four colour
  quadrants with a corner mark is proposed.
- Whether Stage 0 takes stock reference photos, and whether the vendor camera binaries may be
  copied to `results/` for later decoding.
- Whether live frames may ever be copied off the phone once USB works.
- Whether and when the flash is fired, and the 100 mA / 500 ms bound.
- Whether the front camera (which faces the person at the bench) comes before the rear main.

## 11. Reference

### 11.1 Blocks ([SB]; equal in [ML] `sdm845.dtsi`)

| Block | Base, size | SPI interrupt |
|---|---|---|
| CCI | `0x0ac4a000`, `0x4000` | 460 |
| CSIPHY0 / 1 / 2 / 3 | `0x0ac65000` / `66000` / `67000` / `68000`, `0x1000` | 477 / 478 / 479 / 448 |
| CSID0 / CSID1 / CSID-lite | `0x0acb3000` / `0x0acba000` / `0x0acc8000`, `0x1000` | 464 / 466 / 468 |
| VFE0 / VFE1 / VFE-lite | `0x0acaf000` / `0x0acb6000` / `0x0acc4000`, `0x4000` | 465 / 467 / 469 |
| CAMCC | `0x0ad00000`, `0x10000` | none |
| GDSCs in CAMCC | `TITAN_TOP` `0xb134`, `IFE_0` `0x9004`, `IFE_1` `0xa004` | |
| ICP, IPE, BPS, JPEG, FD, LRME | present in [SB]; not used | |

### 11.2 Clocks for the first task ([ML] `camcc-sdm845.c`; stock rates [SB])

| Clock | Rate | Source |
|---|---|---|
| `cci_clk_src` (RCG `0xb0d8`) | 37.5 MHz | PLL0 even, divide 16 |
| `mclk2_clk_src` (RCG `0x4044`; MCLK0 `0x4004`, MCLK1 `0x4024`) | 24 MHz | PLL2 even, divide 10, M/N 1/2 |
| `slow_ahb_clk_src` | 80 MHz | PLL2 even, divide 6 |
| `cphy_rx_clk_src` | 384 MHz | PLL3 even |
| `csi1phytimer_clk_src` | 269,333,333 Hz | PLL1 even, divide 3 |
| `ife_0_csid_clk_src` | 384 MHz (stock svs) | PLL3 even |
| `ife_0_clk_src` | 404 MHz (stock svs) | PLL1 even, divide 2 |
| Branches | `camnoc_axi`, `soc_ahb`, `cpas_ahb`, `cci`, `mclk2`, `csiphy1`, `csi1phytimer`, `ife_0`, `ife_0_axi`, `ife_0_csid`, `ife_0_cphy_rx` | halt registers in the same file |

### 11.3 Pins

TLMM base `0x03400000` [SB]; v2 tiles NORTH `+0x500000`, SOUTH `+0x900000`, EAST `+0x100000`;
pin page = base + tile + `0x1000` x pin; CTL at `+0`, IO at `+4` ([OP] `pinctrl-sdm845-v2.c:28-53`
and the rows for each pin; file hash equals the one in `driver/qcom-geni/PROVENANCE.md`).
None is in the forbidden pages listed in `dross/phone/README.md`.

| Pin | Tile | Page | Use | Function |
|---|---|---|---|---|
| 8 | EAST | `0x03508000` | rear main digital rail enable | gpio out |
| 9 | EAST | `0x03509000` | front reset | gpio out |
| 13, 14, 15 | SOUTH | `0x03d0d000`, `e000`, `f000` | MCLK0, MCLK1, MCLK2 | `cam_mclk` (1) |
| 17, 18 | SOUTH | `0x03d11000`, `12000` | CCI bus 0 data, clock | `cci_i2c` (1), pull-up |
| 19, 20 | SOUTH | `0x03d13000`, `14000` | CCI bus 1 data, clock | `cci_i2c` (1), pull-up |
| 23 | SOUTH | `0x03d17000` | rear secondary reset | gpio out |
| 27, 28 | EAST | `0x0351b000`, `c000` | rear main analog enable, reset | gpio out |
| 31 | NORTH | `0x0391f000` | rear main actuator supply | gpio out |
| 40 | SOUTH | `0x03d28000` | OIS | gpio out |
| 77, 78 | EAST | `0x0354d000`, `e000` | rear secondary actuator supply, analog enable | gpio out |
| 79 | NORTH | `0x0394f000` | rear secondary digital enable | gpio out |
| 104, 117 | NORTH | `0x03968000`, `0x03975000` | front analog, digital enable | gpio out |

Drive strength 2 mA throughout [SO] l.5769-6157, 6744-6770. First task writes 13 to 20, 23, 78,
79 for capture and 8, 9, 27, 28, 104, 117 for the chip-ID stage.

### 11.4 Where the register sequences are

| Sequence | File and lines |
|---|---|
| CCI registers, init, reset, read, write | [ML] `drivers/i2c/busses/i2c-qcom-cci.c:15-79`, `228-420`, `713-755` |
| CSIPHY D-PHY lane table, enable order, settle count | [ML] `camss-csiphy-3ph-1-0.c:148-222`, `1003-1023`, `1151-1192`; common registers at offset `0x800` (l.1216) |
| CSID gen2: RX config, RDI config, TPG, reset | [ML] `camss-csid-gen2.c:174-193`, `256-322`, `206-253`, `393-417` |
| VFE-170: reset, write master, address update, register update, interrupts | [ML] `camss-vfe-17x.c:184-205`, `207-248`, `256-265`, `267-278`, `328-372` |
| Clock rates Linux requests | [ML] `camss.c:1257-1525` |
| IMX376K tables | [FK] `drivers/media/i2c/imx376.c:165-178` (link), `180-456` (common), `458-556` (mode) |
| IMX371 tables | [FK] `imx371.c:165-178`, `180-322`, `324-413` |
| IMX519 tables | [FK] `imx519.c:216-490` (common), `532-570` (C-PHY), `601-735` (modes) |
| Vendor PHY tables (cross-check) | [OP] `cam_csiphy_1_0_hwreg.h:28-56`, `58-140` (2-phase), `222-300` (3-phase) |

Derived values to confirm in Stage 1 against those files, not to copy from here: CSIPHY lane
enable `0xd5` (clock plus data positions 0 to 3); CSID `CSI2_RX_CFG0` `0x00132103` (four lanes,
positions 0-3, PHY 1); RAW10 data type `0x2b` (standard CSI-2 value; take it from `camss-csid.h`).

### 11.5 Flash ([SO] l.2631-2757; [ML] `leds-qcom-flash.c:17-135`)

| Item | Value |
|---|---|
| Location | SPMI USID 3, base `0xd300` |
| Safety timer | `0x40 + ch`, bit 7 enable, 10 ms steps, 1280 ms maximum |
| Target current | `0x43 + ch`, 7 bits, steps of 12.5 mA (flash) or 5 mA (torch) |
| Module enable; resolution; strobe; channel enable | `0x46` bit 7; `0x47`; `0x49 + ch`; `0x4c` bits 0-2 |
| Status | `0x08`, `0x09`, `0x0a` |
| Stock limits | flash 1500 mA and 1280 ms; torch 500 mA; total cap in the vendor driver 3750 mA |

## 12. Sources

- [ML] Linux v7.3, commit c03c1a14507dfaf8b856c2608f9ac216021fc222:
  `https://github.com/torvalds/linux/blob/c03c1a14507dfaf8b856c2608f9ac216021fc222/` +
  `drivers/media/platform/qcom/camss/{camss.c,camss-csiphy-3ph-1-0.c,camss-csid-gen2.c,`
  `camss-csid.c,camss-vfe-17x.c,camss-vfe.c}`, `drivers/i2c/busses/i2c-qcom-cci.c`,
  `drivers/clk/qcom/{camcc-sdm845.c,gcc-sdm845.c}`, `include/dt-bindings/clock/qcom,camcc-sdm845.h`,
  `arch/arm64/boot/dts/qcom/{sdm845.dtsi,pmi8998.dtsi}`, `drivers/leds/flash/leds-qcom-flash.c`.
- [MM] Linux master, commit 7e1392a42ea288d70a266f6553fe06f57f8647ea (read 2026-11-12):
  `arch/arm64/boot/dts/qcom/sdm845-oneplus-common.dtsi` (local copy
  `results/oneplus-6t/experiments/linux/upstream-master/`); no C-PHY in
  `camss-csiphy-3ph-1-0.c`; `drivers/media/i2c/{imx519,imx371,imx376,lc898217xc}.c` absent.
- [FK] sdm845-mainline Linux, branch `sdm845/7.1-dev`, commit
  85f1df2a4ec71d7a91dd95a7a49f889d1595ffa8:
  `https://gitlab.com/sdm845-mainline/linux/-/blob/85f1df2a4ec71d7a91dd95a7a49f889d1595ffa8/` +
  `drivers/media/i2c/{imx519.c,imx376.c,imx371.c,lc898217xc.c}`,
  `drivers/media/platform/qcom/camss/camss-csiphy-3ph-1-0.c`,
  `arch/arm64/boot/dts/qcom/sdm845-oneplus-common.dtsi`. Commits d764b9a2, 16785f54, 944ebbf2,
  e4239746 (sensors and board, "stalled!"), b99105a1 and following (C-PHY), 3d537b8d (actuator).
- [OP] OnePlus kernel, branch `oneplus/SDM845_R_11.0`, commit
  1f584f0fefc7a67853f95b00880847a0d4302d1c:
  `https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845/blob/1f584f0fefc7a67853f95b00880847a0d4302d1c/`
  + `drivers/media/platform/msm/camera/cam_sensor_module/cam_sensor/cam_sensor_core.c`,
  `.../cam_csiphy/include/cam_csiphy_1_0_hwreg.h`,
  `.../cam_isp/isp_hw_mgr/isp_hw/ife_csid_hw/cam_ife_csid170.h`,
  `drivers/pinctrl/qcom/pinctrl-sdm845-v2.c`, `drivers/leds/leds-qpnp-flash-v2.c`,
  `include/dt-bindings/clock/qcom,camcc-sdm845.h`.
- libcamera v0.7.2, commit 191e202178f02430b5942397c70d215cdd2056fa:
  `src/libcamera/pipeline/simple/simple.cpp`, `src/libcamera/software_isp/debayer_cpu.cpp`
  (`https://github.com/libcamera-org/libcamera`).
- Debian wiki, "InstallingDebianOn/OnePlus/OnePlus6", camera section, read 2026-11-12:
  `https://wiki.debian.org/InstallingDebianOn/OnePlus/OnePlus6` (reported status only).
- Local: [SB], [SO], `results/oneplus-6/boot-20261111/{stock-dtbo.log,firmware-extract.log,`
  `stock-kernel-config.log,getprop.log}`, `results/oneplus-6t/experiments/linux/fork/`,
  `results/oneplus-6t/research_notes/OnePlus 6T dross port proposal/linux_subsystem_support.md`.
- In tree: `dross/phone/{ENCHILADA.md,README.md,WATCHDOG.md}`,
  `dross/user/qcom-platform/{README.md,BROKER.md,src/ufs.rs,src/geni.rs}`,
  `dross/kernel/src/platform/aarch64/{qcom_power.rs,qcom.rs,qcom_geni_power.rs,qcom_touch.rs,`
  `smmu.rs,smmu_wlan.rs,qcom_watchdog_runtime.rs}`, `dross/kernel/src/dma_noncached*.rs`,
  `dross/abi/src/lib.rs`, `driver/qcom-geni/PROVENANCE.md`, `AGENTS.md`.

Open questions for the task (all marked unconfirmed above): output voltages of the GPIO-enabled sensor regulators; stock power-up order; black level;
which camera stream ID VFE0 uses; whether bus or translation-unit votes are needed beyond what
the bootloader leaves; the lens position of the unpowered IMX376K; EEPROM and OIS parts.
