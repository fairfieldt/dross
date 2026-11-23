# Private platform acceptance

The current `--check --display-core --s3-cycles` image uses the private
`powerd` coordinator. The protocols and diagnostic images below still use
`system-pmcheck`. See [powerd's qualification procedure](../powerd/POWER.md#physical-qualification).

`system-pmcheck` connects the private compositor, GPU, USB, PCI and ACPI
endpoints. It is a native development fixture, not a public power service.
Run it on CPU 0. It never discovers or steals a service endpoint.

Required handles are `gpu`, `usb0`, `usb1`, and `acpi`. Optional `window`
pauses a live compositor and reacquires its output after restoration. Optional
`touch` pauses the retained I²C-HID service before GPU/USB/PCI suspension and
resumes it after firmware and driver restoration, before compositor repaint.
Its TIP1/TIA1 sequence, status, state and reserved fields are checked exactly.
Supply this endpoint whenever the image runs the touch service; omitting it
is valid only when that service is absent.

Optional `wifi` pauses the retained station after touch and before GPU/USB/PCI.
It rejoins after firmware/PCI thaw and GPU/USB restoration, before touch/window
resume. This restores the wired log transport before the radio rejoin. The
coordinator is the sole WIP1 peer: exact16-byte requests carry a nonzero
increasing sequence; exact32-byte WIA1 replies must echo it with status0, the
expected Paused1/Running0 state, zero reserved bytes and no attachments. Pause
allows30s and Resume70s. Without this handle, the existing stage trace is
unchanged. See `driver/wifi/POWER.md` for retained ownership and new-association
semantics. Boot113 accepts optional Wi-Fi in the full-graph `acpi-abort` path with
fresh data before/after. This does not establish actual S3.
`stage=preflight` and `stage=sleep` additionally require `pci-power` and
`system` (the system resource with WRITE rights).

The stages are deliberately separate:

- `stage=acpi-abort`: pause the GPU and both USB controllers, run ACPI
  Prepare/Arm/Abort, then restore the drivers. No kernel sleep or PCI gate.
- `stage=preflight`: additionally freeze PCI and validate the prepared
  platform through the kernel. It then retains all participants for a planned
  reset: no PCI Restore/Thaw, firmware abort, driver resume or SLP_EN write.
  Validation is not an attestation that the kernel entry boundary restored
  IOMMU/IRQ/CPU state.
- `stage=sleep`: enter the privileged kernel boundary after preflight.
  A real FACS wake and completed CPU/IOMMU/IRQ restoration permit PCI decoding
  restoration with DMA off, ACPI WakeComplete, PCI thaw, driver resume and
  repaint of the retained compositor if supplied. A checked ENTER return with
  KERNEL_READY alone instead runs ACPI Abort between PCI Restore and Thaw.
  That complete recovery is reported as NoSleepRestored, never S3 success.

Every reply must have its exact framing, operation/sequence/epoch, success
status, and expected state. Attached handles are closed and rejected.
The kernel derives hardware addresses from firmware; ACPI supplies only
the prepared control values and conservative RTC deadline. The coordinator
does not rearm a cached alarm or extend its deadline.

A failed or missing reply leaves the stage uncertain. In preparation-only
mode, an ACPI preparation failure permits one fresh Abort request. Only a
checked Running acknowledgement permits driver restoration and an error
return; failed cleanup still retains every capability. Otherwise the fixture stops,
keeps all service capabilities alive, and waits for init's bounded check
timeout or the hardware watchdog to reset the machine. It does not release
DMA backing, resume another engine, or claim rollback succeeded. A running
Wi-Fi service must supply its retained endpoint before full system sleep. A
failed Wi-Fi pause/rejoin also stops the graph; it does not permit speculative
resume, owner release or later client operations.

The CPU tests check ordering and inject a failure at every stage to ensure
that later hardware operations cannot run. Native GPU/USB/ACPI preparation
and actual platform sleep require separate hardware evidence.

```
cargo test -p system-pmcheck --lib --target-dir ../target/deck-system-coordinator
cargo build -p system-pmcheck --release --target x86_64-unknown-none --target-dir ../target/deck-system-coordinator
```

## Native preparation evidence

`results/deck-20261104/boot79/` records GPU suspend, internal USB suspend,
dock USB suspend, successful ACPI Prepare and Arm, checked Abort back to
Running, then all three driver resume acknowledgements. The prepared PM1
values were `0x2c03/0`; no SLP_EN write occurred. A live Vulkan client retained
exact pixels and a subsequent 1 MiB Ethernet upload/download matched exactly.
This accepts `stage=acpi-abort`, without a compositor endpoint. Native PCI
Freeze/Restore/Thaw, kernel preflight and actual S3 remain separate checks.

`gpu-pmcheck` is a smaller private fixture using gpud operations 3/4. It waits
for initial readiness and both phase acknowledgements; a retained external
client must verify its pixels afterward. Boot74 supplied that evidence.
Neither fixture's zero exit alone proves retained client state or display
output. Boot83's corrected Linux IP ordering improved post-cycle rendering
to 6,582–6,721 exact frames per 15 seconds, compared with the earlier 1,340 at
200 MHz. Post-cycle voltage, power and idle clocks remain abnormal and work
remains 26–28% below cold startup. Stock Linux shows the same state after
`pm_test=devices`, and real S3 does not; see `driver/gpud/POWER.md`. The guarded boot98
entry attempt returned no evidence. `stage=sleep` now completes through real S3, apart
from display; see "Native S3" in `kernel/PM.md`.

The optional touch path has CPU ordering/failure coverage. Boots86/87/92
accepted its pause and resume acknowledgements. Physical input after this
cycle still requires separate evidence.

## Gated test images

Supply optional `ready` and launch the coordinator with `native`, followed by
init's `require`, so later checks cannot run after an uncertain transition:

```text
channel platform-ready
native system-pmcheck @platform-ready=ready ...
require platform-ready 45000 73797374656d2d706d636865636b2072656164790a
```

The exact `system-pmcheck ready\n` acknowledgement is sent only after every
requested stage succeeds. Failure to deliver it retains all service endpoints
until reset. A later display check is not evidence that the power graph passed;
boot88 exposed this distinction when keyboard resume failed while a separate
window fixture still completed. Boot92 accepted this exact completion gate,
the dock keyboard's checked leaf reset, touch resume, later window checks and
an exact 1 MiB Ethernet round trip. Its separate retained Vulkan client was
missing from the image; that check was not accepted. Boot91 accepted the
smaller GPU fixture's corresponding completion gate.

Preflight uses a distinct exact acknowledgement, `system-pmcheck validated\n`
(`73797374656d2d706d636865636b2076616c6964617465640a`). Its image must require
that marker and reset, without later device checks. The coordinator stays alive
with every capability retained. It never sends the full-graph-ready marker in
this mode. Boot93 stopped safely at PCI Freeze before reaching kernel
validation on an Unsupported capability/layout check. The accompanying BME
rows are ordinary selected PCI bridges, not proof of an unowned DMA owner.
No kernel preflight or physical sleep was accepted from that run.

Only an exact successful ENTER return can grant PCI restoration authority.
The host model covers both ENTER outcomes and failure at each recovery stage.
`system-pmcheck no-sleep-restored\n` is the distinct acknowledgement after a
complete no-sleep recovery; a sleep-success image must not accept it as ready.
This native ENTER path still needs hardware evidence.

Boot97's display and Ethernet became unavailable after the PCI handoff.
Its reset timing is consistent with the planned validation reset, but an
early failed require could also reset promptly; no validation result is
accepted. Boot98 independently repeated the kernel preflight gates before
its entry attempt. It did not recover observable access through the RTC,
watchdog, charger cycle or a brief Power press, so no actual entry or wake
is established. Its sources and recovery observations are archived separately.

## Gated Wi-Fi data witness

`wifi-system-datacheck` has only the native LISTEN factory and readiness/data
channels, with no WIP1 peer. It consumes netdready before Describe, completes
the first exact8MiB echo and the explicit closed-TCP barrier, then signals
`wifi-system-datacheck phase0 ready\n`. Init may only launch the coordinator
after that exact gate. The witness keeps the original factory through the
cycle and waits for exact `system-pmcheck ready\n` with no handles before
opening the second proof listener. A validated-preflight or NoSleepRestored
marker cannot substitute for the complete ACPI-abort graph.

Init native-checks the coordinator for exit0, then requires the witness's
separate `wifi-system-datacheck ready\n` after a fresh exact second8MiB echo,
EOF and final TCP close. The factory stays alive until reset. Payload, gate or
full-graph failure produces no final acknowledgement. The retained driver
quarantines ownership if the factory/OETH peer disappears during a transition.

The accepted boot113 image is based on the vetted boot110 full-graph bundle, with
its no-sleep-write kernel (a diagnostic feature since removed) unchanged and mode strictly `acpi-abort`. Existing
cold GPU/window, storage, input and scoped ACPI gates stay intact. Wired.206
is the sole ONET/dropbear service; Wi-Fi.94 is native LISTEN-only. No canonical
builder change or system sleep acceptance is implied.

Boot113 completed the first exact8MiB echo and closed barrier before its start
gate at80.049590s. WifiPause acknowledged Paused at101.314429s; ACPI
Prepare/Arm/Abort and GPU/USB restoration completed before WifiResume. Both
USB resume acknowledgements preceded the new WPA2 association and Running
reply at108.287865s. The witness consumed exact full-graph-ready at108.874954s,
the coordinator exited0, and healthy Running control EOF detached. Final TCP
close and second exact8MiB echo preceded the distinct init data ACK at154.236756s.
The original factory stayed retained. The same live Vulkan client produced
exact pixels at140.709932s, and the later window fixture passed at200.203398s.
A wired1MiB round trip matched exactly after restoration.

Host job `9789298207214cd58f911d43534ceac8` exited0, verified both phase SHA256
values and EOF in each direction (32MiB checked payload), and recorded the
closed barrier. `results/deck-20261104/boot113/{acceptance.json,host-proof/,
native-full-proof-log.txt,ethernet-after-graph.json,recovery-evidence.txt}`
archives the proof and verified return to SteamOS: BootCurrent0000, noBootNext,
unchanged BootOrder. This accepts the integrated S0 preparation/abort graph;
no kernel/PCI freeze/entry or S3 stage ran, and no same-association or retained
TCP continuity is claimed. Physical post-cycle input remains a separate check.

## Reset-HDA D0 NoWrite participant

The optional private `hda` endpoint selects an additive typed D0 NoWrite path,
without adding stages to the existing graph. It seals a freshly checked already-reset
HDAU before any GPU quiesce and uses cached, bounded liveness Query before
each phase. Only actual ENTER returning exact KERNEL_READY/NoSleep permits
PCI Restore → ACPI Abort → Thaw → GPU Resume → fresh HDA reset revalidation.
RESUMED or uncertain entry stops without granting this private restore path.
USB/touch/window progression stops if HDA revalidation or liveness fails.
The normal path with no HDA handle is unchanged. No D3 or actual S3 support
is added. The trusted init-held endpoint/flags are not public identity proof;
a reviewed image must bind the exact NoWrite kernel and D0 pcid. See
`../deck-hdacheck/RETAINED-OWNER.md` for framing, obligations, failure semantics
and the bounded native129 D0 NoWrite NoHold acceptance.

For the HDA-only path, a fresh cached Query occurs after the5s observation
and immediately before completion publication. Observation/query/publish
failure retains all capabilities without a successful ACK. A successful ACK
also retains the coordinator/control endpoint until planned reset, preventing
normal main exit from turning into HDA owner EOF/quarantine. The absent-HDA
path keeps its previous lifecycle. Liveness is checked at handoffs and does
not atomically pin process life through ENTER or publication.

Native129 accepted this HDA-enabled path in the NoHold control: Seal before
GPU quiesce, ENTER NoSleep/flags1, checked PCI/firmware/GPU restoration, fresh
HDA Restore, final post5s cached Query, exact ACK and coordinator/control
retention. The same Vulkan client passed exact pixels at90.063184s, fresh
window checks passed at111.706154s and wired1MiB matched exactly. Native128
had reached only cold/Seal before its GPU GFX-stop-110 refusal. No Hold
causality, FBHold/D3/audio/S3 or FACS result is claimed. See
results/deck-20261104/boot129/{acceptance.json,HDA-phase-proof.json,
native-latest-log.txt,ethernet-after.json} and ../deck-hdacheck/RETAINED-OWNER.md.
