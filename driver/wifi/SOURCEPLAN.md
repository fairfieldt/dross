# Next source boundaries after boots109/111

Boot109 accepts the retained owner's S0 stop/reinitialize/rejoin and fresh
TCP data before/after. Boot111 separately accepts the ordinary no-power
branch's data, sole-factory EOF, MAC-off, driver exit0 and PCI release.
Keep driver653c and the accepted fixtures/images frozen. Boot113 additionally accepts optional coordinator integration for the S0
ACPI-abort graph. Canonical Wi-Fi ONET/desktop wiring and actual S3 remain
separate.
The coordinator checkpoint changes only private fixture source; no kernel or
canonical builder change is included.

## Optional coordinator participant

The accepted boot113 source implements `wifi` in
`dross/user/system-pmcheck/src/{lib,main,wifi}.rs`, plus a separate
`wifi-system-datacheck` witness and private test repacker. Without the optional
handle, the existing stage sequence and all canonical defaults are preserved.
The coordinator uses a small closed codec and does not link the Wi-Fi/RSN
workspace. Boot113 passed the full-graph S0 ACPI-abort data test with host
job9789298207214cd58f911d43534ceac8, exact data/EOF/closed-barrier, retained
Vulkan and later window checks, and exact wired1MiB. Stock SteamOS recovery,
noBootNext and unchanged BootOrder were verified. Evidence is archived in
results/deck-20261104/boot113/.

- Add `WifiPause` after optional TouchPause and before GpuSuspend. It must
  complete before PciFreeze/KernelPreflight, with the driver retaining its
  original PCI connection, BAR, DMA domain, rings and OETH endpoint.
- Add `WifiResume` after firmware wake/abort, PciRestore/PciThaw when present,
  and GPU/USB restoration, before TouchResume/WindowResume. Restore the wired
  log transport before waiting for the potentially long radio rejoin.
- Use exact16-byte WIP1 and32-byte WIA1 framing from `POWER.md`: nonzero
  increasing u64 sequence, echoed operation/sequence, status0, expected state
  Paused1/Running0, zero reserved bytes, no attached handles. A successful
  Resume is the coordinator's attestation that firmware/IOMMU/PCI thaw is done.
- Allow30s for Pause and70s for Resume, including bounded cleanup. The driver
  shares one60s resume deadline. Do not substitute USB/touch's5s budget or
  reduce the bound to the single measured3.2s rejoin. Recompute the outer
  require/watchdog budget from all phase bounds and any RTC dwell;45s is
  insufficient once this participant is added.
- Preflight-only mode leaves Wi-Fi Paused with all resources retained, just
  like the other participants. No hardware operation is allowed while PCI is
  Frozen/Restored; the driver's identical BME-off write verifies Thaw before
  resume MMIO. PPM1 snapshots this same owner/domain and its BME-off state.
- Extend the existing checked AcpiAbort preparation recovery to resume Wi-Fi
  after GPU/USB restoration, only after its successful Paused acknowledgement.
  Unknown/missing/malformed/Failed replies stop the graph and retain all caps;
  they do not license a speculative resume, owner release or BME exemption.

One component owns the WIP1 peer. Do not give it both to `wifi-pm-datacheck`
and the coordinator, or use `@+` to fan out control. A coordinator data test
needs a separate data witness without internal PM calls: it completes phase0
and the closed-connection barrier, signals init to launch the coordinator,
then waits for the exact full-graph acknowledgement before opening phase1.
The witness can consume that acknowledgement while init requires the final
data-proof acknowledgement. Keep the original LISTEN factory through the
cycle; hold no proof TCP connection across Pause.

Fourteen coordinator CPU tests establish optional-participant ordering,
unchanged absent behavior, exact reply validation, retained failure at every
ACPI-abort boundary, preflight retention and checked preparation-abort recovery.
Three witness controller tests check data/gate ordering, factory lifetime and
stop-on-failure; eight private init tests check endpoint ownership, gates,
preserved cold checks and explicit budgets. Both native binaries build for
ABI59. Boot113 supplies `acpi-abort` acceptance without ENTER: the full graph and
fresh exact Wi-Fi data passed. Kernel preflight/PCI transitions with Wi-Fi
remain separate. Actual S3 remains dependent on the separately validated
platform entry/wake path and a new serialized test.

## Accepted current no-power data/EOF image

Boot111 used the exact109 driver without a power handle, with wired.206 as
the only ONET/dropbear service and Wi-Fi.94 as LISTEN-only netd. The new
purpose-specific wifi-datacheck fixture consumes exact netdready before
Describe, runs both exact8MiB-per-direction phases and the closed37004 barrier,
then waits for final TCPstateClose before dropping the sole factory. It makes
no WIP1 calls and reuses the fixed2c28 host client/Terminal service.

Init prelaunches netd and the witness before native-checking the unchanged
driver. The witness consumes netdready itself, avoiding an init wait for a
driver that has not started. Driver exit0 and a distinct data ACK are both
required, so a failed payload test cannot pass merely because EOF cleaned up.
The accepted Wi-Fi group is:

```text
check-timeout 390000
channel wifi-ethernet
channel wifi-listen
channel wifi-netready
channel wifi-proof-ready
native unix-netd @wifi-ethernet=ethernet @wifi-listen=native/listen @wifi-netready=ready %ip=192.168.0.94 %prefix=24 %gateway=192.168.0.1
native wifi-datacheck @wifi-listen=listen @wifi-netready=netready @wifi-proof-ready=ready %ip=192.168.0.94
native-check deck-wifi 0 @wifi-ethernet=ethernet @module/rtw8822c_fw.bin=file/rtw8822c_fw.bin @module/wifi.credentials=wifi/credentials %wifi-mode=station %wifi-country=US %wifi-channel=48
require wifi-proof-ready 2000 776966692d64617461636865636b2072656164790a
```

The data ACK is wifi-datacheck ready\n. All peers transfer ordinarily; no init
duplicate holds the factory/OETH endpoint. The390s check bound covers both120s
phases, the30s barrier, startup and ordinary cleanup. Private packaging redacts
credential/EFI metadata and retains isolated Cargo outputs. Three controller
failure/readiness/drop tests and seven init endpoint/deadlock/ACK checks pass.
Physical evidence: results/deck-20261104/boot111/acceptance.json.

This proves the ordinary driver branch in the wired-debug/native-Wi-Fi
configuration. A separate canonical image must exercise its single Wi-Fi
ONET port plus desktop workload; that wiring is not established here.

## Evidence still required

- Kernel/PCI transitions with the optional Wi-Fi participant.
- Canonical single-Wi-Fi-ONET desktop wiring on the accepted ordinary branch.
- System S3 entry/wake plus Wi-Fi rejoin/data after the platform path is proven.
- AP-initiated rekey and other existing unsupported radio/channel features
  retain their previous acceptance limits.
