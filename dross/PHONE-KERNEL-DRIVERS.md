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

## 5.3 IPC and modem (next, first)

Facts from the kernel today (survey 2026-11-15):

- **MSS boot uses no PAS call.** MBA/RMB handshake (`driver/qcom-mss/src/startup.rs:81-118`) plus the SCM
  memory-assign SMC `0x42000c16` (VMIDs HLOS 3, MSS_MSA 15, WLAN `0x18`, WLAN_CE `0x19`; `qcom-mss/src/assign.rs`).
  The SecureFirmware kind therefore needs memory assign over a sealed Memory for MSS, and PAS for the ADSP (5.5).
- **Registers:** QDSP6 `0x4080000`, RMB `0x4180000` (alt reset at `+0x44`), halt pages `0x1f63000/64000/65000`,
  restart `0xc2b0000`, PDC bit 9 at `0xb2e0100` (shared register: a kernel operation). Regions: MPSS `0x8e000000`
  (120 MiB), MBA `0x96600000` (2 MiB), WLAN MSA `0x8df00000`. GIC 298 (watchdog), 481 (GLINK); SMP2P 483 is polled.
- **Shared with other stacks:** the APCS IPC doorbell `0x1799000c` (AOP bit 0, ADSP 8 and 10, MSS 12 and 14; its page
  also holds TLMM `0x179900f0`) and SMEM's hardware lock 3 (`0x1f43000`). These cannot be granted to one process.
  Either a kernel primitive (ring a granted bit; take lock 3 for a bounded SMEM allocation) or one `qcom-ipc` owner
  for every edge. To decide before code.
- **Code that exists:** `driver/qcom-mss` 2,781 lines, `driver/qcom-rmtfs` 1,582, `driver/wcn3990` (glink, qrtr,
  router, tftp, servreg, qmi) about 14,000 with the Wi-Fi data path, `driver/qcom-loc` 2,216. Kernel-only: SMP2P and
  SMEM allocation (`qcom_mss_smem.rs`), the session and discovery glue (`qcom_mss_session.rs`, `qcom_wlfw.rs`,
  `qcom_modem_serve.rs`), about 3,500 lines.
- **Behaviour to keep** (as linux-msm rmtfs, tqftpserv, pd-mapper and Linux qrtr do): handles keyed by node across
  many QRTR ports, a new port per request, zero-size ALLOC_BUFF returns the base, region-relative iovecs,
  `/readwrite/server_check.txt`. Fixed router ports: TFTP 2, transfers 3 up, locator 67, RMTFS 68, RFSA 69, WLFW 70.

Stages:

- **a.** `qcom-ipc` crate from wcn3990's smem, glink, qrtr, router and qmi plus the kernel's SMP2P, host-tested.
- **b.** SecureFirmware resource kind: memory assign of a sealed region between fixed VMID sets; the MSS session
  object that a handoff carries.
- **c.** The modem service (split from phone-modemd once ufsd serves the block device): MBA/MPSS start from
  `qcom-mss`, the router and file servers, location over `qcom-loc`. The handoff carries the session, the SMEM
  mappings and the QRTR ports.
- **d.** Delete `MSS_START`, `WLFW_DISCOVER`'s modem half, `MODEM_SERVE`, `QRTR_OPEN/SEND/RECV`, `paging_mss.rs`.
- **Wi-Fi boundary (5.4, to agree):** the modem service owns the router and serves a QRTR endpoint; the Wi-Fi
  service is a client of it for WLFW (service `0x45`). WLAN MSA assign and the WLAN rails stay kernel primitives
  under the Wi-Fi grant.
- **Proof:** a GPS fix through `location/control`; `ship.py --restart` of the modem service keeps the modem running.

## 5.2 Bluetooth

- **Now:** `qcom_bt_uart.rs` (842 lines), `UART_ATTACH/LINE/SEND/RECV` (137 to 140), polled.
- **Grants:** GENI SE6 (`0x898000`, 16 KiB), pin pages 45 to 48 (writable), the QUP wrapper 0 page (read only), power
  profile 8, GIC 607. The SE6 clock (RCG at GCC `0x117754`, a page shared with the other wrapper 0 engines) is set
  through a fixed-rate operation on the profile 8 lease: 7.3728 or 102.4 MHz.
- **Userland:** a GENI UART HCI transport on `qcom_geni::uart` with its IRQ, under the shared btd (#2051 owns btd and
  bt-host). Homes done (6358cdcc0): `user/phone-btd`, `user/bt-owner`.
- **Proof:** `bluetooth-control-check`.

## 5.5 Audio (after 5.3)

- **Now:** `ADSP_INVENTORY/PREPARE/START/CORE_STATE` and `ADSP_SPEAKER_TONE/PROBE`, about 4,000 lines.
- **Kernel keeps:** PAS 1 (`0x42000201` init-image, `0x42000202` mem-setup, `0x42000205` auth-reset, shutdown) through
  SecureFirmware; profile 6 and the SE4 power hold; the ADSP SMMU bank (stream `0x1821`).
- **Grants:** the image region `0x8c500000` (26 MiB); SMEM items 429, 443, 478 to 480; doorbell bits 8 and 10;
  GIC 188, 190, 194; GENI SE4 (`0x890000`) with GIC 637; pin pages 58, 59, 61, 69, 89, 90.
- **Userland:** the ADSP through `coproc` and `qcom-ipc`, APR streams and the amplifiers (`driver/qcom-audio` has
  them, host-tested), serving AUDIO. Playback only: no microphone or capture port is opened, probed or listed.
- **Proof:** the launcher's audio stream from a catalog app on the speaker.
