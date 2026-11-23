# Private retained PCI power boundary

Only init's configured `pcid-power` channel is passed to pcid as bootstrap
handle `power`. It is separate from every public PCI client. Drivers must be
quiesced before Freeze; this interface does not stop device DMA engines.

`PPM1` requests are 16 bytes: magic at 0, opcode at 4, flags at 5, two zero
reserved bytes, and little-endian epoch at 8. Opcodes are 1 Freeze, 2 Restore,
3 Thaw, 4 Query, and 5 CancelRestore. Restore requires flags bit 0. The trusted
coordinator attests that the kernel restored the original IOMMU domains and
page tables, its own PCI aperture, CPU and interrupt fabric, and clocks.
CancelRestore requires flags zero and attests that the attempt was cancelled
or refused before platform entry, with those kernel owners still running.
Both operations require the current Frozen epoch and leave BME off until Thaw.

Replies are 32 bytes: magic at 0, state at 4, stage at 5, two reserved bytes,
signed status at 8, epoch at 16, saved-function count at 24, failing BDF at 28,
and two reserved bytes. States are 0 Running, 1 Frozen, 2 Restored, 3 Quarantined.
An epoch must increase on each successful Freeze. Restore/Thaw must name that
same epoch, as must CancelRestore. Query never changes hardware or state.

Freeze preflights the complete snapshot before writing configuration space.
It includes leased functions and every validated standard type 1/class 0604
bridge. Unknown unowned leaf bus masters refuse the transition. An error-only
inventory lists unowned BME functions before any mutation, bounded to 64 rows
with an overflow count. When the private power handle is present, one read-only
startup inventory also records firmware BME state before any driver opens a
function, with the trusted kernel-owned set listed separately.
Trusted `kernel-owned-bdfs` metadata excludes kernel
functions from BAR sizing, public OPEN and every power write; the kernel
separately saves/restores its AMD-Vi PCI function. There is no class-based
kernel ownership inference.

An enabled L1-substate link also needs its inactive endpoint retained even
when no driver has opened it. Freeze includes only an otherwise-unselected
type0 PCIe Endpoint/Legacy Endpoint at device0/function0 on the exact secondary
bus of an already-selected downstream port with enabled L1SS and no saved
partner. It requires BME off, D0, disabled MSI/MSI-X, no Transactions Pending
or link training, no asserted legacy INTx, a single-function raw header, and
no owner, DMA domain or IRQ handles. The existing strict
capability checks still apply, including disabled ATS/PRI/PASID/SR-IOV and no
unknown control layout. A second complete snapshot must match before the
first hardware write. An ambiguous route or changing configuration refuses.
This retains standard configuration for paired L1SS restoration; it allocates
no lease/domain/IRQ and never enables that endpoint's BME, including at Thaw.
Unknown unowned bus masters remain a refusal before companion selection.

The exact O2Micro1217:8621/rev01 SD controller's VC capability at100 is
accepted only with its observed single default VC0: version1, no additional
VCs or arbitration tables, fixed arbitration, VC0 enabled/ID0/all traffic
classes mapped, and no table operation or negotiation pending. These fields
are checked retention invariants, including again before Thaw after firmware
wake methods. No virtual-channel control, enable, table-load or status write
is issued. Different identities, layouts or changed state still refuse.

The exact AMD1022:790e/rev51/class060100 LPC function receives no standard
BAR sizing writes: its config0x10 is a write-only internal IOAPIC base which
reads zero. Skipping that invalid probe grants no ownership; without trusted
kernel ownership metadata its fixed bus-master bit remains a preflight blocker.
The kernel must establish its own device-specific quiescence policy before
advertising ownership.

Freeze retains ownership, IRQ handles and DMA-domain handles. It masks/disables
MSI/MSI-X and clears/readbacks every selected bus-master bit. Public mutations,
new mappings, IRQ changes, release and ownership changes then return Busy.
Read-only PCI queries remain available. A disconnected owner during a held
transition quarantines the snapshot rather than dropping its domain.

Restore brings each bridge to D0 and restores routing/windows before reaching
its children. BARs are restored with decoding and bus mastering off; command
decoding is restored with BME still off. PCIe control words, LTR and paired
L1-substate timing use documented register widths and ordering. L1.2 is
disabled child-before-parent; timing precedes parent-before-child enables;
ASPM is restored afterward. Original MSI addresses/data/masks and MSI-X table
entries are restored only after the coordinator supplies the corresponding
kernel-ready or clean pre-entry attestation. No interrupt
allocation or DMA domain is recreated. Thaw separately verifies retained
resource identities and restores original command/BME bits before reopening
the public gate. Drivers still hold their own submission gates until their
hardware resume completes.

