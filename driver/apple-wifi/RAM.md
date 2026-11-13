# BCM4387C2 RAM discovery and placement

`ram` is CPU-only arithmetic and an inert operation description. It does not
establish hardware proof, execute an access, alter retention, or authorize
firmware startup. No native backend is connected. Callers can construct modeled
inputs; a successful result is not a claim about hallow's RAM.

## Sources and observed identity

Primary public source: Aurora Linux revision
`fc0a069587a6588426d9d9a87b6ad45389ef629d`:

- [chip.c](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/net/wireless/broadcom/brcm80211/brcmfmac/chip.c),
  SHA256 `c9de47e55be3e45e5c26c8bf94d8b40f498266aaa63e6f0d289ce6aa67a4fdde`.
- [pcie.c](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/net/wireless/broadcom/brcm80211/brcmfmac/pcie.c),
  SHA256 `d22ce7f21610d6e23834e1de1dec948065025d77fbaa85a4df8ccef528633c94`.

Existing receipts, relative to the primary checkout:
`results/apple-m2/20261110-preflight/wifi-otp/references.json`,
`wifi-otp/native-3/acceptance.json`, and
`wifi-firmware-startup/source-check-1/summary.json` under that preflight directory.
New CPU evidence is in its `wifi-ram-geometry/` directory.

Ticket 42's complete 190-word/31-component EROM, decoded with the existing pcid
parser, has one Broadcom (`0x4bf`) ARM CR4 (`0x83e`) revision 18 component at word 22:
CIA `0x4bf83e01`, CIB `0x12084411`, register base `0x18030000`.
Its master wrapper is `0x18130000`, slave wrapper `0x1813c000`. Port 1 has
`[0, 0x59b000)` and `[0x740000, 0x939000)` slave apertures, with a hole between.
These are address-decode apertures, **not bank capacity measurements**.
`brcmf_chip_tcm_rambase` selects `0x740000` for chip4387. The module supports
only the observed raw chip ID `0x10074387` (revision7/C2) and that CR4 identity;
other cores, revisions, and chip IDs are refused. It implements neither SYSMEM
nor SOCRAM fallback.

## Discovery prerequisites and exact operations

`brcmf_chip_recognition` calls `brcmf_chip_set_passive` before
`brcmf_chip_get_raminfo`. The CR4 passive path calls `brcmf_chip_disable_arm`:
read wrapper IOCTL, preserve only CPUHALT, then resetcore with CPUHALT during
and after reset. It also disables all D11 cores with PHYRESET/PHYCLOCKEN;
the pinned comment specifically warns against releasing D11 reset on BCM4387.
These are real reset/control writes, **not safe cold reads**. This module does
not reproduce or execute that prerequisite sequence. Its first operation is
`RequireQualifiedPassiveOwner`, which no caller boolean can satisfy.

After a separately qualified trusted owner establishes the passive state, the
pinned CR4 size algorithm is:

1. Read32 core `+0x04` capability. A-bank count is bits 0..3, B-bank count bits 4..7.
2. For each index `0..A+B`, write32 index to core `+0x40`, then read32 `+0x44`.
3. Bank bytes are `(info[6:0]+1) * (info[9] ? 1024 : 8192)`.
4. Sum bank sizes. Reject zero or above the source's 4 MiB mapped-memory limit.

At most 30 banks and 61 register operations follow the prerequisite. The 4 MiB
limit is a source constraint, not a measured capacity. Neither bank-info upper
bits nor EROM region length are treated as an alternative size. CR4's source
path does not subtract retention RAM or use SOCRAM's retention flag. No BANKPDA
access, status clear, selector restoration, or CPU release is added.

`DiscoveryPlan::modeled` only enumerates that trace using an offline cap word.
The description retains one deadline and rejects expiry/clock regression
permanently. This is not an IO executor or a proof that its caller supplied the
original deadline. Before any future native wiring, the trusted owner must:

