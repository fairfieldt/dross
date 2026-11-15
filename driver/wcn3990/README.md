# WCN3990 Wi-Fi

Native SDM845 WLAN control-plane implementation. The actual handset is a
OnePlus 6 A6003 (`enchilada`), not a 6T. Rootless Android inventory identifies
`/sys/devices/platform/soc/18800000.qcom,icnss`. Linux v6.12 identifies the
integrated WLAN as `qcom,wcn3990-wifi`, with a SNOC transport. The existing
Realtek PCIe and Apple Broadcom drivers cannot drive it.

Implemented:

- Qualcomm SMEM v11/v12 complete or valid-range-aware sparse snapshot validation, APPS/modem partition selection,
  cached/uncached item lookup, and private uncached allocation plans. The
  planner never writes shared metadata without a platform hardware-lock owner.
- Volatile uncached SPSC FIFO access, role-specific head/tail ownership,
  wraparound, 8-byte alignment, 8-byte full plus 8-byte READ_NOTIF reserve,
  AArch64 outer-shareable ordering and nonblocking backpressure.
- GLINK v1 negotiation, IPCRTR open/ack, bounded receive and transmit intents,
  fragmented packet transfer, intent reuse only after matched completion,
  requested intents, close and READ_NOTIF. `transport::Transport` executes
  FIFO publication and consumption with a platform IPC kick callback. It
  retains queued frames and never replays an already published frame after a
  kick failure.
- QRTR v1 transmit, v1/v2 decode (v2 wire version is 3), control discovery,
  HELLO, WLFW service/version selection, service loss and flow-resume replies.
- QMI framing/TLV validation, single-flight service/address/transaction/message
  correlation, non-reused transaction numbers, and retained ownership after
  a deadline. Deadlines do not authorize resource reuse or automatic retries.
- WLFW indication registration, enchilada's 8-bit host-capability quirk,
  MSA-info/ready, capability decoding, bounded board-data segmentation, mission
  WLAN configuration and off requests. Returned MSA subregions cannot widen or overlap the grant.
- WLFW start-up from service arrival to FW_READY in ath10k's order (`handshake.rs`):
  indication registration, host capability, MSA info, 20 ms, per-region SCM
  assignment, MSA ready, capability, then on the MSA_READY indication board data
  (`board_data.rs`, exact board ID only, see `BOARD-DATA.json`) and the empty
  calibration report. The kernel runs it right after discovery in the same window.
- Mode-on after FW_READY, as ath10k_snoc_hif_power_up does it: the executor
  votes the WLAN rails and RF_CLK2 (`qcom_platform::wlan`), then WLAN_CFG with
  the exact snoc.c CE pipe, service-map and shadow-register tables (`snoc.rs`,
  byte-compared with the Linux encoder by `tools/check-source.py`) and
  WLAN_MODE mission. `snoc::regs` is the WCN3990 CE register map from hw.c/ce.c.

After mission mode, `radio.rs` runs the copy engines (rings, HTC, WMI, HTT) and `station.rs` the station (scans,
open and WPA2-PSK joins, Ethernet frames both ways, leaving; the handshakes are the shared supplicant's,
`driver/supplicant`, through the `Auth` trait) as pure state over two traits, the CE registers and
device memory. The Wi-Fi owner `dross/user/qcom-wland` runs them in user space: it maps the WLAN block, binds the CE
interrupts and makes the stream-0x40 SMMU domain from the kernel's grants once WLFW reports mission mode, serves
`wifi/control` with the shared owner store, and carries frames to netd on OETH (netd does DHCP). On a stop it hands
the domain, buffers and `Radio::save` state to its next run. WLFW itself still runs in the kernel's modem session
until the modem service's user-space QRTR exists; then `handshake.rs` moves into qcom-wland too.

The kernel's one-shot WLAN start-up (scan, association, 4-way, DHCP and ping with a host-derived PMK in the image)
reached a ping on 2026-11-12 (results/oneplus-6/port-20261111/wlan-dhcp-4) and was removed with WLAN_START.

## Validate

From the repository root:

```sh
python3 driver/wcn3990/tools/fetch-reference.py --out target/phone-wifi/reference
python3 driver/wcn3990/tools/check-source.py \
  --reference target/phone-wifi/reference --out target/phone-wifi/source-vectors
cargo run --manifest-path driver/wcn3990/Cargo.toml --locked \
  --example source-vectors --target-dir target/phone-wifi/cargo \
  -- target/phone-wifi/source-vectors/vectors.txt
cargo test --manifest-path driver/wcn3990/Cargo.toml --locked \
  --target-dir target/phone-wifi/cargo
cargo check --manifest-path driver/wcn3990/Cargo.toml --locked --lib \
  --target aarch64-unknown-none --target-dir target/phone-wifi/cargo-aarch64
```

`UPSTREAM.json` pins Linux commit
`adc218676eef25575469234709c2d87185ca223a` (v6.12), with primary URLs, sizes
and SHA256s. The fixture compiles the actual Linux QMI encoder and ath10k
schema tables, actual SMEM private allocator, actual GLINK SMEM FIFO TX
routines and source layouts. Rust output is compared byte-for-byte against
those independent source implementations. Kernel services are stubbed only
in that host fixture; no stub is a production transport backend.

## Native integration contract

1. Start or identify the modem firmware subsystem through Qualcomm's scoped
   remoteproc/PAS/SCM services. A framebuffer boot does not establish that the
   modem or its WLFW service is running. Preserve the board's reserved memory.
