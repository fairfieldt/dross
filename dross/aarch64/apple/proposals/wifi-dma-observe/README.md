# Proposed PCIe DART observation and DMA boundary

This is an isolated source/CPU proposal. No production file is changed, no
native adapter is built and no hardware acceptance is claimed. The next useful
physical increment is a read-only DART inventory, before installing translations
or enabling bus mastering. The actual chip/topology/OTP and offline asset
coverage do not settle inherited DART state or shared-function stop authority.

## First observations still required

Read actual port 0 DART at `0x681008000`, after the same private carrier has
established the admitted link and measured BAR placement. Keep the same
original two-second deadline and sticky clock. Every data read needs fresh
clock/link/config/placement guards, a fresh private PMGR `ReadState(PcieGp)`
observation and the unchanged whole Wi-Fi/Bluetooth snapshot. This phase makes
no PMGR, GPIO, clock, DART, MSI, RID, BME, firmware or RF store.

| Observation | Offsets | Purpose |
| --- | --- | --- |
| PARAMS1–4 | `0,4,8,c` | Actual page shift, PA/VA widths, version, SID/client and port counts |
| Protection | `200,208` | Observe protection and lock; no unlock |
| TLB command | `80` | Preserve busy state; no polling/flush |
| Legacy error | `170,174,104,100` | Raw fault address, mask and status; no acknowledgement |
| Stream enables | `c00 + 4*i` | All advertised SID words, preserving raw bits |
| TCR/TTBR | `1000 + 4*sid`, `1400 + 4*sid` | All advertised contexts, including inherited nonzero/bypass state |
| DART outstanding | `230 + 4*port` | Raw counters only, when the source-decoded count is 1–4 |
| Port interrupt/MSI | `100,104,124,128,168` | Raw interrupt status/mask, MSICFG/MSIBASE/MSIADDR |
| All 64 RID slots | `828 + 4*i` | Preserve invalid entries' low bits; never normalize or clear all |
| Port traffic | `284,288,28c,290,980,984` | Preserve raw counters; native stop semantics remain unqualified |

Read only the four parameters first. The isolated CPU model requires a 16 KiB
page and 1–256 SIDs before expanding the read plan. At version 2.2 or newer it
keeps those parameters and stops: the source moves the error bank to `0x4060`
and later `0x4200`, outside the proposed grant. It must not read an old error
mask under a guessed version. Zero/unsupported outstanding-port count does not
become a zero-traffic claim. Inherited busy/fault state stops collection with
the already loaded raw values retained and no acknowledgement or retry.

Two 4 KiB RO pages cover every proposed DART read, including 256 TCRs and 256 TTBRs.
No access to the other two pages in the DT's 16 KiB extent is needed. PARAMS and
the shared group are rechecked at the end; a complete RO snapshot is still not
a DMA-admission or stop receipt. A stalled MMIO bus load cannot be bounded by
software clock checks alone; the physical runner's existing watchdog/recovery
boundary remains necessary.

Before translation activation, separately observe the endpoint's complete
shared-function set. Current capabilities cover functions 0/1 only. The DT's
`iommu-map-mask = 0xff00` assigns the whole downstream bus to the stream;
two zero COMMAND words alone cannot prove no other function/ARI/SR-IOV master
exists. Bound PCIe/extended-capability traversal, establish ARI forwarding and
SR-IOV state, and enumerate the resulting function set with separately reviewed
RO config grants. Do not infer absence from the two DTS children.

## Minimal proposed profile and host qualification

`profile5-ro-only.patch` is an unapplied exact delta against the current
profile 4 source. It adds `dart0`/`dart1` RO pages at `0x681008000` and
`0x681009000` after the six existing windows, advances the coupled metadata to
version 5/23 values, and additionally checks DART enabled status and its exact
GP power-domain binding. Existing layout admission already proves the DART
phandle, T8110 compatible, 16 KiB reg extent and fault IRQ 782. The old four RW
port/PHY/root/Wi-Fi pages stay within the trusted carrier's TCB; the patch adds
no per-register kernel ACL. Bluetooth/BAR0/new DART pages remain RO.

The patch adds no `SocDma`, `Iommu`, IRQ or maintenance resource, and does not
register a kernel DART group. Pre-registering it now would make
`kernel_mmio_owned` deny these diagnostic mappings. No shared ABI change is
needed for the RO phase. Patch applicability is checked, but compiling the
changed kernel/pcid and all real capsule/source/CPU gates remains root's next
integration step after review.

`host_backend.py` is a CPU-only proposal of the bounded read collector, not a
native provider. It has no write operation, no native mapping and no release,
DMA, reset or stop API. The final native adapter belongs inside the same private
Engine and must consume its real receipt, not accept a caller's group tuple as
authority. Use the existing `ClockGuard` rather than rebasing the model's
interval. Reuse `native_discovery::active` for the source-proved fixed placement
and `ConfigAccess::guard` for APPCLK/STATUS/RESET/LINKSTS and identities/COMMAND;
add the private PMGR ReadState and complete raw group comparison around each
load. Map only pages 6/7 RO for the new DART loads; never expose a raw DART write
view. Reuse the existing private RAM save/readback/ACK mechanism, with a
separately versioned bounded DART frame, handshake and fixed RAM filename. The
current AWOT codec describes EROM/OTP and must not be relabeled as DART data.
That native frame/adapter/exporter qualification is still required; the host
model neither emits it nor creates a RAM Files provider.

Run the local model and patch check from the active checkout:

```sh
python3 -B dross/aarch64/apple/proposals/wifi-dma-observe/test_host_backend.py
git apply --check dross/aarch64/apple/proposals/wifi-dma-observe/profile5-ro-only.patch
```

