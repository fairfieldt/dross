# J413 WiFi BAR sizing and transport gates

The version 3 increment measures and restores Wi-Fi BAR0/BAR2 with PCI memory
decoding and bus mastering disabled. Assignment, BAR mapping, backplane
selection, chip/OTP reads, firmware and DMA remain separate gates. Actual
enumeration is `14e4:4433` and Bluetooth `14e4:5f71`, both revision7, with raw
BARs `[4,0,4,0,0,0]`. PCI revision and subsystem `4387:106b` do not substitute
for an actual Broadcom ChipCommon chip-ID read.

## Fixed sizing operation

Profile3 makes the existing Wi-Fi ECAM page writable. Bluetooth stays read-only.
The sole trusted native carrier can access that whole page; the kernel does
not enforce per-register stores. Its reviewed code limits the new stores to
four typed words at `0x10`, `0x14`, `0x18`, `0x1c`.

The engine must already have completed its actual cold-link and bridge `0/1/1`
phases. It reuses their original finite monotonic deadline; sizing cannot obtain
another write interval. Fresh root/Wi-Fi/Bluetooth headers must match the fixed
identities, all COMMAND registers must be zero, Wi-Fi BAR words must match the
unassigned layout and MSI must be disabled. Every raw requester-route entry is
captured, including invalid entries with nonzero low bits.

Pinned Linux `__pci_size_bars` sizes each dword in order: read original, write
all ones, read mask, restore original. The production helper adds an unchanged
mask recheck, actual restore readback and a final whole-group audit. Its native
adapter checks link, identities, all COMMANDs and the fixed bus tuple before
every BAR load/store. Every physical guard read shares the same sticky clock.
Only the four predefined original values, `4/0/4/0`, may be restored.

Low and high masks are combined only after their successful cycles. The decoder
requires a canonical contiguous 64-bit mask and a power-of-two extent, without
guessing the hardware size. The complete stable headers, all BARs, root windows,
port MSI configuration and all64 raw requester routes must match afterward. PCI
STATUS and bridge secondary STATUS are reported hardware state rather than
immutable controls. Bluetooth is observed and never sized or configured.

Any failed read, store, clock, guard or restore readback stops immediately. An
uncertain probe may leave a size mask installed, with decoding still disabled.
The error path does not issue a late restoration or retry. The process retains
the whole group until the external watchdog resets it, including after success.
Restoring an original BAR word does not establish DMA quiescence or device stop.

Kernel integration requires `pcie_link_inventory::{PROFILE,VERSION}` to become
`j413-pcie-cold-link-v3`/3, and only its `wifi` window's `writable` field to become
true. `pcie_link.rs` needs its authority comment updated. Port/PHY/root resources,
Bluetooth rights, topology validation and the capsule's five-handle shape stay
the same. The current kernel must be rebuilt and qualified with this descriptor
before a physical sizing run; an old profile2 producer is rejected.

## Subsequent BAR mapping and chip discovery

The actual version 3 run passed: BAR0 mask `ffff0004:ffffffff` gives 64 KiB;
BAR2 `ff000004:ffffffff` gives 16 MiB. Exact restore and the full group audit
passed; evidence is `results/apple-m2/20261110-preflight/wifi-transport/native-1/`.
The next [register gate](REGISTERS.md) requires those exact measurements again
within its own original epoch and deadline. Its placement and first READ-only
ChipCommon load are a separate hardware milestone.

The existing kernel layout validator checks both host `ranges`. The
nonprefetchable window translates PCI bus `0xc0000000..0x100000000` to CPU
physical `0x6c0000000..0x700000000`. The 64-bit prefetchable window is the
identity range `0x6a0000000..0x6c0000000`. These are different address spaces:
BARs receive PCI bus addresses; native Memory grants use CPU physical addresses.
The observed BAR type is 64-bit nonprefetchable. A low PCI address in the
nonprefetchable aperture can therefore use the standard type1 32-bit bridge
memory window. Choose exact placement only after the real masks are measured.

Linux programs both halves of a 64-bit BAR with memory decoding disabled,
reads them back, then restores decoding. Dross must instead authorize a later
explicit memory-decode operation while keeping BME off. Bridge window bounds
use1MiB granularity and must contain the entire assigned resource. The current
sizer has no placement, window, COMMAND or BAR-MMIO operation.

