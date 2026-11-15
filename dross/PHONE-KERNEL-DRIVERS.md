# Phone drivers out of the kernel

The OnePlus 6 and 6T kernel (`kernel/src/platform/aarch64/qcom_*.rs`) still runs device drivers: modem boot and its
file servers, the ADSP and speaker, PMIC key and vibration sequences, and the Bluetooth UART (audit
`results/phone-architecture/audit-20261115.md`, item 1). The rule is that hardware is driven by userland drivers and
services, each restartable on a running system. The kernel hands out grants (MMIO, IRQ, SMMU, secure calls, power
profiles) and keeps only mechanism: SMMU, SCM/PAS and memory-assign calls, AOP, the power arbiter, and the shared
registers below that no single driver can own.

This plan covers four stacks. Wi-Fi (`qcom_wlan_*`), touch (`qcom_touch.rs`) and the probe-watchdog latches, UFS,
and the GPU have their own owners; where a stack here meets theirs, the boundary is stated.

## Shared mechanism the kernel keeps

Several stacks touch registers that cannot be granted as pages to one process. These stay in the kernel as small,
operand-checked operations:

| Shared thing | Users | Kernel operation |
|---|---|---|
| SPMI PMIC arbiter (observer reads are 0x80 apart, not page-isolated; the PON restart reason is written at reset) | keys, vibration, battery, restart | Reads and writes inside a granted peripheral range; arbiter interrupt enable, status and clear for a granted peripheral; the restart reason |
| APCS IPC doorbell `0x1799000c` (one register; its page also holds TLMM `0x179900f0`) | AOP bit 0, ADSP bits 8 and 10, MSS bits 12 and 14 | Ring a granted bit |
| SMEM `0x86000000` and hardware lock 3 (`0x1f43000`) | ADSP, MSS, WLFW, inventory | Allocate or look up an item in a granted host partition; returns a Memory for the item only |
| Secure-call lane | GPU PAS 13, ADSP PAS 1, MSS memory assign, RFSA and WLAN MSA assign | PAS init, mem-setup, auth-reset and shutdown for a granted PAS ID; memory assign of a granted region between fixed VMID sets |
| GCC and RPMh votes, AOP messages, GENI wrapper clocks | every stack | Power profiles (`qcom_power.rs`), plus fixed clock rates for a granted engine (the Bluetooth UART's 7.3728 and 102.4 MHz) |
| TLMM summary interrupt (GIC 240), shared by every GPIO interrupt | slider and hall pins today; touch later | Today one owner (buttonsd). A second user needs a per-pin demux in the kernel |
| Apps SMMU banks | UFS, USB, ADSP, WLAN | Unchanged (`smmu.rs`) |

Pin pages (`TLMM + tile + 0x1000 x pin`), GENI serial engines (`0x4000` each) and the MSS and ADSP register blocks
are page-isolated and are granted whole to their one owner.

## Stacks, in the order they move

Smallest risk first. Each step is one reviewable commit with host tests, then a phone run.

### 0. Homes for the Bluetooth and key owners (no kernel change)

The production Bluetooth owner was the second binary of the test crate `phone/btcheck`, and buttonsd lived under
`phone/`. They move to `user/phone-btd` (binary `phone-btd`, its UART port `src/phone.rs`, which btcheck includes),
`user/bt-owner` (the host-tested owner library) and `user/phone-buttonsd`. The shell builder, `phone.toml` and the
plans name the new paths. Risk: none at run time; other branches that edit the old paths merge through git's rename
detection.

### 1. Alert slider pin interrupts into buttonsd

- **Now:** buttonsd asks the kernel (`PMIC_CONTROL` profile 1, sources 3 to 6) to arm, service and disarm TLMM pins
  24, 52, 124 and 126. The kernel maps those pin pages and writes their interrupt registers.
- **Grants:** the four pin pages, now writable (`qcom_spmi::grants`), and GIC 240 (already granted).
- **Userland:** `qcom_tlmm` gains the arm, disarm and service sequences over a page trait, with host tests; buttonsd
  and buttonscheck run them on their mapped pages. A restarted buttonsd finds its predecessor's configuration (both
  edges, enabled, routed to Apps), turns it off, clears the latch and arms again; anything else enabled is refused.