Identity/capability changes or readback failures after the first write retain
the complete snapshot and quarantine the service. Cleanup best-effort clears
BME and masks only capabilities whose device identity/layout remain valid.
It never uses stale capability offsets on a replacement device. No resource
backing is freed after an uncertain transition.

The restore list excludes status registers. ECAM byte/word writes use actual
u8/u16 stores, preserving adjacent W1C status. PMCSR PME status and the bridge
discard-timer status are written as zero even when their control words are
restored. Pending MSI bits, PCIe/AER/DPC status and lane-error reports are not
replayed or acknowledged.

Conventional/extended capability walks reject malformed pointers, overlaps,
duplicates of unique capabilities and cycles. Enabled ATS, PRI, PASID or
SR-IOV refuse preflight. Basic ACS is supported; egress-vector filtering is
not. Observed AMD identification/VSEC payloads are verified as retained
metadata and receive no vendor writes. Physical-layer diagnostics do not
trigger equalization or lane-margining commands. Unknown capability state
fails rather than being replayed blindly.

Host validation:

```
cd dross
cargo test -p pcid --lib --target-dir ../target/deck-pcid-pm
cargo build -p pcid -p init --release --target x86_64-unknown-none \
  --target-dir ../target/deck-pcid-pm
```

The QEMU-only `pcid-pmcheck` fixture uses existing EDU buffers, IOVAs and IRQ
handles for exact 4096-byte DMA before Freeze and after Restore/Thaw. It checks
BME remains off in both held states and public writes are rejected. The
fixture explicitly owns the exact Q35 platform models and stops AHCI command
and FIS engines before clearing their bus-master bit; this is test setup,
not a production ownership exception. Intel 4-CPU and AMD 8-CPU QEMU runs passed
the retained DMA/MSI sequence. This does not enter platform S3 or prove native
Deck PCI recovery. Boot110 later accepted the combined native D0 graph
described below.

The 32 host tests cover bridge/BAR-before-BME ordering, retained domain/IRQ
identity, MSI/MSI-X restoration and mask readback, W1C preservation, malformed
capabilities, identity changes, and the exact LPC write-only BAR exception.
Archived host/build and Intel/AMD QEMU evidence is in
`results/deck-20261104/pci-private-pm-2/`; the two added LPC regression tests,
unchanged init hash and frozen PCID artifact are in `pci-private-pm-3/`.
Native boots78 and81 exercised the corrected enumeration and init wiring,
without performing a PCI power transition. Their boot success does not prove
native Freeze/Restore/Thaw or platform S3.

Boot93's first refusal was `Running Preflight fault: 000c offset0x378:
Unsupported`, before any PCI power writes. BDF000c is 00:01.4,
AMD1022:1647/class060400, whose L1SS Control1 is cap370+8. Its Wi-Fi partner
03:00.0 (Realtek10ec:c822) was unbound and therefore absent from the snapshot.
The six error-inventory rows were the already-selected type1 bridges
000a/000b/000c (1022:1647) and0041/0042/0043 (1022:1648), all class060400;
they were not AMD class060000 host bridges. The coordinator retained its
capabilities and never reached ACPI preparation or kernel preflight.
Raw camera evidence is in `results/deck-20261104/boot93/camera/` frames0319,
0330 and0341. The companion correction's host/source/build evidence is in
`results/deck-20261104/pci-link-companion-1/`; native acceptance is pending.

Boot95 used that first companion artifact and stopped before PCI writes at
SD controller0200, Unsupported offset100. The blurry camera offset was
resolved with independent no-write replays of the exact cached SD config:
its standard chain is PM6c/MSI48/PCIe80, c0 is zero, and extended100 is VCid2.
That capability had no supported handler. The combined strict companion and
default-VC0 candidate has captured-config regression coverage; its source,
build and test evidence is in `results/deck-20261104/pci-link-companion-2/`.
Neither run reached ACPI preparation or kernel preflight, and no S3 was entered.

Boot110 accepted the combined ABI59 PCID artifact `055f0235…` in a real
Freeze/Restore/Thaw graph. The kernel took actual ENTER, parked CPUs/stopped
AMDVI and completed checked restoration, while a private callback omitted the
final sleep-port writes. READY1 without RESUMED then authorized the existing
PCI Restore/ACPI Abort/Thaw sequence. The exact full-graph acknowledgement,
same retained Vulkan pixels, fresh display/window checks and an exact 1 MiB
Ethernet round trip all passed. This establishes the strict companion/VC0
configuration and retained D0 lifecycle on this Deck; it does not establish
firmware-reset configuration, endpoint D3 transitions or platform S3. See
`results/deck-20261104/boot110/acceptance.json` and `native-full-proof-log.txt`.
