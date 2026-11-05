# Next source boundaries after boot109

This is a plan, not implemented coordinator/default acceptance. Keep the
accepted109 driver, netd, witness and private image frozen. No kernel,
coordinator or canonical builder change is part of this checkpoint.

Boot109 accepts the retained owner's S0 disconnect/stop/reinitialize/rejoin
cycle and exact data on fresh TCP connections before/after. It does not cover
system S3 or the current ordinary no-power cleanup branch.

## Optional coordinator participant

Changes belong only in `dross/user/system-pmcheck/src/{lib,main}.rs` and a
private test repacker. Add optional bootstrap `wifi`; without it, preserve the
existing stage sequence and all canonical defaults. Do not link the complete
Wi-Fi/RSN workspace into the coordinator just to encode this private message.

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

CPU tests should establish optional-participant ordering, unchanged absent
behavior, exact reply validation, retained failure at every Wi-Fi boundary,
preflight retention and checked preparation-abort recovery. First hardware
acceptance should use `acpi-abort` without ENTER, require the full graph and
fresh exact Wi-Fi data, then test kernel preflight. Actual S3 remains dependent
on the separately validated platform entry/wake path and a new serialized test.

## Separate current no-power data/EOF image

Use the accepted109 driver ELF unchanged, with no `power` handle. Keep wired
`.206` as the only ONET/dropbear service and Wi-Fi `.94` as LISTEN-only netd,
with the same firmware/US48 credentials and private packaging. Omit GPU/window
workloads initially. No new runtime mode, CLI switch or driver policy is needed.

Add a purpose-specific `wifi-datacheck` native fixture under `driver/wifi`.
Keep the accepted PM fixture unchanged. The new fixture uses the same phase0,
closed37004 barrier and phase1 header/pattern/EOF protocol but makes no WIP1
calls. Reuse the fixed2c28 host client and existing Terminal service. A pure
data fixture must never fabricate a PM acknowledgement.

For an explicit ordinary-driver exit check, prelaunch the Wi-Fi netd and data
witness, then run the driver with `native-check ... 0`. Give netd's `ready`
peer to the witness so it waits boundedly for exact `ready` before describing
the native factory; init must not wait on that peer before starting the driver.
This permits the services to progress while init waits for the driver exit:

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

Set `check-timeout 390000` before this group to cover both120s phases, the30s
barrier, bounded startup and ordinary cleanup. The distinct new data-success
acknowledgement is `wifi-datacheck ready\n` with the hex above. After both exact
phases, the new witness closes every socket/listener and its sole factory,
sends its distinct data-success acknowledgement and exits. Netd then closes
OETH; require driver exit0, RSN/key cleanup, MAC power-off and PCI release.
Both the data acknowledgement and driver exit are required: EOF alone must
not turn a failed payload test into success. Ordinary transferred endpoints
leave no init duplicate holding the factory/OETH peer alive.

Validate init endpoint counts, one ONET registration, no private power cap,
unchanged frozen driver bytes and credential/EFI manifest redaction. Keep the
new image/Cargo outputs private and do not stage it without root's serialized
hardware review. After this isolated proof, separately rebuild/test the
canonical optional Wi-Fi image with its single Wi-Fi ONET port and desktop
workload; the earlier wired-debug topology does not establish that wiring.

## Evidence still required

- Current no-power cold data, sole-peer EOF, driver exit and PCI release.
- Optional coordinator full-graph abort/recovery with Wi-Fi and fresh data.
- System S3 entry/wake plus Wi-Fi rejoin/data after the platform path is proven.
- AP-initiated rekey and other existing unsupported radio/channel features
  retain their previous acceptance limits.
