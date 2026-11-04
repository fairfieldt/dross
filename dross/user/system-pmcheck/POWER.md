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
  platform through the kernel. Restore PCI, cancel ACPI preparation, thaw
  the PCI gate, then restore the drivers. No SLP_EN write.
- `stage=sleep`: enter the privileged kernel boundary after preflight.
  Success requires a real FACS wake and completed CPU/IOMMU/IRQ restoration.
  Then restore PCI decoding with DMA off, run ACPI WakeComplete, thaw the
  PCI gate, resume drivers, and repaint the retained compositor if supplied.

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
remains 26–28% below cold startup. Full system sleep has not yet been tested.

The optional touch path has CPU ordering/failure coverage. Native touch pause,
resume and input survival require their own hardware evidence.