Tests cover all SID-word/page boundaries, version-bank rejection, every mid-read
fault, post-load timeout with raw-value retention, stale power/link/group state,
guard transport loss, inherited nonzero contexts, changed geometry, absent port
counts and owner loss. A complete synthetic model is only evidence about the
collector algorithm; it is never reported as actual hardware state.

RO physical acceptance requires exact new kernel/carrier source and artifacts,
successful actual parameter/version admission, bounded per-read guards, complete
raw before/after group identity, exact private save/readback/ACK and installed
m1n1 recovery. Partial or unsupported results remain diagnostics. The root
runner alone requests the physical lease.

## Translation, MSI and shared stop after observation

Use one trusted native owner for the whole Wi-Fi/Bluetooth group. Both functions
map through DART 0/SID 0 under `ff00`; they cannot be presented as independently
isolated DMA domains. Initially route only Wi-Fi RID 0100 and keep Bluetooth
COMMAND 0, its route invalid and its config RO. This does not release Bluetooth
power/reset or stop ownership to another process.

Add an honest `Master::Pcie` to the kernel DART implementation. Current
`Master::Usb` admission depends on xHCI halted state; `Master::Asc` depends on an
ASC control bit. Neither proves PCIe quiescence. A fixed platform-issued
`Kind::SocDma` group resource (size 1) is the existing suitable capability shape;
generic BDF `DMA_ATTACH` and physical/private DMA custody are not substitutes.
The kernel owns DART programming/fault IRQ 782 and all tables/backing. Validate
the actual version/geometry, every inherited stream and protection/lock state
before any mutation; no identity or bypass fallback. SID 0 is numerically within
the current kernel's 32-SID implementation, but that does not justify ignoring
enabled contexts above 31.

The initial translated-domain boundary should be inside cold bring-up while
the whole group is freshly observed under AP166 PERST, before radio power,
refclk/reset release or any BME. A new kernel PCIe master admission must read
the physical reset/PMGR/COMMAND/MSI/RID state itself and hold the group; a
userspace boolean is not that proof. Reconcile or reject inherited contexts
before replacing any TTBR. The current kernel's 16 KiB alignment, wholly owned
contiguous backing, restricted IOVA and retained-on-fault model are useful, but
the PCIe version/fault/stop checks must be added explicitly.

Reserve the MSI doorbell granule `[0xffffc000,0x100000000)` from ordinary RAM
IOVA mappings. Pinned Linux uses doorbell `0xfffff000` and reserves its 16 KiB
page with `IOMMU_RESV_MSI`; the current runtime allocator excludes only the x86
MSI hole. Determine the native host-intercept/DART MSI mapping contract before
enabling a receiver or mapping that page. No ordinary buffer may alias it.

For the first interrupt, reserve exactly AIC 793 (data 0) from DT's 793–824 range,
with the existing wired `IRQ_BIND`/notification/ACK contract and kernel-owned
fault 782. AArch64 generic MSI allocation currently returns `NotFound`; do not
reuse its x86 allocator. Future port setup is the source default doorbell,
MSIBASE 0 and MSICFG 0x51 for 32 vectors, with only the admitted device/vector
enabled. Those are future stores, absent from this proposal. Preserve the
other 63 RID slots bit-for-bit; a Wi-Fi route would be
`BIT(31) | (0 << 16) | 0x0100`, never Linux's blanket table reset.

On owner loss, DART fault, unmap/flush timeout or uncertain stop, block future
mapping/submission, block the stream through the kernel and retain every DMA
buffer/table and the whole group until reboot. Do not free a buffer merely
because BME was cleared or an idle counter sampled zero. The current DART
destructor already quarantines instead of reclaiming, but its USB/ASC fault
paths are not yet PCIe/version-qualified. Normal teardown/restart needs its own
sequence: stop accepting network work, bound the firmware/queue drain, clear
all admitted functions' BME with 16-bit COMMAND stores/readback, block new DMA,
prove the version-specific DART/port drain, invalidate translations, and assert
the shared reset while all backing remains held. Any missing acknowledgement
retains custody; no rollback or independent `apcie_gp` power-off is inferred.
The port counter predicate is currently sourced from a tunnel stop helper;
native T8112 semantics and their stability must be physically qualified before
using them for reclaim or resume. Reboot remains the initial restart boundary.

Only after translated memory, one IRQ, shared reset/stop custody and exact asset
inputs are established should a later source/CPU cohort add firmware upload,
its observed shared-memory protocol, rings and bounded network operations.
Linux helpers that call `pci_set_master` or full `chip_attach` cannot be reused
as read-only setup helpers. RF and the common Wi-Fi API remain later gates.

## Pinned references

Primary source pin `fc0a069587a6588426d9d9a87b6ad45389ef629d`:
`drivers/iommu/apple-dart.c` register definitions/parameter decode/error-bank
version branches/`get_resv_regions`/`apple_dart_idle`,
`io-pgtable-dart.c`, `drivers/pci/controller/pcie-apple.c` RID/MSI setup and
`apple_pcie_tunnel_transactions_idle`, `drivers/pci/controller/Kconfig` doorbell
default, `drivers/irqchip/irq-apple-aic.c`, and the Apple PCIe DT binding.
Hashes and retained reference paths are in primary
`wifi-dma-authority/references.json`. The actual boot DT uses upstream Linux
`067c5c24cef23d913b67eaaf71ae67e7169a6620`; T8112 DTS binds DART 0/SID 0, IRQ 782,
port IRQ 781, MSI 793–824 and the shared GP domain. Existing dross implementations
consumed for this proposal are separately hashed in its handoff.
