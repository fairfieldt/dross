# J413 first chip-register gate

The profile 4 source adds fixed BAR placement and precisely one ChipCommon
chip-ID load after the actual version 3 sizing result. Its source/CPU tests
are distinct from a physical M2 acceptance. A matching root-owned kernel
capsule and independent review are required before the hardware gate.

## Placement and exact write surface

The same `Engine` must complete cold link training, bus0/1/1 assignment,
inventory and sizing. A private receipt retains its fresh measured masks,
complete group snapshot and finish time. It admits exactly BAR0 64 KiB
(`ffff0004:ffffffff`) and BAR2 16 MiB (`ff000004:ffffffff`), then compares a
fresh snapshot. Another epoch's size report or a caller-built proof cannot
authorize assignment. The original finite 2 s monotonic history spans every
phase and every native guard read; no retry gets a new budget.

The actual validated DT nonprefetchable range maps PCI `c0000000..100000000`
to CPU `6c0000000..700000000`. BAR2 gets bus `c0000000`; BAR0 gets bus
`c1000000`, CPU `6c1000000`. Both are aligned to their actual sizes. The root
1 MiB-granular memory window is `c0000000..c10fffff`, value `c100c000`.
BAR2 receives no native Memory grant.

These fixed operations occur in order, after proving all three COMMANDs0:

| Function | Offset | Width | Fixed operation |
| --- | --- | --- | --- |
| Wi-Fi | `18`, `1c` | 32 | BAR2 low `c0000004`, high0 |
| Wi-Fi | `10`, `14` | 32 | BAR0 low `c1000004`, high0 |
| root | `20` | 32 | Memory window `c100c000` |
| root | `24` | 32 | Disable prefetch window `0001fff1` |
| Wi-Fi | `80` | 32 | Backplane selector `18000000` |
| root | `04` | 16 | COMMAND2: MSE only |
| Wi-Fi | `04` | 16 | COMMAND2: MSE only |

Root `20` must initially be0; prefetch `24` must be `00010001` with both
upper32 words0. The prefetch-disable image preserves its read-only 64-bit
type bits, with base greater than limit; no upper-word write is needed.
The inherited selector is captured, must be aligned/not all ones, and must
still match immediately before its fixed write. Every store has exact source
validation, guard/fence and readback. COMMAND uses the private native `strh`
helper with fixed value2, avoiding the adjacent W1C PCI_STATUS halfword.
Bluetooth COMMAND stays0 and its entire ECAM grant remains READ-only.

Every native operation rechecks link, reset, controller activity, all three
PCI identities, the fixed bus tuple and the phase's exact COMMAND values.
Before the sole BAR load, all assigned BAR halves, root windows and selector
are checked again. Whole stable headers, MSI configuration and all 64 raw
requester-route words are audited at phase boundaries. Autonomous PCI_STATUS
and secondary-status bits are ignored for equality; no status is written.
All mutations, including an uncertain effect followed by an I/O error, retain
the group. There is no rollback, late restore, retry or stop claim.

## Read boundary and fabric provenance

Broadcom's pinned `brcmf_pcie_buscore_prep_addr` uses config `80` as a4KiB
backplane selector. `SI_ENUM_BASE_DEFAULT` is `18000000` and actual
`struct chipcregs.chipid` is offset0. The gate therefore reads only BAR0+0
through one 4 KiB READ-only Device mapping. It parses the actual chip/revision,
package, core-count field and SoC type, accepting chip `4387` and AXI type1.
PCI revision7 and subsystem `4387:106b` are not substituted for that load.
There is no EROM walk, OTP access, passive/reset/activate helper, BAR-MMIO
store, firmware/RF start, MSI, requester route, BME or DMA operation.

The producer must grant only page `6c1000000`, with READ/DUPLICATE/TRANSFER;
the consumer requires exactly six capabilities and19 values, denies EXEC on
all six pages, and tests WRITE denial on both READ-only pages. ECAM and port
resources still have page-granular WRITE rights. Register restrictions are
trusted-code restrictions, not kernel-enforced register ACLs; the carrier is
part of the platform TCB and retains shared-function custody until reset.

The fixed aperture is justified by the exact DT `ranges` admission, not by
assuming a PCI bus address equals a CPU physical address. Fabric initialization
uses the existing m1n1 baseline: pinned `pcie_init_controller` applies ADT
`apcie-axi2af-tunables`, and the prior physical log reports controller0
initialized without its error path. The same-epoch physical gate must capture
that initialization again. Those opaque tunables are not an independent
register-level fabric audit. The first supported chip-ID load is the empirical
route check; an abort/all-ones/unknown ID is a retained failure. No guessed
DesignWare iATU or AXI2AF write is added. Asahi's APCIE documentation still
leaves AXI2AF tunables unspecified.

## Qualification and acceptance

`tools/apple-registers-check/check.py` compiles the pinned real PCI BAR/window/
prefetch and Broadcom-selector functions against RAM stubs. Its projection
compares nine fixed images and4096 chip-field combinations with production
Rust. Redundant Linux COMMAND-zero and already-zero prefetch upper writes are
omitted; Linux's read-only prefetch type bits are modeled. MSE-only policy is
checked against source width/masks, without invoking a helper that enables
bus mastering. Host tests cover full phase sequencing, exact measured sizes,
partial writes, stale state, wrong identities, drift and sticky deadlines.

`check-cpu.py` runs production helpers and the identical private native `strh`
over ordinary RAM on a4-core ARM64 guest. This proves CPU execution and status
preservation, not T8112 MMIO or grant behavior. Primary evidence lives under
`results/apple-m2/20261110-preflight/wifi-registers/`.

Physical acceptance requires matching frozen source/producer/carrier bytes;
actual six-page rights and denied mappings; fresh exact size/restore receipts;
all nine exact stores/readbacks; one actual supported BAR0 chip-ID; final root/
Wi-Fi COMMAND2 and BT0; unchanged Bluetooth, MSI/RIDs and unrelated controls;
continued wired USB/Ethernet response; and observed installed-m1n1 recovery
before the root runner releases its own hardware lease. A usable Wi-Fi link
still requires qualified shared-function DART/MSI/stop ownership and firmware,
RF/regulatory and networking work.

## Pinned references

Linux/Aurora pin `fc0a069587a6588426d9d9a87b6ad45389ef629d`:
[PCI BAR programming](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/pci/setup-res.c),
[bridge windows](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/pci/setup-bus.c),
[Broadcom PCIe](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/net/wireless/broadcom/brcm80211/brcmfmac/pcie.c),
[ChipCommon](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/net/wireless/broadcom/brcm80211/include/chipcommon.h),
[chip IDs](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/net/wireless/broadcom/brcm80211/include/brcm_hw_ids.h),
[T8112 ranges](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/arch/arm64/boot/dts/apple/t8112.dtsi).
Fabric baseline:
[m1n1 PCIe](https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/pcie.c),
[APCIE documentation](https://asahilinux.org/docs/hw/soc/apcie/).
