# Native passive RAM discovery prerequisites

There is no qualified native passive RAM executor. The `ram`
module remains an offline description and decoder. A successful CREATE/MAP
does not establish CR4/D11 passive state or installed RAM capacity.

Review evidence: `results/apple-m2/20261110-preflight/wifi-next-native-passive/`.
The tested geometry implementation is the six-file change from `c5923b00`.
No hardware operations were performed for this review.
The subsequent CPU-only retained inventory checks are recorded in
`results/apple-m2/20261110-preflight/wifi-retained-topology/`.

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

## Retained read-only inventory

`Engine::inventory_retained_topology` now follows the successful native MAP
on that same Engine. A private receipt binds the original chip observation,
deadline, MAP timestamps and a unique software object tag. No public proof,
persisted capture, supplied phase or identical timestamp can replace it.
The tag identifies one Engine's call history; it is not a kernel epoch.

The included `native_topology.rs` adapter extracts only the selector/32-bit
read path from the obsolete `native_discovery.rs`. There is no OTP access,
snapshot endpoint, collector admission, firmware path or core/wrapper access.
It permits exactly the ChipCommon/EROM selector transitions, ChipCommon ID and
EROM-pointer reads, and up to 1,024 words from the observed `0x18105000` page.
The actual pointer must match that supported page before changing the selector.
Opaque read descriptions have no public address constructor. Profile6 and its
BAR0 rights remain unchanged.

Power and the complete function/config/MSI/RID group are checked before and
after inventory. Native selector/read accesses retain the existing active-link,
identity, command, BAR/window and sticky clock guards; loads also recheck the
selected page/config afterward. The existing bounded parser captures raw words
once, selects the supported CR4/three D11 identities and first master wrappers,
and then rereads every captured word to detect drift. Unsupported identity,
missing/duplicate cores or advertised wrappers, ambiguous register/wrapper
regions and changed words refuse completion. Full raw topology retains the
secondary D11 wrapper descriptors without accessing them.

All work uses the original cold deadline and one attempt. Success restores the
ChipCommon selector and audits chip/pointer/group. Failure performs no restore,
retry, reset, CREATE/MAP replay or teardown. Partial/failed/late samples remain
diagnostic; only a successful complete audit sets the capture's `complete`
field. The native caller prints raw/audit data after bounded hardware work.
Printing does not authorize more hardware access.

No kernel change is needed for this diagnostic inventory. Kernel `pcie_dma`
continues to retain DART/fault/tables/backing ownership. Its current fault or
epoch state is not exported or asserted by this inventory; a completed record
and local `Caller::Mapped` state do not prove either. The capture has no
conversion to passive, RAM, DMA or fault eligibility.

## Remaining authority gaps

- Kernel `pcie_link_inventory.rs` and user `link::WINDOWS` grant a read-only
  `0x6c1000000` BAR0 page under profile6. `MmioPage::map` verifies that writable
  mapping is denied. Changing a trait or casting its address cannot add store
  authority. Widening that page to RW would expose every register reachable
  through the selector; it would not be a per-register capability.
- Kernel `pcie_dma` owns DART, faults, tables and backing. Its `View` API offers
  CREATE/MAP and process authorization, not passive core operations. User
  `dma_call::Caller::Mapped` records a completed call; it is not a current
  kernel epoch/fault check. OBJECT_INFO is likewise not such proof.

Ticket50 physically demonstrated only retained CREATE and one 16KiB MAP at
IOVA `0x4000`. It did not test endpoint DMA, new fault delivery, firmware,
requester routing, BME, MSI or radio. Keep that acceptance boundary unchanged.

## Before a passive executor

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
qualification remain missing. The retained read-only inventory cannot discharge
those prerequisites.

## CPU checks

```
cargo test --manifest-path dross/user/pcid/Cargo.toml --no-default-features --lib --target-dir target/wifi-topology/host
cargo test --manifest-path dross/user/pcid/Cargo.toml --no-default-features --doc --target-dir target/wifi-topology/host
cargo check --manifest-path dross/user/pcid/Cargo.toml --target aarch64-unknown-none --bin apple-pcie-link --target-dir target/wifi-topology/a64
```

The tests run the original cold/chip/MAP Engine followed by the inventory over
CPU models. They cover the captured 190-word topology, exact source-selected
core addresses, every I/O failure/expiry/regression prefix, every reread word's
drift, missing samples, group/chip/pointer changes, unsupported and ambiguous
cores/wrappers, failed MAP, and cross-Engine receipt substitution even with
identical timestamps. The compile-fail check rejects importing public capture
data into Engine. None is physical qualification of the new native path.
