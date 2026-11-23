# Phone drivers out of the kernel: step details

The plan is `design/unified-architecture.md` (§2.1 what the kernel may hold, §3 shared code, §4.3 the phones,
Phase 5). This file keeps only the per-step details for the steps #2020 gave this lane: 5.3, 5.2, 5.5 and 5.6.
Every step deletes its kernel code and system calls (`cargo test -p dross-abi`, the x86 SMP4 soak), RAM-boots first
and writes no partition.

## 5.6 PMIC (started; stages a and b done, not yet run on a phone)

Target: an SPMI bus service owns the arbiter and gives peripheral ranges to phone-buttonsd, phone-vibrad, powerd's
PMI8998 adapter and the RTC; `PMIC*` is deleted.

- **a. Slider pins (done, 3105a4b4a).** The four TLMM pin pages are granted writable to their one holder;
  `qcom_tlmm::{arm, service, disarm}` run in buttonsd and buttonscheck. A restarted holder takes back pins armed
  exactly as `arm` leaves them. The kernel maps no pin page.
- **b. Sequences out of the kernel (done, 6d33a07f6).** `qcom_spmi::controls` runs over a `Bus` trait;
  `controls::serve` checks a request against a profile's registers (`read_allowed`, `write_allowed`, `irq_ppids`).
  The kernel's `PMIC_CONTROL` is now only those checked reads, writes and interrupt-channel operations.
  `user/phone-vibrad` serves `vibration/control` as an init `service`.
- **c. The bus service (next).** The kernel grants the arbiter's blocks (core, chnls, obsrvr, intr, cnfg) and GIC 513
  to one `spmid` service, which runs `qcom_spmi::Arbiter` and `controls::serve` per client range and demultiplexes the
  arbiter interrupt by channel. `user/qcom-pmic`'s `Bus` speaks to spmid instead of `PMIC_CONTROL`. `PMIC` and
  `PMIC_CONTROL` go. The restart reason (PON `SOFT_RB_SPARE`) is written through spmid by whoever asks for a
  bootloader restart, before `SYSTEM_RESET`; the kernel's `restart_reason` goes.
- **d. Clients.** buttonsd, vibrad and the battery reading (moved from oscar-phone-status into powerd's PMI8998
  adapter) on spmid; the RTC. Proof: buttons and the battery in the tray.

## 5.3 IPC and modem (stages a to c done, d in part; not yet run on a phone)

Decided (#2020): the APCS IPC doorbell (`0x1799000c`, shared with the AOP, whose votes the kernel itself rings, and
the ADSP) and SMEM hardware lock 3 stay in the kernel as two narrow operations; the modem service owns the QRTR
router and serves an endpoint; the Wi-Fi service (5.4) is its client for WLFW (`0x45`); the kernel keeps only the
Wi-Fi memory assignment and rails.

- **a. `driver/qcom-ipc` (done, 5c797c50f).** wcn3990's smem, smem_owner, glink, glink_edge, fifo, qrtr, router, qmi,
  transport and qcom-mss's SMP2P, re-exported under their old paths. New: `window` (SMEM as granted pages; lockless
  item lookup, as `qcom_smem_get`), `fifo_edge` (the kernel's GLINK FIFO pair over a window, resumable from
  handed-over indices), `smp2p_host`, `client` (the router owner's endpoint: OPEN/SEND/CLOSE, HELLO with a
  generation, DATAGRAM/LOST/FAILED) and `save` (the handoff codec).
