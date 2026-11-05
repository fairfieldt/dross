# Read-only HDA cold snapshot fixture

This describes the original `deck-hdacheck` binary. The separately reviewed
PCI command-mutation candidate is documented in [MEMORY-OBSERVE.md](MEMORY-OBSERVE.md);
it is a different binary and is not the read-only122 fixture.
The separate reset-only owner is described in [RETAINED-OWNER.md](RETAINED-OWNER.md).

This isolated experiment gathers native cold-state evidence for Steam Deck LCD
`04:00.1` (`1002:1640/rev00`, class`040300`, subsystem`1e44:1776`). It is not
an audio driver, inactive-engine proof, retained power owner, or D3/S3 authorization.
Native122 confirmed the intended refusal with D0/command0: memory decoding
was off, so no BAR mapping or MMIO occurred and the lease stayed retained.
All four initial graphics checks passed. Evidence is in
results/deck-20261104/boot122. This diagnostic does not change canonical defaults.

Run as a long-lived native service on CPU0. Init automatically supplies its
private PCI connection:

```
native deck-hdacheck %cpu=0
```

The init service must not be `native-check`: the fixture never exits after its
endpoint is duplicated, even if OPEN's reply times out. It has no ready/control
handle or S3 acknowledgement. Schedule its entire cold snapshot before any GPU
supplier power transition, PCI power coordinator or ACPI sleep preparation.
The parent test must keep the process and PCI server alive until its planned
reset. The fixture retains the exact original PCI owner index through a quiet
duplicate endpoint; no invented function lease or IOMMU domain is created.

Only LIST, OPEN, CONFIG_READ and MAP_BAR requests exist in the local native
transport. Current pcid OPEN assigns the client owner without hardware writes;
MAP_BAR grants the firmware-enumerated aperture without sizing a BAR. The client
maps that memory with VM READ only. It never requests CONFIG_WRITE, DMA, MSI,
DISABLE_IRQS, RELEASE or a System/power capability. No codec commands, resets,
engine stop or status/W1C writes occur. A mapped memory handle, the quiet
endpoint, and any uncertain server-side lease remain retained on every error.
After reporting, there is no further PCI or MMIO traffic.

Qualification requires the exact function/revision/subsystem/raw multifunction
header, unchanged32-bit non-prefetchable16KiB BAR0, and a bounded non-overlapping
capability chain matching the captured Vendor8/PMv3/MSI64/PCIev2 legacy-endpoint
layout. PMCSR must already be D0 and command.MSE set before mapping. Identity,
BAR0, D0/MSE and basic PCI status are rechecked before every MMIO read, and final
PCI/capability state must agree. This is a sampled guard, not synchronization
with another GPU/firmware owner; the scheduling exclusion above is mandatory.
Bus mastering, legacy interrupt, MSI and PCIe Transactions Pending are recorded,
not altered and not interpreted as an inactivity proof.

GCTL is the first MMIO access. With CRST0, only GCTL, WAKEEN and STATESTS are
read; GCTL is then checked again. Reset-default values in all other registers
are deliberately not consulted. WAKEEN and STATESTS are retained raw, including
nonzero values, without clearing them. CRST1 permits the standard version1.0
snapshot: GCAP/counts, LLCH, CORBCTL/RIRBCTL, immediate status, position-buffer
enable, INTCTL and every implemented24-bit stream control. BSS31/NSDO3 and
zero or more than30 total streams refuse the scan. Stream status bytes are not
read as part of the24-bit control. A nonzero extended HDA capability head is
logged and refuses a complete familiar-engine scan; no auxiliary engine is
followed or declared quiet. All successful results are observations only.

Every PCI reply has a1s deadline. The snapshot checks a5s monotonic budget
before each configuration/MMIO operation, so a slow current reply can extend
that budget by at most1s. LIST and OPEN precede this scan with one bounded reply
each. OS scheduling/log latency is outside those device-operation deadlines.
The retention loop deliberately has no terminal deadline.

Primary definitions and source audit are pinned in
`results/deck-20261104/hda-retained-owner-audit-1/` outside the branch:
HDA1.0a sections3.3.2,3.3.7–9; Linuxv6.11 `include/sound/hda_register.h` and
`hdac_controller.c` (LLCH read). The test config fixture is the first256bytes
of `boot70/steamos-pci-and-recovery.txt`'s0401 dump. That Stock snapshot was
runtime D3; tests deliberately replace PMCSR with D0 when testing MMIO paths.
This does not claim a native D0 observation or permission to power it up.

Validation commands, from `dross/`:

```
cargo test -p deck-hdacheck --target-dir target/deck-hda-host
cargo clippy -p deck-hdacheck --lib --tests --no-deps --target-dir target/deck-hda-host -- -D warnings
cargo clippy -p deck-hdacheck --bin deck-hdacheck --features native --target x86_64-unknown-none --no-deps --target-dir target/deck-hda-native -- -D warnings
cargo build -p deck-hdacheck --features native --release --target x86_64-unknown-none --target-dir target/deck-hda-native
```

Expected logs begin `deck-hdacheck: 0401 exact inventory`, then a qualified
`BAR0 read-only mapped` before `Gctl`. A D3/refusal path may stop before mapping.
The final message always retains ownership and grants no inactivity or S3
authority. There is no ready message to gate a suspend coordinator.
