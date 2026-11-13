# Initial PCIe mapping-only caller

This proposal pairs with the kernel PCIe0/SID0 initial
takeover proposal. It performs one ordinary owned 16 KiB allocation, one
`DMA_DOMAIN_CREATE`, and one `DMA_MAP`. It uploads no firmware and enables no
bus mastering, requester route, MSI, interrupt or data operation. Existing
cold-link power/reset/clock and measured BAR programming remain the same.

The fixed profile is `j413-pcie-cold-link-v6`, version 6. Its ordered windows
are port, PHY, root, Wi-Fi, Bluetooth and BAR0, with the original rights. The
descriptor has 19 values and six attachments. Raw DART pages are absent; the
kernel owns the complete DART region. The old profile5 AWDO owner and exporter
are incompatible and must not be included. There is no profile selector or
compatibility mode. Historical offline parsers are not hardware authority.

A separate `hardware/apple-pcie-dma` Channel with ALL rights carries exactly
13 values and one `@dma` attachment. The resource is exactly SocDma group
`0x81120001`, size 1, READ|WRITE|TRANSFER. The literal descriptor is coupled to
the kernel producer's source in the host gate. A Physical, Iommu, IRQ,
PhysicalDma or PrivateDma resource cannot substitute for it. The driver receives
no DMA-domain duplication or transfer right and no data/fault IRQ endpoint.

The command after existing PMGR and pinctrl readiness is:

```text
native apple-pcie-link @hardware/apple-pcie-link=hardware @hardware/apple-pcie-dma=dma @pmgrwifi=pmgr @pinctrlreset=pinctrl @smcradio=radio @linkready=ready
wait linkready 4000
```

Neither an OTP/DART exporter nor either old snapshot role is admitted by this
native owner. Keep the qualified readonly USB/filesystem, wired recovery,
low-only audio checker and external recovery watchdog. Composition and physical
admission require a newly built kernel containing the reviewed matching
profile6/PCIe DMA contract; kernel8 CPU qualification is not that kernel.

## Ownership and sequencing

Only this Engine's private chip receipt admits mapping. The chip must still be
4387 revision7 with the fixed placement and ChipCommon selector. Four guards
surround the three steps: prepare Memory, CREATE, MAP. Each guard obtains fresh
production PMGR ReadState and reads the full known root/Wi-Fi/Bluetooth group,
64 raw RID slots, MSI configuration, selector and chip through the exact six
views, with stable masks and repeated link/placement anchors. The kernel must
independently inventory all downstream functions, all 256 RID entries and all
16 SIDs; userspace's known-function guard does not replace that prerequisite.

The userspace cold-link, BAR sizing/placement, chip identity and mapping
admission checks preserve one original absolute two-second deadline and sticky
ClockGuard. Every syscall is checked before and after it returns. The unchanged
ABI does not pass that deadline into the kernel: CREATE and MAP each start a
fresh intrinsic kernel two-second budget. DART stores inside a syscall may
therefore occur after the earlier userspace deadline. A late return is rejected,
all acquired owners remain retained and no next operation is attempted. This
is not an all-DART-stores-within-the-original-epoch contract.

These userspace checks cannot interrupt a stalled syscall or MMIO operation;
the external watchdog remains mandatory. The CPU timing result measures RAM
and modeled DMA responses, not physical DART latency.

Memory is freshly created with `MEM_CREATE(16384, CONTIGUOUS)`, owned and
account-charged, with no cloning, sharing or physical-address fallback. The
current kernel allocator aligns this size to 16 KiB. OBJECT_INFO additionally
requires ordinary writable RAM. MAP has offset 0, length 16384, IOVA `0x4000`
and READ|WRITE. The kernel must validate physical contiguity, private backing,
PA below 2^36, alignment, reserved IOVA and current Process/epoch itself; the
metadata tuple alone cannot establish those facts. The returned Domain has
exact READ|WRITE|MAP rights. Its legacy OBJECT_INFO kind0 is not type proof;
actual CREATE and kernel MAP supply the type checks.

The caller stores each acquired owner before any later fallible check and marks
CREATE/MAP attempted before the call. Every failure consumes its attempt. Main
parks with the Engine, Memory, Domain, resources, mappings and mechanism owners
retained. Even accidental Rust drop after CREATE deliberately leaves its
process-local slots open. It has no attach, unmap, restart, stop, transfer or
reclaim operation. No late restore or cleanup action follows timeout or error.

This userspace policy cannot retain frames across Process death by itself. The
kernel proposal must preallocate Group-owned custody before publication, bind
the exact Process/epoch, seal on a fault, owner death or authority loss, prevent
new mappings, and retain tables/backing through reset. No quiescence proof or
normal reclamation exists in this stage. Those are kernel acceptance
requirements, not claims established by a modeled userspace test.

The existing four RW link/configuration pages remain trusted code authority.
Their whitelist is enforced by this implementation, not per-register kernel
ACLs. Bluetooth and BAR0 remain whole-page RO views, which do not establish
that every possible read in those pages lacks side effects. The new caller
does not expose arbitrary addresses or register offsets to peers.

## Source and CPU qualification

`tools/apple-retained-map-check/check.py` runs the actual pcid Engine fault
tests, native seed/caller tests and a coupled check of the kernel's frozen
literal descriptor. It builds the real native owner and the four-core A64 RAM
fixture, records source hashes before/after and exact raw/compact artifacts,
and uses an explicit immutable passed CPU kernel handoff and qualified unixd.

The fixture executes the production syscall packing/return-ownership code and
real ordinary owned aligned contiguous Memory. It executes actual kernel
wrong-type CREATE/MAP rejections. Successful/error DMA responses are explicitly
modeled; they return owned fixture objects, not real Domains. The same Engine
uses actual fenced six-window reads over RAM and four real production PMGR
ReadState IPC with zero power writes. Cold-device responses are synthetic.
This proves neither physical grant delivery, successful hardware DMA mapping,
kernel fault/death containment nor device stop/reclaim. The real owner contains
no fixture backend or runtime path to select it.

Required review follows source/CPU qualification. Only root may integrate the
matching kernel and schedule physical mapping-only admission. Firmware upload,
RAM-bank measurement, MSI793 and 782 containment, transport rings and RF remain
separate later gates.