- Bind the exact topology and bank observations to the retained cold session,
  original deadline, and current kernel DMA/fault authority.
- Qualify finite halt/reset/clock operations separately; do not pass an untrusted
  `halted` flag, reuse an OTP snapshot as passive proof, or run this trace cold.
- Verify capability against the planned word before the first bank write;
  guard every window/core access before and after with the existing deadline
  and clock guard, and stop without speculative cleanup on uncertainty.
- Retain the existing owner resources on failure. A deadline does not authorize
  teardown, retry, reset, selector restore, or a new cold lease.

The active hardware owner is `dross/user/pcid/src/apple/link/native.rs`
(`Native<P>`), called by `link/main.rs`. Its included `native_topology.rs`
adapter now captures read-only EROM after this same Engine's successful retained
MAP, with the original deadline and a private software object binding. This
replaces the obsolete `native_discovery.rs` adapter without its OTP collector.
The kernel capsule still restricts BAR0 to reads. The new diagnostic capture
neither qualifies passive state nor authorizes CR4 bank-selector writes, DMA
or current kernel fault state. See [PASSIVE.md](PASSIVE.md) for the remaining
authority gaps and the exact native inventory contract.

## Placement contract

`Geometry::decode` requires exactly all bank words in selector order and an
ordered, nonoverlapping aperture list covering the resulting interval from
`0x740000`. It refuses holes, empty/overflowing regions, unsupported identity,
missing/extra banks, and the source capacity limit. No guessed default geometry
or firmware-length fallback exists. The caller must supply measured bank words
before using the arithmetic as physical evidence.

`placement` accepts the existing `nvram::pack_normalized` output; it validates
alignment, final complemented word-count token, and final body termination,
without duplicating asset selection or the NVRAM parser. Firmware begins at RAM
base; packed NVRAM ends at RAM end. The final four bytes are initially its token
and subsequently the source loader's shared-pointer slot, not an extra word
beyond RAM. Apple 4387 uses `WCC_SEED`: reserve 256 seed bytes plus 8 rTLV footer
bytes below NVRAM, and enforce the exact `brcmf_alloc_rtlv` lower bound
`ALIGN(firmware_end + 0x1000, 4) + 0x10000`. Boundary equality is allowed.
All addition/subtraction and length conversion is checked.

A RAM override magic at firmware offset0x6c is refused; implementing the pinned
loader's unchecked replacement of the measured size would be unsafe here.
The admitted image receipt reports length 1,568,607, SHA256
`0c209ef0d3c42642c97ab33e18bb6949d2b161c3d5b4aa0b95a1de24353a5cdf`,
and magic/value both zero. That receipt is not a RAM measurement. Tests use
zero-filled synthetic bytes of that length; no private image/NVRAM is logged.
External signature footers and signed-image boot are outside this API, as are
CLM/Txcap/calibration transfers, firmware entry, protocol/rings, BME, MSI and RF.
Placement bounds alone cannot authorize any of those operations.

## Reproduction

Run in this isolated checkout (all generated files stay in its target):

```
cargo test --manifest-path driver/apple-wifi/Cargo.toml --target-dir target/wifi-ram/cargo
cargo check --manifest-path driver/apple-wifi/Cargo.toml --target-dir target/wifi-ram/a64 --target aarch64-unknown-none --lib
python3 driver/apple-wifi/tools/check-ram.py
```

The differential tool fetches hash-verified public pinned sources into its own
cache. It compiles the unmodified C `brcmf_chip_tcm_ramsize` body and the original
zero/max-capacity constraint tail, substituting only modeled register IO and
Linux scaffolding. It compares capacity, acceptance, and the exact read/write
trace with Rust over 2,304 deterministic vectors. Rust tests additionally cover
unsupported identity, holes/overlap/overflow, packed token corruption, exact
placement boundaries, and expiry at every trace step. None measures hardware.