- **Kernel:** sources 3 to 6 and the TLMM half of `IRQ_SERVICE` go. The kernel no longer maps any pin page.
- **Risk:** low. Pin registers are per pin. The kernel's custody table for these sources on
  `phone/driver-restart-2` is no longer needed for them; that branch needs a merge decision.

### 2. PMIC key interrupts and vibration out of the kernel

- **Now:** `PMIC_CONTROL` runs named sequences: power and volume key interrupts (profile 1, sources 0 to 2) and a
  whole vibration pulse inside one call, with the kernel spinning for its length (profile 2). Only check images use
  them; the shell polls the keys with `PMIC` reads.
- **Grants:** unchanged in number: `PmicControl` profile 1 (keys) and 2 (vibration). A profile is now the set of
  registers its holder may read and write and the peripherals whose arbiter interrupt channel it may use
  (`qcom_spmi::controls::{read_allowed, write_allowed, irq_ppids}`): the keys' interrupt registers `0x11..=0x16` of
  PON, GPIO5 and GPIO6; the haptics' buffer-mode registers, never its voltage or configuration. Per-register range
  grants would need about seven more bootstrap handles, and the bootstrap is near its 64.
- **Kernel:** `PMIC_CONTROL` keeps its number (146) with new operation numbers (8 to 13): read and write 1 to 8 bytes
  inside the profile, arbiter interrupt enable, status and clear for a profile peripheral, and the pending channels
  outside the profile (the stray check). The checks are `qcom_spmi::controls::serve`, host-tested. The kernel keeps the
  arbiter and the restart reason; it runs no key or vibration sequence.
- **Userland:** `qcom_spmi::controls` runs over a `Bus` trait (the kernel's arbiter, or `user/qcom-pmic` over the
  grant), so the same host-tested sequences run in a process. A vibration service, `user/phone-vibrad`, holds the
  vibration grant and serves `vibration/control` as an init `service`: one bounded pulse (at most 200 ms, at least
  500 ms apart), timed by the service and always stopped; at start it switches the module off. buttonscheck and
  indicatorcheck run the same sequences.
- **Risk:** medium. A syscall's operations change; old binaries get InvalidArgs. The register sets are host-tested by
  enumeration.

### 3. Bluetooth UART into btd's transport

- **Now:** `qcom_bt_uart.rs` (842 lines) attaches GENI SE6, sets its line and moves bytes for btd (`UART_ATTACH`,
  `UART_LINE`, `UART_SEND`, `UART_RECV`, 137 to 140). The engine logic is already the `qcom_geni::uart` crate.
- **Grants:** SE6's registers (`0x898000`, 16 KiB), pin pages 45 to 48 (writable), the QUP wrapper 0 version page
  (read only), the Bluetooth power profile 8, and GIC 607 later (polled now).
