# Native passive RAM discovery prerequisites

There is no qualified native passive RAM executor at `c6c00e2b`. The `ram`
module remains an offline description and decoder. A successful CREATE/MAP
does not establish CR4/D11 passive state or installed RAM capacity.

Review evidence: `results/apple-m2/20261110-preflight/wifi-next-native-passive/`.
The tested geometry implementation is the six-file change from `c5923b00`.
No hardware operations were performed for this review.

## Source contract

Use Aurora Linux revision `fc0a069587a6588426d9d9a87b6ad45389ef629d`,
with the `chip.c`/`pcie.c` hashes in [RAM.md](RAM.md). Also use
[`bcma_regs.h`](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/include/linux/bcma/bcma_regs.h),
SHA256 `5738adb64c2ca9396cabc197e4525667016747aa4a3beed3037f2e954f8c7023`.

The relevant call graph is:

```
chip recognition -> passive -> PCIe buscore reset -> passive -> RAM info
passive -> CR4 halt/reset -> disable each D11 core
CR4 RAM info -> cap read -> bank selector/info pairs
```

The PCIe callback is installed, not optional in this source configuration.
`brcmf_pcie_buscore_reset` calls `brcmf_pcie_reset_device`, then acknowledges
the PCIe mailbox status. `reset_device` changes ASPM, triggers ChipCommon's
watchdog, handles watchdog interrupt status, and restores ASPM. The captured
ChipCommon rev69 and PCIe2 rev71 select the newer watchdog path and mailbox
offset `0xc30`. No source evidence here qualifies omitting that callback or
performing it after the kernel's initial-boot DMA claim.

Passive CR4 handling masks the initial IOCTL to CPUHALT (`0x20`), uses the AI
reset sequence, and leaves IOCTL at `0x21`. Each D11 disable uses PHYRESET plus
PHYCLOCKEN before reset and PHYCLOCKEN during reset, ending with IOCTL `7`
and reset asserted. Wrapper IOCTL/reset offsets are `0x408`/`0x800`.
The source reset helper has a bounded retry loop but does not return failure
when reset release fails; a qualified adapter must explicitly fail closed.
These operations establish the prerequisite; a cold status read cannot replace
them. D11 reset must remain asserted on BCM4387.

## Captured topology is an address inventory

The existing EROM parser was rerun on ticket42's complete 190-word receipt.
It produces 31 components. The selected source register/master-wrapper pairs
are below; they are not authorization or passive-state observations.

| Core | Revision | Register page | First master wrapper |
| --- | --- | --- | --- |
| ChipCommon | 69 | `0x18000000` | `0x18100000` |
| PCIe2 | 71 | `0x18001000` | `0x18101000` |
| CR4 | 18 | `0x18030000` | `0x18130000` |
| D11 unit0 | 85 | `0x18031000` | `0x18131000` |
| D11 unit1 | 85 | `0x18032000` | `0x18132000` |
| D11 unit2 | 85 | `0x18033000` | `0x18133000` |

D11 units0/1 each expose three master wrappers. The pinned brcmfmac scanner
chooses the first wrapper of the descriptor-selected kind, rather than
resetting every wrapper. Any adapter must reproduce that selection from fresh
same-session EROM and reject ambiguity/unsupported topology. The old receipt
is a test input only. Its RAM apertures remain decode windows, not capacity.

## Current authority gaps

- Kernel `pcie_link_inventory.rs` and user `link::WINDOWS` grant a read-only
  `0x6c1000000` BAR0 page under profile6. `MmioPage::map` verifies that writable
  mapping is denied. Changing a trait or casting its address cannot add store
  authority. Widening that page to RW would expose every register reachable
  through the selector; it would not be a per-register capability.
- `native_discovery.rs` is unreferenced by the current native module graph.
  Its snapshot transport and `Native.snapshot` field no longer exist in the
  active carrier. `main.rs` calls `map_retained_probe` after identification.
  There is no live EROM-to-passive-to-RAM route to connect with one call.