2. Acquire Qualcomm remote hardware spinlock 3 with a deadline before reading
   allocation metadata for mutation. Parse a stable SMEM snapshot. Select
   APPS:modem (`remote-pid=1`) and use items 478 (32-byte descriptor), 479
   (host TX, 16 KiB) and 480 (remote RX). If allocation is required, hold the
   same lock across snapshot, validation, plan application and release.
   Write item metadata, release barrier, then the free offset last. A failed
   allocation must not silently fall back to an unrelated partition.
3. Keep allocator metadata and the 32-byte descriptor kernel-private. Use
   `smem_owner::LockedPartition` with the actual lock owner and a trusted fresh
   epoch receipt to allocate only SMP2P428 or authenticated GLINK478/479. It
   captures allocator headers sparsely, zeros only unpublished new payloads,
   and publishes the free offset last. Uncertain publication retains both lock
   and mapping until reset. Existing payloads remain intact.
   `glink_edge::Descriptor` exposes only index reads and host TX head/RX tail
   publication, preserving peer indices and reserved words. Initialize only
   after a fresh authenticated edge epoch. Never expose descriptor-page WRITE
   rights: the page can contain allocator or peer-owned fields. Native transport
   still needs an adapter joining these typed index operations with separately
   scoped FIFO payload access; `fifo::Shared` is the earlier combined-mapping
   implementation and is not authority to grant a broad writable SMEM mapping.
4. Mainline SDM845's modem edge declares SPI449 and mailbox `apss_shared` bit12;
   these are source expectations, not observed grants. The platform supplies
   the actual admitted IRQ and bounded IPC kick. Call `Transport::begin`,
   then `poll` in a bounded IRQ/poll loop. Every emitted GLINK frame must be
   published in order. Any mapping/protocol/kick error requires quarantine,
   with ownership retained until a proven remote stop/reset.
5. On `Event::Opened`, prepare `qrtr::Router::begin`. Retain a QRTR packet when
   `send_packet` returns Busy, request one suitable remote intent if needed,
   and retry only after actual intent advertisement. Feed GLINK packet events
   into the router; retain and send its flow/control replies in order. On
   `RouteEvent::Found`, create a `session::Session` bound to the returned WLFW
   address, then send correlated requests through the same transport. Publish
   the QMI ownership state before exposing request bytes. An indication or
   QRTR/GLINK completion does not complete a QMI request.
6. Linux's WLFW startup registers indications, advertises the host capability,
   requests MSA info, waits 20 ms (an SDM845 XPU workaround), and assigns each
   validated returned MSA subregion with SCM before announcing MSA ready.
   Mainline reserves MSA `0x8df00000+0x100000`; actual grants must verify it.
   Secure regions grant MSS_MSA/WLAN, nonsecure also WLAN_CE. Never turn MSA
   into ordinary allocatable RAM. This crate returns typed regions but does
   not manufacture an SCM success proof.
7. Query actual chip/board/SoC identity, select exact private board/calibration
   assets, download board data and negotiate CE/WLAN configuration before
   mission mode. Never substitute generic calibration or infer RF settings
   from a filename. Board data/firmware and private captures stay out of Git.
8. Admit WLAN MMIO, clocks/regulators, twelve CE interrupts and SMMU SID0x40
   (mask1) from the actual board. Implement CE/HTC/WMI/HTT, isolation/cache
   ordering and bounded teardown before OETH publication. Mainline's
   `0x18800000+0x800000`, SPIs414–425 and 35-bit DMA mask are expectations,
   not permission to map or bypass the SMMU.
9. Implement the shared `oscar-wifi-control` backend and existing OETH path,
   then measure scan, wrong credentials, association, DHCP/DNS/TCP, transfer,
   reconnect and radio-off. Do not label firmware-ready as network-ready.

Retained command/source evidence belongs in the primary checkout's
`results/oneplus-6/port-20261111/wifi/`. Raw SMEM can contain private messages;
keep captures protected and inspect only needed metadata. The optional
`inspect-smem` example reads an already captured file and prints the modem
partition and three GLINK item ranges, without dumping their contents.

The finite native `wcn3990-smem-inventory` binary (feature `native`) consumes
only `hardware/qcom-smem` read-only Device Memory and `qcom-smem-base/size`.
Its first physical probe is sparse: global header/footer, selected APPS/modem
partition header and allocator headers, and the 32-byte GLINK descriptor. It
never reads FIFO payloads or unrelated partition payloads, allocates SMEM,
clears indices or kicks IPC. Uncaptured snapshot ranges are explicitly invalid.
A metadata snapshot does not prove modem/WLFW liveness.

The verified local OTA extractor is `tools/extract-ota.py`. It supports full
4096-byte-block CrAU v2 partitions only, checks payload/metadata ZIP CRC and
SHA256 plus each operation and final partition hash, and never contacts a
handset. These are integrity checks; it does not verify an OTA signature.
Use protected task output and retain its evidence manifest outside `target/`.
OEM modem, DSP, vendor firmware and board variants are reproducible build
inputs, not Git source or factory calibration replacements.

Scoped SMEM publication source comparison (host only):

```
python3 driver/wcn3990/tools/check-smem-owner.py \
  --reference target/phone-wifi/oneplus-reference \
  --out target/phone-wifi/smem-owner-source
```

`SMEM-OWNER-UPSTREAM.json` pins matching OnePlus R11 allocator and GLINK source.
The comparison executes actual `alloc_item_secure`, FIFO read/write and host-index
initialization statements. IDs 428/478/479 produce final free offset 0x41c8;
allocator metadata, payload records and descriptor words match byte-for-byte.
This does not establish physical allocation, a live modem epoch or a WLFW service.

The registered fixed123 discovery owner and its source/test boundaries are
documented in [DISCOVERY.md](DISCOVERY.md). It requires the actual retained MSS
session; host tests and kernel builds do not establish a hardware endpoint.