Broadcom's source maps32KiB through its `regs` aperture, PCI BAR0. Its
`tcm`/"BAR1" aperture is PCI BAR2, not BAR1's high dword. The standard Linux
resource helper calls `pci_set_master` before chip discovery; copying that
helper would bypass dross's DMA admission and is not appropriate.

The source chip-recognition path selects the4KiB backplane window using Wi-Fi
config `0x80`, then reads BAR0. Default ChipCommon enum base is `0x18000000`;
chip ID is at offset0 and the EROM pointer at `0xfc`. A future gate can expose
those fixed reads without copying chip attach, which continues into core
disable/reset. EROM scanning and additional selectors need their own bounded
address/descriptor checks. A logical backplane read still performs a selector
write, and needs explicit authority.

For an actually identified4387, OTP comes from the enumerated GCI core's shadow
at offset `0x113c`,368 little-endian16-bit words. This source path does not use
ChipCommon's OTPSEL write. The GCI base must come from validated EROM data;
PCI subsystem IDs do not supply it. Existing firmware/OTP codecs in
`driver/apple-wifi` can consume the bounded capture after transport acceptance.

## DMA interrupt and stop boundary

The actual DT masks requester IDs with `0xff00`, so `01:00.0` and `01:00.1`
both select DART `0x681008000`, stream0. They are one DMA trust group. The
native owner must retain shared reset/power/clock state and backing across
both functions; separate application grants must not imply hardware isolation
between them.

The kernel currently implements only USB and ASC master admission. PCIe needs
a new fixed group mechanism with independently observed endpoint/BME/reset
conditions. Reusing an ASC resource, a wire-provided quiescent flag or identity
DMA mapping is insufficient. Initial translation setup must preserve unrelated
streams and publish only privately owned, zeroed16KiB granules. Both requester
routes, their exact readbacks and fault handling must be established before
BME. Route-table slot and stream ID are separate values; neither may be guessed
from the function number.

T8112's selected common Apple host uses the64-entry RID table and the shared
32-vector MSI window at AIC793..824, with port0 IRQ781 and DART IRQ782. The
common MSI path uses PORT_MSIADDR/PORT_MSIBASE/PORT_MSICFG, not the later SoCs'
MSIMAP, intr2axi or ordinary-SID contracts. Native endpoint MSI setup must bind
only approved vectors and keep all other masks/routes unchanged. Its doorbell
address and DMA allocator exclusion need explicit source qualification before
enabling it.

Local reclaim still needs device-specific DMA stop, bounded outstanding-request
checks, interrupt quarantine, both-function BME/readback, DART block/flush and
ownership-generation rules. None is supplied by link down or BAR restoration.
Until a complete stop proof exists, any uncertain group failure must retain
DMA backing/table frames through watchdog reset, matching the existing kernel's
conservative quarantine policy. Bluetooth firmware/coexistence is a later group
consumer and cannot reset the rail independently of active Wi-Fi.

## Qualification

The C fixture compiles the actual pinned Linux `pci_size` and
`__pci_size_bars` functions against a RAM config model. It compares eight
stores, four mask/restoration results and60 canonical64-bit extents with the
production Rust helper. Host tests exercise phase/identity/group admission,
partial failures, changed readbacks, timeout/regression and no-retry retention.
The native four-core CPU fixture supplies only ordinary RAM and synthetic time;
it checks actual AArch64 execution and normal child exit. These tests neither
measure physical BAR sizes nor execute the kernel's T8112 grant branch.

Source pin is Aurora Linux
[`fc0a0695`](https://github.com/aurora-silicon/linux/tree/fc0a069587a6588426d9d9a87b6ad45389ef629d):
[`probe.c`](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/pci/probe.c),
[`setup-res.c`](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/pci/setup-res.c),
[`setup-bus.c`](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/pci/setup-bus.c),
[`T8112 DT`](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/arch/arm64/boot/dts/apple/t8112.dtsi),
[`brcmfmac pcie.c`](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/net/wireless/broadcom/brcm80211/brcmfmac/pcie.c),
[`chip.c`](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/net/wireless/broadcom/brcm80211/brcmfmac/chip.c)
and `pcie-apple.c`. Exact hashes, source findings and test commands are under
primary `results/apple-m2/20261110-preflight/wifi-transport/`.
