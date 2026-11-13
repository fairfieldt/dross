# Cellular modem and SIM: development plan

Written 2026-11-12. Baseline: webb3/f84ee13a41 at 01fea7fa.

## 1. Summary

The OnePlus 6 has one Qualcomm modem (the MSS subsystem of the SDM845) with two nano-SIM slots.
The modem runs its own signed firmware and owns the radio, the SIM pins and the RF front end. The
main processor talks to it with QMI (Qualcomm's request/response/indication message format) over
QRTR (the router protocol that carries QMI between processors) over GLINK (the shared-memory
channel). Dross already boots this modem and speaks QRTR to it, but only for Wi-Fi firmware
(WLFW) and, in progress, GPS (LOC).

This plan adds the cellular use of the same link, in five stages with separate exits:

1. read device and SIM state (QMI DMS and UIM) without transmitting;
2. register on the network (QMI NAS): the first stage that transmits, with the user's SIM;
3. mobile data (QMI WDS/WDA/DPM plus the IPA hardware data path);
4. SMS (QMI WMS), a small add-on;
5. voice calls: **not planned here**; section 6.5 says what a later plan needs.

Stages 1, 2 and 4 are mostly protocol work on top of the user QRTR ports that the GPS task is
building. They are small.

**Hardest part:** mobile data. IP packets do not travel over QRTR. On SDM845 they go through the
IPA (IP Accelerator), a hardware block with its own firmware, DMA rings (GSI), tables, interrupts,
clock, SMMU streams and a QMI handshake with the modem. I found no slower path that avoids it
(section 4.5). Linux's driver for it is about 13,300 lines of C. It is the largest piece here by a
wide margin and is a new kernel-side device in the Dross pattern.

**Biggest unknown:** what the modem does by itself under Dross once a SIM is fitted. If the modem
comes up in the "online" operating mode, it will search, attach and register with no host request,
in every Dross boot that starts the modem, including Wi-Fi and GPS boots of other tasks. Then
"fitting the SIM" is itself the decision to transmit. Stage 1a answers this with no SIM fitted.

Second unknown: whether the user's carrier keeps a phone registered on LTE when it has no working
voice service (no VoLTE under Dross). See risk R3.

No SIM is fitted today: Android reported `gsm.sim.state=ABSENT,ABSENT` on 2026-11-11 and
`SIM_STATE=ABSENT` on 2026-11-12 (section 3.1).

## 2. Definition of done

Observable on the phone, read from the filmed console, with the Android reference of Stage 0
taken at the same place:

1. **State.** In 5 of 5 boots, with and without a SIM, Dross prints the modem operating mode,
   slot count, card presence, application state and PIN state, and they equal what Android
   reported for the same physical state.
2. **Registration** (user's decision). In 5 consecutive boots the modem reports "registered" on
   the home network within 60 s of the QRTR link opening, on the same radio technology Android
   used, with RSRP within 10 dB of Android's reading, and reports "not registered" after Dross
   returns it to low-power mode before the reset.
3. **Data** (user's decision). In 5 consecutive boots: IPA ready, a data call up within 30 s of
   registration, 95 of 100 ICMP echo replies, and a 1 MiB download whose SHA-256 matches. Record
   the rate next to Android's at the same place and hour. 1 Mbit/s is the practical floor for
   "works"; it is not a hardware bound and not a performance target.
4. **SMS** (user's decision). In 3 of 3 boots one message to the user's own number is accepted by
   the network and received back with a matching body hash.
5. **Privacy.** `cell_evidence_check.py` (section 8) finds no identifier in any evidence
   directory of this work.

Out of scope: voice calls, VoLTE and IMS registration; emergency calls (Dross must not be relied
on for them); MMS; the second SIM subscription; SIM PIN entry on the phone (if the SIM has a PIN,
the user turns the PIN lock off under Android); changing carrier configuration (PDC/MBN);
persisting modem writes; modem restart recovery; tethering and IPA hardware routing/NAT/filter
offload; modem thermal mitigation and SAR back-off control; suspend with the modem up.

## 3. Baseline

### 3.1 What exists

| Area | State | Evidence |
|---|---|---|
| Modem boot (MSS through PBL/MBA, authentication, ready) | Works on the phone | `driver/qcom-mss/STARTUP.md`; `results/oneplus-6/port-20261111/mss-start-2/` |
| GLINK `IPCRTR` channel, QRTR HELLO, name service | Works; used by Wi-Fi bring-up | `driver/wcn3990/src/glink.rs`, `qrtr.rs`, `discovery.rs`; `gps-gate-2/observations.json` |
| Multi-service QRTR router with bounded client ports | Pure crate code with tests; not yet reachable from user space | `driver/wcn3990/src/router.rs` (ports from 0x1000 L20, 4 per process L22, queue 8 L35, datagram 4096 L37), `router_tests.rs` |
| QMI codec (header, TLVs, result TLV) | Exists | `driver/wcn3990/src/qmi.rs` |
| One-request-in-flight QMI session | Exists | `driver/wcn3990/src/session.rs` |
| Modem link syscalls | **Numbers and contracts only**: `MODEM_SERVE` 132, `QRTR_OPEN` 133, `QRTR_SEND` 134, `QRTR_RECV` 135, `MODEM_ATTACH` 136. No dispatcher, no `Object::ModemLink` | `dross/abi/src/lib.rs` L66-98; `grep` of `dross/kernel` finds the names only in the watchdog file |
| Long-session watchdog rule for the modem | Ticket kind exists: 1 s per serve step, session at most 1800 s | `dross/kernel/src/platform/aarch64/qcom_watchdog_runtime.rs` L59, L63, L298-318 |
| Host services the modem needs (TFTP, locator, RMTFS 14, RFSA 28) | Work; fixed kernel listeners on ports 2, 3..66, 67, 68, 69 | `driver/wcn3990/src/file_service.rs` L4-5, `discovery_tftp.rs`; `rfsa-files-*`, `gps-gate-2` |
| Modem settings (NV) | Read from UFS LUN5 (`modemst1`, `modemst2`, `fsg`, `fsc`) each boot into private RAM; modem writes go to RAM overlays only and are lost at reset | `driver/qcom-rmtfs/README.md` L14-17; `RFSA-ATTACHMENT.md` L95; `rmtfs-seal-2/` |
| Service census | Modem announces 40 services at or below 127 and 4 above, including 1, 2, 3, 5, 9, 11, 26, 36, 47, 49 | `results/oneplus-6/gps-20261112/stageB.md`; `gps-gate-1/observations.json` |
| LOC client crate (the model for this work) | Host crate with pinned sources and tests | `driver/qcom-loc/` (`PROVENANCE.md`, `SOURCE.json`, `tools/check-source.py`) |
| SMP2P with the modem | Only the `master-kernel`/`slave-kernel` entries (items 428/435) | `driver/qcom-mss/src/smp2p.rs` L4-9, L59, L78 |
| PAS firmware loading | Used for MSS, GPU ZAP (13), ADSP (1) | `dross/kernel/src/platform/aarch64/qcom_pas.rs` |
| Power profiles | UFS 1, GPU 2, MSS 3, touch 4/5, ADSP 6 | `dross/kernel/src/platform/aarch64/qcom_power.rs` L28-36 |
| SIM fitted | No: both slots absent under Android | `results/oneplus-6/boot-20261111/getprop.log` L88; `gps-20261112/stage0.md` L16 |

### 3.2 What is missing

- Any QMI client for DMS, UIM, NAS, WDS, WDA, DPM, WMS, Voice, PDC or IMS. Searched `driver/` and
  `dross/` for `dms`, `uim`, `nas`, `wds`, `wms`, `operating mode`: not found.
- The kernel half of the modem link and user QRTR ports (owned by #2035/#2020, in progress; see
  `results/oneplus-6/gps-20261112/kernel-half.md`).
- Any IPA or GSI code, IPA power profile, IPA firmware load, `ipa` SMP2P entry, or QMAP framing.
  Searched for `ipa`, `gsi`, `rmnet`, `qmap`: not found.
- A way for the host to serve a QMI service other than the four fixed file services. IPA needs
  one (section 4.5).
- A network path into the OS for packets (the Wi-Fi work owns the first one).
- A Stage 0 reference for telephony. The GPS reference recorded only `SIM_STATE=ABSENT`.

## 4. How it works on this phone

Marks: **V** verified (I read it in the cited source), **R** reported, **U** unconfirmed.

### 4.1 Hardware and ownership

| Fact | Source | Mark |
|---|---|---|
| Modem is the SDM845 MSS; firmware `mba.mbn` + `modem.*` from the phone's own modem partition, about 58 MiB | `results/oneplus-6/port-20261111/wifi/rfsa-inputs/inputs.json` | V |
| Baseband build string exists and is not an identifier | `boot-20261111/getprop.log` L89 | V |
| Two SIM slots, dual standby (`persist.radio.multisim.config=dsds`) | `getprop.log` L341, L88 | V |
| The stock base tree has no SIM, UIM, SAR-sensor or antenna-switch node for the main processor. Searched the decompiled `stock-input.dtb` for `uim`, `sim`, `sar`, `antenna`, `ant_`, `grfc`, `tuner`, `qfe`: nothing cellular | `results/oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb` (decompile with `dtc`) | V |
| The board overlay adds one RF item: `oem_rf_cable`, two TLMM inputs (GPIO 32 and 86) that detect an RF test cable | `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dts` L6715-6723 (project 0x459b = 17819, "PVT"; its binary has the SHA-256 recorded for the phone's own entry 5 in `results/oneplus-6/port-20261111/touch/ownership/geni-overlay-lineage-4.json`, so it is the phone's overlay) | V |
| The stock kernel copies that cable state into field `rf_v3` of SMEM item 136 (`SMEM_PROJECT_INFO`), which the boot loader created | OnePlus R11 `drivers/soc/qcom/op_rf_cable_monitor.c` L53-66, `include/soc/qcom/smem.h` L110, at `1f584f0f` | V |
| What the modem does with `rf_v3` | not found | U |
| Mainline Linux has no such driver, and postmarketOS reports calls, SMS and data working on this phone | `sdm845-oneplus-common.dtsi` v6.12; pmaports issues (section 12) | R |
| The modem votes its own RF rails and clocks; the main processor does nothing for RF | inferred from the absence of any such node in both trees | U |
| Stock Android can throttle the modem's power amplifier through QMI thermal mitigation (`qmi-tmd-devices`: `pa`, `modem`, `modem_current`, `modem_skin`) | `stock-input.dtb`, node `/soc/qmi-tmd-devices` | V |
| A QMI SAR service (17) is announced. Whether OxygenOS uses it to lower transmit power near the body | census; not found | U |

Conclusion: the main processor has no required RF job. Three optional stock behaviours are absent
under Dross: the RF-cable flag (stays as the boot loader left it), thermal mitigation, and any SAR
back-off. They are risks R8 and R9, not work items.

### 4.2 Transport

The modem is QRTR node 0. Services and their ports change between boots (`stageB.md`), so a
client always binds by service number. QMI over QRTR has no CTL service and no client IDs: one
QRTR port is one client. Service numbers below are from libqmi `qmi-enums.h` at `3454c2c6` (V);
"announced" is from the census (V, camera reading).

| Service | No. | Announced | Used for |
|---|---|---|---|
| WDS wireless data | 1 | yes | data call, IP settings |
| DMS device management | 2 | yes (v1) | operating mode, capabilities |
| NAS network access | 3 | yes (v1) | registration, signal |
| WMS messaging | 5 | yes | SMS |
| Voice | 9 | yes | later plan |
| UIM | 11 | yes | card and PIN state |
| IMS settings | 18 | yes (`gps-gate-1`; missing from one transcription in `stageB.md`) | read-only probe |
| TMD thermal mitigation | 24 | yes | not used (R9) |
| WDA data administration | 26 | yes | data format |
| IMSA | 33 | yes | read-only probe |
| PDC carrier configuration | 36 | yes | read-only probe |
| DPM data port mapper | 47 | yes | tells the modem which IPA endpoints carry data |
| IPA | 49 (0x31) | yes | IPA handshake; number from Linux `ipa_qmi.c` L69-74 |
| IMS Data (served by the host) | 770 | not applicable | VoLTE only; 81voltd README |

### 4.3 Device and SIM state (Stage 1)

Message and TLV numbers are in section 11.1. The facts that shape the stage:

- DMS Get Operating Mode (0x002D) returns the mode: 0 online, 1 low power, 6 persistent low power
  (libqmi `qmi-enums-dms.h` L201-208, V). Low power means the radio is off.
- **Which mode the modem is in when Dross boots it is unconfirmed.** Under Android the vendor
  radio daemon sets it. ModemManager sets Online when it enables a modem and Low Power when it
  disables it (`mm-broadband-modem-qmi.c` L2336-2344 at 1.22.0, V), which suggests but does not
  prove that the host normally raises the mode.
- UIM Get Card Status (0x002F) gives, per slot: card state (0 absent, 1 present, 2 error), and per
  application: type, state (7 ready, 2 PIN required), PIN1 state and retry counts. It also gives
  "Index GW Primary": which application the modem registers with; 0xFFFF means none (V, libqmi
  `qmi-service-uim.json`).
- postmarketOS runs a script at boot that activates the first USIM application with UIM Change
  Provisioning Session (0x0038) when the modem has none selected (`msm-modem` 13,
  `msm-modem-uim-selection`, V). So under Dross the card may be present and ready while the modem
  still has no subscription and does not register. Whether this modem needs it is U; Stage 1b
  reads the index.
- Messages that return identifiers exist and are **not implemented** in this plan: DMS Get IDs
  0x0025, Get MSISDN 0x0024, UIM Get ICCID 0x003C, UIM Get IMSI 0x0043, UIM Read Transparent
  0x0020. UIM Get Slot Status (0x0047) carries the ICCID inside each slot record; the decoder
  reads only the two state words and skips the rest.

### 4.4 Registration (Stage 2)

- With a usable subscription and the mode Online, a Qualcomm modem selects a network and attaches
  on its own (R; standard behaviour, and the reason for the biggest unknown). NAS Initiate Network
  Register (0x0022, action 1 automatic) asks for it explicitly.
- State is read with NAS Get Serving System (0x0024, TLV 0x01: registration state 0 not
  registered, 1 registered, 2 searching, 3 denied; CS and PS attach states; radio interfaces) and
  followed with the Serving System indication (0x0024) after Register Indications (0x0003). Signal
  comes from Get Signal Info (0x004F). All V in libqmi.
- The same response carries cell identity: PLMN (0x12), LAC (0x1C), cell ID (0x1D), TAC (0x24).
  The decoder skips these TLVs.
- **Voice-centric risk.** NAS Get System Selection Preference (0x0034) has TLV 0x1F "Usage
  Preference": 1 voice centric, 2 data centric (libqmi `qmi-enums-nas.h` L1507-1509, V). A
  voice-centric LTE phone that gets neither IMS voice nor circuit-switched fallback is allowed by
  3GPP TS 24.301 to leave LTE (R, not re-read). Where 2G/3G are shut down (AT&T, Verizon and the
  Sprint network ended 3G in 2022 per the FCC guide, R) that means no service. Dross has no IMS
  (section 6.5), so this can appear as "registered, then lost". Stage 1 reads the preference;
  Stage 2 measures.
- Registration also changes location files on the SIM itself, as on any phone. That is outside
  the RAM-only NV policy.

### 4.5 Mobile data (Stage 3)

What the stock kernel uses: `CONFIG_IPA3=y`, `CONFIG_RMNET_IPA3=y`, `CONFIG_RMNET_DATA=y`, and
`# CONFIG_MSM_BAM_DMUX is not set` (`boot-20261111/stock-kernel-config.log` L4263-4265, L1099,
L4493, V). The stock tree has `qcom,ipa@01e00000` (hardware version 0x0d), `qcom,rmnet-ipa3`, and
`qcom,ipa_fws` with PAS id 0x0f (V). So Android's data path on this phone is IPA and nothing else.

**Is there a path without IPA?** I looked for three and recommend none:

- BAM-DMUX (the pre-IPA shared-memory data path): disabled in the stock kernel, and
  ModemManager treats it as a different class of device (`mm-port-qmi.c` L1137, V). Not available.
- Packets over QRTR or a GLINK data channel: no such service or driver found in Linux, the
  OnePlus kernel list of `drivers/soc/qcom`, or libqmi. Not found.
- Dial-up (PPP) over the modem's AT command channel. The stock tree exposes GLINK channels `DS`,
  `DATA1`, `DATA4`, `DATA11` and `DATA40_CNTL` on the modem edge as character devices
  (`/soc/qcom,glink_pkt`, V) and the stock kernel has `CONFIG_PPP=y`. Whether this modem firmware
  accepts a data call on them is **U**; nothing I found uses it on SDM845. It would be slow and
  unsupported. Stage 3a records, at no cost, which channel names the modem asks to open; do not
  build on this unless IPA fails.

**So IPA is, in practice, the only way.** What it needs, from Linux v6.12 (all V unless marked):

| Item | Value | Source |
|---|---|---|
| Version | IPA v3.5.1 | `drivers/net/ipa/data/ipa_data-v3.5.1.c` |
| Registers | `ipa-reg` 0x01e40000+0x7000, `ipa-shared` 0x01e47000+0x2000, `gsi` 0x01e04000+0x2c000 | `sdm845.dtsi` L2714-2719; stock `reg` agrees on the GSI base |
| Interrupts | IPA: SPI 311 (edge); GSI: SPI 432 (level) | `sdm845.dtsi` L2721-2722; stock `interrupts = <0 0x137 0>, <0 0x1b0 0>` |
| SMMU streams | apps SMMU 0x720 and 0x722 | `sdm845.dtsi` L2712-2713; stock `ipa_smmu_ap`, `ipa_smmu_uc` |
| Clock | RPMh BCM resource `IP0`, 75 MHz | `clk-rpmh.c` L388; data file `core_clock_rate` |
| Bus votes | 3 paths: memory (IPA to DDR), imem (IPA to IMEM), config (CPU to IPA config) | `sdm845.dtsi` L2733-2738; bandwidths in the data file |
| GSI firmware | `ipa_fws`, loaded by the main processor through PAS id 15 into reserved memory 0x8c400000+0x10000 (`qcom,gsi-loader = "self"` for this phone) | `ipa_main.c` L71-72, L586-641; `sdm845-oneplus-common.dtsi` L407-412; reserved node in both trees |
| Firmware file on the phone | `/vendor/firmware/ipa_fws.mdt`, `.b00`-`.b04` (`.elf` is 33,088 bytes) | `port-20261111/wifi/vendor-firmware-list.log` L15-21 |
| SMP2P | entry `ipa` in both directions: out bits 0 "clock valid", 1 "clock enabled"; in bits 0 "clock query", 1 "setup ready" | `sdm845.dtsi` L1157-1166, L2723-2743; `ipa_smp2p.c` |
| Shared tables | IPA-local memory regions with canaries; modem tables in SMEM item 497 (8 KiB); IMEM 0x146bd000+0x2000 mapped through the SMMU | data file `ipa_mem_data`; stock `qcom,additional-mapping` agrees on 0x146bd000 |
| Endpoints used by the main processor | command TX (channel 4, endpoint 5), LAN RX (5, 9), modem TX (3, 2), modem RX (6, 10) | data file |
| QMI handshake | host sends INIT_DRIVER (0x21) to modem service 0x31 instance 2; host **serves** 0x31 instance 1 and answers INDICATION_REGISTER (0x20) and DRIVER_INIT_COMPLETE (0x35); host sends INIT_COMPLETE (0x22) | `ipa_qmi.c` L69-74 and its "AP/Modem QMI Handshake" comment; `ipa_qmi_msg.h` L18-21 |
| IPA microcontroller | loaded by the modem, not by the host | same comment |
| Packet framing | QMAP: 4-byte header (flags/pad, mux ID, big-endian length), aggregated frames, optional checksum trailer | `include/linux/if_rmnet.h`; `rmnet.rst` |
| Size in Linux | 13,317 lines in the 21 `.c` files a v3.5.1 build uses (headers and `ipa_sysfs.c` excluded); `gsi.c` 2,433, `ipa_endpoint.c` 2,198 | counted from v6.12 |

Then the QMI side, as ModemManager 1.22.0 does it for IPA devices (V in `mm-port-qmi.c` and
`mm-bearer-qmi.c`):

1. DPM Open Port (0x0020) with one hardware data port: endpoint type 4 (embedded), interface 1,
   and the two IPA endpoint numbers crossed over (modem RX = host TX endpoint, and the reverse)
   (`mm-port-qmi.c` L152-153, L1749-1776).
2. WDA Set Data Format (0x0020): raw IP, QMAP aggregation both ways (it tries QMAPv5, v4, then
   QMAP; L1227-1229).
3. WDS Bind Mux Data Port (0x00A2) with the same endpoint and a mux ID; WDS Set IP Family
   (0x004D); WDS Start Network (0x0020) with an APN or profile index; WDS Get Current Settings
   (0x002D) for address, gateway, DNS and MTU. There is no DHCP.

The APN comes from the modem's stored profiles, which Android wrote and Dross inherits through
the NV snapshot (U until Stage 1 counts the profiles with WDS Get Profile List 0x002A).

### 4.6 SMS (Stage 4)

WMS Raw Send (0x0020) takes a 3GPP PDU; incoming messages arrive as Event Report indications
(0x0001) after Set Event Report, or are read with Raw Read (0x0022); Send Ack (0x0037)
acknowledges. Get Transport Network Registration Status (0x004A) says whether the modem can send
SMS at all right now. All V in libqmi. Whether the user's carrier delivers SMS to an LTE phone
that is not registered with IMS is U.

### 4.7 Voice, VoLTE, carrier configuration

- Call control is QMI Voice (Dial 0x0020, Answer 0x0022, All Call Status 0x002E). Call audio
  never passes through the main processor: the modem and the ADSP exchange it, and the host only
  starts the ADSP voice session. postmarketOS does that with `q6voiced` and out-of-tree kernel
  patches (q6voiced 0.3.1 README, V; enchilada config `q6voice_card=0`, `q6voice_device=6`, V).
- VoLTE on SDM845 under mainline needs a host-served QMI service, "IMS Data", number 770: the
  modem asks the host to start the IMS data connection. `81voltd` implements it and postmarketOS
  ships it for this phone (81voltd 1.2.0 README; pmaports `soc-qcom` `modem()` depends, V). Its
  merge request reports it working with some carriers and not others (R).
- Carrier profiles (MBN files, selected through QMI PDC) live in the modem firmware and NV.
  postmarketOS developers report that the right profile must be loaded and activated per carrier
  for VoLTE, and that doing it wrongly causes problems (pmaports issue 1878, R). ModemManager
  changes the PDC selection only when given a carrier mapping file (`mm-shared-qmi.c` L2709-2759,
  V). Under Dross a PDC change would be lost at reset anyway (section 5).
- Android reported `vendor.oem.net.volte.entitled=false` with no SIM (`getprop.log` L1001).

## 5. Constraints

- **Transmission is the user's decision.** Raising the operating mode, registering, starting a
  data call and sending an SMS each need the user's OK for that step. Until Stage 1a has shown
  the boot mode, treat fitting a SIM as that decision too.
- **Privacy.** IMEI, IMSI, ICCID, phone number, SIM file contents, NV contents, cell identities
  (PLMN, LAC, TAC, cell ID), assigned IP addresses and message bodies never appear on the
  console, in Git, or in messages. The console is filmed, so "not printed" is the rule, not
  "printed and cropped". Carrier name, MCC/MNC and APN go only to `~/.config/dross/` (mode 0600)
  unless the user allows them in `results/`.
- **Every boot is finite.** A modem session is at most 1800 s and each serve step 1 s. Each stage
  must reach its exit lines inside one session and leave time to detach.
- **Modem writes are RAM only.** Anything the modem stores under Dross is gone at reset: learned
  cell history (so each boot may scan longer), operating-mode and selection preferences, the
  provisioning session if the modem stores it, WDS profile edits, PDC selections, IMS settings,
  SMS stored in modem memory. PDC activation needs a modem restart, which Dross does not do, so
  it cannot work at all under this policy. Registration and data are expected to work with what
  Android left in NV (U until Stage 2). Persisting modem writes to UFS is the user's decision and
  is not planned.
- **One link, several users.** Wi-Fi, GPS and cellular share one modem session. A mode change
  made for cellular must not break them (GPS reports "phone offline" as session status 6,
  `driver/qcom-loc/src/ids.rs` L200; whether low-power mode triggers it is U).
- **Kernel pattern.** IPA clocks, bus votes, PAS, SMMU contexts, SMP2P and SMEM stay in the
  kernel behind a fixed profile and fixed-purpose calls. Protocol logic is `no_std` crates with
  host tests, a fake device and pinned sources. No IPA register is touched before its clock vote
  is acknowledged. No register sweeps.
- **Image limit.** 83.5 MiB; the IPA firmware adds about 33 KiB.
- **Battery and heat.** Nothing manages either. Data sessions are short and capped in bytes.

## 6. Design

### 6.1 Pieces

| Piece | Where | New/changed | Purpose |
|---|---|---|---|
| `qcom-cell` crate | `driver/qcom-cell/` | new | QMI messages and flows for DMS, UIM, NAS, WDS, WDA, DPM, WMS and the read-only PDC/IMS probes; redaction; a scripted fake modem; `SOURCE.json`, `PROVENANCE.md`, `tools/check-source.py` as in `driver/qcom-loc` |
| `qcom-ipa` crate | `driver/qcom-ipa/` | new | GSI rings and transactions, IPA v3.5.1 registers and memory layout, immediate commands, IPA QMI messages, QMAP framing; fake device; compared with Linux v6.12 |
| IPA kernel owner | `dross/kernel/src/platform/aarch64/qcom_ipa*.rs`, `qcom_power.rs`, `qcom_pas.rs` | new + changed | power profile (IP0 and three bus votes), PAS 15 load, SMMU context for 0x720/0x722, SPIs 311/432, SMEM 497, `ipa` SMP2P entry, the host IPA QMI listener, a bounded packet interface |
| SMP2P `ipa` entry | `driver/qcom-mss/src/smp2p.rs` | changed | second named entry in each direction |
| ABI | `dross/abi/src/lib.rs` | changed | IPA calls; numbers assigned by #2020 (137-143 are held for Wi-Fi) |
| Cellular service | `dross/user/celld/` | new | holds the QRTR ports, runs the flows, applies the transmit gates, prints result lines |
| Stage checkers | `dross/phone/cellcheck/` | new | one finite program per stage, like `dross/phone/adspcheck` |
| Android reference | `dross/phone/cell_reference.py` | new | Stage 0, filtering on the phone, like `gps_reference.py` |
| Evidence check | `dross/phone/cell_evidence_check.py` | new | refuses evidence that contains identifier-shaped text |

### 6.2 Transport: use the GPS design unchanged

Clients use `MODEM_ATTACH`, `MODEM_SERVE`, `QRTR_OPEN`, `QRTR_SEND`, `QRTR_RECV` exactly as the
ABI states them. This plan asks the owner (#2035/#2020) for three small things and designs none
of them:

- a way to give a port back (the router has `close`, the ABI has no call for it), or more than 4
  ports per process: Stage 3 uses DMS, NAS, UIM, WDS (one per IP family), WDA and DPM;
- that the kernel never prints datagram bytes for ports bound to services 1, 2, 3, 5, 9 or 11;
- one more fixed host listener, for IPA service 0x31 instance 1, next to the existing file
  service listeners. It answers two requests and sends one indication, and belongs to the IPA
  kernel owner, not to a user process.

### 6.3 Privacy by construction

`qcom-cell` has no encoder for the identifier messages listed in 4.3, and a test fails if one
appears in its request table. Decoders skip identifier TLVs without copying them. Types that must
hold private bytes for a moment (an SMS body, an IP address) have no `Debug` output. Result lines
carry only counts, small enums, booleans and signal levels. Where two readings must be shown to
be the same thing (the same card across two reads, a received SMS equal to the sent one), print 4
hex digits of a SHA-256 over the value and a per-boot random salt that is never printed.

### 6.4 Operating mode and the transmit gates

`celld` starts in "observe": it may send only the read messages of section 11.1. Three gates,
each a build-time permit compiled into that boot's image after the user's OK (there is no input
channel to grant one at run time): `register` (Set Operating Mode online, provisioning session,
Initiate Network Register), `data` (Start Network, with a byte cap), `sms` (Raw Send, one
message). Every gated session ends by setting low-power mode and waiting for "not registered", so
the network sees a normal detach and not a vanished phone.

If Stage 1a shows that the modem boots online, add one rule for all tasks: the first cellular
message of any boot with a SIM fitted and no `register` permit is Set Operating Mode low-power.
That shortens but cannot remove the window in which the modem may attach by itself; say so to
the user before a SIM goes in.

### 6.5 Voice: a later plan

Not scoped here. A voice plan needs, in order: this plan's Stage 2; the earpiece and headphones
plan (WCD934x, SLIMbus) and the microphones plan, whose every step needs the user's explicit OK;
the ADSP voice services over APR, which no Dross code has; QMI Voice; and, where the carrier has
no 2G/3G, the host-served IMS Data service 770, Stage 3's data call machinery, and the right
carrier profile in the modem, which Dross cannot change. VoLTE under mainline works for some
carriers only (R). This plan contributes one read-only probe in Stage 2 (IMS registration status
and "IMS voice enabled") so the voice plan starts with facts.

### 6.6 Data path shape

Recommend the smallest IPA use that passes packets: four endpoints, tables initialised and left
empty, no filtering or routing features, checksum offload off, QMAP v1 aggregation, one mux ID.
The kernel owner exposes a bounded packet interface (fixed-size shared rings or copy calls; pick
whichever the Wi-Fi path uses, so the OS has one kind of network device). `celld` sets the data
format and starts the call; the IP configuration from WDS goes to the same network stack Wi-Fi
attaches to. Do not port Linux's power management, suspend handling or modem-crash recovery.

## 7. Work plan

Stage H can start at once. Stages 1 to 4 need user QRTR ports from #2035. Stage 3b to 3d need
nothing from Stage 2 until the data call itself, so IPA bring-up can run in parallel with
Stages 1 and 2. Phone boots are batched per stage under one gpuq `oneplus6` lease each.

**Stage 0: Android reference.** No Dross boot.
- 0a, now, no SIM: record with commands that filter **on the phone**, so identifiers never reach
  the host: `getprop gsm.sim.state`, `gsm.network.type`, `gsm.operator.isroaming`,
  `settings get global airplane_mode_on`, and `dumpsys telephony.registry` piped through
  `grep -o` for only `mVoiceRegState=N`, `mDataRegState=N`, `mDataConnectionState=N` and
  `rsrp=N` (field names U on this build; the script must print which matched). Never run
  `dumpsys isub`, `dumpsys iphonesubinfo` or `service call iphonesubinfo`, and never store a raw
  dump.
- 0b, after the user fits a SIM and Android has booted with it: the same, plus whether mobile
  data passes (ping count with Wi-Fi off), whether Android shows VoLTE, and the carrier name and
  APN into `~/.config/dross/cell-reference.json`. Record which slot index is not `ABSENT`.
- Exit: `stage0.md` with states and counts only. If Android cannot register or pass data with
  this SIM, stop: the carrier does not serve this phone and no Dross work will change that.

**Stage H: host work.** No phone.
- `qcom-cell`: codecs and flows for sections 11.1 to 11.4, checked against the pinned libqmi
  files; fake modem scenarios: no SIM, SIM ready, PIN required, no provisioning session,
  registered, denied, registered-then-lost, data call up, call refused, SMS loopback.
- `qcom-ipa`: ring arithmetic, table layout with canaries, INIT_DRIVER contents, QMAP
  encode/decode, compared with Linux v6.12 by compiling its sources as other crates here do.
- Exit: `cargo test` green for both, `check-source.py` green, both build for
  `aarch64-unknown-none`, and the "no identifier request" test present.

**Stage 1a: device state, no SIM.** 3 boots. No transmission possible that a phone without a SIM
would not also make.
- Boot 1: read DMS operating mode and capabilities, UIM card and slot status, NAS serving system
  and selection preference, WDS profile count, PDC selected-config presence, IMS settings.
  Boot 2: the same after the user turned airplane mode on in Android before the reboot, to learn
  whether that choice carries into the Dross boot. Boot 3: repeat boot 1.
- Exit lines: `cell-dms: mode=N hw-restricted=N`, `cell-uim: slots=2 present=0`,
  `cell-nas: reg=N usage=N`, `cell-wds: profiles=N`, and the mode equal in boots 1 and 3. This
  settles the biggest unknown.

**Stage 1b: SIM state.** 2 boots. Needs the user's decision to fit a SIM, made knowing the
Stage 1a result. If the modem boots online and airplane mode does not carry over, this stage
cannot be promised transmission-free and is run under the Stage 2 decision.
- Exit lines: `cell-uim: slots=2 present=1 slot=N app=usim state=7 pin1=N retries=N prov-gw=0|1
  card-h=XXXX`, equal to Stage 0b and equal in both boots (`card-h` is salted per boot, so it is
  compared only within one boot).

**Stage 2: registration.** First transmission. User's decision. 6 boots (1 + 5 in a row).
- Permit `register`: activate the USIM application if `prov-gw=0`; set mode online if needed;
  wait for registered; read signal; read IMS registration status; hold 60 s to see whether
  service is kept; set low-power; wait for not registered.
- Exit lines: `cell-nas: reg=1 cs=N ps=1 rat=N roaming=0 rsrp=-NN t-reg-ms=N held-s=60`,
  `cell-ims: registered=0|1 voice-enabled=0|1`, `cell-nas: detach=1 t-ms=N`; RAT and RSRP against
  Stage 0b as in the definition of done.
- If registration is kept for less than 60 s and `usage=1`, that is R3: stop and ask the user
  before setting data-centric (a volatile modem setting).

**Stage 3: data.**
- 3a inventory, 0 extra boots (rides on a Stage 1a boot): is service 49 announced and with which
  instance; do SMEM item 497 and the inbound `ipa` SMP2P entry exist; which GLINK channel names
  does the modem ask to open. No IPA register access. Exit: `ipa-inv: svc49=1 inst=N smem497=N
  smp2p-in=N`.
- 3b power and firmware, 2 boots: IPA profile acknowledged, PAS 15 load of `ipa_fws` under the
  watchdog guard, then one read of the IPA version register. Exit: `ipa-fw: pas=0 version=N`.
  Safe state on failure: votes held until reset, no retry.
- 3c IPA ready, 3 boots, no SIM needed, no transmission: SMMU context, rings, tables, SMP2P bits,
  QMI handshake. Exit: `ipa: init-driver=ok uc-ready=1 ind-reg=1 init-complete=sent irqs=N`, and
  the modem still alive 10 s later.
- 3d data call, user's decision, 9 boots (4 to get there, 5 in a row): permits `register` and
  `data`; DPM, WDA, WDS as in 4.5; refuse when roaming; cap 5 MiB per boot; 100 echoes to the
  gateway or DNS address WDS returned; Stop Network; low-power. Exit: `cell-wds: up=1 v4=1 v6=N
  mtu=N dns=N t-ms=N`, `cell-data: echo=100 reply>=95 rtt-ms=N rx=N tx=N`.
- 3e OS network, depends on the Wi-Fi work's network path: the 1 MiB download and the rate
  measurement of the definition of done. 2 boots.

**Stage 4: SMS.** User's decision; the number is read from `~/.config/dross/` at build time and
never printed. 3 boots. Exit: `cell-sms: can-send=1 sent=1 ack=1 recv=1 match=1 t-ms=N`.

**Stage 5: voice.** No work beyond the probe in Stage 2. Write the voice plan when the earpiece
and microphone plans have reached playback and capture.

Total phone boots: about 28, of which 20 involve transmission.

## 8. Tests and evidence

| Level | What | Command or tool |
|---|---|---|
| Host | codecs, flows, redaction, fake modem | `cargo test --locked --manifest-path driver/qcom-cell/Cargo.toml` |
| Host | pinned sources agree with constants | `driver/qcom-cell/tools/check-source.py --target DIR` |
| Host | GSI/IPA/QMAP against Linux v6.12 | `cargo test` and `tools/check-source.py` in `driver/qcom-ipa` |
| Host | kernel owner logic on synthetic owners | a `tools/check-kernel.py` in the style of `driver/qcom-rmtfs` |
| Build | `aarch64-unknown-none` for both crates, kernel and `celld` | `python3 phone/build_enchilada.py ...` |
| Android | reference | `python3 dross/phone/cell_reference.py --out results/oneplus-6/cell-DATE/stage0` |
| Phone | each stage | `python3 phone/record_boot.py --serial ... --image ... --out results/oneplus-6/cell-DATE/RUN` |
| Evidence | no identifiers | `python3 dross/phone/cell_evidence_check.py results/oneplus-6/cell-DATE` (fails on any run of 11 or more digits, dotted or colon-separated addresses, and the carrier strings in the private file) |

Each phone run records: source commit, image SHA-256, gpuq ticket, which permits the image
carried and the user's OK for them, SIM fitted or not, the result lines as read from
`console.jpg`, `return.json`, battery level and temperature before and after, and for
transmitting runs the Android reference it is compared with. Review `console.jpg` for identifiers
before it is referred to anywhere outside `results/`.

## 9. Working alongside other work

- **Depends on:** #2035/#2020 for the modem link, user QRTR ports and the long-session watchdog
  rule (stage "ports usable from a user process" or its equivalent); #2020 for the Wi-Fi network
  path (Stage 3e only). Stage H and Stage 0 depend on nothing.
- **Provides:** the modem operating-mode answer, which the GPS task also wants (`stageB.md`
  mentions reading it); the `ipa` SMP2P entry; a second example of a host-served QMI service.
- **Shared files:** `driver/wcn3990/src/router.rs` and `discovery*.rs` (owner #2035/#2020; ask,
  do not edit in parallel), `driver/qcom-mss/src/smp2p.rs`, `qcom_power.rs`, `qcom_pas.rs`,
  `dross/abi/src/lib.rs`, `dross/phone/build_enchilada.py`.
- **Shared device state:** once a SIM is fitted, every task's modem boot is affected (section
  6.4). Tell #2020 before the SIM goes in.
- **Phone time:** Stage 1a can share boots with a Wi-Fi or GPS image, since it only adds reads.
- **Landing:** branch from `webb3/f84ee13a41`; #2020 merges. Order: `qcom-cell` crate, Stage 1
  checker, `qcom-ipa` crate, IPA kernel owner, `celld`.

## 10. Risks and decisions

| # | Risk | How it shows | What separates it | Response |
|---|---|---|---|---|
| R1 | Modem boots online and registers by itself once a SIM is fitted | Stage 1a `mode=0` | boot 2 shows whether Android's airplane setting carries over | rule in 6.4; user decides about the SIM knowing this |
| R2 | No provisioning session | `present=1 state=7 prov-gw=0`, `reg` stays 0 or 2 | Android registers with the same SIM | Change Provisioning Session under the `register` permit |
| R3 | Voice-centric phone leaves LTE without IMS | `reg=1` then lost within about a minute, `usage=1`, `registered=0` on IMS | RSRP equal to Android's rules out signal; denied (`reg=3`) is R4 instead | ask the user; set data-centric for the boot; if still lost, data needs VoLTE and the plan stops at Stage 2 |
| R4 | Carrier refuses the phone or plan | `reg=3`, or Android fails too in 0b | Stage 0b | stop; user's carrier question |
| R5 | IPA firmware load refused | `ipa-fw: pas=N`, N nonzero | version read never attempted | check image bytes against the vendor file; do not retry in the boot |
| R6 | Modem asserts on the IPA handshake | modem fatal line (as in `wlan-scan-4`) after INIT_DRIVER | Stage 3c runs with no other new traffic | compare INIT_DRIVER bytes with Linux on the fake; one change per boot |
| R7 | Data call refused | `cell-wds: up=0 reason=N` | `profiles=0` means no APN inherited; a reason code with profiles present is carrier or format | pass the APN from the private file in Start Network |
| R8 | RF cable flag or SAR back-off absent | none expected; possible different transmit power from Android | not measurable here | tell the user; keep the phone on the desk, not on the body |
| R9 | No thermal mitigation for the power amplifier | temperature after a run well above before | compare with a no-data boot | byte cap and short sessions; stop if after-run temperature exceeds 45 °C |
| R10 | Identifier reaches the camera | found by the evidence check or review | none | fix the print, delete that run's video with the user's agreement, rerun |
| R11 | Sessions end without detach (watchdog reset) | network keeps the phone attached for a while | none | always set low-power before the end; count undetached ends |
| R12 | Modem writes exceed the RAM overlay or matter across boots | slower registration each boot; settings forgotten | `t-reg-ms` trend against Android's | accept; persistence is the user's decision |
| R13 | Low-power mode breaks GPS or Wi-Fi sessions | their checkers fail in a boot that set low-power | run them with and without | set low-power only at the end of a session |

Decisions that are the user's:

1. Fit a SIM, in which slot, knowing the Stage 1a result (it may mean registration in every
   modem boot).
2. Allow registration (Stage 2), a data call with a byte cap (Stage 3d), and one SMS to their own
   number per boot (Stage 4).
3. Allow volatile modem setting changes: provisioning session, data-centric usage preference.
4. Whether any modem write is ever persisted to UFS. This plan assumes never.
5. Whether carrier name, MCC/MNC and APN may appear under `results/`. Default: private file only.
6. Turn the SIM PIN lock off under Android if it is on.
7. Whether to accept that Dross commands no SAR back-off and no modem thermal mitigation.
8. Whether voice calls are wanted enough to write the voice plan, given VoLTE depends on the
   carrier and on a carrier profile Dross cannot change.

## 11. Reference

All from libqmi at `3454c2c619d516fd46a08fe16c6eebdee061857d` (`data/qmi-service-*.json`,
`src/libqmi-glib/qmi-enums*.h`) unless noted. Every response carries the result TLV 0x02.

### 11.1 Read-only messages (allowed in "observe")

| Service | Message | ID | TLVs used |
|---|---|---|---|
| DMS | Get Operating Mode | 0x002D | 0x01 mode u8; 0x11 hardware-restricted u8 |
| DMS | Get Capabilities | 0x0020 | 0x01: SIM capability u8, radio interface list |
| UIM | Get Card Status | 0x002F | 0x10: four u16 indexes, then cards[u8 count]{state, UPIN state, UPIN retries, UPUK retries, error, apps[u8 count]{type, state, perso state, perso feature, perso retries, perso unblock retries, AID[u8 len] (skip), UPIN-replaces-PIN1, PIN1 state, PIN1 retries, PUK1 retries, PIN2 state, PIN2 retries, PUK2 retries}} |
| UIM | Get Slot Status | 0x0047 | 0x10: slots[u8 count]{card state u32 (1 absent, 2 present), slot state u32, logical slot u8, ICCID[u8 len] (skip)} |
| NAS | Get Serving System | 0x0024 | 0x01: registration, CS attach, PS attach, selected network, radio interfaces; 0x10 roaming. Skip 0x12, 0x1C, 0x1D, 0x24 |
| NAS | Get Signal Info | 0x004F | LTE signal TLV |
| NAS | Get System Selection Preference | 0x0034 | 0x11 mode preference; 0x1F usage preference; 0x20 voice domain preference |
| NAS | Register Indications | 0x0003 | 0x13 serving system, 0x19 signal info |
| WDS | Get Profile List | 0x002A | count only |
| WDA | Get Data Format | 0x0021 | link layer, aggregation |
| PDC | Get Selected Config | 0x22 (answer is an indication with the same ID) | present or not; do not print the ID |
| IMS settings | Get IMS Services Enabled Setting | 0x0090 | 0x11 voice enabled |
| IMSA | Get IMS Registration Status | 0x0020 | 0x12 status |
| WMS | Get Transport Network Registration Status | 0x004A | status |

PIN states: 0 not initialised, 1 enabled not verified, 2 enabled verified, 3 disabled, 4 blocked,
5 permanently blocked. Application types: 1 SIM, 2 USIM, 5 ISIM.

### 11.2 Gated messages

| Gate | Service | Message | ID | TLVs |
|---|---|---|---|---|
| register (and the low-power rule) | DMS | Set Operating Mode | 0x002E | 0x01 mode u8 (0 online, 1 low power). Never send 2, 3, 4, 5 or 6 |
| register | UIM | Change Provisioning Session | 0x0038 | session type, activate, slot, AID (taken from the card status, not printed) |
| register | NAS | Initiate Network Register | 0x0022 | 0x01 action = 1 automatic |
| register, user OK | NAS | Set System Selection Preference | 0x0033 | usage preference = 2; change duration = power cycle |
| data | DPM | Open Port | 0x0020 | 0x11 hardware data ports{endpoint type u32 = 4, interface u32 = 1, RX endpoint u32, TX endpoint u32} |
| data | WDA | Set Data Format | 0x0020 | 0x11 link layer = 2 raw IP; 0x12, 0x13 aggregation = 5 QMAP; 0x17 endpoint{4, 1} |
| data | WDS | Bind Mux Data Port | 0x00A2 | 0x10 endpoint{4, 1}; 0x11 mux ID u8 |
| data | WDS | Set IP Family | 0x004D | 0x01 = 4 or 6 |
| data | WDS | Start Network / Stop Network | 0x0020 / 0x0021 | 0x14 APN or 0x31 profile index, 0x19 family; out 0x01 handle, 0x10/0x11 end reason |
| data | WDS | Get Current Settings | 0x002D | address, gateway, DNS, MTU (not printed) |
| sms | WMS | Set Event Report, Raw Send, Raw Read, Send Ack | 0x0001, 0x0020, 0x0022, 0x0037 | 3GPP PDU |

### 11.3 IPA QMI (Linux v6.12 `ipa_qmi_msg.h`)

| Message | ID | Direction |
|---|---|---|
| INDICATION_REGISTER | 0x20 | modem to host request |
| INIT_DRIVER | 0x21 | host to modem request (162 bytes at most) |
| INIT_COMPLETE | 0x22 | host to modem indication |
| DRIVER_INIT_COMPLETE | 0x35 | modem to host request |

Host service: 0x31 instance 1. Modem service: 0x31 instance 2.

### 11.4 QMAP header (Linux v6.12 `include/linux/if_rmnet.h`)

Byte 0: bit 7 command, bit 6 next-header, bits 5..0 pad length. Byte 1: mux ID. Bytes 2-3: length
including pad, big endian. Payload is padded to 4 bytes.

## 12. Sources

In the tree: `dross/abi/src/lib.rs`; `driver/wcn3990/src/{router,qrtr,qmi,session,glink,
discovery,discovery_tftp,file_service}.rs`; `driver/qcom-loc/`; `driver/qcom-mss/STARTUP.md`,
`src/smp2p.rs`; `driver/qcom-rmtfs/README.md`, `PUBLISHER.md`, `RFSA-ATTACHMENT.md`;
`dross/kernel/src/platform/aarch64/qcom_watchdog_runtime.rs`, `qcom_power.rs`, `qcom_pas.rs`,
`qcom_rmtfs.rs`; `dross/phone/README.md`, `ENCHILADA.md`, `WATCHDOG.md`, `gps_reference.py`.

Evidence: `results/oneplus-6/gps-20261112/{kernel-half,stageB,stage0}.md`;
`results/oneplus-6/port-20261111/{gps-gate-1,gps-gate-2,wlan-scan-4}/observations.json`,
`wifi/rfsa-inputs/{stock-input,mainline-input}.dtb`, `wifi/vendor-firmware-list.log`;
`results/oneplus-6/boot-20261111/{getprop.log,stock-kernel-config.log,stock-dtbo.log}`;
`results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dts`.

Online:

- libqmi `3454c2c619d516fd46a08fe16c6eebdee061857d`:
  `https://gitlab.freedesktop.org/mobile-broadband/libqmi/-/tree/3454c2c619d516fd46a08fe16c6eebdee061857d`
  (`data/qmi-service-{dms,uim,nas,wds,wda,dpm,wms,voice,pdc,ims,imsa}.json`,
  `src/libqmi-glib/qmi-enums{,-dms,-uim,-nas,-wds,-wda}.h`). The same commit `driver/qcom-loc` pins.
- Linux `v6.12` (`adc218676eef25575469234709c2d87185ca223a`), `https://github.com/torvalds/linux`:
  `drivers/net/ipa/` (`ipa_main.c`, `ipa_qmi.c`, `ipa_qmi_msg.h`, `ipa_smp2p.c`,
  `data/ipa_data-v3.5.1.c`), `drivers/clk/qcom/clk-rpmh.c`, `include/linux/if_rmnet.h`,
  `Documentation/networking/device_drivers/cellular/qualcomm/rmnet.rst`,
  `arch/arm64/boot/dts/qcom/sdm845.dtsi`, `sdm845-oneplus-common.dtsi`.
- ModemManager tag `1.22.0`, `https://gitlab.freedesktop.org/mobile-broadband/ModemManager`:
  `src/mm-port-qmi.c`, `mm-bearer-qmi.c`, `mm-broadband-modem-qmi.c`, `mm-shared-qmi.c`.
- OnePlus kernel `1f584f0fefc7a67853f95b00880847a0d4302d1c`,
  `https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845`:
  `drivers/soc/qcom/op_rf_cable_monitor.c`, `project_info.c`, `include/soc/qcom/smem.h`.
- pmaports mirror `2f5fe3b1e7e46175e4e1c09eaadaec66c381996f`,
  `https://github.com/external-mirrors/pmaports`: `device/community/soc-qcom/APKBUILD`,
  `device/community/device-oneplus-enchilada/{APKBUILD,q6voiced.conf}`.
- Alpine aports `77c6bbe29ea4a9352138b3c974c3926f0ff3635e`, `community/{msm-modem,81voltd,q6voiced}`,
  and the release archives they name: msm-modem 13 (SHA-256 `1718fb1d...c77f7f`), 81voltd v1.2.0
  (`bb0e9774...c2e937`), q6voiced 0.3.1 (`b9728837...b111ba`), from `gitlab.nura.eco`, where the
  postmarketOS hosts now redirect.
- Reported only: pmaports issues 1505, 1878 and 2609 and merge requests 2088 and 5387
  (`gitlab.com/postmarketOS/pmaports`); FCC consumer guide "Plan Ahead for Phase Out of 3G
  Cellular Networks and Service" (`https://www.fcc.gov/sites/default/files/plan_ahead_for_3g_shutoff_consumer_guide.pdf`);
  3GPP TS 24.301 (voice-centric behaviour, not re-read). The postmarketOS wiki page for this
  phone could not be fetched (bot check), so its feature table is not cited.

Open questions for the task, none of which I could settle from sources: the modem's boot
operating mode under Dross; whether Android's airplane setting carries into a Dross boot; whether
this modem needs the provisioning session set; the `dumpsys telephony.registry` field names on
this build; what the modem does with `rf_v3`; whether OxygenOS commands SAR back-off; whether the AT/`DATA*`
GLINK channels accept a data call; whether the user's carrier keeps a data-only LTE registration
and delivers SMS without IMS.
