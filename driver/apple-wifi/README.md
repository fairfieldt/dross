# Apple Wi-Fi bring-up

## Running driver

`src/pcie.rs` brings the BCM4387 from cold to running firmware and drives it.
It follows the pinned brcmfmac sources step by step: CR4 halt and D11 disable,
the PCIe2 watchdog reset, CR4 RAM sizing, firmware/NVRAM/random-seed download,
CR4 start, the shared area, the five common rings with DMA indices, polled
MSGbuf ioctls and events, CLM/txcap/calibration upload, escan, a
firmware-supplicant join (open, WPA2-PSK, WPA3-SAE) and a TX flow ring.
Bring-up polls. Before host-ready, `start` lets the bus owner route the
function's MSI (`Bus::enable_msi`) and unmasks the D2H doorbells, as brcmfmac
does; the firmware traps if MSI is switched on later. Once running, the owner
sleeps on the MSI, clearing doorbell status (`acknowledge_interrupt`) before
each drain of the completion rings. `set_power_save` selects PM_FAST (with
brcmfmac's 2 s `pm2_sleep_ret`) or PM_OFF; the owner turns it on with the
interface and uses PM_MAX while the machine is suspended.
`src/pcie_tests.rs` runs the whole sequence against a CPU model of the chip
and firmware.

The hardware owner is `apple-pcie-link %mode=wifi`
(`dross/user/pcid/src/apple/link/native_wifi.rs`). After the cold link, BAR
assignment and the retained DART domain, it maps one 1 MiB DMA region at IOVA
`0x100000`, enables bus mastering on the root port and Wi-Fi function, and runs
the driver over whole-BAR0 and BAR2 windows granted by the kernel. The kernel
also grants the first PCIe MSI vector (AIC 793), bound under the PCIe fault
scope so that a link fault masks it; the owner points the port's MSI doorbell
(0xfffff000, 32 vectors from base 0) and the function's MSI capability at it. With an
`ethernet` channel and bundled credentials it joins and serves OETH to a
second `unix-netd` running DHCP.

Build and run on pinkerton (hallow lease required for the run):

```sh
python3 dross/aarch64/apple/build-wifi-packet.py --out $PWD/target/wifi-packet-N \
  --cache $PWD/target/wifi-cache \
  --private /Users/fairfieldt/dev/dross/results/apple-m2/20261110-preflight/wifi-otp/boot-data-1 \
  [--credentials ~/.config/dross/wifi-test.json]
gpuq --on hallow request 'Wi-Fi run' --est 6 --owner '#TASK'
python3 dross/aarch64/apple/wifi-capture.py --ticket N --inputs target/wifi-packet-N \
  --out /Users/fairfieldt/dev/dross/results/apple-m2/wifi-pcie/run-N
```

The firmware module comes from the macOS Wi-Fi files on pinkerton
(`/usr/share/firmware/wifi/C-4387__s-C2`: `maldives.trx`, the TPHN/u/4.7
NVRAM, `hokkaido.clmb`, `hokkaido.txcb`) and the loader's private MAC and
calibration. `wifi-capture.py` keeps one SSH session re-reading kmsg every two
seconds, so a stall still leaves the log; early chip steps pause 2.2 s each so
every step reaches that log first.

## Codec groundwork

This first increment implements firmware/control preparation for the J413 M2
Air. It does not execute PCIe/DART operations, start a radio, associate or pass
packets. The existing Deck DWFI bootstrap and OETH path remain operationally
unchanged; `driver/wifi/src/control.rs` imports its private credentials into the
shared [Wi-Fi control](../../dross/user/wifi-control/PROTOCOL.md) profile owner
while retaining the Deck's explicit US/channel48 restriction.

Implemented source-qualified pieces:

- Bounded [shared-ring protocol decoding](MSGBUF.md), pinned common-ring
  geometry and index arithmetic, address-free control-buffer posting prefixes,
  and checked IOCTL/event completion payload ranges. No queue is published.

- MSGbuf 40-byte control request and 24-byte response records, actual
  transaction/command/interface/posted-buffer correlation, bounded single-flight
  ordering and retained uncertain state after deadline or malformed matched
  reply. Host-only unpublished rollback is separate from published work.
- Exact 48-byte big-endian event-message decoding and distinct association,
  supplicant-completed and disconnect facts. No fact individually authorizes
  OETH. Firmware events lack a join-generation field; the executor must actually
  fence/drain an old attempt instead of relabeling its events.
- Passive escan versions 1–4 selected from the actual `scan_ver` response;
  bounded partial BSS records, SSID/rates/IE offsets, d11ac control-channel
  decoding and conservative security classification. Scan terminal/epoch
  correlation and snapshot orchestration belong to the future executor.
- BCM4387 OTP SYS_VENDOR decoding and the pinned Apple board/antenna/module
  firmware filename specificity order. Placeholder `XX` antenna data and path
  injection are rejected. Selection is not firmware verification or RF approval.
- Normalized single-device NVRAM packing: preserve ordered entries, replace
  template MAC entries with the loader MAC, supply missing boardrev, pad and
  append the complemented length token. The actual J413 template and private
  MAC match the pinned C output. Calibration stays separate.
- An erased-on-drop, non-Debug raw PMK command using the actual 262-byte pinned
  `brcmf_wsec_pmk_le`. The executor must retain and erase any separate DMA secret
  copy through actual completion/proven stop; a deadline is insufficient.

The reference is Aurora Linux commit
`fc0a069587a6588426d9d9a87b6ad45389ef629d`; exact primary URLs, sizes and SHA256s
are in [UPSTREAM.json](UPSTREAM.json). Relevant files are `pcie.c`, `msgbuf.c/h`,
`fwil.c/h`, `fwil_types.h`, `fweh.c/h`, `scan_param.c`, `cfg80211.c/h`, `feature.c`,
`firmware.c`, `of.c`, `brcmu_d11.h`, `d11.c` and `pcie-apple.c`. Codecs encode
fields explicitly and never copy Rust layouts.

`tools/check-source.py` verifies the narrow source cache identities, extracts
the actual C definitions/macros and compiles the independent fixture. The Rust
example checks encoder bytes and decoded typed values against that fixture,
including every BSS truncation and malformed boundaries. From the worktree:

```
python3 driver/apple-wifi/tools/fetch-reference.py \
  --output target/apple-m2/wifi/reference
python3 driver/apple-wifi/tools/check-source.py \
  --reference target/apple-m2/wifi/reference \
  --output target/apple-m2/wifi/source-vectors
cd driver/apple-wifi
cargo run --locked --example source-vectors \
  --target-dir ../../target/apple-m2/wifi/apple-host \
  -- ../../target/apple-m2/wifi/source-vectors/c-vectors.txt
cargo test --locked --target-dir ../../target/apple-m2/wifi/apple-host
cargo check --locked --lib --target aarch64-unknown-none \
  --target-dir ../../target/apple-m2/wifi/apple-aarch64
```

`tools/check-nvram.py` compares the actual C parser/packing bodies with the
production Rust codec. It accepts a fresh task-owned work directory and writes
hashes and commands to persistent evidence; private MAC/blob contents are not
logged. Supply an already admitted normalized template and six-byte loader MAC:

```sh
python3 -B driver/apple-wifi/tools/check-nvram.py \
  --reference target/apple-m2/wifi/reference/firmware.c \
  --template /path/to/admitted/brcmfmac4387c2-pcie.apple,hokkaido.txt \
  --mac-file /path/to/private/mac-address-wifi0.bin \
  --work target/apple-m2/wifi-nvram-check \
  --evidence /path/to/primary/results/wifi-nvram-check
```

The Rust input grammar deliberately requires complete LF-terminated printable
key=value lines. It refuses comments, CR/NUL, malformed entries, multi-device
formats and ambiguous reserved-key prefixes rather than silently dropping board
settings. It preserves ordinary duplicate keys, which occur in the admitted
template. Asset hash/provenance admission remains the caller's responsibility.
This codec neither uploads calibration nor starts firmware or RF.

Next physical dependency and acceptance order:

1. Export a validated, narrowly scoped Apple PCIe0 host capsule and use an Apple
   host backend. `pcid::designware` is FU740-specific; it is not the Apple host.
   Pinned J413 DTS expects `pci14e4,4433` (BCM4387), board `apple,hokkaido`, Wi-Fi
   function 01:00.0 and Bluetooth function 01:00.1. These are source expectations,
   now matched by the observed hallow inventory. Hardware run 42 captures chip
   4387 revision 7, 190 EROM words/31 components and the full 736-byte OTP. Loader
   antenna X0, MAC/calibration and TPHN/u/4.7 asset coverage are recorded in the
   [hardware checklist](../../dross/aarch64/apple/HARDWARE.md) and
   [asset gate](../../dross/aarch64/apple/wifi-admission.md). Firmware execution
   and DMA remain unqualified.
2. Coordinate SMC GPIO13 power and pinctrl166 reset, including shared Bluetooth
   ownership, with the common power service. Bounded cold-link/reset sequencing
   has native acceptance; shared stop/restart remains open. The source host's
   config/RC/port0
   windows are 0x690000000/0x680000000/0x681000000, root IRQ781, MSI base793
   count32; the actual boot capsule must independently validate its geometry.
3. Admit DART at 0x681008000, fault IRQ782, stream0 for bus1; prove MSI ownership,
   DMA translation and retention on uncertainty. Native run 45's guarded RO
   inventory reports 16 streams, 16 KiB pages, 36-bit physical/32-bit I/O addresses,
   zero stream enables, TCR 1 and TTBR 0 throughout. It is not a measured stop.
   The kernel now has a fixed PCIe mapping owner and a matching six-window
   native caller. Run 50 successfully creates the kernel domain and maps
   16 KiB at IOVA `0x4000`, retaining backing until watchdog reset. One initial
   discovery sweep fixes run 49's changing root status while preserving every
   later raw comparison and the original deadline. Four wired captures and
   recovery pass. This is a mapping-only control test: device DMA, fault/data
   IRQs and endpoint activation remain unqualified. Run 49 refused before any
   DART control store; run 48's earlier publication state remains unknown.
   Fault/data IRQs remain masked in the accepted hardware cohort; activation
   is unavailable. Initial boot relies on the loader's trusted no-DMA contract;
   later restart, unmap and reclaim need a proven stop/drain boundary.
   No unisolated fallback or unrelated function authority is allowed.
4. Implement actual chip/TCM/backplane and PCIe shared-ring startup, retained
   request/response/event/RX/TX buffers, IDs, flow rings, IRQ/cache ordering and
   bounded shutdown. Match the observed ring/protocol version before publication.
5. Load the exact private firmware/NVRAM/calibration/CLM/TXCAP assets. Query
   `cap`, `scan_ver`, `join_ver`, `sup_wpa` and country/chanspec restrictions from
   actual firmware. Firmware PSK offload needs support plus successful setup;
   unsupported firmware must fail explicitly. The shared service still needs a
   qualified WPA2 passphrase→PMK derivation path (the Deck has a hostap implementation).
6. Implement the common Backend/Controller service, actual scan completion and
   bounded snapshots, association fencing and both PSK/association proofs before
   OETH link-up. Exercise scan, wrong credentials, successful join, reconnect,
   radio disable, stale events, EOF, bounded stop and DART fault containment.
7. Use the existing network service/OETH contract for DHCP/DNS/TCP and repeat a
   measured transfer before adding roaming, system sleep and Bluetooth coexistence.

CPU tests and AArch64 compilation do not establish hardware support. Open
architecture work is the Apple PCIe authority/lifecycle backend, event/attempt
fence and DMA retention proof, restricted firmware/profile asset supply, and
shared Wi-Fi/Bluetooth power sequencing. This crate provides no successful
fallback for any of those missing pieces.
