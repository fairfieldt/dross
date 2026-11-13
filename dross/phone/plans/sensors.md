# Sensors (motion, proximity, ambient light): development plan

Written 2026-11-12. Baseline: webb3/f84ee13a41 at 01fea7fa.

Paths are relative to the repository root unless they start with `results/`, which is the primary
checkout's evidence tree. Each fact is marked **verified** (read in the named source), **reported**
(a third party says so) or **unconfirmed**.

## 1. Summary

The OnePlus 6 has an accelerometer, gyroscope, magnetometer, proximity sensor and ambient light
sensor. None of them is wired to the main processor. They sit behind the SLPI ("sensor low power
island"), a separate Hexagon DSP that runs signed vendor firmware with the sensor drivers inside
it. The main processor never touches a sensor bus. It loads the SLPI firmware, then exchanges
messages with it.

The work is therefore almost all plumbing, in four layers:

1. Load a third remote processor (after the modem and the audio DSP): power, the secure-world
   loader (PAS, "peripheral authentication service", id 12), ready signal, a GLINK edge.
2. A second QRTR link (QRTR is Qualcomm's message router; the SLPI is its own node on its own edge).
3. FastRPC, a remote-procedure-call transport over GLINK plus shared memory. The SLPI uses it in
   the reverse direction to read files from the main processor: the **sensor registry**, a tree of
   small files that tells the firmware which sensor parts exist, on which bus, with which
   calibration. Without it the firmware lists no sensors.
4. A client for the sensor service: QMI service 400 carrying protobuf-encoded requests and events.

Open-source code for layers 3 and 4 exists for mainline Linux (`hexagonrpcd`, `libssc`) and is
reported to give working sensors on this phone under postmarketOS. So the path is known to be
possible with the stock firmware and no OnePlus daemon.

**Hardest part:** FastRPC and the file service. It needs two GLINK channels on one edge (today's
endpoint serves one), memory handed to the DSP through a secure-world ownership call, and a
listener loop whose file requests are only known once the firmware makes them.

**Biggest unknown:** whether this phone's SLPI firmware brings up its sensors from a registry
that Dross can supply (generated from public configuration files, or read from the phone's
`persist` partition), and exactly which files it asks for. Stage 5 proves the cheaper half first:
the SLPI boots and announces service 400 on QRTR. If that fails, the plan stops there.

The sensor parts themselves are **unconfirmed**; Stage 0 reads them from Android.

## 2. Definition of done

Observable on the phone, three boots in a row for each unattended item:

- `SLPI running` after PAS 12 authentication, with the ready bit seen in under 1 s.
- QRTR HELLO from the SLPI node and service 400 announced; the node and port are printed.
- The registry is served over FastRPC and the firmware reports the `registry` data type present.
- With the phone flat in the camera rig: five accelerometer samples whose magnitude is
  9.8 ± 0.5 m/s², one lux value, one proximity state; each within the Stage 0 Android reference
  for the same pose (accelerometer per-axis ± 0.5 m/s²; proximity equal; lux within a factor of 2).
- Attended, one batch: a person turns the phone through portrait, landscape left, landscape right
  and upside down, and the screen shows the matching word within 1 s each time; covers the top
  edge and the screen shows `Near`, uncovers and it shows `Far`; shades the phone and the lux
  number falls. The camera recording is the evidence.
- A `sensord` service that any Dross program can subscribe to for orientation, proximity and lux.

Out of scope: live rotation of the desktop (the compositor work that consumes the orientation
signal), backlight control from lux, screen blanking from proximity, compass heading and
magnetometer calibration (raw magnetometer and gyroscope samples are in scope, only as numbers),
step counting and gesture types, the hall (cover) switch (a GPIO key; buttons plan), SLPI restart
after a crash, sleep with the SLPI awake, CHRE (the Android "context hub" programs in
`/dsp/sdsp`), and any audio or voice sensor type (section 5).

## 3. Baseline

### 3.1 What exists

| Area | State | Evidence |
|---|---|---|
| MSS and ADSP loading | Work on the phone. ADSP: power profile 6, PAS 1 InitImage/MemSetup, 13 segments, AuthAndReset, SMP2P ready after 18 ms, one APR exchange | `driver/qcom-audio/README.md`; `dross/kernel/src/platform/aarch64/qcom_adsp_{power,prepare,start,irqs,smem}.rs`; `results/oneplus-6/port-20261111/adsp-apr-3/observations.json` |
| PAS calls | Fixed per processor. PAS id 1 and the ADSP region are literals | `driver/qcom-audio/src/pas_prepare.rs:46-48` |
| AOP load-state mailbox | One kernel owner, two fixed clients (modem, adsp) | `dross/kernel/src/platform/aarch64/qcom_aop.rs:22,36-39`; `driver/qcom-mss/src/qmp.rs:12-20` |
| MDT parser, load bundle | Shared parser; ADSP bundle format with per-part hashes | `driver/qcom-mdt/`; `driver/qcom-audio/src/adsp_load_bundle.rs` |
| SMP2P receiver, GLINK SMEM edge | ADSP versions with fixed items and doorbell bits | `driver/qcom-audio/src/adsp_smp2p.rs:12-16,101-104`; `adsp_glink.rs:15-20` |
| GLINK endpoint | One channel per edge (`IPCRTR` or `apr_audio_svc`); commands for other channels are dropped | `driver/wcn3990/src/glink.rs:167-172`; `driver/qcom-audio/README.md` (`adsp_apr`) |
| QRTR router | Multi-service, one peer node per router, user ports from 0x1000, 4096-byte datagram limit, 128 kept servers | `driver/wcn3990/src/router.rs:1-37,439-444` |
| Modem link syscalls | Numbers 132-136 defined in the ABI; kernel half in progress; 137-143 held for Wi-Fi | `dross/abi/src/lib.rs:66-99`; `results/oneplus-6/gps-20261112/kernel-half.md` |
| QMI envelope, service locator | QMI codec; locator (service 64) fixed to `msm/modem/wlan_pd` | `driver/wcn3990/src/qmi.rs`; `driver/wcn3990/src/servreg.rs:8-15` |
| SLPI domain files | `slpir.jsn`, `slpius.jsn` hashed and parsed: `msm/slpi/root_pd` and `msm/slpi/sensor_pd`, instance 90, service `tms/servreg` | `driver/wcn3990/SERVREG-OEM.json`; `results/oneplus-6/port-20261111/wifi/oem-servreg-jsn-inventory.json:116-145` |
| SLPI firmware inventory | `slpi.mdt` (7,964 bytes) and 21 segment files, 6,858,699 bytes in total, in the OTA's modem image, with hashes | `results/oneplus-6/port-20261111/wifi/modem-fat-list.log:209-230`; `wifi/modem-fat-assets.json` |
| Reserved memory | The adapted tree keeps stock's and mainline's regions, so `0x96700000..0x97c00000` is no-map | `dross/phone/enchilada_dtb.py:15-45`; `dross/phone/no_map.py:16-17` |
| SCM memory assignment | Fixed requests for the modem only | `dross/kernel/src/platform/aarch64/qcom_mss_assign.rs` |
| Android state | `vendor.sensors` (sscrpcd), `vendor.sensors.qti`, `vendor.sensors-hal-2-0-multihal`, `sensorscal-hal-1-0` running; stock kernel has `CONFIG_SENSORS_SSC=y`, `CONFIG_MSM_ADSPRPC=y` | `results/oneplus-6/boot-20261111/getprop.log:173,247-249`; `stock-kernel-config.log:2250,4892` |
| UFS read-only files | `ufsd` + `fsd` read ext4 on LUN 0; `persist` is `sda2` (LUN 0). `vendor`, `dsp`, `modem` are on `sde`, which also holds `abl` and is off limits | `dross/phone/ENCHILADA.md` (`ufs-files-1`); `results/oneplus-6/boot-20261111/partitions.log` |

### 3.2 What is missing

- Any SLPI code: searched `slpi`, `dsps`, `sdsp`, `SSC_Q6`, `sensor_pd` under `dross/` and
  `driver/` (excluding `driver/linux`). Found only the two `.jsn` records, test names in
  `dross/phone/test_no_map.py`, and one compatible string in `dross/phone/qemu/linux/make_dtb.py`.
- FastRPC: not found (searched `fastrpc`, `adsprpc`, `apps_std`, `remotectl`).
- A protobuf codec: not found in `driver/` crates of the phone port.
- Any sensor service or protocol in Dross: searched `accelerometer`, `orientation`, `lux`,
  `ambient`, `proximity`, `gyroscope`, `imu`, `iio`, `sensord`. Nothing implements one. Orientation
  is chosen at boot (`dross/desktop/TOUCH.md:17`: "live rotation, sensor policy ... are not
  implemented"). The M2 port lists sensors as not inventoried (`dross/aarch64/apple/HARDWARE.md:387`);
  the Deck code handles a fixed panel rotation only.
- A second QRTR link, more than one GLINK channel on an edge, and SCM assignment to the SLPI.
- Android references: `dumpsys sensorservice` was not captured (searched `results/oneplus-6` for
  `sensorservice`). The vendor `etc/sensors` listing, the sensor `.rc` file contents and the
  `/dsp/sdsp` contents were not captured for this phone (only names of `.rc` files and the three
  top directories of `dsp`: `wifi/vendor-init-directory.log:28,54,94,102,103`, `wifi/dsp-list.log`).
- SLPI segment geometry (load addresses, memory size): not captured; the firmware files are not
  under `results/`, only their names, sizes and hashes.
- Command-DB entries `lcx.lvl`/`lmx.lvl` and the SMEM partition for host pair 0/3 have not been
  read on the phone (searched `results/oneplus-6/port-20261111` for `lcx`, `lmx`).

## 4. How it works on this phone

"Stock DTB" is `results/oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb`, decompiled with
`dtc`; nodes are cited by name. "Mainline DTB" is `mainline-input.dtb` beside it (Linux v6.12).

### 4.1 Where the sensors are

| Fact | Source | Status |
|---|---|---|
| Main-processor I2C devices under Android are `0x08`, `0x0c`, `0x26`, `0x55` (bus `a88000`), `0x28` (`88c000`), `0x3a` (`890000`), `0x20` (`a90000`) | `results/oneplus-6/port-20261111/inventory/input.log:11-17` | verified |
| Those are two `qcom,i2c-pmic` chargers, `oneplus_fastchg`, `bq27541`, NFC, speaker amplifier, touch; no motion, proximity or light sensor | the phone's overlay, `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dts` (project 17819, hardware 22; its binary has the SHA-256 recorded for the phone's DTBO entry 5 in `results/oneplus-6/port-20261111/touch/ownership/geni-overlay-lineage-4.json`) | verified |
| Stock tree has `qcom,msm-ssc-sensors` (firmware `slpi`) and no sensor child on any I2C/SPI node | stock DTB, `/soc/qcom,msm-ssc-sensors` | verified |
| On stock, the SLPI is started when user space writes `/sys/kernel/boot_slpi/boot` | R11 `drivers/sensors/sensors_ssc.c` | verified (source); which init script writes it is unconfirmed |
| Sensor buses, interrupt pins and rails are named in registry configuration (for example bus type 1, instance 2, interrupt 118, `/pmic/client/sensor_vdd`), and are driven by the SLPI itself | `sensors/config/sdm845_bmi160_0.json` in the pmOS firmware repository (section 12) | reported |
| Parts: candidates named by registry files packaged for this phone are BMI160, LSM6DSM, LSM6DS3C (accelerometer/gyroscope); AK0991x, MMC3530KJ, MMC5603NJ (magnetometer); TMD3702, TMD3725, TCS3400, APDS9251, STK3x3x, STK36xx (light/proximity); SX932x (SAR) | same repository, `sensors/registry/` | unconfirmed which are fitted; Stage 0 |

The pmOS wiki page for the phone could not be read (bot wall), so no per-sensor status table is
cited here.

### 4.2 The SLPI as a remote processor

| Item | Value | Source | Status |
|---|---|---|---|
| Node | `/soc/qcom,ssc@5c00000`, `qcom,pil-tz-generic`, reg `0x5c00000+0x4000`, firmware `slpi` | stock DTB | verified |
| PAS id | 12 (`qcom,pas-id = <0x0c>`); Linux `sdm845_slpi_resource_init` also 12 | stock DTB; Linux v6.12 `qcom_q6v5_pas.c` | verified |
| Memory | Stock `pil_slpi_mem` `0x96800000+0x1400000` (20 MiB), no-map. Mainline uses `0x96700000+0x1400000` | stock DTB; mainline DTB | verified |
| Which map to use | Stock. Dross loads the MBA at stock's `0x96600000+0x200000` (`driver/qcom-mss/src/lib.rs:24`), which overlaps mainline's SLPI region | in-tree | verified |
| Rails | Proxy `vdd_cx` = `pm8998_l27_level` (`lcx.lvl`, ARC), `vdd_mx` = `pm8998_l4_level` (`lmx.lvl`, ARC), both level 385, `qcom,keep-proxy-regs-on`; clock `xo`. Linux: proxy power domains `lcx`, `lmx` | stock DTB; Linux v6.12 | verified |
| AOP message | `qcom,signal-aop`, mailbox `slpi-pil`; text `{class: image, res: load_state, name: slpi, val: on}` | stock DTB; R11 `peripheral-loader.c:948` format with firmware name; Linux `load_state = "slpi"` | verified |
| Watchdog interrupt | SPI 494 (INTID 526), edge | stock DTB; Linux v6.12 `sdm845.dtsi:3381` | verified |
| SMP2P | Remote pid 3; SMEM items 481 (from SLPI) and 430 (to SLPI); SPI 172 (INTID 204); doorbell `0x1799000c` bit 26 | stock `qcom,smp2p-dsps`; mainline DTB `smp2p-slpi` | verified |
| SMP2P bits | In `slave-kernel`: fatal 0, ready 1, proxy-unvote/handover 2, stop-ack 3; out `master-kernel`: stop 0 | stock DTB `qcom,gpio-*` on the ssc node | verified |
| GLINK edge | Label `dsps`, remote pid 3, SMEM `0x86000000+0x200000`, SPI 170 (INTID 202), doorbell bit 24 | stock `qcom,glink-smem-native-xprt-dsps`; mainline DTB | verified |
| GLINK items | 478 descriptor, 479 TX FIFO, 480 RX FIFO in the host 0/3 partition, as for the ADSP in 0/2 | Linux `qcom_glink_smem.c`; ADSP code | verified for ADSP; the 0/3 partition's place is unconfirmed (Stage 2) |
| Crash reason item, SSCTL | SMEM 424; instance `0x16` | stock DTB (`0x1a8`, `0x16`) | verified; not used by this plan |
| Firmware | `slpi.mdt` + `slpi.b00`..`b21` (no `b18`), 6,858,699 bytes, OTA 11.1.2.2 modem image; `slpi.mdt` SHA-256 `ff05137c7e676b14767a22ddd3902322ed5792243b882dbbc1c477039fab85b2` | `wifi/modem-fat-list.log:209-230`; `wifi/modem-fat-assets.json` | verified |
| Needs the modem or ADSP | No dependency in the stock node or in Linux (separate `auto_boot` remoteproc) | stock DTB; Linux v6.12 | reported; Stage 4 proves it |
| Start time | Linux waits 5 s for ready; stock proxy timeout 10 s; the ADSP was ready in 18 ms | Linux v6.12; stock DTB; `adsp-apr-3` | verified (sources); SLPI time unconfirmed |

### 4.3 QRTR and the sensor service

| Item | Value | Source | Status |
|---|---|---|---|
| Transport | GLINK channel `IPCRTR` on edge `dsps`; stock sets fragmented data on it | stock `qcom,ipc_router_dsps_xprt` | verified |
| Local node | 1 | stock `qcom,ipc_router` | verified |
| SLPI node id | Not in any tree; learned from HELLO | - | unconfirmed (Stage 5 prints it) |
| Service | QMI service `0x190` (400), "SSC" | libqmi 1.36.0 `qmi-enums.h:154` | verified |
| Request | Message `0x0020` "Control": TLV `0x01` = protobuf bytes with a 16-bit length prefix, TLV `0x10` = report type (0 small, 1 large). Response: result, TLV `0x10` client id (u64), TLV `0x11` (u32) | libqmi `data/qmi-service-ssc.json`, `qmi-enums-ssc.h:49-50` | verified |
| Events | Indications `0x0021` (small) and `0x0022` (large): TLV `0x01` client id (u64), TLV `0x02` protobuf bytes with 16-bit length prefix | same | verified |
| Protobuf schema | Not published by the vendor. libssc carries a working reverse-engineered subset (section 11) | libssc `data/*.proto` | verified (as libssc has it) |
| Readiness | A lookup for data type `registry` returns no sensor ids until the registry has been loaded; libssc retries and warns "is hexagonrpcd running?" | libssc `src/libssc-sensor.c:292-335,619` | verified (source); reported (behaviour) |
| Service locator | Linux serves `msm/slpi/root_pd` and `msm/slpi/sensor_pd` (instance 90) to DSPs on SDM845 | Linux v6.12 `qcom_pd_mapper.c:308-318,451-460` | verified; whether the SLPI queries it is unconfirmed |

### 4.4 FastRPC and the registry

| Item | Value | Source | Status |
|---|---|---|---|
| Channel | GLINK channel `fastrpcglink-apps-dsp` on the `dsps` edge, domain `sdsp` | mainline DTB; Linux v6.12 `sdm845.dtsi:3411-3418` | verified |
| Message | 40 bytes: pid, tid (s32), ctx (u64), handle, sc (u32), addr, size (u64). Reply: ctx (u64), retval (s32). `ctx` = (id << 4) or the process-domain number | Linux v6.12 `fastrpc.c:171-184,1108-1131` | verified |
| Arguments | In a shared buffer at `addr`: argument table, buffer list, page list, then copied bytes | Linux `fastrpc_get_args`/`fastrpc_put_args` | verified (to be pinned line by line in provenance) |
| Memory | No IOMMU for the SLPI. A reserved pool is reassigned from HLOS (3) to HLOS, MSS_MSA (15), SSC_Q6 (5), ADSP_Q6 (6), all read/write/execute | Linux `fastrpc.c:2262-2322`; mainline DTB `qcom,vmids`; R11 `adsprpc.c:4505-4545` | verified |
| Pool size | Stock and mainline both use a 16 MiB pool aligned to 4 MiB | stock `qcom,msm-adsprpc-mem`; mainline `fastrpc` region | verified; smallest size the secure world accepts is unconfirmed |
| Attach | Handle 1, method 0, one input (the caller's id), process domain 2 (sensors) | Linux `fastrpc.c:92,105,1647-1661`; R11 `adsprpc.c:2211-2227` | verified |
| Listener | Open `adsp_default_listener` through handle 0 (`remotectl_open`, method 0), call its `register` (method 0); then on handle 3 `init2` (method 3) and loop on `next2` (method 4), which returns the DSP's next request and carries back the previous result | hexagonrpc v0.5.0 `hexagonrpcd/rpcd.c`, `listener.c`, `interfaces/*.def` | verified (source) |
| File interface | `apps_std` methods: 1 freopen, 2 fflush, 3 fclose, 4 fread, 9 fseek, 19 fopen_with_env, 26 opendir, 27 closedir, 28 readdir, 31 stat. Write and append opens are refused. Also `apps_mem` method 2 `request_map64` | hexagonrpc `interfaces/apps_std.def`, `apps_std.c:153-172`, `apps_mem.def` | verified (source) |
| Paths the DSP uses | `/vendor/etc/sensors/config`, `/vendor/etc/sensors/sns_reg_config`, `/mnt/vendor/persist/sensors/registry/registry`, `/sys/devices/soc0/*`, DSP library paths | hexagonrpc `rpcd_builder.c`, README; `sns_reg.conf` in the pmOS firmware repository | reported; the exact list for this firmware is unconfirmed (Stage 6 logs it) |
| `sns.reg` | Not part of the file tree hexagonrpcd serves | hexagonrpc | reported; unconfirmed for this firmware |
| Size of the client side | hexagonrpcd is about 70 KB of C; Linux `fastrpc.c` is 2,508 lines, of which attach, inline-argument invoke, reply matching and the pool assignment are needed | sizes from the repository tree | verified |

### 4.5 What works on mainline Linux for this phone

- Linux v6.12 enables `slpi_pas` for the phone with firmware `qcom/sdm845/oneplus6/slpi.mbn`
  (later trees: `qcom/sdm845/OnePlus/enchilada/slpi.mbn`,
  `results/oneplus-6t/experiments/linux/upstream-master/sdm845-oneplus-common.dtsi:739-743`),
  with the `sdsp` FastRPC node. **verified**
- postmarketOS packages `hexagonrpcd` for the phone, a firmware package with
  `sensors/config`, `sensors/registry`, `sns_reg.conf` and `dsp/sdsp`, and a udev rule that
  overrides the accelerometer mount matrix to `-1,0,0; 0,-1,0; 0,0,-1`. Its merge request states
  auto-rotate, auto-brightness, proximity and compass work on SDM845 phones through
  libssc and iio-sensor-proxy, tested on the OnePlus 6. **reported**
- Not established: per-sensor status on this phone today, whether the packaged registry came
  from this model, and whether the firmware's own mount matrix is wrong (the override suggests it).

## 5. Constraints

- RAM boot only, finite boots, screen as the only output. Every stage ends with a few short
  result lines, last on the console. A long session uses the pet rule owned by #2035.
- The SLPI is never stopped by Dross: as with the ADSP, a successful run reboots with it running
  and a failed run parks for the watchdog. No PAS shutdown, no retry, no reverse memory assignment.
- Memory assigned to the SLPI is a dedicated pool, never reused for anything else, never mapped
  cached, and no physical address leaves the kernel.
- `vendor`, `dsp` and `modem` partitions are on the LUN that holds `abl`; Dross does not read
  them. Firmware and configuration come from the public OTA, packed as boot modules.
- Image size: the SLPI adds about 6.6 MiB plus under 1 MiB of registry files. Sensor images do not
  carry the modem (58 MiB) or ADSP firmware; if a later image needs all three, measure first.
- The file server is read-only and serves only an allowlisted tree. It never serves
  `fastrpc_shell_2` or any `chre*` file, never creates a DSP user process, and refuses writes.
- **No audio or voice.** The sensor client enables only the data types `accel`, `gyro`, `mag`,
  `proximity` and `ambient_light`, and looks up only those plus `registry`. It never sends the
  empty "all sensors" lookup outside the one inventory run in Stage 7, and that run prints data
  type names only. Any type whose name suggests audio, voice, microphone or wake-word is never
  enabled, and nothing in this plan opens an audio path on any DSP.
- Device-unique calibration from `persist` (if used) stays on the phone and under `results/`;
  it does not go into Git.
- libssc and hexagonrpc are GPL-3.0-or-later; the kernel files here are GPL-2.0-only. Take wire
  facts (ids, field numbers, method numbers) from them, cite them in the provenance file, and do
  not copy their text. Prefer Linux `fastrpc.c` and R11 `adsprpc.c` (GPL-2.0) where both describe
  the same thing.
- No sensor write changes a charger, regulator or thermal limit. The SLPI votes its own rails.

## 6. Design

| Piece | Where | New/changed | Purpose |
|---|---|---|---|
| `qcom-slpi` | `driver/qcom-slpi/` | new | Image geometry and load bundle for `slpi`, power plan (`lcx.lvl`, `lmx.lvl`, `xo.lvl`, PAS bus votes), SMP2P/GLINK constants for pid 3, `PROVENANCE.md`, firmware pins |
| PAS sequence | `driver/qcom-audio/src/pas_prepare.rs` → shared | changed | Take a fixed `Peripheral { Adsp, Slpi }` (id and region) instead of literals; no caller-chosen numbers |
| AOP client | `driver/qcom-mss/src/qmp.rs`, kernel `qcom_aop.rs` | changed | Third fixed client `SlpiLoadOn` |
| SLPI lifecycle | kernel `qcom_slpi_{inventory,power,prepare,start,irqs,smem}.rs` | new, modelled on `qcom_adsp_*` | FDT admission of the stock nodes, power profile, PAS 12, load, ready, masked IRQs 526/204/202 |
| GLINK multiplexer | `driver/wcn3990/src/glink.rs` (or a `glink_mux` module) | changed, with #2020 | One edge, two served channels (`IPCRTR`, `fastrpcglink-apps-dsp`); other remote opens ignored as Linux does |
| Link generalisation | kernel link object from `kernel-half.md` | changed, with #2035/#2020 | A link owned by either the MSS session or the SLPI session; one router per link |
| `qcom-fastrpc` | `driver/qcom-fastrpc/` | new | Message and argument-buffer layout, invoke state, listener loop, read-only `apps_std` over a file-tree trait; fake DSP; shared with the ADSP later |
| FastRPC kernel half | kernel `qcom_fastrpc.rs` | new | Owns the assigned pool and the channel; one bounded invoke call; fills addresses itself |
| SCM assignment | kernel, beside `qcom_mss_assign.rs` | changed | One fixed request: pool → HLOS, MSS_MSA, SSC_Q6, ADSP_Q6 |
| `qcom-sns` | `driver/qcom-sns/` | new | Protobuf subset codec, QMI envelope (reusing `wcn3990::qmi`), lookup/attributes/enable/sample state machine, fake SLPI |
| Registry tool | `driver/qcom-slpi/tools/` | new | Host tool: build the registry tree and a packed read-only bundle from the OTA's configuration files |
| `fastrpcd` | `dross/user/fastrpcd/` | new | User process: listener loop and file service from the bundle (or `fsd` for `persist`) |
| `sensord` | `dross/user/sensord/` | new | User process: QRTR port to service 400; publishes orientation, proximity, lux on a channel |
| Phone checks | `dross/phone/slpi*check/`, `dross/phone/sensorcheck/` | new | Stage programs and the on-screen attended test |

**Second QRTR edge.** The design in `kernel-half.md` does not cover it as written: the link is
`{ epoch, process, endpoint, router }` with "one per boot: the edge belongs to one MSS session",
and the router treats the first HELLO peer as "the modem node" (`router.rs:439-444`). The router
itself is reusable: the SLPI has its own edge and its own HELLO, so a second `Router` instance
(local node 1) per link is enough, and `QRTR_OPEN/SEND/RECV` already take a link handle. What must
be generalised: (a) the link's owner (MSS session or SLPI running session, each with its edge
constants and watchdog kind); (b) more than one GLINK channel per edge, which the generic `Pump`
does not provide; (c) the host services per link (the SLPI link offers the locator with the two
SLPI domains and none of the modem's file services); (d) printing a found service above id 127
(the census bitmap stops there; 400 is outside it); (e) a serve call that accepts either link.
Recommend doing (a) and (e) as a rename inside #2035's work before it lands, and (b)-(d) here.

**Kernel and user split.** The edge, the pool and all addresses stay in the kernel, as the modem
link does. `fastrpcd` passes handle, scalars and input bytes; the kernel lays out the argument
buffer in the pool, sends the 40-byte message with its own context id, waits within a bound and
copies outputs back. `fastrpcd` never sees the pool. This keeps the rule that no physical address
reaches user space and lets the ADSP reuse the same call later with a different link.

**Registry source.** Three choices: (A) read the phone's own `persist` registry through `ufsd` and
`fsd` (stock calibration, device-unique data, needs the persist filesystem to be readable);
(B) generate it on the host from the OTA's `vendor/etc/sensors/config/*.json`, as hexagonrpc's
`sscregistrygen` does, and pack it as a boot module (public inputs, no factory calibration);
(C) use the registry packaged by postmarketOS (another unit's calibration, unknown origin).
Recommend B first: it needs nothing private and proves the path. Move to A only if B gives wrong
proximity thresholds or biased axes, and only with the user's agreement. Do not use C in images;
use its file names as a cross-check of B's output.

**Sensor service.** `sensord` offers one channel protocol: subscribe to `orientation`
(four values plus flat/unknown, derived from accelerometer gravity with hysteresis), `proximity`
(near/far) and `lux` (number). Raw accelerometer, gyroscope and magnetometer streams are a second
message kind for tests. The mount matrix is measured in Stage 8 rather than trusted.

New syscalls take the next free numbers after the Wi-Fi block (144 onward); #2020 assigns them.

## 7. Work plan

Stages 0 and 1 can start at once and in parallel. Stages 2-4 need no QRTR work. Stage 5 needs the
link generalisation; Stage 6 needs the multiplexer. About 19 boots in total.

**Stage 0 - references (0 RAM boots).**
(a) Offline, from the public OTA (hashes in `wifi/dsp-vendor-extract.json`, `firmware-*.log`):
extract `slpi.*` and record segment geometry (largest address, memory size against 20 MiB,
relocatable flag) in `SLPI-FIRMWARE.json`; list and hash `vendor/etc/sensors/**`; read the four
sensor `.rc` files and `init.qcom.sensors.sh` (who writes `boot_slpi`, how `sscrpcd` is started);
list `/dsp/sdsp`.
(b) Under Android, one attended adb session on a gpuq lease: `dumpsys sensorservice` (sensor
list: this names the parts), then again in each of four poses, covered and uncovered, shaded and
lit; `cat /sys/devices/soc0/{hw_platform,soc_id,platform_subtype,platform_subtype_id,
platform_version,revision}` if readable.
Exit: `results/oneplus-6/sensors-YYYYMMDD/stage0.md` names each part and gives reference values.

**Stage 1 - host code (0 boots).** `qcom-slpi` geometry and bundle with an oracle against the
Linux MDT loader (as `check-adsp-image.py`); `qcom-sns` against byte vectors made from libssc's
`.proto` files with `protoc`; `qcom-fastrpc` against structures compiled from Linux `fastrpc.c`
and a fake DSP that replays a listener session; the GLINK multiplexer against the existing fake
edge; the registry tool against the packaged file names. AArch64 `no_std` builds of all crates.
Exit: all host tests pass; provenance files pin every source.

**Stage 2 - read-only inventory (2 boots).** Print the SMEM partition for hosts 0/3 (offset,
size, whether items 430, 481, 478-480 exist), the ARC levels of `lcx.lvl` and `lmx.lvl`, pending
state of INTIDs 526/204/202, and the SLPI reservation in the handed tree.
Exit: `qcom-slpi-inventory: PASS host0/3 at X+Y cold, lcx N lmx M`. A warm SLPI stops the plan
for a source review.

**Stage 3 - power (2 boots).** AOP `slpi` load-state acknowledgement, then LCX/LMX at the maximum
listed corner, XO, and the six PAS bus votes, all retained. Second boot: with the MSS and ADSP
profiles in the same boot.
Exit: `qcom-slpi-power: SLPI generation G, rails and bus votes acknowledged`.

**Stage 4 - start (2 boots).** PAS 12 InitImage/MemSetup at `0x96800000+0x1400000`, load,
AuthAndReset, wait for ready on item 481, watch 0.5 s for fatal or watchdog.
Exit: `qcom-slpi-start: PASS SLPI running, ready after N ms`, twice.

**Stage 5 - the either-way proof (3 boots).** Attach the `dsps` edge, open `IPCRTR`, complete
HELLO, collect announcements for 2 s, then send one lookup for `registry` to service 400.
Exit: `slpi-link: HELLO node N`, `qrtr: service 400 version V at N.P`,
`sns: registry ids=0 (no file service yet)`, three boots in a row.
If service 400 is not announced: print the channels the SLPI opened, every announced service and
any locator query, and stop for review. That result means the firmware wants something from the
host before it offers sensors, and Stage 6 is re-planned from what it asked for.

**Stage 6 - FastRPC and registry (4 boots).** Assign the pool, open the FastRPC channel, attach
to the sensors domain, run the listener, serve the bundle, and log every path requested and every
refusal. Expect to iterate on missing files; each boot prints all misses so one boot fixes many.
Exit: `fastrpcd: served K files, M not found`, then `sns: registry ready after N ms` and a lookup
for `accel` returning at least one id.

**Stage 7 - samples, unattended (3 boots).** Inventory run once (data type names only). Read
attributes, enable `accel` at its lowest listed rate, `ambient_light` and `proximity` on change;
print five accelerometer samples, one lux, one proximity state, the largest indication size and
the name and vendor attributes. Compare with Stage 0.
Exit: `sensorcheck: PASS |g|=9.xx lux=L prox=far`, three boots in a row, values within section 2.

**Stage 8 - service and attended demo (3 boots, one batch).** `sensord` plus a full-screen test
that shows one large word for orientation, `Near`/`Far`, and `Light N`. Needs the long-session
rule. The user turns, covers and shades the phone on request; the camera films. Derive the mount
matrix from the four poses.
Exit: section 2's attended items, read from the recording.

## 8. Tests and evidence

| Level | What | Command or tool |
|---|---|---|
| Host | Crate tests, fakes | `cargo test --manifest-path driver/Cargo.toml -p qcom-slpi -p qcom-fastrpc -p qcom-sns` |
| Host | Wire oracles (MDT loader, FastRPC structures, protobuf vectors) | `driver/qcom-*/tools/*-oracle.py` against pinned sources |
| Host | Registry bundle against packaged names; file-server allowlist and write refusal | registry tool `--check`; crate tests |
| Build | `aarch64-unknown-none` builds; kernel model tests for the new lifecycle | as the ADSP modules |
| Phone | Stages 2-7 | `dross/phone/build_enchilada.py` with modules, `dross/phone/record_boot.py` |
| Phone, attended | Stage 8 | same, with the user present |
| Reference | Android values | `adb shell dumpsys sensorservice` |

Each phone run records: source commit, image hash, module hashes (firmware, registry bundle),
`boot.log`, the camera recording, a console frame, `observations.json` with the result lines, the
gpuq ticket, the ADB return time, and for Stage 6 the full list of requested paths.

## 9. Working alongside other work

- Depends on **#2035/#2020** for the QRTR router, user ports and the long-session rule, and asks
  them for the link-owner generalisation (section 6). Stages 0-4 do not wait for it.
- Provides **third-processor loading** and **FastRPC**. The ADSP audio work can reuse the
  multiplexer and `qcom-fastrpc`; agree the multiplexer's interface with #2020 before writing it.
- Shared files: `pas_prepare.rs`, `qmp.rs`, `qcom_aop.rs`, `qcom_power.rs` (a new profile number),
  `glink.rs`, `router.rs` (service print above 127), `servreg.rs` (two more domains),
  `dross/abi/src/lib.rs`, `qcom_watchdog_runtime.rs` (new kinds). Change each in a small commit.
- Does not need SPMI, TLMM, GENI I2C/SPI, or the USB device path. The USB shell, once it exists,
  would replace camera reading for Stage 6's path list.
- Phone time: about 19 boots in seven batches, plus one attended Android session and one attended
  Dross batch. Branch from `webb3/f84ee13a41`; #2020 merges.

## 10. Risks and decisions

| Risk | How it shows | What separates it | Response |
|---|---|---|---|
| Service 400 not announced without host daemons | Stage 5 census lacks 400 | Channel and locator-query print | Stop; re-plan from what the SLPI asked for |
| Registry from public files is rejected or incomplete | Stage 6: files served, `registry` never ready, or no `accel` id | Path log shows what was read; compare with packaged registry names | Fix the generator; then ask the user about reading `persist` |
| Firmware needs to write the registry | Write opens refused, then no sensors | Path log shows `w` opens | Serve a RAM-backed tree; needs the write method ids from a pinned source first |
| Pool assignment refused or too small | SCM error, or attach never answers | SCM result versus FastRPC timeout | Use stock's 16 MiB at 4 MiB alignment |
| `request_map64` or large arguments needed | Listener sees `apps_mem` or a buffer over the inline limit | Logged handle and method | Implement that one call; hexagonrpcd shows the shape |
| Large indications exceed 4096 bytes or need GLINK fragments | Router refuses a datagram; attributes missing | Largest size print in Stage 7 | Request small reports; raise the bound with #2035 |
| SLPI or its rails not cold at handoff | Stage 2 shows items present | Inventory | Source review before any write |
| LCX/LMX levels differ from the ADSP's CX mapping | Stage 3 command-DB check fails | ARC level list | Use the listed maximum, as the ADSP plan does |
| Wrong orientation mapping | Stage 8 words do not match poses | Four-pose table versus Android | Fix the matrix in `sensord` |
| Proximity thresholds uncalibrated | `Near` never or always | Compare with Android in Stage 0 poses | Registry choice A |
| SLPI left running disturbs the Android return | ADB return slower than about 41 s or sensors dead in Android | Return time; `dumpsys sensorservice` after return | Stop and review; a reboot resets the DSP on the ADSP path |

Decisions that are the user's:

1. Whether Dross may read the phone's `persist` sensor registry (device-unique calibration, kept
   on the phone and under `results/` only).
2. When to hold the two attended sessions (Stage 0 under Android, Stage 8 under Dross).
3. Whether packing files generated from the OTA's sensor configuration into test images is
   acceptable (they are derived from vendor files, like the firmware already packed).

## 11. Reference

Protobuf subset, as libssc has it (field numbers in brackets). All **verified** in libssc at the
pinned commit, `data/ssc-common.proto`, `ssc-sensor-*.proto`, `src/libssc-common-private.h`,
`src/libssc-client-private.h`.

| Message | Fields |
|---|---|
| Request (TLV `0x01` of Control) | `uid` [1] {`low` [1] fixed64, `high` [2] fixed64}; `msg_id` [2] fixed32; `config` [3] {`processor` [1] int32 = 1, `suspend_mode` [2] int32 = 0}; `request` [4] {`msg` [2] bytes, `is_passive` [3] bool} |
| Event (TLV `0x02` of an indication) | `uid` [1]; repeated `response` [2] {`msg_id` [1] fixed32, `timestamp` [2] fixed64, `msg` [3] bytes} |
| Lookup request / reply | `data_type` [1] string, `enable_updates` [2], `only_default_values` [3] / `data_type` [1], repeated `uid` [2] |
| Attribute reply | repeated `attr` [1] {`id` [1] int32, `value_array` [2] {repeated `v` [1] {array [1], `s` [2] string, `f` [3] float, `i` [4] fixed64, `b` [5] bool}}} |
| Enable (continuous) | `sample_rate` [1] float |
| Config reply | `sample_rate` [1] float, `mode` [5] string |
| Accelerometer, gyroscope, magnetometer, light sample | repeated float [1] (x, y, z; or lux then raw), `accuracy` [2] int32 (0-3) |
| Proximity sample | `near` [1] int32 (1 near, 0 far), `distance` [2], `accuracy` [3] |

| Constant | Value |
|---|---|
| Lookup sensor id | low and high both `0xABABABABABABABAB` |
| `msg_id`: lookup request / reply | 512 / 768 |
| `msg_id`: attributes request / reply | 1 / 128 |
| `msg_id`: enable continuous / on change / disable | 513 / 514 / 10 |
| `msg_id`: config reply | 768 |
| `msg_id`: sample / proximity sample | 1025 / 769 |
| Attribute ids used | 0 name, 1 vendor, 2 type, 3 available, 6 sample rates, 16 stream type (0 continuous, 1 on change), 20 mount matrix |
| Data type strings | `accel`, `gyro`, `mag`, `proximity`, `ambient_light`, `registry` (`gyro` and `mag` unconfirmed: taken by analogy; read them from libssc's gyroscope and magnetometer sources when pinning) |
| Timestamp unit | DSP timer at 19.2 MHz (reported by libssc's comment) |

Minimal flow: Control(lookup `registry`) until ids appear → Control(lookup `accel`) → event 768
with the id → Control(attributes, 1) → event 128 → Control(513 with a listed rate) → event 768 →
events 1025.

## 12. Sources

- Linux v6.12 (`adc218676eef25575469234709c2d87185ca223a`),
  `https://raw.githubusercontent.com/torvalds/linux/v6.12/`: `drivers/remoteproc/qcom_q6v5_pas.c`
  (read through a summarising fetch; re-read when pinning), `drivers/misc/fastrpc.c`,
  `include/dt-bindings/firmware/qcom,scm.h`, `arch/arm64/boot/dts/qcom/sdm845.dtsi`,
  `sdm845-oneplus-common.dtsi`, `drivers/soc/qcom/qcom_pd_mapper.c`.
- OnePlus kernel R11, `https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845` at
  `1f584f0fefc7a67853f95b00880847a0d4302d1c`: `drivers/char/adsprpc.c`,
  `drivers/soc/qcom/peripheral-loader.c`, `drivers/soc/qcom/subsys-pil-tz.c`,
  `drivers/sensors/sensors_ssc.c`, `arch/arm64/boot/dts/qcom/sdm845.dtsi`.
- libssc, `https://codeberg.org/DylanVanAssche/libssc` at
  `033e2a32095c024d6dbdfb1d4ae1db4a94be32f1` (v0.4.4 line): `data/*.proto`, `src/libssc-*.c`,
  `docs/Qualcomm-Sensorcore-Docs.md`.
- libqmi 1.36.0 (tag object `70f141dffbe766ff645811520e86506143a3769a`), mirror
  `https://github.com/linux-mobile-broadband/libqmi`: `data/qmi-service-ssc.json`,
  `src/libqmi-glib/qmi-enums.h`, `qmi-enums-ssc.h`.
- hexagonrpc v0.5.0 (`435ed1cd68e20f8a9fe4871233ed1f8ce7ccf9e8`),
  `https://github.com/linux-msm/hexagonrpc`: `hexagonrpcd/`, `include/libhexagonrpc/`,
  `tools/sscregistrygen.c`, `data/hexagonrpcd-sdsp.service.in`.
- postmarketOS firmware for the phone, `https://gitlab.com/sdm845-mainline/firmware-oneplus-sdm845`
  at `3e31a0c3e5a061645c09f805387b49fa9d35acbf`: `usr/share/qcom/sdm845/OnePlus/oneplus6/`.
- pmaports `device/community/device-oneplus-enchilada` (APKBUILD, `81-libssc-oneplus-enchilada.rules`),
  read from the mirror `https://ayakael.net/forge/pmaports` at
  `0a95f6ac31f315b09737869980813dbe3ad2b97b`; merge request
  `https://gitlab.com/postmarketOS/pmaports/-/merge_requests/4050`.
- In tree: files named in sections 3 and 6; `driver/qcom-mss/STARTUP.md`,
  `driver/qcom-audio/README.md`, `dross/phone/README.md` (rules), `dross/phone/WATCHDOG.md`.
- Evidence: `results/oneplus-6/port-20261111/wifi/rfsa-inputs/{stock,mainline}-input.dtb`,
  `wifi/modem-fat-list.log`, `wifi/modem-fat-assets.json`, `wifi/oem-servreg-jsn-inventory.json`,
  `wifi/dsp-list.log`, `wifi/vendor-{bin,init}-directory.log`, `inventory/input.log`,
  `results/oneplus-6/boot-20261111/{getprop,partitions,stock-kernel-config}.log`,
  `results/oneplus-6/gps-20261112/{kernel-half,stageB}.md`,
  `results/oneplus-6t/firmware/extracted/11.1.2.2/dsp.img` (sibling board) and
  `dtbo/entry-09.dts` (this phone's overlay).
