# Private platform acceptance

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
Wi-Fi service must also be quiesced before using full system sleep; this
fixture currently has no Wi-Fi suspend endpoint.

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
remains 26–28% below cold startup. The guarded boot98 entry attempt did not
return observable entry/wake/recovery evidence; full system sleep is unaccepted.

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