- `discover` and `map_retained_probe` both require `ChipIdentified`, then end
  at `Discovered` and `DmaMapped` respectively. Resetting that phase or supplying
  public `DiscoveryProof`/mapping `Proof` values cannot join their ownership.
  The private original deadline and receipt must stay on the same Engine.
- Kernel `pcie_dma` owns DART, faults, tables and backing. Its `View` API offers
  CREATE/MAP and process authorization, not passive core operations. User
  `dma_call::Caller::Mapped` records a completed call; it is not a current
  kernel epoch/fault check. OBJECT_INFO is likewise not such proof.

Ticket50 physically demonstrated only retained CREATE and one 16KiB MAP at
IOVA `0x4000`. It did not test endpoint DMA, new fault delivery, firmware,
requester routing, BME, MSI or radio. Keep that acceptance boundary unchanged.

## Smallest next patch

First restore bounded **read-only EROM inventory** on the actual retained
native owner. Extract only selector/read access from the obsolete adapter;
do not restore its absent collector or require OTP. Add a private retained
mapping receipt to Engine and a one-shot topology phase from `DmaMapped`.
Bind raw words, selected CR4/all D11 identities and wrapper addresses to that
Engine's chip receipt, original deadline, and current retained resources.
This patch can retain the read-only BAR0 capability and can be CPU-tested
without claiming passive state or changing `main.rs` hardware behavior.

Before any passive/core store patch, resolve the PCIe watchdog sequence against
the kernel's one-use initial DMA contract. The pinned source does not establish
a reset-free BCM4387 path. It also sets PCI bus mastering before recognition,
so it does not qualify our proposed BME-clear reset adaptation.

Current CREATE installs an empty translated SID0 root and immediately permits
MAP. Other streams are disabled; that is not an all-requester deny guarantee.
The preferred next design is a separate cold `DenyOnly` state: establish a
source-qualified blocked configuration for every advertised SID, retain zero
mappings, and refuse MAP before any endpoint reset. A typed reset/passive
sequence would retain that same owner and containment, then compare complete
post-reset config/BAR, power, routing, DART and fresh topology observations
against explicit permitted transitions before admitting MAP. Neither this
new state nor continuous enforcement through reset is physically qualified.
Unmatched requester behavior and upstream routing coverage remain open.

Reset before CREATE is another unqualified design: it would extend the trusted
initial-boot premise across endpoint mutation. BME-clear, inactive tables and
post-reset equality alone do not prove absence of transient DMA. Neither route
authorizes stores today; never reset the already-mapped ticket50 epoch.
Pre-reset receipts must not authorize post-reset access. Do not replay
CREATE/MAP or rebase deadlines. Existing kernel CREATE/MAP use independent
two-second budgets, so a new transaction must also enforce the caller's original
absolute deadline before and after each operation.

Then add a narrow typed operation service at the trusted native/kernel owner
boundary. It must check the same process/epoch and retained fault closure at
each operation, accept only qualified topology, and expose the CR4/D11 wrapper
and bank operations rather than arbitrary addresses/values. Keep raw BAR0
writes private to that service. Bounded delay/poll failure, power/config drift,
clock regression, or fault closure must stop the sequence and retain custody;
none authorizes cleanup, retry, selector restoration, or CPU/radio release.

Only a completed same-session passive sequence may create a private passive
receipt. RAM reads consume that receipt, compare the actual capability before
bank writes, preserve raw failed/late samples as diagnostics, and decode every
bank with `ram::Geometry`. Neither a boolean nor a persisted snapshot may mint
that receipt. Test exact source traces, every operation failure/timeout,
changed topology, cross-session receipt attempts and fault/owner loss before
requesting a separate root-owned physical qualification.

The writable operation authority, watchdog ordering and physical passive
qualification are missing today. No new executable adapter is retained here
because those preconditions have not been established.