- **b. Kernel primitives (done, b3afb2c86).** `SECURE_FIRMWARE` 160 on `@resource/qcom-mss-firmware`: one session a
  boot (an untouched one is let go), holding the opener (the MSS lease is checked against it), the assignment
  ledger and the kernel's MBA/MPSS aliases; POWER (clock steps), RESET ASSERT/RELEASE (split where the host
  publishes SMP2P), CONFIRM (MBA's round trip with the boot register checked quiet), ASSIGN, STAGE/ZERO (copies
  gated by the ledger), ADDRESS, SHARE (the file service's buffer, HLOS+MSS_MSA), REGISTERS (QDSP6, RMB pages),
  INTERRUPT (watchdog), STATE. The session carries TRANSFER for the handoff. `QCOM_IPC` 161 on
  `@resource/qcom-ipc-modem`: RING bit 12 or 14, ALLOCATE item 428/478/479 under lock 3, WINDOW (SMEM header and
  table read-only, the pair partition writable), INTERRUPT (GLINK). MSS_START and the session share the boot's one
  modem start. Unlike the plan's first draft, MBA and MPSS are still written through kernel aliases (STAGE): the
  regions are assigned away from HLOS during the boot, and a user mapping that outlived an assignment could fault
  the CPU on the XPU; `paging_mss.rs` therefore stays.
- **c. `user/modemd` (done, 8532bbc39).** A `service` line: the cold start in user space (`qcom_mss::startup` over
  the session), the link (GLINK, router, TFTP/RMTFS/RFSA/locator), location/control, the QRTR endpoint on an
  optional `qrtr` channel, and a handoff (session, SMEM windows, interrupt resources, shared buffer, wlanmdsp and a
  state Memory: SMP2P, GLINK indices, link, file service, location ports). Files come from the UFS owner over
  `modem-files` (phone-modemd now; ufsd after 4.2): MBA, bundle and wlanmdsp sealed as before, the NV images
  published unsealed (`NvSnapshot::publish`).
- **d. Deletions.** Done: `MODEM_SERVE` and `QRTR_OPEN/SEND/RECV` (132-135, retired), `qcom_modem_serve.rs`, the
  probe guard's modem-serve session (`dross,modem-session-ms`). With 5.4 (phone/wifi-wlfw): `MSS_START`,
  `WLFW_DISCOVER`, `WLAN_START`, `RMTFS_PUBLISHER_BIND/BACKING_SEAL` (126, 127, 131, 153, 154 retired), the kernel
  session, WLFW and RMTFS code behind them, and the test images' Wi-Fi gate (dwc3d, `ufsd::rfsa`). `MEM_SEAL_FIRMWARE`
  stays (the files provider seals with it). Still dead in the kernel: the probe watchdog's MSS/WLFW/RMTFS/WLAN
  windows and `qcom_mss_smem`'s GLINK/SMP2P.

## 5.4 Wi-Fi (done in code, not yet run on a phone)

- **Kernel:** WLAN's `SecureFirmware` resource (base `WLAN`): `WLAN_POWER` (the rails and reference clock, under the
  modem's lease) and `WLAN_ASSIGN` (one WLFW MSA subregion, through the modem's assignment ledger), both on the
  modem's session (`qcom_wlan.rs`); the WLAN block, its twelve CE interrupts and the stream-0x40 SMMU group, mapped
  and made only once the rails are on.
- **User space:** `user/qcom-wland`, a `service`: WLFW (`wcn3990::handshake`) as a client of modemd's QRTR endpoint
  (`wlanqrtr`), then the copy engines and station (`wcn3990::radio`, `station`), the shared supplicant
  (`driver/supplicant`), `wifi/control` with networks in fsd's private `wifi` store, OETH to netd (DHCP is netd's),
  and a handoff of the running copy engines on stop. modemd starts the modem at boot (`%modem-start=boot`).
- **Proof (to run):** `shell_image.py --wifi-check read` then `soak` (wifi-control-check and HTTPS downloads, as
  hallow's), after saving a network with `desktop/tools/wifi-test-network.py`; `ship.py --restart qcom-wland` while
  joined.
- **Proof (to run):** RAM-boot the shell image; a GPS fix through `location/control`; `ship.py --restart modemd`
  during and after a session, with the modem still answering (its SMP2P bits, a second GPS session).

## 5.2 Bluetooth

- **Owner:** `user/phone-btd` drives the pin mux, UART FIFO and line state through `qcom_geni::uart`. It drains the
  receive status before acknowledging GIC INTID 639 (SPI 607).
- **Grants:** `resource/qcom-bt-uart` with the profile 8 lease provides the first SE6 page at `0x898000`, GPIO45–48
  pages and the first wrapper 0 page read-only. It also scopes the IRQ. The shared GCC page stays private. Syscall
  166 selects 7.3728 or 102.4 MHz with both commands stopped. The Apps SMMU must fault both QUP DMA streams.
- **Restart:** A clean owner stops the FIFO and IRQ before exit. A new owner verifies quiescence before acquiring
  SE6. Unclean exits retain device custody until reboot.
- **Qualification:** See [the SE6 migration checks](phone/plans/bluetooth.md#se6-user-owner-qualification). Legacy
  calls 137–140 remain available to compatible images until both physical profiles pass.

## 5.5 Audio (after 5.3)

- **Muted G3 qualification:** [qcom-audiod](user/qcom-audiod/README.md) runs the APR and PCM path in the owner
  process with an independent GPIO69 reset hold. The private FIFO/PCM calls preserve PAS, memory, IRQ and SMMU
  custody. `ADSP_SPEAKER_PROBE` (155) is reserved. `ADSP_CORE_STATE` and `ADSP_SPEAKER_TONE` still serve the
  historical diagnostic images.
- **Kernel keeps:** PAS 1 (`0x42000201` init-image, `0x42000202` mem-setup, `0x42000205` auth-reset, shutdown) through
  SecureFirmware; profile 6 and the SE4 power hold; the ADSP SMMU bank (stream `0x1821`).
- **Grants:** the image region `0x8c500000` (26 MiB); SMEM items 429, 443, 478 to 480; doorbell bits 8 and 10;
  GIC 188, 190, 194; GENI SE4 (`0x890000`) with GIC 637; pin pages 58, 59, 61, 69, 89, 90.
- **Userland:** the ADSP through `coproc` and `qcom-ipc`, APR streams and the amplifiers (`driver/qcom-audio` has
  them, host-tested), serving AUDIO. Playback only: no microphone or capture port is opened, probed or listed.
- **Proof:** the launcher's audio stream from a catalog app on the speaker.