- **Kernel:** a fixed-rate operation on the profile 8 lease (7.3728 or 102.4 MHz on the SE6 RCG; the GCC page holds
  the other wrapper 0 engines' clocks, so it cannot be granted). Syscalls 137 to 140 are retired.
- **Userland:** `user/phone-btd/src/phone.rs` becomes the port: the inventory, pin routing and `qcom_geni::uart::Port`
  on mapped pages. A restarted btd re-attaches from scratch: the engine is reset and the chip powered off and on, as
  qca-bt already does at every power-on.
- **Risk:** medium. UART timing at 3.2 Mbaud was tuned in the kernel (no preemption between FIFO reads); user
  polling must keep up. bt-stage3 logs show the margins.

### 4. ADSP start, speaker amplifier and test tone into an audio service

- **Now:** syscalls 124 and 128 to 130, 144 and 155 run the PAS load, SMP2P, GLINK, APR, the I2C amplifier and a
  fixed tone in the kernel, once per boot. Only check images and dwc3d's `%ufs-check` use them.
- **Grants:** ADSP power profile 6; PAS 1 (init, mem-setup, auth-reset, shutdown); the image region `0x8c500000`
  (26 MiB, non-cached, user-mapped only while HLOS owns it); SMEM items 429, 443, 478 to 480 in the ADSP partition;
  doorbell bits 8 and 10; GIC 188, 190 and 194; the ADSP SMMU bank (stream `0x1821`); GENI SE4 (`0x890000`) for I2C
  with GIC 637; pin pages 58, 59, 61, 69, 89 and 90; the SE4 power hold.
- **Userland:** a phone audio service (`user/qcom-audiod`) built from `driver/qcom-audio`, which already holds
  `adsp_load`, SMP2P, GLINK, APR, AFE, the tone and both amplifier sequences with host tests. It serves playback
  only. It never opens, probes or lists a microphone or any capture port.
- **Kernel:** SMEM item and doorbell operations (shared with step 5), PAS 1 operations bound to the grant. The
  SMP2P, GLINK, APR, tone and amplifier code goes.
- **Restart:** PAS shutdown, then load again. The kernel's ADSP latches (`adsp_used`, `RETAINED`) go; the watchdog
  lifecycle window belongs to the driver-restart agent.
- **Risk:** high. The secure world refuses a second auth-reset without a clean shutdown; that has not been tried.

### 5. Modem boot and RMTFS, RFSA, TFTP and QRTR serving into phone-modemd

- **Now:** `MSS_START` (153) runs the MBA/RMB handshake. `WLFW_DISCOVER` (154) builds the GLINK edge and a router
  that holds the TFTP, RMTFS, RFSA and servreg servers and the WLFW client. `MODEM_SERVE` and `QRTR_*` (132 to 135)
  serve them one bounded step at a time for phone-modemd. Everything is once per boot and never released.
- **Grants:** MSS power profile 3; the MSS blocks (QDSP6 `0x4080000`, RMB `0x4180000`, the three halt pages, the
  restart register page); the MBA and MPSS regions (`0x96600000`, `0x8e000000`); memory assign of those regions and
  of the RFSA buffer and WLAN MSA between their fixed VMID sets; SMEM items 428, 435, 478 to 480 in the MSS
  partition; doorbell bits 12 and 14; GIC 298 (watchdog) and 481 (GLINK); the PDC reset bit as a kernel operation.
- **Userland:** phone-modemd runs `qcom-mss`'s start state machine, GLINK, the QRTR router and nameservice, and the
  file servers from `wcn3990` and `qcom-rmtfs`, behaving as linux-msm rmtfs, tqftpserv, pd-mapper and the Linux
  qrtr router do (the same port numbers, a new port per request, region-relative iovecs). Location already runs
  there over `QRTR_*`.
- **Wi-Fi boundary:** phone-modemd owns the router. It serves a `qrtr/modem` endpoint: a client opens a port bound
  to a service ID and sends and receives datagrams, as `QRTR_OPEN/SEND/RECV` do now. The WLFW client (service
  `0x45`) moves to the Wi-Fi service as a client of that endpoint. The kernel keeps WLAN MSA assign and the WLAN
  rail votes under the Wi-Fi grant. To be agreed with the Wi-Fi agent.
- **Restart:** the modem cannot be stopped cleanly today. phone-modemd restarting must not stop the modem:
  the router state is handed to the next run, or the modem is shut down (memory assign back to HLOS) and booted
  again. This needs storage moved out first (audit item 4: ufsd owns UFS, not phone-modemd).
- **Risk:** highest. A refused file request makes the modem raise SMP2P fatal. Every server must be checked against
  the Linux daemon before a phone run.

## Tests

- Host: `qcom-tlmm`, `qcom-spmi`, `qcom-buttons`, `bt-owner`, `qcom-geni`, `qcom-audio`, `qcom-mss`, `qcom-rmtfs`,
  `wcn3990` crate tests; `phone/test_buttons_grants.py`.
- Every kernel or syscall change: `cargo test -p dross-abi` (syscall numbers unique) on a merge with integration,
  the aarch64 kernel build, `aarch64/phone.py --check` under HVF, and the x86 SMP4 soak
  (`KERNEL_FEATURES=audit-test SMP=4 INIT_CONF=stability/soak-log-init.conf ./run-qemu.sh`, 15 runs or more under
  KVM on voyage) compared with main's rate.
- Phone runs for each step: the shell image on the 6 and 6T, the stack's check, then a restart of its service
  (`ship.py --restart`) and the check again.

## Status

| Step | State |
|---|---|
| 0. Homes | Done |
| 1. Slider pins | Built and host-tested; needs a phone run |
| 2. PMIC keys and vibration | Built and host-tested; needs a phone run |
| 3. Bluetooth UART | Not started |
| 4. ADSP and speaker | Planned |
| 5. Modem and file servers | Planned; needs the Wi-Fi boundary agreed and storage moved to ufsd |
